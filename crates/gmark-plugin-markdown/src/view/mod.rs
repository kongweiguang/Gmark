// @author kongweiguang

//! 纯净的 `MarkdownView` 文档视图（彻底移除 `pane_canvas`、`pane_canvas_focus_enabled` 及一切窗口壳字段）。
//!
//! 关键架构不变量：
//! - 每个 `MarkdownView` 实例独立持有自身的 [`MarkdownViewMode`]、`split_ratio`、选区、滚动、折叠与查找状态；
//! - 基于 `gmark-document-runtime` 的 [`SharedMarkdownDocument`] 支持同文档多窗格实时同步编辑与 `fork_view`；
//! - 所有模态弹窗与瞬态浮层全部经 `PaneItemEvent::RequestOverlay` 交由 `Workbench` 唯一 `OverlayStack` 承载（根治 BUG-08）。

mod asset_sync;
mod block_actions;
mod block_commands;
mod block_events;
mod block_ops;
mod commands;
mod context_menu;
mod cross_block_selection;
mod custom_commands;
mod find_ops;
mod focus_modes;
mod footnote_sync;
mod io;
mod link_ops;
mod menu;
mod mode;
mod overlays;
mod projection_sync;
mod render;
mod render_rows;
mod session_and_a11y;
mod shared_doc;
mod shared_doc_ops;
mod source_host;
mod spellcheck;
mod state;
mod status_metrics;
mod table_ops;
mod table_runtime;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::time::Duration;

use anyhow::Result;
use gmark_application::workflows::EncodingConversionGate;
use gmark_paged_document::OpenProbe;
use gmark_plugin_sdk::{
    NoticeLevel, OverlayRequest, PaneItemEventSink, PaneItemId, SplitViewHost,
};
use gmark_plugin_source::SourceSurfaceView;
use gmark_ui::text::{TextInput, TextInputEvent, TextInputOptions};
use gpui::{
    App, AppContext as _, Context, Entity, EntityId, EventEmitter, FocusHandle, Focusable,
    IntoElement, Render, ScrollHandle, SharedString, Subscription, Task, Window,
};
use uuid::Uuid;

use crate::assets::{AssetKey, AssetLoadToken, SharedRenderAssetManager};
use crate::blocks::{Block, BlockImeInteraction};
use crate::find_replace::MarkdownFindState;
use crate::link_completion::{WorkspaceLinkCompletionState, WorkspaceMarkdownProvider};
use crate::markdown::footnote::FootnoteRegistry;
use crate::projection::PreparedSplitProjection;
use crate::table::{TableCellBinding, TableCellRectangle};
use crate::tree::DocumentTree;
use crate::view_state::{MarkdownTabIdentity, MarkdownViewState, SharedMarkdownViewState};
use table_runtime::TableAxisSelection;

pub use context_menu::build_editor_context_menu_items;
pub use focus_modes::{
    TYPEWRITER_MIN_TOP_PADDING, TYPEWRITER_VIEWPORT_RATIO, editor_bottom_padding,
    editor_top_padding, focus_row_opacity, typewriter_target_y,
};
pub use mode::{
    DEFAULT_SPLIT_RATIO, MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, MarkdownNavigationEntry,
    MarkdownViewConfig, MarkdownViewEvent, MarkdownViewMode, clamp_split_ratio, overlay_kind,
};
pub use overlays::build_table_axis_context_menu_request_with_strings;
pub use shared_doc::{
    MarkdownRecoveryCheckpointState, SharedMarkdownDocument, build_markdown_session_for_path,
    events_include_body_change, events_include_external_conflict, markdown_encoding_label,
    markdown_format_id,
};
pub use status_metrics::count_characters;
pub use table_ops::merge_markdown_table_fragments;

const SHARED_SYNC_POLL_MS: u64 = 16;

/// 跨块选区范围（按可见块顺序表达起点与终点）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrossBlockSelection {
    pub anchor_block: EntityId,
    pub anchor_offset: usize,
    pub head_block: EntityId,
    pub head_offset: usize,
}

