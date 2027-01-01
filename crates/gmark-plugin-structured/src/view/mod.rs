// @author kongweiguang

//! Unified structured document view composing `SourceSurfaceView` with format-specific subdomains.
//!
//! Supports lossless in-tab switching across four modes (`Live`, `Source`, `Split`, `Preview`)
//! over a single shared `SharedSourceDocument` (`DocumentController` + single `DocumentLease`),
//! reusing `gmark_plugin_sdk::SplitViewState` / `render_split_container` for Split mode.

mod actions;
mod commands;
mod context_menu;
mod contributions;
mod inspector;
mod keyboard;
mod mode;
mod render;
mod subdomain;
mod subscriptions;
mod tabular_jsonl_actions;

pub use mode::StructuredViewMode;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::json_graph_model::DEFAULT_JSON_GRAPH_ITEM_LIMIT;
use anyhow::Result;
use gmark_document_core::{DocumentBackendKind, DocumentFormat, FormatId};
use gmark_paged_document::{
    FileIdentity, OpenProbe, OpenStrategy, ProbeOptions, SearchCancellation,
};
use gmark_plugin_sdk::{
    PaneItemEvent, PaneItemEventSink, PaneItemId, SPLIT_VIEW_DIVIDER_WIDTH, SPLIT_VIEW_MAX_RATIO,
    SPLIT_VIEW_MIN_RATIO, SplitViewState,
};
use gmark_plugin_source::{
    SharedSourceDocument, SourceEditorSettings, SourceSurfaceConfig, SourceSurfaceView,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, Subscription, Task, Window,
};

use self::subdomain::{
    BackgroundProjectionJob, BackgroundProjectionResult, PROJECTION_DEBOUNCE_DELAY,
    StructuredSubdomain, run_background_projection_job,
};
use self::subscriptions::wire_subscriptions;

use crate::json_graph::JsonGraphState;
use crate::json_graph::layout::MIN_ZOOM;
use crate::json_lines::JsonLinesState;
use crate::tabular::TabularState;

/// Default left-pane ratio in Split mode (`0.45` source / `0.55` structure).
pub const DEFAULT_SPLIT_RATIO: f32 = 0.45;
/// Minimum allowed left-pane ratio in Split mode (`0.1`, aligned with `SplitViewHost`).
pub const MIN_SPLIT_RATIO: f32 = SPLIT_VIEW_MIN_RATIO;
/// Maximum allowed left-pane ratio in Split mode (`0.9`, aligned with `SplitViewHost`).
pub const MAX_SPLIT_RATIO: f32 = SPLIT_VIEW_MAX_RATIO;
/// Width in pixels of the interactive draggable Split divider (`7px`).
pub const SPLIT_DIVIDER_WIDTH: f32 = SPLIT_VIEW_DIVIDER_WIDTH;

/// Deferred focus transfer target applied on the next `Render` pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PendingFocusTarget {
    Surface,
    TabularCellInput,
    JsonLinesEditInput,
}

/// Format-specific subdomain state owned by [`StructuredSurfaceView`].
pub enum StructuredDomain {
    JsonGraph(JsonGraphState),
    Tabular(TabularState),
    JsonLines(JsonLinesState),
}

impl StructuredDomain {
    pub(crate) fn as_subdomain(&self) -> &dyn StructuredSubdomain {
        match self {
            Self::JsonGraph(state) => state,
            Self::Tabular(state) => state,
            Self::JsonLines(state) => state,
        }
    }

    pub(crate) fn as_subdomain_mut(&mut self) -> &mut dyn StructuredSubdomain {
        match self {
            Self::JsonGraph(state) => state,
            Self::Tabular(state) => state,
            Self::JsonLines(state) => state,
        }
    }

    /// Returns `true` when any structured `TextInput` inside this subdomain has active IME state.
    #[must_use]
    pub fn has_active_ime_composition(&self, cx: &App) -> bool {
        self.as_subdomain().has_active_ime_composition(cx)
    }

    /// Return whether the current structured subdomain has an inline editing session not yet committed to the shared document.
    ///
    /// Read-only state probe only; does not trigger auto-commit or cancel, avoiding accidental changes to user input before cross-plugin switching.
    #[must_use]
    pub fn has_pending_inline_edit(&self) -> bool {
        self.as_subdomain().has_pending_inline_edit()
    }

