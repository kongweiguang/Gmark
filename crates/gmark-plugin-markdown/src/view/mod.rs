// @author kongweiguang

//! Pure `MarkdownView` document view (with `pane_canvas`, `pane_canvas_focus_enabled`, and all window shell fields completely removed).
//!
//! Key architectural invariants:
//! - Each `MarkdownView` instance independently holds its own [`MarkdownViewMode`], `split_ratio`, selection, scroll, folding, and find state;
//! - [`SharedMarkdownDocument`] from `gmark-document-runtime` supports real-time synchronized editing of multiple panes on the same document and `fork_view`;
//! - All modal dialogs and transient overlays are carried by the single `Workbench` `OverlayStack` via `PaneItemEvent::RequestOverlay` (root fix for BUG-08).

mod asset_sync;
mod block_actions;
mod block_commands;
// Reason: keep the block-level editing contract shared by different views and tests; remove once all entries are wired.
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
mod fold_visibility;
mod footnote_sync;
#[cfg(test)]
#[path = "../../tests/unit/view/internal_performance_probe_tests.rs"]
mod internal_performance_probe_tests;
mod io;
mod layout_cache_wiring;
mod link_ops;
mod live_transaction;
#[cfg(test)]
#[path = "../../tests/unit/view/live_transaction_tests.rs"]
mod live_transaction_tests;
mod menu;
mod mode;
mod overlays;
mod projection_coordinator;
mod projection_runtime;
#[cfg(test)]
#[path = "../../tests/unit/view/projection_runtime_tests.rs"]
mod projection_runtime_tests;
mod projection_sync;
mod reading_anchor;
mod reading_anchor_host;
mod render;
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
mod sticky_table_header;
mod table_ops;
mod table_runtime;
mod virtual_list;
mod virtual_rows;

// Reason: keep view exports used by build configurations; remove once call entries are unified.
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
use crate::blocks::{Block, BlockImeInteraction, BlockKind};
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

const SHARED_SYNC_ACTIVE_POLL_MS: u64 = 16;
const SHARED_SYNC_IDLE_BACKOFF_STEPS_MS: &[u64] = &[64, 128, 250, 500, 1000];

/// Viewport reveal request for a target table cell; registered only by keyboard cross-cell/structural append or explicit focus,
/// performing minimal scrolling once target slice and real cell geometry are ready, avoiding forced per-frame pullback of user-initiated scrolling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PendingTableCellReveal {
    pub(super) cell_id: EntityId,
    pub(super) table_id: EntityId,
    pub(super) position: TableCellPosition,
    /// Number of frames waited for geometry/slice mounting; bounded retries prevent per-frame idle spinning when the target is deleted or never materialized.
    pub(super) attempts: u8,
}

/// Pending jump state after clicking a sticky header cell.
/// Independent of normal `PendingTableCellReveal`, ensuring header row alignment and horizontal scroll position `preserved_x` are restored
/// only after async mounting/measurement completes, avoiding override by normal horizontal reveal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PendingStickyHeaderJump {
    pub(super) table_entity_id: EntityId,
    pub(super) col: usize,
    pub(super) preserved_x: f32,
    pub(super) focus_for_edit: bool,
    pub(super) start_hscroll_seq: u64,
    pub(super) attempts: u8,
}

/// Bounded occlusion validation state after a cold jump or cross-slice navigation to a table body row;
/// ends only after the target row is truly measured and confirmed below the actual sticky header, replacing bare frame-count suppression.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PendingTableNavigationVerify {
    pub(super) table_entity_id: EntityId,
    pub(super) visual_row: usize,
    pub(super) cell_id: Option<EntityId>,
    pub(super) attempts_remaining: u8,
}

/// Cross-block selection range (start and end expressed in visible block order).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrossBlockSelection {
    pub anchor_block: EntityId,
    pub anchor_offset: usize,
    pub head_block: EntityId,
    pub head_offset: usize,
}

/// Cross-block selection mirror stable across virtual eviction: endpoints anchored by stable block UUID and optional document byte range,
/// allowing exact restoration even after transient `EntityId`s are reclaimed by viewport scrolling and later re-materialized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StableCrossBlockSelection {
    pub(super) anchor_record_id: uuid::Uuid,
    pub(super) anchor_offset: usize,
    pub(super) head_record_id: uuid::Uuid,
    pub(super) head_offset: usize,
    pub(super) doc_byte_range: Option<std::ops::Range<usize>>,
}

/// Live editing focus intent to restore after reload: records the document identity and original valid focus handle at reload time,
/// restoring only once entity installation completes and window focus still belongs to this view old block/root node, avoiding stale or post-switch focus stealing.
#[derive(Clone)]
pub(super) struct PendingReloadFocusRestore {
    pub(super) document_id: Option<DocumentId>,
    pub(super) previous_focus: Option<FocusHandle>,
}