/// 纯净的 Markdown 文档视图实体，直接挂载于 `Workbench` 窗格正文容器内。
pub struct MarkdownView {
    pub(super) item_id: PaneItemId,
    pub(super) tab_state_id: Uuid,
    pub(super) document: SharedMarkdownDocument,
    pub(super) source_surface: Entity<SourceSurfaceView>,
    pub(super) split_host: Entity<SplitViewHost>,
    pub(super) probe: OpenProbe,
    pub(super) file_path: Option<PathBuf>,
    pub(super) view_mode: MarkdownViewMode,
    pub(super) split_ratio: f32,
    pub(super) pending_overlay_requests: Vec<OverlayRequest>,
    pub(super) pending_notices: Vec<(NoticeLevel, SharedString)>,
    pub(super) pending_focus_block: Option<EntityId>,
    pub(super) pending_open_slash_menu_block: Option<EntityId>,
    pub(super) pending_ime_interactions: Vec<(Entity<Block>, BlockImeInteraction)>,
    pub(super) pending_insert_resource_prompt: bool,
    pub(super) pending_resource_path: Option<PathBuf>,
    pub(super) last_mermaid_svg: Option<String>,
    pub(super) focus_mode: bool,
    pub(super) typewriter_mode: bool,
    pub(super) pending_typewriter_scroll: bool,
    pub(super) pending_rendered_scroll_target: Option<EntityId>,
    pub(super) focus_handle: FocusHandle,
    pub(super) rendered_scroll_handle: ScrollHandle,
    pub(super) tree: DocumentTree,
    pub(super) footnote_registry: Arc<FootnoteRegistry>,
    pub(super) render_assets: SharedRenderAssetManager,
    pub(super) render_asset_tasks: HashMap<AssetKey, (Task<()>, AssetLoadToken)>,
    pub(super) prepared_projection: Option<PreparedSplitProjection>,
    pub(super) block_subscriptions: Vec<Subscription>,
    pub(super) active_block_id: Option<EntityId>,
    pub(super) active_source_line: usize,
    pub(super) live_cursor_position: Option<(usize, usize)>,
    pub(super) live_selection_chars: Option<usize>,
    pub(super) cached_char_count_revision: AtomicU64,
    pub(super) cached_char_count_value: AtomicUsize,
    pub(super) cached_char_count_recomputes: AtomicU64,
    pub(super) cross_block_selection: Option<CrossBlockSelection>,
    pub(crate) pointer_block_drag: Option<cross_block_selection::PointerBlockDragSession>,
    pub(super) table_cells: HashMap<EntityId, TableCellBinding>,
    pub(super) table_axis_preview: Option<TableAxisSelection>,
    pub(super) table_axis_selection: Option<TableAxisSelection>,
    pub(super) table_selection: Option<(EntityId, TableCellRectangle)>,
    pub(super) find_state: MarkdownFindState,
    pub(super) go_to_visible: bool,
    pub(super) go_to_input: Entity<TextInput>,
    pub(super) link_completion: Option<WorkspaceLinkCompletionState>,
    pub(super) workspace_markdown_provider: Option<WorkspaceMarkdownProvider>,
    pub(super) back_history: Vec<MarkdownNavigationEntry>,
    pub(super) forward_history: Vec<MarkdownNavigationEntry>,
    pub(super) view_state: MarkdownViewState,
    pub(super) encoding_read_only_locked: bool,
    pub(super) has_external_conflict: bool,
    pub(super) saving: bool,
    pub(super) reloading: bool,
    pub(super) last_observed_revision: u64,
    pub(super) accessibility_revision: u64,
    pub(super) status_message: Option<SharedString>,
    pub(super) error: Option<SharedString>,
    pub(super) recovery_dir: Option<PathBuf>,
    pub(super) recovery_base_source: String,
    pub(super) recovery_debounce_task: Option<Task<()>>,
    pub(super) spellcheck_task: Option<Task<()>>,
    pub(super) last_spell_check_enabled: bool,
    pub(super) event_sink: Option<PaneItemEventSink>,
    pub(super) _source_subscription: Subscription,
    pub(super) _find_subscriptions: Vec<Subscription>,
    pub(super) _shared_sync_task: Option<Task<()>>,
}

impl EventEmitter<MarkdownViewEvent> for MarkdownView {}

impl Focusable for MarkdownView {
    /// 返回本 Markdown 视图的主焦点句柄，在 `Source` 模式下直接转发至统一 `SourceSurfaceView`。
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.view_mode == MarkdownViewMode::Source {
            self.source_surface.read(cx).focus_handle(cx)
        } else {
            self.focus_handle.clone()
        }
    }
}

impl Render for MarkdownView {
    /// 渲染纯净的 Markdown 内容区（不含任何窗口壳或全屏模态遮罩）。
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_markdown_surface(window, cx)
    }
}