    /// Returns a human-readable structure mode label for the bottom status bar.
    #[must_use]
    pub fn structure_label(&self) -> &'static str {
        self.as_subdomain().structure_label()
    }
}

/// Configuration passed when instantiating a [`StructuredSurfaceView`].
#[derive(Clone)]
pub struct StructuredSurfaceConfig {
    pub item_id: PaneItemId,
    pub initial_mode: StructuredViewMode,
    pub split_ratio: f32,
    pub recovery_dir: Option<PathBuf>,
    pub event_sink: Option<PaneItemEventSink>,
}

impl Default for StructuredSurfaceConfig {
    fn default() -> Self {
        Self {
            item_id: PaneItemId::new(),
            initial_mode: StructuredViewMode::Live,
            split_ratio: DEFAULT_SPLIT_RATIO,
            recovery_dir: None,
            event_sink: None,
        }
    }
}

/// Unified GPUI view hosting `SourceSurfaceView` + a structured subdomain over one shared document.
pub struct StructuredSurfaceView {
    pub(crate) item_id: PaneItemId,
    pub(crate) format_id: FormatId,
    pub(crate) source_surface: Entity<SourceSurfaceView>,
    pub(crate) domain: StructuredDomain,
    pub(crate) mode: StructuredViewMode,
    pub(crate) split_state: SplitViewState,
    pub(crate) inspector_open: bool,
    pub(crate) document_epoch: u64,
    pub(crate) last_projected_revision: Option<u64>,
    pub(crate) projection_dirty: bool,
    pub(crate) pending_projection_revision: Option<u64>,
    pub(crate) projection_generation: Arc<AtomicU64>,
    pub(crate) tabular_cancel: Option<SearchCancellation>,
    pub(crate) projection_task: Option<Task<()>>,
    pub(crate) last_reported_dirty: bool,
    pub(crate) pending_pane_events: Vec<PaneItemEvent>,
    pub(crate) event_sink: Option<PaneItemEventSink>,
    pub(crate) pending_focus: Option<PendingFocusTarget>,
    pub(crate) focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for StructuredSurfaceView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.mode {
            StructuredViewMode::Source => self.source_surface.read(cx).focus_handle(cx),
            StructuredViewMode::Live | StructuredViewMode::Split | StructuredViewMode::Preview => {
                self.focus_handle.clone()
            }
        }
    }
}

impl StructuredSurfaceView {
    /// Creates a [`StructuredSurfaceView`] wrapping an existing [`SharedSourceDocument`].
    pub fn new_from_shared(
        document: SharedSourceDocument,
        probe: OpenProbe,
        format_id: FormatId,
        file_path: Option<PathBuf>,
        config: StructuredSurfaceConfig,
        cx: &mut Context<Self>,
    ) -> Self {
        let source_config = SourceSurfaceConfig {
            item_id: config.item_id,
            recovery_dir: config.recovery_dir.clone(),
            embedded_in_split: true,
            event_sink: config.event_sink.clone(),
            ..SourceSurfaceConfig::default()
        };
        let source_format_id = format_id.clone();
        let source_surface = cx.new(|cx| {
            SourceSurfaceView::new_from_shared(
                document,
                probe,
                source_format_id,
                file_path,
                source_config,
                cx,
            )
        });
        Self::from_source_surface(source_surface, format_id, config, cx)
    }

