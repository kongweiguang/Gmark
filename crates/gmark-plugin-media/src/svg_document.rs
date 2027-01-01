// @author kongweiguang

//! Native three-mode composite SVG view (`SvgDocumentView`: `Source` / `Split` / `Preview`).
//!
//! Key invariants:
//! - A single entity holds the one `DocumentLease` via its inner `SourceSurfaceView`; the live
//!   `SvgPreviewView` on the right shares a read-only handle via `from_borrowed_handle` with zero extra leases, avoiding lease-count mismatch on close;
//! - `Split` mode directly reuses `gmark_plugin_sdk::SplitViewHost` (draggable divider, global `[0.1, 0.9]` clamp, and divider-aware minimum-width protection);
//! - All three states (`Source` / `Split` / `Preview`) switch losslessly in place inside the entity, with no composite-root `replace_tab_item` glue.

mod commands;
mod render;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{
    DocumentCapabilities, DocumentMode, DocumentModeOption, DocumentViewId, FormatId,
};
use gmark_document_runtime::DocumentLease;
use gmark_plugin_sdk::{
    ExportPayload, PaneItemEvent, PaneItemId, SPLIT_VIEW_DEFAULT_RATIO, SplitViewHost,
};
use gmark_plugin_source::{SharedSourceDocument, SourceSurfaceConfig, SourceSurfaceView};
use gmark_ui::i18n::{I18nManager, I18nStrings};
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, Subscription, WeakEntity, Window,
};

use crate::actions::MediaHostHooks;
use crate::svg_view::SvgPreviewView;

/// The three view modes natively supported by SVG documents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SvgViewMode {
    Source,
    Split,
    #[default]
    Preview,
}

impl SvgViewMode {
    /// Return the canonical mode string used for session persistence and command matching.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Split => "split",
            Self::Preview => "preview",
        }
    }

    /// Convert to the unified cross-plugin `DocumentMode`.
    #[must_use]
    pub const fn to_document_mode(self) -> DocumentMode {
        match self {
            Self::Source => DocumentMode::Source,
            Self::Split => DocumentMode::Split,
            Self::Preview => DocumentMode::Preview,
        }
    }

    /// Map a unified `DocumentMode` to an SVG mode (`Live` is treated as `Preview`).
    #[must_use]
    pub const fn from_document_mode(mode: DocumentMode) -> Self {
        match mode {
            DocumentMode::Source => Self::Source,
            DocumentMode::Split => Self::Split,
            DocumentMode::Preview | DocumentMode::Live => Self::Preview,
        }
    }

    /// Parse a mode string from sessions, status bar, or commands (accepts `"svg-preview"` / `"rendered"`, explicitly rejects `"live"`).
    #[must_use]
    pub fn from_mode_str(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("svg-preview") {
            return Some(Self::Preview);
        }
        match DocumentMode::from_str_compat(trimmed)? {
            DocumentMode::Source => Some(Self::Source),
            DocumentMode::Split => Some(Self::Split),
            DocumentMode::Preview => Some(Self::Preview),
            DocumentMode::Live => None,
        }
    }

    /// Derive the initial SVG view mode from a core `DocumentViewId` (never `live`; unsafe values fall back to `Preview`).
    #[must_use]
    pub fn from_document_view_id(view_id: &DocumentViewId) -> Self {
        match view_id.as_str().trim().to_ascii_lowercase().as_str() {
            "source" => Self::Source,
            "split" => Self::Split,
            _ => Self::Preview,
        }
    }

    /// Return the next mode in `ToggleViewMode`'s clockwise cycle (`Preview -> Source -> Split -> Preview`).
    #[must_use]
    pub const fn next_cycle(self) -> Self {
        match self {
            Self::Preview => Self::Source,
            Self::Source => Self::Split,
            Self::Split => Self::Preview,
        }
    }
}

