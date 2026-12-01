// @author kongweiguang

//! Unified structured document view composing `SourceSurfaceView` with format-specific subdomains.
//!
//! Supports lossless in-tab switching across `Source`, `Structure` (JSON Graph / Tabular / JSONL),
//! and `Split` (left `SourceSurfaceView` + draggable 7px divider + right structured view) over a
//! single shared `SharedSourceDocument` (`DocumentController` + single `DocumentLease`).

mod actions;
mod commands;
mod context_menu;
mod contributions;
mod inspector;
mod keyboard;
mod render;
mod subscriptions;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use gmark_document_core::{DocumentBackendKind, DocumentFormat, DocumentViewId, FormatId};
use gmark_json_graph::DEFAULT_JSON_GRAPH_ITEM_LIMIT;
use gmark_paged_document::{FileIdentity, OpenProbe, OpenStrategy, ProbeOptions};
use gmark_plugin_source::{SharedSourceDocument, SourceSurfaceConfig, SourceSurfaceView};
use gmark_ui::i18n::I18nManager;
use gmark_workbench::{PaneItemEventSink, PaneItemId};
use gpui::{
    App, AppContext as _, Bounds, Context, Entity, FocusHandle, Focusable, Pixels, Subscription,
};

use self::subscriptions::wire_subscriptions;

use crate::json_graph::JsonGraphState;
use crate::json_graph::layout::MIN_ZOOM;
use crate::json_lines::JsonLinesState;
use crate::tabular::TabularState;

/// Default left-pane ratio in Split mode (`0.45` source / `0.55` structure).
pub const DEFAULT_SPLIT_RATIO: f32 = 0.45;
/// Minimum allowed left-pane ratio in Split mode.
pub const MIN_SPLIT_RATIO: f32 = 0.20;
/// Maximum allowed left-pane ratio in Split mode.
pub const MAX_SPLIT_RATIO: f32 = 0.80;
/// Width in pixels of the interactive draggable Split divider.
pub const SPLIT_DIVIDER_WIDTH: f32 = 7.0;

/// Active presentation mode inside one structured tab (strictly per-view-instance).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum StructuredViewMode {
    Source,
    #[default]
    Structure,
    Split,
}

impl StructuredViewMode {
    /// Returns the `WorkspaceSession` v10 canonical serialized mode string
    /// (`"source"`, `"preview"`, or `"split"`).
    ///
    /// `WorkspaceSession` v10 normalization accepts `"live" | "source" | "preview" | "split"`,
    /// so `Structure` serializes as `"preview"` while [`Self::from_mode_str`] accepts both
    /// `"preview"` and `"structure"` (plus legacy view IDs).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Structure => "preview",
            Self::Split => "split",
        }
    }

    /// Parses canonical and legacy `DocumentViewId` mode strings into a [`StructuredViewMode`].
    #[must_use]
    pub fn from_mode_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "source" => Some(Self::Source),
            "structure" | "live" | "preview" | "json-graph" | "json-structure"
            | "delimited-table" => Some(Self::Structure),
            "split" => Some(Self::Split),
            _ => None,
        }
    }

    /// Maps an initial `DocumentViewId` from `DocumentOpenRequest` to a [`StructuredViewMode`].
    #[must_use]
    pub fn from_document_view_id(view_id: &DocumentViewId) -> Self {
        if view_id == &DocumentViewId::source() {
            Self::Source
        } else {
            Self::from_mode_str(view_id.as_str()).unwrap_or(Self::Structure)
        }
    }

    /// Cycles `Structure -> Split -> Source -> Structure` for `ToggleViewMode`.
    #[must_use]
    pub const fn next_cycle(self) -> Self {
        match self {
            Self::Structure => Self::Split,
            Self::Split => Self::Source,
            Self::Source => Self::Structure,
        }
    }
}

/// Format-specific subdomain state owned by [`StructuredSurfaceView`].
pub enum StructuredDomain {
    JsonGraph(JsonGraphState),
    Tabular(TabularState),
    JsonLines(JsonLinesState),
}

impl StructuredDomain {
    /// Returns `true` when any structured `TextInput` inside this subdomain has active IME state.
    #[must_use]
    pub fn has_active_ime_composition(&self, cx: &App) -> bool {
        match self {
            Self::JsonGraph(state) => state.has_active_ime_composition(cx),
            Self::Tabular(state) => state.has_active_ime_composition(cx),
            Self::JsonLines(state) => state.has_active_ime_composition(cx),
        }
    }

    /// Returns a human-readable structure mode label for the bottom status bar.
    #[must_use]
    pub const fn structure_label(&self) -> &'static str {
        match self {
            Self::JsonGraph(_) => "JSON Graph",
            Self::Tabular(_) => "Table",
            Self::JsonLines(_) => "JSONL",
        }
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
            initial_mode: StructuredViewMode::Structure,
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
    pub(crate) split_ratio: f32,
    pub(crate) dragging_split: bool,
    pub(crate) split_bounds: Arc<Mutex<Option<Bounds<Pixels>>>>,
    pub(crate) inspector_open: bool,
    pub(crate) document_epoch: u64,
    pub(crate) last_projected_revision: Option<u64>,
    pub(crate) event_sink: Option<PaneItemEventSink>,
    pub(crate) pending_focus_restore: bool,
    pub(crate) focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for StructuredSurfaceView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.mode {
            StructuredViewMode::Source => self.source_surface.read(cx).focus_handle(cx),
            StructuredViewMode::Structure | StructuredViewMode::Split => self.focus_handle.clone(),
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
        let source_surface = cx.new(|cx| {
            SourceSurfaceView::new_from_shared(
                document,
                probe,
                format_id,
                file_path,
                source_config,
                cx,
            )
        });
        Self::from_source_surface(source_surface, format_id, config, cx)
    }