    /// Forks a sibling [`StructuredSurfaceView`] sharing the same `DocumentController` with a fresh
    /// `DocumentLease`, independent `DocumentViewInstanceId`, and inherited manual soft-wrap override.
    pub fn fork_from_existing(
        source_entity: &Entity<SourceSurfaceView>,
        format_id: FormatId,
        config: StructuredSurfaceConfig,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        let (forked_doc, file_path, has_conflict, conflict_reason, probe, soft_wrap_override) = {
            let src = source_entity.read(cx);
            let forked_doc = src.document().fork_view_instance()?;
            let file_path = src.file_path();
            let has_conflict = src.has_external_conflict();
            let conflict_reason = src.external_conflict_reason();
            let soft_wrap_override = src.soft_wrap_manual_override();
            let strategy = match forked_doc.backend_kind() {
                DocumentBackendKind::Resident => OpenStrategy::Resident,
                DocumentBackendKind::Paged => OpenStrategy::Paged,
            };
            let probe = OpenProbe {
                len: forked_doc.len(),
                identity: FileIdentity {
                    path: file_path.clone().unwrap_or_default(),
                    len: forked_doc.len(),
                    modified_nanos: None,
                    os_file_id: None,
                },
                options: ProbeOptions::default(),
                format: format_id
                    .to_legacy_document_format()
                    .unwrap_or(DocumentFormat::PlainText),
                encoding: forked_doc.encoding(),
                strategy,
                force_safe_source: strategy == OpenStrategy::Paged,
                estimated_lines: forked_doc.line_count(),
                estimated_structural_units: 0,
            };
            (
                forked_doc,
                file_path,
                has_conflict,
                conflict_reason,
                probe,
                soft_wrap_override,
            )
        };
        let source_config = SourceSurfaceConfig {
            item_id: config.item_id,
            recovery_dir: config.recovery_dir.clone(),
            soft_wrap: soft_wrap_override,
            embedded_in_split: true,
            event_sink: config.event_sink.clone(),
            ..SourceSurfaceConfig::default()
        };
        let source_format_id = format_id.clone();
        let forked_source = cx.new(|inner_cx| {
            let mut view = SourceSurfaceView::new_from_shared(
                forked_doc,
                probe,
                source_format_id,
                file_path,
                source_config,
                inner_cx,
            );
            view.set_external_conflict_reason(if has_conflict {
                conflict_reason.or(Some(
                    gmark_document_runtime::ExternalConflictReason::DiskChanged,
                ))
            } else {
                None
            });
            view
        });
        Ok(cx.new(|cx| Self::from_source_surface(forked_source, format_id, config, cx)))
    }