/// Three-mode composite view holding a shared single-lease source editor and a live SVG preview.
pub struct SvgDocumentView {
    pub(super) item_id: PaneItemId,
    pub(super) mode: SvgViewMode,
    pub(super) source: Entity<SourceSurfaceView>,
    pub(super) preview: Entity<SvgPreviewView>,
    pub(super) split_host: Entity<SplitViewHost>,
    pub(super) switch_focus_handle: FocusHandle,
    pub(super) hooks: MediaHostHooks,
    pub(super) last_observed_revision: Option<u64>,
    _source_observer: Subscription,
}

impl SvgDocumentView {
    pub(super) fn source_config(
        item_id: PaneItemId,
        hooks: &MediaHostHooks,
    ) -> SourceSurfaceConfig {
        SourceSurfaceConfig {
            item_id,
            recovery_dir: hooks.recovery_dir.clone(),
            event_sink: hooks.event_sink.clone(),
            ..SourceSurfaceConfig::default()
        }
    }

    /// Build a three-mode SVG view entity from an already-acquired shared `DocumentLease` (holding only that one lease).
    pub fn create_from_shared_lease(
        item_id: PaneItemId,
        path: Option<PathBuf>,
        lease: DocumentLease,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        hooks: MediaHostHooks,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        let config = Self::source_config(item_id, &hooks);
        let source =
            SourceSurfaceView::create_from_existing_lease(lease, FormatId::SVG, path, config, cx)?;
        let state = initial_state.cloned();
        Ok(cx.new(|cx| Self::from_source_entity(item_id, source, state.as_ref(), hooks, cx)))
    }

    /// Open an SVG file from a disk path and build the three-mode composite view entity (preferring shared-lease reuse via `on_acquire_svg_lease` or `DocumentService`).
    pub fn create_from_path(
        item_id: PaneItemId,
        path: PathBuf,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        hooks: MediaHostHooks,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        if let Some((lease, _document_id)) = hooks
            .on_acquire_svg_lease
            .as_ref()
            .and_then(|acquire| acquire(&path))
        {
            return Self::create_from_shared_lease(
                item_id,
                Some(path),
                lease,
                initial_state,
                hooks,
                cx,
            );
        }
        let config = Self::source_config(item_id, &hooks);
        let source = SourceSurfaceView::create_from_path(
            path,
            FormatId::SVG,
            hooks.loading_policy,
            hooks.document_service.as_ref(),
            config,
            cx,
        )?;
        let state = initial_state.cloned();
        Ok(cx.new(|cx| Self::from_source_entity(item_id, source, state.as_ref(), hooks, cx)))
    }

    /// Create an untitled three-mode SVG document view, using a standalone `DocumentController` for editing, undo, and live preview.
    pub fn create_untitled(
        item_id: PaneItemId,
        initial_text: &str,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        hooks: MediaHostHooks,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        let config = Self::source_config(item_id, &hooks);
        let (doc, probe) = SharedSourceDocument::new_untitled(FormatId::SVG, initial_text)?;
        let state = initial_state.cloned();
        let source = cx.new(|cx| {
            let mut view =
                SourceSurfaceView::new_from_shared(doc, probe, FormatId::SVG, None, config, cx);
            if let Some(st) = state.as_ref() {
                view.restore_view_state(st, cx);
            }
            view
        });
        Ok(cx.new(|cx| Self::from_source_entity(item_id, source, state.as_ref(), hooks, cx)))
    }