impl MarkdownView {
    /// 从共享 [`SharedMarkdownDocument`] 构造全新 `MarkdownView` 并建立投影与后台事件同步。
    pub fn new_from_shared(
        mut document: SharedMarkdownDocument,
        probe: OpenProbe,
        file_path: Option<PathBuf>,
        config: MarkdownViewConfig,
        cx: &mut Context<Self>,
    ) -> Self {
        let encoding_locked = EncodingConversionGate::requires_confirmation(&document.encoding());
        let tab_state_id = config.item_id.as_uuid();
        let initial_view_state =
            Self::register_process_view_state(file_path.as_deref(), tab_state_id, cx);
        let last_observed_revision = document.revision();
        let recovery_base_source = document.text();
        let clamped_ratio = clamp_split_ratio(config.split_ratio);
        let source_surface = source_host::build_embedded_source_surface(
            &mut document,
            probe.clone(),
            file_path.clone(),
            &config,
            cx,
        );
        let split_host = source_host::build_markdown_split_host(&source_surface, clamped_ratio, cx);
        let source_subscription =
            source_host::subscribe_embedded_source_surface(&source_surface, cx);
        let find_state = MarkdownFindState::new(cx);
        let go_to_placeholder =
            SharedString::from(crate::i18n::markdown_strings(cx).go_to_line_placeholder);
        let go_to_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: go_to_placeholder,
                    select_all_on_focus: true,
                    ..TextInputOptions::default()
                },
            )
        });

        let mut view = Self {
            item_id: config.item_id,
            tab_state_id,
            document,
            source_surface,
            split_host,
            probe,
            file_path,
            view_mode: config.initial_mode,
            split_ratio: clamped_ratio,
            pending_overlay_requests: Vec::new(),
            pending_notices: Vec::new(),
            pending_focus_block: None,
            pending_open_slash_menu_block: None,
            pending_ime_interactions: Vec::new(),
            pending_insert_resource_prompt: false,
            pending_resource_path: None,
            last_mermaid_svg: None,
            focus_mode: false,
            typewriter_mode: false,
            pending_typewriter_scroll: false,
            pending_rendered_scroll_target: None,
            focus_handle: cx.focus_handle(),
            rendered_scroll_handle: ScrollHandle::new(),
            tree: DocumentTree::new(Vec::new()),
            footnote_registry: Arc::new(FootnoteRegistry::default()),
            render_assets: SharedRenderAssetManager::default(),
            render_asset_tasks: HashMap::new(),
            prepared_projection: None,
            block_subscriptions: Vec::new(),
            active_block_id: None,
            active_source_line: 0,
            live_cursor_position: None,
            live_selection_chars: None,
            cached_char_count_revision: AtomicU64::new(u64::MAX),
            cached_char_count_value: AtomicUsize::new(0),
            cached_char_count_recomputes: AtomicU64::new(0),
            cross_block_selection: None,
            pointer_block_drag: None,
            table_cells: HashMap::new(),
            table_axis_preview: None,
            table_axis_selection: None,
            table_selection: None,
            find_state,
            go_to_visible: false,
            go_to_input,
            link_completion: None,
            workspace_markdown_provider: config.workspace_markdown_provider,
            back_history: Vec::new(),
            forward_history: Vec::new(),
            view_state: initial_view_state,
            encoding_read_only_locked: encoding_locked,
            has_external_conflict: false,
            saving: false,
            reloading: false,
            last_observed_revision,
            accessibility_revision: 1,
            status_message: None,
            error: None,
            recovery_dir: config.recovery_dir,
            recovery_base_source,
            recovery_debounce_task: None,
            spellcheck_task: None,
            last_spell_check_enabled: crate::settings::MarkdownEditorSettings::spell_check(cx),
            event_sink: config.event_sink,
            _source_subscription: source_subscription,
            _find_subscriptions: Vec::new(),
            _shared_sync_task: None,
        };

        view.subscribe_find_and_goto_inputs(cx);
        view.rebuild_projection_from_document(cx);
        view.start_shared_sync_poller(cx);
        view
    }

    /// 基于既有 `Entity<MarkdownView>` 拆分同文档独立视图，保持各自 `ViewMode`、选区与滚动互不干扰。
    pub fn fork_from_existing(
        source: &Entity<Self>,
        config: MarkdownViewConfig,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        let (forked_doc, probe, file_path, encoding_locked, has_conflict, view_state) = {
            let existing = source.read(cx);
            (
                existing.document.fork_view_instance()?,
                existing.probe.clone(),
                existing.file_path.clone(),
                existing.encoding_read_only_locked,
                existing.has_external_conflict,
                existing.view_state.clone(),
            )
        };
        let forked = cx.new(|cx| {
            let mut view = Self::new_from_shared(forked_doc, probe, file_path, config, cx);
            view.encoding_read_only_locked = encoding_locked;
            view.has_external_conflict = has_conflict;
            view.view_state = view_state;
            view.apply_presentation_state_to_blocks(cx);
            view
        });
        Ok(forked)
    }

    /// 返回当前视图是否由崩溃恢复打开且尚未显式保存。
    #[must_use]
    pub fn is_recovered_from_crash(&self) -> bool {
        self.document.recovery_state().is_recovered_from_crash()
    }

    /// 供兄弟视图编辑后手动或由后台轮询触发同步，将共享文档最新修订投影到当前视图。
    pub fn sync_from_shared_document(&mut self, cx: &mut Context<Self>) -> bool {
        let current_rev = self.document.revision();
        if current_rev == self.last_observed_revision {
            return false;
        }
        self.last_observed_revision = current_rev;
        self.encoding_read_only_locked =
            EncodingConversionGate::requires_confirmation(&self.document.encoding());
        self.sync_source_surface_from_shared(cx);
        self.rebuild_projection_from_document(cx);
        self.recompute_find_highlights(cx);
        self.schedule_recovery_persist(cx);
        self.bump_accessibility_revision();
        cx.emit(MarkdownViewEvent::ContentChanged {
            revision: current_rev,
            dirty: self.document.is_dirty(),
        });
        cx.notify();
        true
    }

    fn register_process_view_state(
        file_path: Option<&std::path::Path>,
        tab_state_id: Uuid,
        cx: &App,
    ) -> MarkdownViewState {
        let Some(shared) = cx.try_global::<SharedMarkdownViewState>() else {
            return MarkdownViewState::default();
        };
        let identity = match file_path {
            Some(path) => MarkdownTabIdentity::saved(path, tab_state_id),
            None => MarkdownTabIdentity::untitled(tab_state_id),
        };
        shared.open_tab(identity)
    }

    fn subscribe_find_and_goto_inputs(&mut self, cx: &mut Context<Self>) {
        let query_input = self.find_state.query_input.clone();
        let query_sub = cx.subscribe(&query_input, |this, _, event, cx| match event {
            TextInputEvent::Changed(_) => {
                this.recompute_find_highlights(cx);
                cx.notify();
            }
            TextInputEvent::Submitted(_) => {
                let _ = this.step_find(true, cx);
            }
            TextInputEvent::Cancelled => {
                this.find_state.close();
                this.clear_find_highlights(cx);
                cx.notify();
            }
            _ => {}
        });

        let replace_input = self.find_state.replace_input.clone();
        let replace_sub = cx.subscribe(&replace_input, |this, _, event, cx| match event {
            TextInputEvent::Submitted(_) => {
                let _ = this.replace_current_match(cx);
            }
            TextInputEvent::Cancelled => {
                this.find_state.close();
                this.clear_find_highlights(cx);
                cx.notify();
            }
            _ => {}
        });

        let go_to_input = self.go_to_input.clone();
        let go_to_sub = cx.subscribe(&go_to_input, |this, _, event, cx| match event {
            TextInputEvent::Submitted(raw) => {
                if let Ok(line_one_based) = raw.trim().parse::<usize>() {
                    this.jump_to_source_line(line_one_based.saturating_sub(1), None, cx);
                }
                this.go_to_visible = false;
                cx.notify();
            }
            TextInputEvent::Cancelled => {
                this.go_to_visible = false;
                cx.notify();
            }
            _ => {}
        });

        self._find_subscriptions = vec![query_sub, replace_sub, go_to_sub];
    }

    fn start_shared_sync_poller(&mut self, cx: &mut Context<Self>) {
        let Ok((document_id, mut subscription)) = self.document.subscribe_events() else {
            return;
        };
        let task = cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(SHARED_SYNC_POLL_MS))
                    .await;
                let Ok(events) = subscription.poll() else {
                    break;
                };
                if events.is_empty() {
                    continue;
                }
                let changed = events_include_body_change(&events, document_id);
                let external_conflict = events_include_external_conflict(&events, document_id);
                let alive = weak
                    .update(cx, |this, cx| {
                        if external_conflict {
                            this.notify_external_conflict(cx);
                        }
                        if changed {
                            let _ = this.sync_from_shared_document(cx);
                        } else if !external_conflict {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });
        self._shared_sync_task = Some(task);
    }

    /// 标记外部磁盘冲突并向 `Workbench` `OverlayStack` 请求弹出外部冲突确认框。
    pub fn notify_external_conflict(&mut self, cx: &mut Context<Self>) {
        let already_flagged = self.has_external_conflict;
        self.has_external_conflict = true;
        if !already_flagged {
            let request =
                overlays::build_external_conflict_overlay_request(self.file_path.as_deref(), cx);
            self.queue_overlay_request(request);
        }
        cx.notify();
    }

    pub(super) fn bump_accessibility_revision(&mut self) {
        self.accessibility_revision = self.accessibility_revision.wrapping_add(1);
    }
}

impl Drop for MarkdownView {
    fn drop(&mut self) {
        self.recovery_debounce_task = None;
        if !self.document.is_dirty()
            && self.document.lease_count() <= 1
            && !self.document.recovery_state().is_discarded()
            && self.document.recovery_state().has_active_journal()
            && let Err(error) = self.document.recovery_state().checkpoint_and_clear(
                self.document.revision(),
                self.file_path.as_deref(),
                self.document.text(),
            )
        {
            eprintln!("markdown view drop recovery cleanup failed: {error}");
        }
    }
}