    fn from_source_surface(
        source_surface: Entity<SourceSurfaceView>,
        format_id: FormatId,
        config: StructuredSurfaceConfig,
        cx: &mut Context<Self>,
    ) -> Self {
        let domain = build_domain_for_format(&format_id, cx);
        let initial_dirty = source_surface.read(cx).is_dirty();
        let mut subscriptions = wire_subscriptions(&source_surface, &domain, cx);
        subscriptions.push(cx.observe_global::<I18nManager>(|this, cx| {
            this.sync_localized_placeholders(cx);
            cx.notify();
        }));
        subscriptions.push(cx.observe_global::<SourceEditorSettings>(|_this, cx| {
            cx.notify();
        }));
        subscriptions.push(cx.observe_global::<ThemeManager>(|_this, cx| {
            cx.notify();
        }));
        let mut view = Self {
            item_id: config.item_id,
            format_id,
            source_surface,
            domain,
            mode: config.initial_mode,
            split_state: SplitViewState::new(config.split_ratio),
            inspector_open: false,
            document_epoch: 1,
            last_projected_revision: None,
            projection_dirty: true,
            pending_projection_revision: None,
            projection_generation: Arc::new(AtomicU64::new(0)),
            tabular_cancel: None,
            projection_task: None,
            last_reported_dirty: initial_dirty,
            pending_pane_events: Vec::new(),
            event_sink: config.event_sink,
            pending_focus: None,
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        if view.mode == StructuredViewMode::Split
            && let StructuredDomain::JsonGraph(graph) = &mut view.domain
        {
            graph.request_auto_fit(MIN_ZOOM);
        }
        view.rebuild_projection(cx);
        view
    }

    /// Returns this structured view's stable [`PaneItemId`].
    #[must_use]
    pub const fn item_id(&self) -> PaneItemId {
        self.item_id
    }

    /// Returns the structured [`FormatId`] hosted by this view.
    #[must_use]
    pub fn format_id(&self) -> FormatId {
        self.format_id.clone()
    }

    /// Returns the embedded reusable [`SourceSurfaceView`] entity.
    #[must_use]
    pub fn source_surface(&self) -> &Entity<SourceSurfaceView> {
        &self.source_surface
    }

    /// Returns the active per-view presentation mode (`Live` / `Source` / `Split` / `Preview`).
    #[must_use]
    pub const fn view_mode(&self) -> StructuredViewMode {
        self.mode
    }

    /// Returns `true` when edits are blocked by either `Preview` mode or underlying source read-only state.
    #[must_use]
    pub fn is_read_only_effective(&self, cx: &App) -> bool {
        self.mode.is_read_only_projection() || self.source_surface.read(cx).is_read_only()
    }

    /// Switches view mode losslessly within this tab without affecting sibling views or Undo stack.
    ///
    /// Commits or cancels any active inline structured edit before leaving `Live`/`Split` so
    /// keyboard focus and IME state never linger across mode transitions.
    pub fn set_view_mode(&mut self, mode: StructuredViewMode, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        let previous = self.mode;
        // When leaving Split mode, cancel any in-progress divider drag and unregister the Escape interceptor,
        // preventing drag sessions or global keyboard subscriptions from leaking across modes.
        if previous == StructuredViewMode::Split && mode != StructuredViewMode::Split {
            self.split_state.cancel_drag_in(cx);
        }
        if mode.is_read_only_projection() {
            self.cancel_any_active_edit();
        } else {
            self.finish_or_cancel_any_active_edit(cx);
        }
        // Drop any stale deferred focus transfer from the previous mode so it cannot steal
        // focus away from the newly active surface on the next render pass.
        self.pending_focus = None;
        self.mode = mode;
        if mode == StructuredViewMode::Source {
            self.cancel_pending_projection();
        } else {
            self.ensure_projection_current(cx);
        }
        self.prepare_camera_after_mode_switch(previous, mode);
        cx.notify();
    }

    pub(crate) fn cancel_any_active_edit(&mut self) {
        self.domain.as_subdomain_mut().cancel_active_edit();
    }

    pub(crate) fn finish_or_cancel_any_active_edit(&mut self, cx: &mut Context<Self>) {
        match &self.domain {
            StructuredDomain::JsonGraph(graph) if graph.edit_target.is_some() => {
                self.cancel_any_active_edit();
            }
            StructuredDomain::Tabular(tabular) if tabular.editing_cell.is_some() => {
                self.commit_or_cancel_tabular_edit_on_blur(cx);
            }
            StructuredDomain::JsonLines(jsonl) if jsonl.editing_record.is_some() => {
                self.commit_or_cancel_jsonl_edit_on_blur(cx);
            }
            _ => {
                if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
                    graph.context_menu = None;
                }
            }
        }
    }

    /// Returns whether the structured inspector panel is currently open.
    #[must_use]
    pub const fn is_inspector_open(&self) -> bool {
        self.inspector_open
    }

    /// Returns the current Split left-pane ratio in `[0.1, 0.9]` (narrow hosts may tighten further).
    #[must_use]
    pub const fn split_ratio(&self) -> f32 {
        self.split_state.ratio()
    }

    /// Updates the Split divider ratio clamped to `[MIN_SPLIT_RATIO, MAX_SPLIT_RATIO]`.
    pub fn set_split_ratio(&mut self, ratio: f32, cx: &mut Context<Self>) {
        if self.split_state.set_ratio(ratio) {
            cx.notify();
        }
    }

    /// Returns read-only access to the active [`StructuredDomain`].
    #[must_use]
    pub fn domain(&self) -> &StructuredDomain {
        &self.domain
    }

    /// Returns read-only access to [`TabularState`] when hosting CSV/TSV.
    #[must_use]
    pub fn tabular_state(&self) -> Option<&TabularState> {
        match &self.domain {
            StructuredDomain::Tabular(state) => Some(state),
            _ => None,
        }
    }

    /// Returns read-only access to [`JsonLinesState`] when hosting JSONL.
    #[must_use]
    pub fn json_lines_state(&self) -> Option<&JsonLinesState> {
        match &self.domain {
            StructuredDomain::JsonLines(state) => Some(state),
            _ => None,
        }
    }

