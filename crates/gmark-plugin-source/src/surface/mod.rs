// @author kongweiguang

//! Reusable `SourceSurfaceView` shared by `gmark-plugin-source` and structured Split views.
//!
//! Built directly on `gmark_ui::text::{SourceLine, TextInput}` and `gmark_document_runtime`
//! without any Markdown `Block` or root `gmark` dependency.

mod actions;
mod commands;
mod config;
mod context_menu;
mod editing;
mod highlighting;
mod io;
mod jumps;
mod language;
mod lifecycle;
mod navigation;
mod panels;
mod pointer_drag;
mod reading_aids;
mod recovery_ops;
mod render;
mod render_rows;
mod row_cache;
mod scroll_metrics;
mod scrollbars;
mod search;
mod selection;
mod selection_actions;
mod session;
mod settings;
mod soft_wrap;
mod state;
mod state_hover;
mod status;
mod sticky;
mod sticky_render;
pub(crate) mod symbols;
mod tools;
mod typing_and_vertical;

pub(super) use config::first_line_snapshot;
pub use config::{
    SourceContextMenuProvider, SourceCtrlClickHandler, SourceSurfaceConfig, SourceSurfaceEvent,
};
pub use context_menu::{
    SOURCE_COPY_COMMAND, SOURCE_CUT_COMMAND, SOURCE_PASTE_COMMAND, SOURCE_SELECT_ALL_COMMAND,
};
pub use pointer_drag::PointerDragSession;
pub use reading_aids::project_reading_ranges;
pub use render_rows::source_gutter_extra_gap;
pub use selection::{
    SourceTextPoint, SourceTextRange, compute_cross_line_drag_range, compute_edge_autoscroll_delta,
    extract_cross_line_edit_replacement,
};
pub use settings::SourceEditorSettings;
pub use sticky::{
    PlacedStickyRow, StickyScope, compute_sticky_scopes, place_sticky_rows,
    scope_has_closing_delimiter, shift_scope_headers_for_edit,
};

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::Result;
use gmark_application::workflows::EncodingConversionGate;
use gmark_application::{DocumentService, EditorSettingsState};
use gmark_document_core::{DocumentBackendKind, FormatId, LoadingPolicy, TypingGroupId};
use gmark_document_runtime::{DocumentEventSubscription, ExternalConflictReason};
use gmark_paged_document::{OpenProbe, SearchCancellation, SearchMatch, SearchOptions};
use gmark_plugin_sdk::{PaneItemEvent, PaneItemEventSink, PaneItemId};
use gmark_source_tools::{IncrementalFoldParser, ScopeHeader, SourceLanguage, SourceSymbol};
use gmark_ui::i18n::I18nManager;
use gmark_ui::text::{SourceLine, TextInput, TextInputEvent, TextInputOptions};
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, FocusHandle, ListAlignment, ListState, Pixels,
    Point, SharedString, Subscription, Task, UniformListScrollHandle, px,
};

use crate::folding::FoldProjectionIndex;
use crate::highlight::{SourceHighlightState, resolve_source_language_with_content};
use crate::i18n;
use crate::shared_doc::SharedSourceDocument;
use crate::window::FALLBACK_SOURCE_ROW_HEIGHT;