/// Pure Markdown document view entity, mounted directly in the `Workbench` pane body container.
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
    /// Paste target captured when this right-click menu opened; cleared once consumed by a menu command, rejected rather than falling back when stale.
    pub(super) pending_context_paste_target: Option<context_menu::ContextPasteTarget>,
    pub(super) pending_notices: Vec<(NoticeLevel, SharedString)>,
    pub(super) pending_focus_block: Option<EntityId>,
    /// Pending focus and selection restoration intent during async projection scheduling for large-document Undo/Redo,
    /// applied only after projection installation for the target revision completes, avoiding mismatched positioning on the old `DocumentTree`.
    pub(super) pending_history_restore: Option<(u64, gmark_document_core::SourceSelection)>,
    /// Editing focus intent to validate and restore after new entities install when reload is triggered by modal close.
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
    /// Minimal reveal target after arrow-key/Enter block creation, distinct from explicit jump targets that snap to the top.
    pub(super) pending_rendered_reveal_target: Option<EntityId>,
    /// Exact source line corresponding to `pending_rendered_scroll_target`; used to locate target slices of giant tables/code.
    pub(super) pending_rendered_scroll_source_line: Option<usize>,
    /// Remaining waiting frames for correcting in-viewport position by real row geometry after selecting a slice row.
    pub(super) pending_rendered_scroll_line_settle: Option<(EntityId, usize, u8)>,
    /// Target cell reveal request after table Tab/arrow/append-row and explicit focus; does not overwrite reading-position restoration.
    pub(super) pending_table_cell_reveal: Option<PendingTableCellReveal>,
    /// Sticky header click jump waits for real table geometry before completing alignment.
    pub(super) pending_sticky_header_jump: Option<PendingStickyHeaderJump>,
    /// Table body row navigation awaits real sticky occlusion geometry re-verification.
    pub(super) pending_table_navigation_verify: Option<PendingTableNavigationVerify>,
    /// Active sticky header state of the current frame, updated by post-`List` `canvas` for navigation/caret reveal consumption.
    pub(super) active_sticky_table:
        std::rc::Rc<std::cell::Cell<sticky_table_header::ActiveStickyTableState>>,
    /// Viewport container width before the current frame `List`, letting table parsing during `List` prepaint use the true width budget.
    pub(super) rendered_pane_width: std::rc::Rc<std::cell::Cell<Option<f32>>>,
    /// Table geometry and re-measurement requests for this pane in this frame, isolating sibling panes with concurrent rendering.
    pub(super) table_frame_state: crate::blocks::render::SharedTableFrameState,
    pub(super) focus_handle: FocusHandle,
    pub(super) rendered_scroll_handle: ScrollHandle,
    /// 2.5 reading-anchor host state; shares stable block row mapping and real scroll viewport with the virtual list.
    pub(super) reading: reading_anchor_host::ReadingState,
    /// 2.2 virtual list: exclusively holds real scrolling, row plan, and viewport keep-alive; `rendered_scroll_handle` is only a compatibility mirror.
    pub(super) rendered_virtual: virtual_list::RenderedVirtualState,
    /// Set when tree, folding, mode, or grouped slice rules change; ordinary caret moves and text input only re-measure the affected row.
    pub(super) rendered_plan_dirty: bool,
    /// Folded visible block/entity index cache and corresponding tree structure generation; rebuilt only when dirty or generation changes.
    pub(super) visible_render_cache: Option<(u64, std::rc::Rc<virtual_list::VisibleRenderCache>)>,
    /// Fold/visible membership dirty flag; plain body input or slice-plan changes do not rebuild the entire tree cache.
    pub(super) visible_render_cache_dirty: bool,
    /// Actual rebuild count of fold/entity caches; used in regression checks that normal frames do not rebuild full indexes.
    pub(super) visible_render_cache_rebuilds: u64,
    /// Mapping from virtual-mode logical block record_id to top-level root ordinal, for locating roots to materialize from the row plan.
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
    pub(super) stable_cross_block_selection: Option<StableCrossBlockSelection>,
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
    /// Most recent `(revision, target_path)` with completed post-cleanup; used to skip idempotently when polling `Saved`.
    pub(super) last_completed_save: Option<(u64, PathBuf)>,
    pub(super) accessibility_revision: u64,
    pub(super) status_message: Option<SharedString>,
    pub(super) error: Option<SharedString>,
    pub(super) recovery_dir: Option<PathBuf>,
    /// Independent recovery copy of the pre-auto-merge local version; cleaned up after save/discard/reload.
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
    pub(super) _subscriptions: Vec<Subscription>,
    pub(super) _shared_sync_task: Option<Task<()>>,
    /// Holds a process-level view state handle so this tab entry can be released in `Drop` (without `App` context) (BUG-030).
    pub(super) shared_view_state: Option<SharedMarkdownViewState>,
    /// Shared document event sync active flag: set by this view local changes/projection scheduling, avoiding high-frequency UI thread wakeups while idle.
    pub(super) shared_sync_needs_poll: Arc<std::sync::atomic::AtomicBool>,
}