    /// Returns read-only access to [`JsonGraphState`] when hosting JSON.
    #[must_use]
    pub fn json_graph_state(&self) -> Option<&JsonGraphState> {
        match &self.domain {
            StructuredDomain::JsonGraph(state) => Some(state),
            _ => None,
        }
    }

    /// Queues `PaneItemEvent::DirtyChanged` whenever the shared document's dirty state flips.
    pub(crate) fn notify_dirty_if_changed(&mut self, cx: &mut Context<Self>) {
        let dirty = self.source_surface.read(cx).is_dirty();
        if dirty != self.last_reported_dirty {
            self.last_reported_dirty = dirty;
            self.pending_pane_events.push(PaneItemEvent::DirtyChanged {
                item_id: self.item_id,
                dirty,
            });
            cx.notify();
        }
    }

    /// Drains queued `PaneItemEvent`s (such as `DirtyChanged`) to the host workbench sink.
    pub fn flush_pending_pane_events(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_pane_events.is_empty() {
            return;
        }
        let events = std::mem::take(&mut self.pending_pane_events);
        for event in events {
            self.emit_pane_event(event, window, cx);
        }
    }

    /// Cancel in-progress background debounce and parse tasks, incrementing the atomic generation token to discard stale results.
    pub(crate) fn cancel_pending_projection(&mut self) {
        self.projection_generation.fetch_add(1, Ordering::AcqRel);
        if let Some(cancel) = self.tabular_cancel.take() {
            cancel.cancel();
        }
        self.projection_task = None;
        self.pending_projection_revision = None;
    }

    /// Mark structured projections stale (parsing is skipped in Source mode and rebuilt on demand when switching back to Live/Split/Preview).
    pub(crate) fn mark_projection_dirty(&mut self) {
        self.projection_dirty = true;
        self.cancel_pending_projection();
    }

