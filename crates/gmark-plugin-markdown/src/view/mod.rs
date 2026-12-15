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
#[allow(dead_code)]
mod block_contract;
mod block_events;
mod block_ops;
mod commands;
mod context_menu;
mod cross_block_selection;
mod custom_commands;
mod derived_info;
mod find_ops;
mod focus_modes;
mod footnote_sync;
#[cfg(test)]
mod internal_performance_probe_tests;
mod io;
mod layout_cache_wiring;
mod link_ops;
mod live_transaction;
#[cfg(test)]
mod live_transaction_tests;
mod menu;
mod mode;
mod overlays;
mod projection_coordinator;
mod projection_runtime;
#[cfg(test)]
mod projection_runtime_tests;
mod projection_sync;
mod reading_anchor;
mod reading_anchor_host;
mod render;
mod render_rows;
mod render_virtual;
mod rendered_scrollbar;
mod session_and_a11y;
mod shared_doc;
mod shared_doc_live;
mod shared_doc_ops;
mod source_host;
mod spellcheck;
mod state;
mod status_metrics;
mod table_ops;
mod table_runtime;
mod virtual_list;
mod virtual_rows;

#[allow(unused_imports)]
pub(crate) use block_contract::{SourceLineDescriptor, StableBlockIdentity};

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::time::Duration;

use anyhow::Result;
use gmark_application::workflows::EncodingConversionGate;
use gmark_document_runtime::{DocumentId, ExternalConflictReason};
use gmark_paged_document::OpenProbe;
use gmark_plugin_sdk::{NoticeLevel, OverlayRequest, PaneItemEventSink, PaneItemId, SplitViewHost};
use gmark_plugin_source::SourceSurfaceView;
use gmark_ui::text::{TextInput, TextInputEvent, TextInputOptions};
use gpui::{
    App, AppContext as _, Context, Entity, EntityId, EventEmitter, FocusHandle, Focusable,
    IntoElement, Render, ScrollHandle, SharedString, Subscription, Task, Window,
};
use uuid::Uuid;

use crate::assets::SharedRenderAssetManager;
use crate::blocks::{Block, BlockImeInteraction};
use crate::find_replace::MarkdownFindState;
use crate::link_completion::{WorkspaceLinkCompletionState, WorkspaceMarkdownProvider};
use crate::markdown::footnote::FootnoteRegistry;
use crate::markdown::table::TableCellPosition;
use crate::projection::PreparedProjection;
use crate::table::{TableCellBinding, TableCellRectangle};
use crate::tree::DocumentTree;
use crate::view_state::{MarkdownTabIdentity, MarkdownViewState, SharedMarkdownViewState};
use table_runtime::TableAxisSelection;

pub use context_menu::build_editor_context_menu_items;
pub use derived_info::DerivedInfoMetrics;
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
    events_include_body_change, events_include_external_conflict,
    events_latest_external_conflict_sequence, events_latest_external_sync_conflict,
    events_latest_external_sync_resolution, events_saved_identity, markdown_encoding_label,
    markdown_format_id,
};
pub use status_metrics::count_characters;
pub use table_ops::merge_markdown_table_fragments;
pub use virtual_list::RenderedSourceAnchor;
pub(crate) use virtual_rows::MAX_TABLE_BODY_ROWS_PER_ROW;

const SHARED_SYNC_POLL_MS: u64 = 16;

/// 表格目标单元格的视口揭示请求；只由键盘跨格/结构追加或显式聚焦登记，
/// 在目标切片与单元格真实几何就绪后做最小滚动，避免用户主动滚动被每帧强制拉回。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PendingTableCellReveal {
    pub(super) cell_id: EntityId,
    pub(super) table_id: EntityId,
    pub(super) position: TableCellPosition,
    /// 已等待几何/切片挂载的帧数；有界重试防止目标已删除或未物化时逐帧空转。
    pub(super) attempts: u8,
}

/// 跨块选区范围（按可见块顺序表达起点与终点）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrossBlockSelection {
    pub anchor_block: EntityId,
    pub anchor_offset: usize,
    pub head_block: EntityId,
    pub head_offset: usize,
}