    pub(crate) fn from_source_entity(
        item_id: PaneItemId,
        source: Entity<SourceSurfaceView>,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        hooks: MediaHostHooks,
        cx: &mut Context<Self>,
    ) -> Self {
        let (path, document_id, handle, is_paged) = {
            let src = source.read(cx);
            (
                src.file_path(),
                src.shared_document_id(),
                src.document().handle(),
                src.is_paged(),
            )
        };

        let weak_doc: WeakEntity<Self> = cx.entity().downgrade();
        let external_switch = hooks.on_svg_switch_to_source.clone();
        let mut preview_hooks = hooks.clone();
        preview_hooks.on_svg_switch_to_source = Some(Arc::new(move |request, window, cx| {
            if let Some(doc) = weak_doc.upgrade() {
                doc.update(cx, |this, cx| {
                    this.set_mode(SvgViewMode::Source, Some(window), cx);
                });
            } else if let Some(cb) = &external_switch {
                cb(request, window, cx);
            }
        }));

        let preview = if let Some(doc_id) = document_id {
            cx.new(|cx| {
                SvgPreviewView::from_borrowed_handle(
                    item_id,
                    path,
                    handle,
                    doc_id,
                    initial_state,
                    preview_hooks,
                    cx,
                )
            })
        } else {
            let fallback_path = path.unwrap_or_default();
            cx.new(|cx| {
                SvgPreviewView::from_path(item_id, fallback_path, initial_state, preview_hooks, cx)
            })
        };

        let initial_ratio = initial_state
            .and_then(|s| s.split_ratio)
            .unwrap_or(SPLIT_VIEW_DEFAULT_RATIO);
        let left_view = source.clone().into();
        let right_view = preview.clone().into();
        let split_host =
            cx.new(|_| SplitViewHost::new("svg-split", left_view, right_view, initial_ratio));

        let requested_mode = initial_state
            .and_then(|s| s.view_mode.as_deref())
            .and_then(SvgViewMode::from_mode_str)
            .unwrap_or(SvgViewMode::Preview);
        let mode = if is_paged {
            SvgViewMode::Source
        } else {
            requested_mode
        };
        if mode == SvgViewMode::Split {
            preview.update(cx, |prev, cx| prev.set_embedded_in_split(true, cx));
        }

        let initial_revision = source.read(cx).document().revision();
        let observer = cx.observe(&source, |this, source, cx| {
            let current_revision = source.read(cx).document().revision();
            if this.mode != SvgViewMode::Source
                && this.last_observed_revision != Some(current_revision)
            {
                this.last_observed_revision = Some(current_revision);
                this.preview.update(cx, |_, cx| cx.notify());
            }
            cx.notify();
        });

        Self {
            item_id,
            mode,
            source,
            preview,
            split_host,
            switch_focus_handle: cx.focus_handle(),
            hooks,
            last_observed_revision: Some(initial_revision),
            _source_observer: observer,
        }
    }

    /// Return the currently active SVG view mode.
    #[must_use]
    pub const fn mode(&self) -> SvgViewMode {
        self.mode
    }

    /// Return whether preview/split is allowed (oversized paged files degrade to source-only mode).
    #[must_use]
    pub fn can_preview(&self, cx: &App) -> bool {
        !self.source.read(cx).is_paged()
    }

    /// Return the inner shared source-view entity.
    #[must_use]
    pub fn source_view(&self) -> &Entity<SourceSurfaceView> {
        &self.source
    }

    /// Return the inner live SVG-preview entity.
    #[must_use]
    pub fn preview_view(&self) -> &Entity<SvgPreviewView> {
        &self.preview
    }

    /// Return the inner generic draggable split-view host entity.
    #[must_use]
    pub fn split_host(&self) -> &Entity<SplitViewHost> {
        &self.split_host
    }

    /// Return the current left-pane ratio of the split view.
    #[must_use]
    pub fn split_ratio(&self, cx: &App) -> f32 {
        self.split_host.read(cx).ratio()
    }

    /// Adjust the split view's left-pane ratio (globally clamped to `[0.1, 0.9]`, tightened by divider-aware minimum width in narrow containers).
    pub fn set_split_ratio(&mut self, ratio: f32, cx: &mut Context<Self>) {
        self.split_host
            .update(cx, |host, cx| host.set_ratio(ratio, cx));
    }