    /// Schedule a debounced background parse task in Live/Split/Preview mode, avoiding blocking the UI thread on every keystroke.
    pub(crate) fn schedule_background_projection_rebuild(&mut self, cx: &mut Context<Self>) {
        if self.mode == StructuredViewMode::Source {
            self.mark_projection_dirty();
            return;
        }
        let doc = self.source_surface.read(cx).document().clone();
        let target_rev = doc.revision();
        if self.last_projected_revision == Some(target_rev) && !self.projection_dirty {
            return;
        }
        if self.pending_projection_revision == Some(target_rev) && self.projection_task.is_some() {
            return;
        }
        let Ok(snapshot) = doc.snapshot() else {
            return;
        };
        self.cancel_pending_projection();
        self.projection_dirty = true;
        self.pending_projection_revision = Some(target_rev);
        let my_gen = self.projection_generation.load(Ordering::Acquire);
        let active_gen = Arc::clone(&self.projection_generation);
        let epoch = self.document_epoch;
        let job = match &self.domain {
            StructuredDomain::JsonGraph(graph) => BackgroundProjectionJob::JsonGraph {
                snapshot,
                focused_roots: Arc::clone(&graph.focused_roots),
                document_epoch: epoch,
                subdomain_generation: graph.generation.wrapping_add(1),
            },
            StructuredDomain::Tabular(tabular) => {
                let cancel = SearchCancellation::default();
                self.tabular_cancel = Some(cancel.clone());
                BackgroundProjectionJob::Tabular {
                    snapshot,
                    delimiter: tabular.model.delimiter,
                    has_headers: tabular.model.has_headers,
                    cancel,
                }
            }
            StructuredDomain::JsonLines(jsonl) => BackgroundProjectionJob::JsonLines {
                snapshot,
                document_epoch: epoch,
                subdomain_generation: jsonl.generation.wrapping_add(1),
            },
        };
        self.projection_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(PROJECTION_DEBOUNCE_DELAY)
                .await;
            if active_gen.load(Ordering::Acquire) != my_gen {
                return;
            }
            let bg_active_gen = Arc::clone(&active_gen);
            let outcome = cx
                .background_executor()
                .spawn(async move { run_background_projection_job(job, bg_active_gen, my_gen) })
                .await;
            let Some(result) = outcome else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                if view.projection_generation.load(Ordering::Acquire) != my_gen
                    || view.mode == StructuredViewMode::Source
                {
                    return;
                }
                if view.source_surface.read(cx).document().revision() != target_rev {
                    return;
                }
                match (result, &mut view.domain) {
                    (
                        BackgroundProjectionResult::JsonGraph {
                            subdomain_generation,
                            outcome,
                        },
                        StructuredDomain::JsonGraph(graph),
                    ) => {
                        graph.apply_build_outcome(subdomain_generation, outcome);
                    }
                    (
                        BackgroundProjectionResult::Tabular(Ok((index, bom_offset, truncated))),
                        StructuredDomain::Tabular(tabular),
                    ) => {
                        tabular.apply_rebuilt_index(index, bom_offset, truncated);
                    }
                    (
                        BackgroundProjectionResult::Tabular(Err(err)),
                        StructuredDomain::Tabular(tabular),
                    ) => {
                        if err != "cancelled" {
                            tabular.apply_rebuild_error(err);
                        }
                    }
                    (
                        BackgroundProjectionResult::JsonLines {
                            subdomain_generation,
                            result: Ok(snapshot),
                        },
                        StructuredDomain::JsonLines(jsonl),
                    ) => {
                        jsonl.apply_rebuilt_snapshot(subdomain_generation, snapshot);
                    }
                    (
                        BackgroundProjectionResult::JsonLines {
                            subdomain_generation,
                            result: Err(err),
                        },
                        StructuredDomain::JsonLines(jsonl),
                    ) => {
                        if err != "operation was cancelled" {
                            jsonl.apply_rebuild_error(subdomain_generation, err);
                        }
                    }
                    _ => return,
                }
                view.last_projected_revision = Some(target_rev);
                view.projection_dirty = false;
                view.pending_projection_revision = None;
                view.tabular_cancel = None;
                view.projection_task = None;
                view.notify_dirty_if_changed(cx);
                cx.notify();
            });
        }));
    }

    /// Rebuilds the active subdomain projection if the shared document revision advanced.
    ///
    /// In `Source` mode this skips parsing entirely and only marks the projection dirty so
    /// switching back to `Live`/`Split`/`Preview` rebuilds lazily.
    pub fn ensure_projection_current(&mut self, cx: &mut Context<Self>) {
        let current_rev = self.source_surface.read(cx).document().revision();
        if self.mode == StructuredViewMode::Source {
            if self.last_projected_revision != Some(current_rev) {
                self.mark_projection_dirty();
            }
            return;
        }
        if self.projection_dirty || self.last_projected_revision != Some(current_rev) {
            self.rebuild_projection(cx);
        }
    }

    /// Forces a projection rebuild from the current shared document snapshot.
    pub fn rebuild_projection(&mut self, cx: &mut Context<Self>) {
        self.cancel_pending_projection();
        let doc = self.source_surface.read(cx).document().clone();
        let revision = doc.revision();
        match &mut self.domain {
            StructuredDomain::JsonGraph(graph) => {
                if let Ok(snapshot) = doc.snapshot() {
                    graph.rebuild_from_snapshot(
                        snapshot.as_ref(),
                        self.document_epoch,
                        DEFAULT_JSON_GRAPH_ITEM_LIMIT,
                    );
                }
            }
            StructuredDomain::Tabular(tabular) => {
                tabular.rebuild_from_document(&doc);
            }
            StructuredDomain::JsonLines(jsonl) => {
                if let Ok(snapshot) = doc.snapshot() {
                    jsonl.rebuild_from_snapshot(snapshot.as_ref(), self.document_epoch);
                }
            }
        }
        self.last_projected_revision = Some(revision);
        self.projection_dirty = false;
        self.notify_dirty_if_changed(cx);
    }
}

fn build_domain_for_format(format_id: &FormatId, cx: &mut App) -> StructuredDomain {
    if *format_id == FormatId::JSON {
        StructuredDomain::JsonGraph(JsonGraphState::new(cx))
    } else if *format_id == FormatId::JSON_LINES {
        StructuredDomain::JsonLines(JsonLinesState::new(cx))
    } else if *format_id == FormatId::TSV {
        StructuredDomain::Tabular(TabularState::new(b'\t', cx))
    } else {
        StructuredDomain::Tabular(TabularState::new(b',', cx))
    }
}