    /// Forks a sibling [`StructuredSurfaceView`] sharing the same `DocumentController` with a fresh
    /// `DocumentLease` and independent `DocumentViewInstanceId`.
    pub fn fork_from_existing(
        source_entity: &Entity<SourceSurfaceView>,
        format_id: FormatId,
        config: StructuredSurfaceConfig,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        let source_config = SourceSurfaceConfig {
            item_id: config.item_id,
            recovery_dir: config.recovery_dir.clone(),
            embedded_in_split: true,
            event_sink: config.event_sink.clone(),
            ..SourceSurfaceConfig::default()
        };
        let (forked_doc, file_path, has_conflict, probe) = {
            let src = source_entity.read(cx);
            let forked_doc = src.document().fork_view_instance()?;
            let file_path = src.file_path();
            let has_conflict = src.has_external_conflict();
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
            (forked_doc, file_path, has_conflict, probe)
        };
        let forked_source = cx.new(|inner_cx| {
            let mut view = SourceSurfaceView::new_from_shared(
                forked_doc,
                probe,
                format_id,
                file_path,
                source_config,
                inner_cx,
            );
            view.set_external_conflict(has_conflict, inner_cx);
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
        let domain = build_domain_for_format(format_id, cx);
        let mut subscriptions = wire_subscriptions(&source_surface, &domain, cx);
        subscriptions.push(cx.observe_global::<I18nManager>(|this, cx| {
            this.sync_localized_placeholders(cx);
            cx.notify();
        }));
        let mut view = Self {
            item_id: config.item_id,
            format_id,
            source_surface,
            domain,
            mode: config.initial_mode,
            split_ratio: config.split_ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO),
            dragging_split: false,
            split_bounds: Arc::new(Mutex::new(None)),
            inspector_open: false,
            document_epoch: 1,
            last_projected_revision: None,
            event_sink: config.event_sink,
            pending_focus_restore: false,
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
    pub const fn format_id(&self) -> FormatId {
        self.format_id
    }

    /// Returns the embedded reusable [`SourceSurfaceView`] entity.
    #[must_use]
    pub fn source_surface(&self) -> &Entity<SourceSurfaceView> {
        &self.source_surface
    }

    /// Returns the active per-view presentation mode (`Source` / `Structure` / `Split`).
    #[must_use]
    pub const fn view_mode(&self) -> StructuredViewMode {
        self.mode
    }

    /// Switches view mode losslessly within this tab without affecting sibling views or Undo stack.
    pub fn set_view_mode(&mut self, mode: StructuredViewMode, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        let previous = self.mode;
        self.mode = mode;
        self.ensure_projection_current(cx);
        self.prepare_camera_after_mode_switch(previous, mode);
        cx.notify();
    }

    /// Returns whether the structured inspector panel is currently open.
    #[must_use]
    pub const fn is_inspector_open(&self) -> bool {
        self.inspector_open
    }

    /// Returns the current Split left-pane ratio in `[0.20, 0.80]`.
    #[must_use]
    pub const fn split_ratio(&self) -> f32 {
        self.split_ratio
    }

    /// Updates the Split divider ratio clamped to `[MIN_SPLIT_RATIO, MAX_SPLIT_RATIO]`.
    pub fn set_split_ratio(&mut self, ratio: f32, cx: &mut Context<Self>) {
        let clamped = ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO);
        if (self.split_ratio - clamped).abs() > f32::EPSILON {
            self.split_ratio = clamped;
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

    /// Rebuilds the active subdomain projection if the shared document revision advanced.
    pub fn ensure_projection_current(&mut self, cx: &mut Context<Self>) {
        let current_rev = self.source_surface.read(cx).document().revision();
        if self.last_projected_revision != Some(current_rev) {
            self.rebuild_projection(cx);
        }
    }

    /// Forces a projection rebuild from the current shared document snapshot.
    pub fn rebuild_projection(&mut self, cx: &mut Context<Self>) {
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
    }

    pub(crate) fn sync_after_structured_mutation(&mut self, cx: &mut Context<Self>) {
        self.source_surface.update(cx, |source, cx| {
            source.sync_from_shared_document(cx);
        });
        self.rebuild_projection(cx);
        cx.notify();
    }
}

fn build_domain_for_format(format_id: FormatId, cx: &mut App) -> StructuredDomain {
    if format_id == FormatId::JSON {
        StructuredDomain::JsonGraph(JsonGraphState::new(cx))
    } else if format_id == FormatId::JSON_LINES {
        StructuredDomain::JsonLines(JsonLinesState::new(cx))
    } else if format_id == FormatId::TSV {
        StructuredDomain::Tabular(TabularState::new(b'\t', cx))
    } else {
        StructuredDomain::Tabular(TabularState::new(b',', cx))
    }
}