    /// Switch the SVG view mode in place (no tab replacement or lease recreation).
    pub fn set_mode(
        &mut self,
        target: SvgViewMode,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let effective = if !self.can_preview(cx) {
            SvgViewMode::Source
        } else {
            target
        };
        let changed = self.mode != effective;
        if self.mode == SvgViewMode::Split && effective != SvgViewMode::Split {
            self.split_host.update(cx, |host, cx| {
                host.cancel_drag(cx);
            });
        }
        self.mode = effective;
        let in_split = effective == SvgViewMode::Split;
        if effective != SvgViewMode::Source {
            self.last_observed_revision = Some(self.source.read(cx).document().revision());
        }
        self.preview.update(cx, |prev, cx| {
            prev.set_embedded_in_split(in_split, cx);
            if effective != SvgViewMode::Source {
                cx.notify();
            }
        });
        if let Some(window) = window {
            let focus = match effective {
                SvgViewMode::Preview => self.preview.focus_handle(cx),
                SvgViewMode::Source | SvgViewMode::Split => self.source.focus_handle(cx),
            };
            focus.focus(window, cx);
            if let Some(sink) = self.hooks.event_sink.clone() {
                let item_id = self.item_id;
                window.defer(cx, move |window, cx| {
                    sink(PaneItemEvent::AccessibilityChanged { item_id }, window, cx);
                });
            }
        }
        cx.notify();
        changed
    }

    /// Return the unified mode options supported by this SVG document (for dynamic consumption by the bottom status-bar mode picker).
    #[must_use]
    pub fn available_modes(&self, cx: &App) -> Vec<DocumentModeOption> {
        let i18n = current_i18n(cx);
        let split_short = if i18n.status_bar_mode_source == "源码" {
            "分屏".to_owned()
        } else {
            "Split".to_owned()
        };
        let source_opt =
            DocumentModeOption::new(DocumentMode::Source, i18n.status_bar_mode_source.clone());
        if !self.can_preview(cx) {
            return vec![source_opt];
        }
        vec![
            source_opt,
            DocumentModeOption::new(DocumentMode::Split, split_short),
            DocumentModeOption::new(DocumentMode::Preview, i18n.status_bar_mode_preview.clone()),
        ]
    }

    /// Return current document capabilities, reflecting editing and export abilities dynamically across `Preview` and `Source`/`Split` states.
    #[must_use]
    pub fn capabilities(&self, cx: &App) -> DocumentCapabilities {
        let multi_mode = self.can_preview(cx);
        match self.mode {
            SvgViewMode::Preview => {
                let is_shared = self.source.read(cx).shared_document_id().is_some();
                DocumentCapabilities {
                    editable: false,
                    saveable: is_shared,
                    has_document_sidebar: true,
                    exportable_selection: false,
                    selectable_text: false,
                    can_split_same_document: true,
                    supports_view_modes: multi_mode,
                    read_only_forced: !is_shared,
                    ..DocumentCapabilities::read_only_media()
                }
            }
            SvgViewMode::Source | SvgViewMode::Split => {
                let mut caps = self.source.read(cx).capabilities();
                caps.supports_view_modes = multi_mode;
                caps.can_split_same_document = true;
                caps
            }
        }
    }

    /// Return the export payload: selection export under `Source`/`Split` returns plain-text selection only.
    #[must_use]
    pub fn export_payload(&self, selection_only: bool, cx: &App) -> Option<ExportPayload> {
        if !selection_only || self.mode == SvgViewMode::Preview {
            return None;
        }
        self.source
            .read(cx)
            .selected_text_snapshot(cx)
            .filter(|text| !text.is_empty())
            .map(ExportPayload::PlainText)
    }

    /// Serialize view state, preserving `view_mode`, `split_ratio`, and preview zoom/scroll state.
    #[must_use]
    pub fn serialize_view_state(&self, cx: &App) -> WorkspaceSessionPaneViewState {
        let mut state = self.preview.read(cx).serialize_view_state();
        state.view_mode = Some(self.mode.as_str().to_owned());
        state.split_ratio = Some(self.split_host.read(cx).ratio());
        state
    }
}

impl Focusable for SvgDocumentView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.mode {
            SvgViewMode::Preview => self.preview.focus_handle(cx),
            SvgViewMode::Source | SvgViewMode::Split => self.source.focus_handle(cx),
        }
    }
}

fn current_i18n(cx: &App) -> Arc<I18nStrings> {
    cx.try_global::<I18nManager>()
        .map(I18nManager::strings_arc)
        .unwrap_or_else(|| Arc::new(I18nStrings::en_us()))
}