/// 重载后待恢复的 Live 编辑焦点意图：记录重载时的文档身份与原有效焦点句柄，
/// 仅在实体安装完成且窗口焦点仍属于本视图旧块/根节点时恢复，避免陈旧或切换后抢焦点。
#[derive(Clone)]
pub(super) struct PendingReloadFocusRestore {
    pub(super) document_id: Option<DocumentId>,
    pub(super) previous_focus: Option<FocusHandle>,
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
    /// 本次右键菜单打开时捕获的粘贴目标；菜单命令消费后即清除，过期时拒绝而非回退。
    pub(super) pending_context_paste_target: Option<context_menu::ContextPasteTarget>,
    pub(super) pending_notices: Vec<(NoticeLevel, SharedString)>,
    pub(super) pending_focus_block: Option<EntityId>,
    /// 模态关闭后触发重载时，待新实体安装完成再校验恢复的编辑焦点意图。
    pub(super) pending_reload_focus: Option<PendingReloadFocusRestore>,
    pub(super) pending_open_slash_menu_block: Option<EntityId>,
    pub(super) pending_ime_interactions: Vec<(Entity<Block>, BlockImeInteraction)>,
    pub(super) pending_insert_resource_prompt: bool,
    pub(super) pending_resource_path: Option<PathBuf>,
    pub(super) last_mermaid_svg: Option<String>,
    pub(super) focus_mode: bool,
    pub(super) typewriter_mode: bool,
    pub(super) pending_typewriter_scroll: bool,
    pub(super) pending_rendered_scroll_target: Option<EntityId>,
    /// `pending_rendered_scroll_target` 对应的精确源码行；用于定位巨型表/代码目标切片。
    pub(super) pending_rendered_scroll_source_line: Option<usize>,
    /// 选中切片行后按真实行几何校正视口内位置的剩余等待帧。
    pub(super) pending_rendered_scroll_line_settle: Option<(EntityId, usize, u8)>,
    /// 表格 Tab/方向键/追加行与显式聚焦后的目标单元格揭示请求；与读取位置恢复互不覆盖。
    pub(super) pending_table_cell_reveal: Option<PendingTableCellReveal>,
    pub(super) focus_handle: FocusHandle,
    pub(super) rendered_scroll_handle: ScrollHandle,
    /// 2.5 阅读锚点宿主状态；与虚拟列表共享稳定块行映射和真实滚动视口。
    pub(super) reading: reading_anchor_host::ReadingState,
    /// 2.2 虚拟列表：真实滚动、行计划与视口保活由它持有，`rendered_scroll_handle` 仅作兼容镜像。
    pub(super) rendered_virtual: virtual_list::RenderedVirtualState,
    /// 树、折叠、模式或分组切片规则变化时置位；普通光标移动与文本输入只重测所属行。
    pub(super) rendered_plan_dirty: bool,
    /// 折叠可见块/实体索引缓存与对应树结构代次；仅脏或代次变化时重建。
    pub(super) visible_render_cache: Option<(u64, std::rc::Rc<virtual_list::VisibleRenderCache>)>,
    /// 折叠/可见成员变化脏位；仅正文输入或切片计划变化不重建整树缓存。
    pub(super) visible_render_cache_dirty: bool,
    /// 折叠/实体缓存实际重建次数；供回归确认普通帧不重建全量索引。
    pub(super) visible_render_cache_rebuilds: u64,
    /// 虚拟模式逻辑块 record_id 到顶层根序号的映射，供从行计划定位需物化根。
    pub(super) virtual_record_root_index: HashMap<u128, usize>,
    pub(super) tree: DocumentTree,
    pub(super) footnote_registry: Arc<FootnoteRegistry>,
    pub(super) render_assets: SharedRenderAssetManager,
    pub(super) asset_sync_state: asset_sync::AssetSyncState,
    pub(super) prepared_projection: Option<PreparedProjection>,
    pub(super) projection_runtime: projection_runtime::ProjectionRuntime,
    pub(super) layout_cache_state: layout_cache_wiring::ViewLayoutCacheState,
    pub(super) block_subscriptions: HashMap<EntityId, Vec<Subscription>>,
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
    pub(super) find_matches_revision: u64,
    pub(super) live_mutation_resync_epoch: u64,
    pub(super) derived: derived_info::DerivedViewState,
    pub(super) go_to_visible: bool,
    pub(super) go_to_input: Entity<TextInput>,
    pub(super) link_completion: Option<WorkspaceLinkCompletionState>,
    pub(super) image_paste_generations: context_menu::clipboard_paste::ImagePasteGenerationTracker,
    pub(super) workspace_markdown_provider: Option<WorkspaceMarkdownProvider>,
    pub(super) back_history: Vec<MarkdownNavigationEntry>,
    pub(super) forward_history: Vec<MarkdownNavigationEntry>,
    pub(super) view_state: MarkdownViewState,
    pub(super) encoding_read_only_locked: bool,
    pub(super) has_external_conflict: bool,
    pub(super) external_conflict_reason: Option<ExternalConflictReason>,
    pub(super) saving: bool,
    pub(super) reloading: bool,
    pub(super) last_observed_revision: u64,
    /// 最近一次已完成后置清理的 `(revision, target_path)`；轮询 `Saved` 时据此幂等跳过。
    pub(super) last_completed_save: Option<(u64, PathBuf)>,
    pub(super) accessibility_revision: u64,
    pub(super) status_message: Option<SharedString>,
    pub(super) error: Option<SharedString>,
    pub(super) recovery_dir: Option<PathBuf>,
    /// 自动合并前本地版本写入的独立恢复副本；在保存/丢弃/重载后清理。
    pub(super) merge_backup_journal: Option<PathBuf>,
    pub(super) pending_live_recovery: Option<live_transaction::PendingLiveRecovery>,
    pub(super) live_observed_table_cell_count: usize,
    pub(super) recovery_debounce_task: Option<Task<()>>,
    pub(super) spellcheck_task: Option<Task<()>>,
    pub(super) last_spell_check_enabled: bool,
    pub(super) spellcheck_diagnostics_active: bool,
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

impl MarkdownView {
    /// 返回模态/浮层关闭后应恢复的键盘焦点句柄：Live 模式优先保留实际活动块，
    /// 因为粘贴与输入 action 绑定在块实体上，只恢复视图根会丢失 Ctrl+V 与原块输入；
    /// 其他模式仍沿用 `Focusable::focus_handle`（Source 源码表面、Preview/Split 视图根）。
    pub fn restore_focus_handle(&self, cx: &App) -> FocusHandle {
        if self.view_mode == MarkdownViewMode::Live
            && let Some(block) = self
                .active_block_id
                .and_then(|entity_id| self.editable_block_by_id(entity_id, cx))
        {
            return block.read(cx).focus_handle.clone();
        }
        <Self as Focusable>::focus_handle(self, cx)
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
        if let Some(recovery_dir) = config.recovery_dir.as_deref()
            && let Err(error) = document
                .recovery_state()
                .configure_worker_started_current(recovery_dir, file_path.as_deref())
        {
            eprintln!("gmark-plugin-markdown: failed to configure shared recovery worker: {error}");
        }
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
        let live_mutation_resync_epoch = document.mutation_resync_epoch();
        let derived = derived_info::DerivedViewState::new(&document);
        let (initial_char_revision, initial_char_count) = derived.initial_character_count();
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
            pending_context_paste_target: None,
            pending_notices: Vec::new(),
            pending_focus_block: None,
            pending_reload_focus: None,
            pending_open_slash_menu_block: None,
            pending_ime_interactions: Vec::new(),
            pending_insert_resource_prompt: false,
            pending_resource_path: None,
            last_mermaid_svg: None,
            focus_mode: false,
            typewriter_mode: false,
            pending_typewriter_scroll: false,
            pending_rendered_scroll_target: None,
            pending_rendered_scroll_source_line: None,
            pending_rendered_scroll_line_settle: None,
            pending_table_cell_reveal: None,
            focus_handle: cx.focus_handle(),
            rendered_scroll_handle: ScrollHandle::new(),
            reading: reading_anchor_host::ReadingState::default(),
            rendered_virtual: virtual_list::RenderedVirtualState::new(),
            rendered_plan_dirty: true,
            visible_render_cache: None,
            visible_render_cache_dirty: true,
            visible_render_cache_rebuilds: 0,
            virtual_record_root_index: HashMap::new(),
            tree: DocumentTree::new(Vec::new()),
            footnote_registry: Arc::new(FootnoteRegistry::default()),
            render_assets: SharedRenderAssetManager::default(),
            asset_sync_state: asset_sync::AssetSyncState::default(),
            prepared_projection: None,
            projection_runtime: projection_runtime::ProjectionRuntime::new_for_view(),
            layout_cache_state: layout_cache_wiring::ViewLayoutCacheState::default(),
            block_subscriptions: HashMap::new(),
            active_block_id: None,
            active_source_line: 0,
            live_cursor_position: None,
            live_selection_chars: None,
            cached_char_count_revision: AtomicU64::new(initial_char_revision),
            cached_char_count_value: AtomicUsize::new(initial_char_count),
            cached_char_count_recomputes: AtomicU64::new(1),
            cross_block_selection: None,
            pointer_block_drag: None,
            table_cells: HashMap::new(),
            table_axis_preview: None,
            table_axis_selection: None,
            table_selection: None,
            find_state,
            find_matches_revision: 0,
            live_mutation_resync_epoch,
            derived,
            go_to_visible: false,
            go_to_input,
            link_completion: None,
            image_paste_generations:
                context_menu::clipboard_paste::ImagePasteGenerationTracker::default(),
            workspace_markdown_provider: config.workspace_markdown_provider,
            back_history: Vec::new(),
            forward_history: Vec::new(),
            view_state: initial_view_state,
            encoding_read_only_locked: encoding_locked,
            has_external_conflict: false,
            external_conflict_reason: None,
            saving: false,
            reloading: false,
            last_observed_revision,
            last_completed_save: None,
            accessibility_revision: 1,
            status_message: None,
            error: None,
            recovery_dir: config.recovery_dir,
            merge_backup_journal: None,
            pending_live_recovery: None,
            live_observed_table_cell_count: 0,
            recovery_debounce_task: None,
            spellcheck_task: None,
            last_spell_check_enabled: crate::settings::MarkdownEditorSettings::spell_check(cx),
            spellcheck_diagnostics_active: false,
            event_sink: config.event_sink,
            _source_subscription: source_subscription,
            _find_subscriptions: Vec::new(),
            _shared_sync_task: None,
        };