/// Reusable GPUI plain-text / paged-source editor surface.
pub struct SourceSurfaceView {
    pub(crate) item_id: PaneItemId,
    pub(crate) format_id: FormatId,
    pub(crate) document: SharedSourceDocument,
    pub(crate) probe: OpenProbe,
    pub(crate) file_path: Option<PathBuf>,
    pub(super) source_language: SourceLanguage,
    pub(super) focus_handle: FocusHandle,
    pub(super) scroll_handle: UniformListScrollHandle,
    wrapped_list_state: ListState,
    wrapped_layout_key: Option<render::WrappedLayoutKey>,
    wrapped_list_revision: u64,
    wrapped_list_len: usize,
    pending_soft_wrap_anchor: Option<usize>,
    pub(super) source_list_origin: usize,
    pub(super) source_window_start: u64,
    pub(super) horizontal_scroll_px: f32,
    pub(super) max_content_width_px: f32,
    h_width_cache_key: Option<scroll_metrics::HorizontalWidthCacheKey>,
    pub(super) h_width_recompute_count: u64,
    scrollbars: scroll_metrics::ScrollbarState,
    pub(super) source_row_height: f32,
    pub(super) document_epoch: u64,
    pub(super) last_observed_revision: u64,
    /// The `(revision, target_path)` has recently completed the post-processing cleanup; when polling for `Saved`, it will be idempotently skipped accordingly.
    pub(super) last_completed_save: Option<(u64, PathBuf)>,
    pub(super) row_cache: row_cache::RowWindowCache,
    pub(super) row_lines: BTreeMap<usize, Entity<SourceLine>>,
    pub(super) row_subscriptions: BTreeMap<usize, Subscription>,
    pub(super) active_line: usize,
    pub(super) preferred_visual_x: Option<Pixels>,
    pub(super) typing_group: Option<(TypingGroupId, Instant, u64)>,
    pub(super) selection_anchor_line: Option<usize>,
    pub(super) selected_lines: Option<Range<usize>>,
    pub(super) cross_line_selection: Option<SourceTextRange>,
    pub(super) pointer_drag: Option<PointerDragSession>,
    symbol_hover: Option<state::ActiveSymbolHover>,
    pub(super) last_pointer_position: Option<Point<Pixels>>,
    pub(super) last_pointer_pressed: bool,
    pub(super) link_modifier_active: bool,
    pub(super) symbol_hover_subscriptions: Vec<Subscription>,
    pub(super) symbol_hover_window_subscription: Option<Subscription>,
    pub(super) symbol_hover_event_subscription: Option<Subscription>,
    pub(super) jump_flash_line: Option<usize>,
    pub(super) jump_flash_generation: u64,
    pub(super) jump_flash_task: Option<Task<()>>,
    pub(super) pending_shift_anchor: Option<SourceTextPoint>,
    pub(super) drag_autoscroll_active: bool,
    pub(super) drag_autoscroll_generation: u64,
    pub(super) drag_autoscroll_task: Task<()>,
    pub(super) explicit_read_only: bool,
    pub(super) show_line_numbers: bool,
    pub(super) show_line_endings: bool,
    pub(super) soft_wrap: bool,
    pub(super) soft_wrap_manual: bool,
    pub(super) embedded_in_split: bool,
    pub(super) on_ctrl_click: Option<SourceCtrlClickHandler>,
    pub(super) extra_context_menu_entries: Option<SourceContextMenuProvider>,
    pub(super) source_language_manual: bool,
    pub(super) highlight: SourceHighlightState,
    pub(super) symbols: Vec<SourceSymbol>,
    pub(super) symbols_revision: Option<u64>,
    pub(super) symbols_language: Option<SourceLanguage>,
    pub(super) symbols_generation: u64,
    pub(super) symbols_cancellation: Option<SearchCancellation>,
    pub(super) symbols_cancel_flag: Option<Arc<AtomicUsize>>,
    pub(super) symbols_task: Task<()>,
    pub(super) scope_headers: Vec<ScopeHeader>,
    pub(super) sticky_overlay_height_px: f32,
    sticky_highlights: sticky::StickyHighlightCache,
    reading_aids_key: Option<reading_aids::ReadingAidsKey>,
    pub(super) fold_projection: FoldProjectionIndex,
    pub(super) fold_parser: Arc<Mutex<IncrementalFoldParser>>,
    pub(super) editor_settings: EditorSettingsState,
    pub(super) allow_folding: bool,
    pub(super) folding_enabled: bool,
    pub(super) fold_snapshot_revision: Option<u64>,
    pub(super) fold_window: Option<Range<usize>>,
    pub(super) fold_generation: u64,
    pub(super) fold_cancellation: Option<SearchCancellation>,
    pub(super) fold_task: Task<()>,
    pub(super) pending_collapsed_folds: BTreeSet<u64>,
    pub(super) format_running: bool,
    pub(super) format_generation: u64,
    pub(super) format_cancellation: Option<SearchCancellation>,
    pub(super) format_task: Task<()>,
    pub(super) search_visible: bool,
    pub(super) replace_visible: bool,
    pub(super) search_input: Entity<TextInput>,
    pub(super) replace_input: Entity<TextInput>,
    pub(super) search_options: SearchOptions,
    pub(super) search_results: Vec<SearchMatch>,
    pub(super) search_selected: usize,
    pub(super) search_running: bool,
    pub(super) search_error: Option<SharedString>,
    pub(super) search_generation: u64,
    pub(super) search_cancellation: Option<SearchCancellation>,
    pub(super) search_task: Task<()>,
    pub(super) go_to_visible: bool,
    pub(super) go_to_is_byte: bool,
    pub(super) go_to_input: Entity<TextInput>,
    pub(super) go_to_error: Option<SharedString>,
    pub(super) _input_subscriptions: Vec<Subscription>,
    pub(crate) encoding_read_only_locked: bool,
    pub(super) saving: bool,
    /// Overwrite the generation serial number asynchronously to prevent concurrent operations or expiration callbacks from overwriting the most recent save state.
    pub(super) save_generation: u64,
    pub(super) reloading: bool,
    pub(crate) has_external_conflict: bool,
    pub(crate) external_conflict_reason: Option<ExternalConflictReason>,
    pub(super) status_message: Option<SharedString>,
    pub(super) error: Option<SharedString>,
    pub(super) recovery_dir: Option<PathBuf>,
    /// Automatically merges the locally stored version copies into the recovery replicas. These replicas are cleared after saving, discarding, or reloading the data.
    pub(super) merge_backup_journal: Option<PathBuf>,
    /// Merge backup data with async writing of generation numbers; clean up or new writes will increment the number, ensuring that late tasks can delete orphan files on their own.
    pub(super) merge_backup_generation: u64,
    pub(super) controller_events: Option<DocumentEventSubscription>,
    pub(super) controller_event_task: Task<()>,
    pub(super) event_sink: Option<PaneItemEventSink>,
    pub(super) pending_pane_events: Vec<PaneItemEvent>,
    pub(super) last_visible_lines: Range<usize>,
    pub(super) suppress_line_edit_sync: bool,
    /// Wait for the paste request to reach the final state before submitting it, to avoid directly modifying the shared text during the combination process.
    pub(super) pending_paste_after_ime: bool,
    /// Last viewport signature for which `ViewportInvalidated` was queued.
    /// `(visible_top_line, horizontal_scroll_bits, document_revision)`; used to
    /// suppress duplicate events on identical no-op frames.
    pub(super) last_viewport_signature: Option<(usize, u32, u64)>,
}