impl Focusable for MarkdownView {
    /// Return the primary focus handle of this Markdown view, forwarding directly to the unified `SourceSurfaceView` in `Source` mode.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.view_mode == MarkdownViewMode::Source {
            self.source_surface.read(cx).focus_handle(cx)
        } else {
            self.focus_handle.clone()
        }
    }
}

impl MarkdownView {
    /// Return the keyboard focus handle to restore after modal/overlay close: Live mode prefers keeping the actual active block,
    /// because paste and input actions are bound to block entities, and restoring only the view root would lose Ctrl+V and original-block input;
    /// other modes still use `Focusable::focus_handle` (Source source surface, Preview/Split view root).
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
    /// Render the pure Markdown content area (with no window shell or full-screen modal mask).
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_markdown_surface(window, cx)
    }
}

impl MarkdownView {
    /// Construct a brand-new `MarkdownView` from a shared [`SharedMarkdownDocument`] and establish projection and background event synchronization.
    pub fn new_from_shared(
        document: SharedMarkdownDocument,
        probe: OpenProbe,
        file_path: Option<PathBuf>,
        config: MarkdownViewConfig,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_from_shared_with_soft_wrap(document, probe, file_path, config, None, cx)
    }

    /// Internal constructor: additionally accepts an optional manual soft-wrap override, so `fork_from_existing` can inherit pane overrides without breaking the public signature.
    fn new_from_shared_with_soft_wrap(
        mut document: SharedMarkdownDocument,
        probe: OpenProbe,
        file_path: Option<PathBuf>,
        config: MarkdownViewConfig,
        soft_wrap_override: Option<bool>,
        cx: &mut Context<Self>,
    ) -> Self {
        let encoding_locked = EncodingConversionGate::requires_confirmation(&document.encoding());
        let tab_state_id = config.item_id.as_uuid();
        let shared_view_state = cx.try_global::<SharedMarkdownViewState>().cloned();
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
            soft_wrap_override,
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
            pending_history_restore: None,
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
            pending_rendered_reveal_target: None,
            pending_rendered_scroll_source_line: None,
            pending_rendered_scroll_line_settle: None,
            pending_table_cell_reveal: None,
            pending_sticky_header_jump: None,
            pending_table_navigation_verify: None,
            active_sticky_table: std::rc::Rc::new(std::cell::Cell::new(
                sticky_table_header::ActiveStickyTableState::default(),
            )),
            rendered_pane_width: std::rc::Rc::new(std::cell::Cell::new(None)),
            table_frame_state: std::rc::Rc::new(std::cell::RefCell::new(
                crate::blocks::render::TableFrameState::default(),
            )),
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
            stable_cross_block_selection: None,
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
            _subscriptions: Vec::new(),
            _shared_sync_task: None,
            shared_view_state,
            shared_sync_needs_poll: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        };