        view.subscribe_find_and_goto_inputs(cx);
        view.init_reading_state();
        view.rebuild_projection_from_document(cx);
        // 进程内同路径重开继承上次阅读位置；随后显式恢复会话可覆盖或清空该待恢复锚点。
        let initial_reading_anchor = view.view_state.reading_anchor.clone();
        view.seed_initial_reading_anchor(initial_reading_anchor, cx);
        view.start_shared_sync_poller(cx);
        view
    }

    /// 基于既有 `Entity<MarkdownView>` 拆分同文档独立视图，保持各自 `ViewMode`、选区与滚动互不干扰。
    pub fn fork_from_existing(
        source: &Entity<Self>,
        config: MarkdownViewConfig,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        let (
            forked_doc,
            probe,
            file_path,
            encoding_locked,
            has_conflict,
            conflict_reason,
            view_state,
        ) = {
            let existing = source.read(cx);
            (
                existing.document.fork_view_instance()?,
                existing.probe.clone(),
                existing.file_path.clone(),
                existing.encoding_read_only_locked,
                existing.has_external_conflict,
                existing.external_conflict_reason,
                existing.view_state.clone(),
            )
        };
        let forked = cx.new(|cx| {
            let mut view = Self::new_from_shared(forked_doc, probe, file_path, config, cx);
            view.encoding_read_only_locked = encoding_locked;
            view.has_external_conflict = has_conflict;
            view.external_conflict_reason = conflict_reason;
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

    /// 同步共享文档最新修订到当前视图：小改动同步增量安装，大改动/预算回退后台执行。
    pub fn sync_from_shared_document(&mut self, cx: &mut Context<Self>) -> bool {
        if self.pending_live_recovery.is_some() {
            return false;
        }
        let current_rev = self.document.revision();
        if current_rev == self.last_observed_revision {
            if self.projection_runtime.pending_install.is_some() {
                let completed = self.poll_staged_projection_install(cx);
                if completed && self.prepared_projection_revision() == Some(current_rev) {
                    self.finish_projection_sync_ui(cx);
                    return true;
                }
                return false;
            }
            let before = self.prepared_projection_revision();
            self.poll_shared_projection_result(cx);
            if self.prepared_projection_revision() != before {
                if self.prepared_projection_revision() == Some(current_rev)
                    && self.projection_runtime.pending_install.is_none()
                {
                    self.finish_projection_sync_ui(cx);
                }
                return true;
            }
            return false;
        }
        self.encoding_read_only_locked =
            EncodingConversionGate::requires_confirmation(&self.document.encoding());
        let accepted = self.refresh_projection_from_shared(false, cx);
        if !accepted {
            return false;
        }
        self.last_observed_revision = current_rev;
        if self.prepared_projection_revision() == Some(current_rev) {
            self.finish_projection_sync_ui(cx);
        } else {
            // 投影仍需后台/分帧安装时，先恢复共享恢复日志的防抖调度，
            // 避免大文档外部修改在安装完成前没有恢复快照。
            self.schedule_recovery_persist(cx);
            cx.notify();
        }
        true
    }

    /// 主线程局部投影同步软预算（毫秒），供回归与外围诊断共享真值。
    pub const PROJECTION_SYNC_BUDGET_MS: u64 = projection_runtime::PROJECTION_SYNC_BUDGET_MS;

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
                this.refresh_find_matches_async(cx);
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
                let events = match subscription.poll() {
                    Ok(events) => events,
                    Err(gmark_document_runtime::ControllerError::SubscriptionLagged { .. }) => {
                        let Ok(snapshot) = subscription.resubscribe() else {
                            break;
                        };
                        if snapshot.document_id != document_id {
                            break;
                        }
                        let alive = weak
                            .update(cx, |this, cx| {
                                this.resync_after_subscription_lag(snapshot.revision.0, cx);
                            })
                            .is_ok();
                        if !alive {
                            break;
                        }
                        continue;
                    }
                    Err(_) => break,
                };
                if events.is_empty() {
                    let alive = weak
                        .update(cx, |this, cx| {
                            this.poll_live_mutation_resync(cx);
                            let before = this.prepared_projection_revision();
                            let staged_completed = this.poll_staged_projection_install(cx);
                            this.poll_shared_projection_result(cx);
                            let installed = staged_completed
                                || (this.projection_runtime.pending_install.is_none()
                                    && this.prepared_projection_revision() != before);
                            if installed
                                && this.prepared_projection_revision()
                                    == Some(this.document.revision())
                            {
                                this.finish_projection_sync_ui(cx);
                            }
                        })
                        .is_ok();
                    if !alive {
                        break;
                    }
                    continue;
                }
                let changed = events_include_body_change(&events, document_id);
                let saved = events_saved_identity(&events, document_id);
                let conflict_sequence =
                    events_latest_external_conflict_sequence(&events, document_id);
                let sync_conflict = events_latest_external_sync_conflict(&events, document_id);
                let sync_resolved = events_latest_external_sync_resolution(&events, document_id);
                let saved_sequence = saved.as_ref().map(|(sequence, _, _)| *sequence);
                let external_sequence = conflict_sequence
                    .into_iter()
                    .chain(sync_conflict.as_ref().map(|(sequence, _)| *sequence))
                    .chain(sync_resolved.as_ref().map(|(sequence, _, _, _)| *sequence))
                    .max();
                let external_active = external_sequence
                    .is_some_and(|sequence| saved_sequence.is_none_or(|saved| sequence > saved));
                let saved_completion = saved.map(|(_, revision, identity)| (revision, identity));
                let alive = weak
                    .update(cx, |this, cx| {
                        this.invalidate_layout_cache_for_shared_events(&events, document_id, cx);
                        this.poll_live_mutation_resync(cx);
                        if changed {
                            let synced = this.sync_from_shared_document(cx);
                            if !synced
                                && this.prepared_projection_revision()
                                    == Some(this.document.revision())
                            {
                                this.sync_derived_state(cx);
                                // 直接命令改写或自身事件已更新 last_observed_revision 时，
                                // 仍需为滞后查找结果补做快照刷新；复杂正则已有在途任务时
                                // 由 refresh 内部按修订/代次校验等待或替换。
                                if this.find_state.visible
                                    && this.find_matches_revision != this.document.revision()
                                {
                                    this.refresh_find_after_document_change(cx);
                                }
                            }
                        } else {
                            let before = this.prepared_projection_revision();
                            let staged_completed = this.poll_staged_projection_install(cx);
                            this.poll_shared_projection_result(cx);
                            let installed = staged_completed
                                || (this.projection_runtime.pending_install.is_none()
                                    && this.prepared_projection_revision() != before);
                            if installed
                                && this.prepared_projection_revision()
                                    == Some(this.document.revision())
                            {
                                this.finish_projection_sync_ui(cx);
                            } else if !external_active && saved_completion.is_none() {
                                cx.notify();
                            }
                        }
                        if let Some((revision, identity)) = saved_completion {
                            let target_path = if identity.canonical_path.as_os_str().is_empty() {
                                this.file_path.clone()
                            } else {
                                Some(identity.canonical_path)
                            };
                            if let Some(target_path) = target_path
                                && !target_path.as_os_str().is_empty()
                            {
                                this.apply_save_completion(&target_path, revision, cx);
                            }
                        }
                        if external_active {
                            let sequence = external_sequence.unwrap_or(0);
                            if conflict_sequence == Some(sequence) {
                                this.notify_external_conflict(cx);
                            } else if let Some((conflict_seq, reason)) = sync_conflict
                                && conflict_seq == sequence
                            {
                                this.apply_external_sync_conflict(reason, cx);
                            } else if let Some((resolved_seq, revision, dirty, resolution)) =
                                sync_resolved
                                && resolved_seq == sequence
                            {
                                this.apply_external_sync_resolution(
                                    revision, dirty, resolution, cx,
                                );
                            }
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
        self.external_conflict_reason = Some(ExternalConflictReason::DiskChanged);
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
    /// 最后一个持有者关闭时只异步提交只读快照与 Flush/Checkpoint 屏障，
    /// 不在 Drop 中等待磁盘 ACK 或 join worker，避免退出/关标签阻塞 UI。
    fn drop(&mut self) {
        // 资源任务与解码缓存属于视图生命周期；先按文档作用域释放，避免反复开关累积。
        let scope_id = self.item_id.as_uuid().as_u128() as u64;
        self.asset_sync_state
            .shutdown(&self.render_assets, scope_id);
        self.find_state.cancel_background_search();
        self.cancel_projection_tasks();
        if self.document.lease_count() <= 1 {
            self.document.projection_coordinator.clear_all();
        }
        let had_pending = self.pending_live_recovery.is_some();
        self.clear_pending_live_recovery_after_abandon();
        self.recovery_debounce_task = None;
        if had_pending
            || self.document.recovery_state().is_discarded()
            || self.document.lease_count() > 1
        {
            return;
        }
        let snapshot = match self.document.handle().lock() {
            Ok(controller) => controller.save_snapshot(),
            Err(error) => {
                eprintln!("markdown view drop could not capture recovery snapshot: {error}");
                return;
            }
        };
        let dirty = self.document.is_dirty();
        let selection = Some(self.document.selection());
        let view_mode = self.view_mode.as_session_str();
        self.document.recovery_state().enqueue_close_barrier(
            snapshot,
            dirty,
            selection,
            Some(view_mode),
        );
    }
}