impl EventEmitter<SourceSurfaceEvent> for SourceSurfaceView {}

impl SourceSurfaceView {
    /// Constructs a [`SourceSurfaceView`] from an already-opened [`SharedSourceDocument`].
    ///
    /// Shared by `SourcePluginFactory`, `fork_view`, and downstream `gmark-plugin-structured`
    /// Split mode so both panes stay synchronized over the same `DocumentController`.
    pub fn new_from_shared(
        document: SharedSourceDocument,
        probe: OpenProbe,
        format_id: FormatId,
        file_path: Option<PathBuf>,
        config: SourceSurfaceConfig,
        cx: &mut Context<Self>,
    ) -> Self {
        let encoding_locked = EncodingConversionGate::requires_confirmation(&document.encoding());
        let first_line = first_line_snapshot(&document);
        let source_language = resolve_source_language_with_content(
            file_path.as_deref(),
            format_id.as_str(),
            first_line.as_deref(),
        );
        let editor_settings = settings::resolve_initial_editor_settings(
            config.editor_settings,
            config.folding_enabled,
            cx,
        );
        let effective_folding = editor_settings.code_folding;
        let soft_wrap_manual = config.soft_wrap.is_some();
        let initial_soft_wrap = config.soft_wrap.unwrap_or(editor_settings.soft_wrap);
        let soft_wrap = initial_soft_wrap && document.backend_kind() != DocumentBackendKind::Paged;
        let find_placeholder = i18n::find_placeholder(cx);
        let replace_placeholder = i18n::replace_placeholder(cx);
        let go_to_placeholder = i18n::go_to_placeholder(cx);
        let search_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: find_placeholder,
                    monospace: true,
                    select_all_on_focus: true,
                    ..TextInputOptions::default()
                },
            )
        });
        let replace_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: replace_placeholder,
                    monospace: true,
                    ..TextInputOptions::default()
                },
            )
        });
        let go_to_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: go_to_placeholder,
                    monospace: true,
                    select_all_on_focus: true,
                    ..TextInputOptions::default()
                },
            )
        });

        let sub_search =
            cx.subscribe(
                &search_input,
                |this, _, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Changed(query) => {
                        this.run_search_for_query(query.to_string(), cx);
                    }
                    TextInputEvent::Submitted(_) => {
                        this.find_next(cx);
                    }
                    TextInputEvent::Cancelled => {
                        this.search_visible = false;
                        this.replace_visible = false;
                        this.clear_search_highlights(cx);
                        cx.notify();
                    }
                    _ => {}
                },
            );
        let sub_replace =
            cx.subscribe(
                &replace_input,
                |this, _, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Submitted(_) => {
                        let _ = this.replace_current(cx);
                    }
                    TextInputEvent::Cancelled => {
                        this.search_visible = false;
                        this.replace_visible = false;
                        this.clear_search_highlights(cx);
                        cx.notify();
                    }
                    _ => {}
                },
            );
        let sub_goto = cx.subscribe(
            &go_to_input,
            |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Submitted(text) => {
                    let _ = this.apply_go_to_input(text.as_ref(), cx);
                }
                TextInputEvent::Cancelled => {
                    this.go_to_visible = false;
                    this.go_to_error = None;
                    cx.notify();
                }
                _ => {}
            },
        );

        let sub_i18n = cx.observe_global::<I18nManager>(|this, cx| {
            this.sync_localized_placeholders(cx);
            cx.notify();
        });
        let sub_settings = cx.observe_global::<SourceEditorSettings>(|this, cx| {
            if let Some(settings) = cx.try_global::<SourceEditorSettings>().map(|g| g.0.clone()) {
                this.set_editor_settings(settings, cx);
            }
        });

        let line_count = document.line_count().min(usize::MAX as u64) as usize;
        let mut fold_projection = FoldProjectionIndex::default();
        fold_projection.set_real_line_count(line_count);
        let initial_wrapped_len = if soft_wrap {
            fold_projection.visible_line_count().max(1)
        } else {
            0
        };
        let initial_revision = document.revision();

        let mut view = Self {
            item_id: config.item_id,
            format_id,
            document,
            probe,
            file_path,
            source_language,
            focus_handle: cx.focus_handle(),
            scroll_handle: UniformListScrollHandle::new(),
            wrapped_list_state: ListState::new(initial_wrapped_len, ListAlignment::Top, px(256.0))
                .with_uniform_item_height(px(FALLBACK_SOURCE_ROW_HEIGHT)),
            wrapped_layout_key: None,
            wrapped_list_revision: if soft_wrap { initial_revision } else { 0 },
            wrapped_list_len: initial_wrapped_len,
            pending_soft_wrap_anchor: None,
            source_list_origin: 0,
            source_window_start: 0,
            horizontal_scroll_px: 0.0,
            max_content_width_px: 0.0,
            h_width_cache_key: None,
            h_width_recompute_count: 0,
            scrollbars: scroll_metrics::ScrollbarState::default(),
            source_row_height: FALLBACK_SOURCE_ROW_HEIGHT,
            document_epoch: 1,
            last_observed_revision: initial_revision,
            last_completed_save: None,
            row_cache: row_cache::new_row_window_cache(),
            row_lines: BTreeMap::new(),
            row_subscriptions: BTreeMap::new(),
            active_line: 0,
            preferred_visual_x: None,
            typing_group: None,
            selection_anchor_line: Some(0),
            selected_lines: Some(0..1),
            cross_line_selection: None,
            pointer_drag: None,
            symbol_hover: None,
            last_pointer_position: None,
            last_pointer_pressed: false,
            link_modifier_active: false,
            symbol_hover_subscriptions: Vec::new(),
            symbol_hover_window_subscription: None,
            symbol_hover_event_subscription: None,
            jump_flash_line: None,
            jump_flash_generation: 0,
            jump_flash_task: None,
            pending_shift_anchor: None,
            drag_autoscroll_active: false,
            drag_autoscroll_generation: 0,
            drag_autoscroll_task: Task::ready(()),
            explicit_read_only: false,
            show_line_numbers: config.show_line_numbers,
            show_line_endings: config.show_line_endings,
            soft_wrap,
            soft_wrap_manual,
            embedded_in_split: config.embedded_in_split,
            on_ctrl_click: config.on_ctrl_click,
            extra_context_menu_entries: config.extra_context_menu_entries,
            source_language_manual: false,
            highlight: SourceHighlightState::new(),
            symbols: Vec::new(),
            symbols_revision: None,
            symbols_language: None,
            symbols_generation: 0,
            symbols_cancellation: None,
            symbols_cancel_flag: None,
            symbols_task: Task::ready(()),
            scope_headers: Vec::new(),
            sticky_overlay_height_px: 0.0,
            sticky_highlights: sticky::StickyHighlightCache::default(),
            reading_aids_key: None,
            fold_projection,
            fold_parser: Arc::new(Mutex::new(IncrementalFoldParser::default())),
            editor_settings,
            allow_folding: config.folding_enabled,
            folding_enabled: effective_folding,
            fold_snapshot_revision: None,
            fold_window: None,
            fold_generation: 0,
            fold_cancellation: None,
            fold_task: Task::ready(()),
            pending_collapsed_folds: BTreeSet::new(),
            format_running: false,
            format_generation: 0,
            format_cancellation: None,
            format_task: Task::ready(()),
            search_visible: false,
            replace_visible: false,
            search_input,
            replace_input,
            search_options: SearchOptions::default(),
            search_results: Vec::new(),
            search_selected: 0,
            search_running: false,
            search_error: None,
            search_generation: 0,
            search_cancellation: None,
            search_task: Task::ready(()),
            go_to_visible: false,
            go_to_is_byte: false,
            go_to_input,
            go_to_error: None,
            _input_subscriptions: vec![sub_search, sub_replace, sub_goto, sub_i18n, sub_settings],
            encoding_read_only_locked: encoding_locked,
            saving: false,
            save_generation: 0,
            reloading: false,
            has_external_conflict: false,
            external_conflict_reason: None,
            status_message: None,
            error: None,
            recovery_dir: config.recovery_dir,
            merge_backup_journal: None,
            merge_backup_generation: 0,
            controller_events: None,
            controller_event_task: Task::ready(()),
            event_sink: config.event_sink,
            pending_pane_events: Vec::new(),
            last_visible_lines: 0..1,
            suppress_line_edit_sync: false,
            pending_paste_after_ime: false,
            last_viewport_signature: None,
        };
        if !view.is_paged() {
            view.ensure_recovery_started();
        }
        view.start_controller_event_subscription(cx);
        let _ = view.ensure_row_line(0, cx);
        view.maybe_schedule_symbol_refresh(cx);
        view
    }

    /// Opens a file on disk into a new [`SourceSurfaceView`] (Resident or Paged automatically).
    pub fn open_file(
        path: PathBuf,
        format_id: FormatId,
        policy: LoadingPolicy,
        service: Option<&DocumentService>,
        config: SourceSurfaceConfig,
        cx: &mut Context<Self>,
    ) -> Result<Self> {
        let (doc, probe) =
            SharedSourceDocument::open_path(&path, format_id.clone(), policy, service)?;
        Ok(Self::new_from_shared(
            doc,
            probe,
            format_id,
            Some(path),
            config,
            cx,
        ))
    }

    /// Creates an untitled in-memory [`SourceSurfaceView`] initialized with `initial_text`.
    pub fn new_untitled(
        format_id: FormatId,
        initial_text: &str,
        config: SourceSurfaceConfig,
        cx: &mut Context<Self>,
    ) -> Result<Self> {
        let (doc, probe) = SharedSourceDocument::new_untitled(format_id.clone(), initial_text)?;
        Ok(Self::new_from_shared(
            doc, probe, format_id, None, config, cx,
        ))
    }

    /// Forks a sibling [`SourceSurfaceView`] sharing the same `DocumentController` with a fresh lease.
    pub fn fork_surface(
        &self,
        mut config: SourceSurfaceConfig,
        cx: &mut Context<Self>,
    ) -> Result<Self> {
        let forked_doc = self.document.fork_view_instance()?;
        if config.soft_wrap.is_none() && self.soft_wrap_manual {
            config.soft_wrap = Some(self.soft_wrap);
        }
        if config.on_ctrl_click.is_none() {
            config.on_ctrl_click = self.on_ctrl_click.clone();
        }
        if config.extra_context_menu_entries.is_none() {
            config.extra_context_menu_entries = self.extra_context_menu_entries.clone();
        }
        let mut forked = Self::new_from_shared(
            forked_doc,
            self.probe.clone(),
            self.format_id.clone(),
            self.file_path.clone(),
            config,
            cx,
        );
        forked.encoding_read_only_locked = self.encoding_read_only_locked;
        forked.explicit_read_only = self.explicit_read_only;
        forked.has_external_conflict = self.has_external_conflict;
        forked.external_conflict_reason = self.external_conflict_reason;
        Ok(forked)
    }

    /// Installs or clears a host callback that intercepts `Ctrl/Cmd+Click` before code Go-to-Definition.
    ///
    /// When set, modifier-hover symbol underlining is suppressed so host prose (such as Typst)
    /// is not visually presented as code identifiers; any active hover is cleared on reconcile.
    pub fn set_on_ctrl_click(&mut self, handler: Option<SourceCtrlClickHandler>) {
        self.on_ctrl_click = handler;
    }

    /// Installs or clears a host callback whose menu entries are prepended to the context menu.
    pub fn set_extra_context_menu_entries(&mut self, provider: Option<SourceContextMenuProvider>) {
        self.extra_context_menu_entries = provider;
    }
}