        // Listen for global editor setting changes (e.g., font family and fallback chain), triggering real-time repaints to sync layout cache and row height re-measurement.
        view._subscriptions.push(
            cx.observe_global::<crate::settings::MarkdownEditorSettings>(|_this, cx| cx.notify()),
        );
        view.subscribe_find_and_goto_inputs(cx);
        view.init_reading_state();
        view.rebuild_projection_from_document(cx);
        // Reopening the same path within the process inherits the last reading position; a subsequent explicit session restore can override or clear that pending anchor.
        let initial_reading_anchor = view.view_state.reading_anchor.clone();
        view.seed_initial_reading_anchor(initial_reading_anchor, cx);
        // Reclaim the isolated reference-boundary table when the view entity is dropped, preventing leaks after closing tabs (BUG-021 / BUG-030).
        let owner_id = cx.entity_id();
        view._subscriptions.push(cx.on_release(move |_, cx| {
            crate::blocks::render::quote_edges::QuoteGroupEdgeStore::remove_owner(owner_id, cx);
        }));
        view.start_shared_sync_poller(cx);
        view
    }

    /// Split an independent view of the same document from an existing `Entity<MarkdownView>`, keeping `ViewMode`, selection, and scroll mutually independent,
    /// while inheriting the manual soft-wrap override explicitly set on the source pane.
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
            soft_wrap_override,
        ) = {
            let existing = source.read(cx);
            let soft_wrap_override = existing.source_surface.read(cx).soft_wrap_manual_override();
            (
                existing.document.fork_view_instance()?,
                existing.probe.clone(),
                existing.file_path.clone(),
                existing.encoding_read_only_locked,
                existing.has_external_conflict,
                existing.external_conflict_reason,
                existing.view_state.clone(),
                soft_wrap_override,
            )
        };
        let forked = cx.new(|cx| {
            let mut view = Self::new_from_shared_with_soft_wrap(
                forked_doc,
                probe,
                file_path,
                config,
                soft_wrap_override,
                cx,
            );
            view.encoding_read_only_locked = encoding_locked;
            view.has_external_conflict = has_conflict;
            view.external_conflict_reason = conflict_reason;
            view.view_state = view_state;
            view.apply_presentation_state_to_blocks(cx);
            view
        });
        Ok(forked)
    }

    /// Return actual sticky header occlusion info at the top of the viewport for the target table; returns `None` if not sticky or setting is disabled.
    pub(super) fn sticky_header_occlusion_for_table(
        &self,
        table_entity_id: EntityId,
        cx: &App,
    ) -> Option<sticky_table_header::TableHeaderOcclusion> {
        if !crate::settings::MarkdownEditorSettings::sticky_table_headers(cx) {
            return None;
        }
        self.active_sticky_table
            .get()
            .occlusion
            .filter(|occ| occ.table_entity_id == table_entity_id)
    }

    /// Estimate the sticky header height of a cold jump from the full header layout signature; fall back to a single-row estimate when column widths are unknown.
    pub(super) fn predicted_sticky_header_height_for_table(
        &self,
        table_entity_id: EntityId,
        theme: &gmark_ui::theme::Theme,
        window: &Window,
        cx: &App,
    ) -> f32 {
        let Some(table_entity) = self.tree.block_entity_by_id(table_entity_id) else {
            return 0.0;
        };
        let block = table_entity.read(cx);
        if block.kind() != BlockKind::Table {
            return 0.0;
        }
        let body_row_count = block
            .record
            .table
            .as_ref()
            .map(|table| table.rows.len())
            .unwrap_or(0);
        if body_row_count < crate::markdown::table::STICKY_HEADER_MIN_BODY_ROWS {
            return 0.0;
        }

        let sticky_enabled = crate::settings::MarkdownEditorSettings::sticky_table_headers(cx);
        let show_table_headers = crate::settings::MarkdownEditorSettings::show_table_headers(cx);
        let metrics =
            crate::markdown::table::TableLayoutMetrics::from_theme(theme, show_table_headers);
        let typography = &theme.markdown_style.typography;
        let table_style = &theme.markdown_style.blocks;
        let cached_height = block.table_column_layout.as_ref().and_then(|column_layout| {
            let fractions = column_layout.fractions();
            self.table_frame_state
                .borrow()
                .surfaces
                .iter()
                .find(|surface| surface.entity_id == table_entity_id)
                .and_then(|surface| surface.resolved_layout.as_ref())
                .filter(|layout| layout.fractions.as_slice() == fractions.as_slice())
                .and_then(|layout| {
                    let editor_font =
                        crate::markdown::table::layout::effective_editor_font_spec(theme, cx);
                    let signature =
                        crate::markdown::table::layout::TableHeaderHeightSignature::from_inputs(
                            &layout.column_widths,
                            block.table_header_generation,
                            metrics,
                            typography.text_line_height,
                            table_style.table_cell_min_height,
                            crate::markdown::table::layout::TableHeaderHeightSignature::compute_font_hash(
                                &editor_font, theme, window,
                            ),
                            window.scale_factor(),
                        );
                    block
                        .table_header_height_cache
                        .as_ref()
                        .and_then(|cache| cache.get_if_matching(signature))
                })
        });
        let candidate_height = cached_height
            .unwrap_or_else(|| crate::markdown::table::estimate_single_line_header_height(theme));
        let viewport_height = f32::from(self.reading_viewport_bounds().size.height);
        if crate::markdown::table::is_sticky_header_eligible(
            sticky_enabled,
            body_row_count,
            candidate_height,
            viewport_height,
        ) {
            candidate_height
        } else {
            0.0
        }
    }

    /// Return whether the current view was opened via crash recovery and has not yet been explicitly saved.
    #[must_use]
    pub fn is_recovered_from_crash(&self) -> bool {
        self.document.recovery_state().is_recovered_from_crash()
    }

    /// Sync the latest revision of the shared document to this view: small changes install incrementally synchronously, large changes/budget fallbacks run in background.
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
            // While projection still requires background/frame-batch installation, first resume debounced scheduling of the shared recovery journal,
            // avoiding having no recovery snapshot for external modifications of large documents before installation completes.
            self.schedule_recovery_persist(cx);
            cx.notify();
        }
        true
    }

    /// Main-thread local projection sync soft budget (milliseconds), shared as the single source of truth for regression and peripheral diagnostics.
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
}

mod subscriptions;

impl EventEmitter<MarkdownViewEvent> for MarkdownView {}
