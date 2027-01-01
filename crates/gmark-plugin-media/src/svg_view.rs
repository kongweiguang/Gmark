// @author kongweiguang

//! Resident SVG preview view (`SvgPreviewView`) with restricted `resvg` parsing,
//! `(path, revision)` raster caching, transparency checkerboard backdrop, zoom controls,
//! and a clean switch-to-source handoff interface.
//!
//! Oversized (>16 MiB) SVG files are automatically routed to `plugin-source` by
//! `OpenRouter`; if a standalone view encounters >16 MiB bytes on disk it rejects
//! them without unbounded memory reads and offers switching to source mode.

mod async_raster;
mod persistence;
mod render;
mod sync;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_runtime::{
    DocumentEventSubscription, DocumentHandle, DocumentId, DocumentLease,
    SaveStateCallbackRegistration,
};
use gmark_plugin_sdk::{NoticeLevel, PaneItemId};
use gpui::*;

use crate::actions::{MediaHostHooks, SvgSourceSwitchRequest};
use crate::i18n::MediaStrings;
use crate::media_controls::{MediaBackdropMode, MediaDragPanState};
use crate::svg_raster::{
    SvgPreviewAsset, SvgRasterCache, SvgRasterCacheKey, read_bounded_svg_bytes,
};
use crate::view_state::{MediaViewKind, MediaViewState, sanitize_zoom};
use crate::zoom::{
    MEDIA_MIN_ZOOM, MediaZoomAction, media_max_zoom_for_fit_scale, media_zoom_for_action,
};

/// Standalone SVG source snapshot `(bytes_or_error, revision)` cloned during `fork_view`.
pub type StandaloneSvgSource = (std::result::Result<Arc<[u8]>, String>, u64);

/// Backing SVG source held by [`SvgPreviewView`].
enum SvgSourceBacking {
    /// Shared resident document lease issued by `OpenRouter` / `DocumentService`.
    SharedLease {
        lease: DocumentLease,
        document_id: DocumentId,
    },
    /// Non-owning handle borrowed from an enclosing [`crate::SvgDocumentView`] that already holds the single `DocumentLease`.
    BorrowedHandle {
        handle: DocumentHandle,
        document_id: DocumentId,
    },
    /// Standalone bounded byte buffer read from disk (or injected directly in tests).
    Standalone {
        bytes: std::result::Result<Arc<[u8]>, String>,
        revision: u64,
    },
}

impl SvgSourceBacking {
    fn shared_handle(&self) -> Option<(DocumentHandle, DocumentId)> {
        match self {
            Self::SharedLease { lease, document_id } => Some((lease.handle(), *document_id)),
            Self::BorrowedHandle {
                handle,
                document_id,
            } => Some((handle.clone(), *document_id)),
            Self::Standalone { .. } => None,
        }
    }
}

/// GPUI view rendering a resident SVG with async debounced `(path, revision, tier)` caching and zoom.
pub struct SvgPreviewView {
    item_id: PaneItemId,
    path: Option<PathBuf>,
    backing: SvgSourceBacking,
    cache: SvgRasterCache,
    pub(super) active_asset: Option<Arc<SvgPreviewAsset>>,
    pub(super) last_valid_asset: Option<Arc<SvgPreviewAsset>>,
    pub(super) active_render_key: Option<(SvgRasterCacheKey, u8)>,
    pub(super) pending_render_key: Option<(SvgRasterCacheKey, u8)>,
    pub(super) raster_generation: u64,
    pub(super) raster_task: Option<Task<()>>,
    pub(super) controller_events: Option<DocumentEventSubscription>,
    pub(super) save_state_registration: Option<SaveStateCallbackRegistration>,
    pub(super) controller_event_task: Task<()>,
    pub(super) zoom: f32,
    pub(super) backdrop_mode: MediaBackdropMode,
    pub(super) drag_pan: MediaDragPanState,
    pub(super) embedded_in_split: bool,
    pub(super) scroll_handle: ScrollHandle,
    pub(super) pending_scroll_restore: Option<Point<Pixels>>,
    pub(super) focus_handle: FocusHandle,
    pub(super) toolbar_focus_handles: [FocusHandle; 4],
    pub(super) backdrop_focus_handle: FocusHandle,
    pub(super) source_switch_focus_handle: FocusHandle,
    hooks: MediaHostHooks,
    pub(super) last_dimensions: Option<(u32, u32)>,
    pub(super) last_has_transparency: Option<bool>,
    pub(super) last_error: Option<String>,
    pub(super) deleted_from_disk: bool,
    pub(super) last_fit_scale: f32,
    pub(super) last_actual_scale: f32,
    pub(super) observed_viewport: Arc<Mutex<Option<(f32, f32)>>>,
    pub(super) last_notified_status: Option<(Option<(u32, u32)>, i32)>,
    source_switch_requested_count: usize,
}

impl SvgPreviewView {
    /// Creates an `SvgPreviewView` backed by a shared resident `DocumentLease` from `OpenRouter`.
    pub fn from_shared_lease(
        item_id: PaneItemId,
        path: Option<PathBuf>,
        lease: DocumentLease,
        document_id: DocumentId,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        hooks: MediaHostHooks,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(
            item_id,
            path,
            SvgSourceBacking::SharedLease { lease, document_id },
            initial_state,
            hooks,
            cx,
        )
    }

    /// Creates an `SvgPreviewView` borrowing a `DocumentHandle` owned by an enclosing [`crate::SvgDocumentView`]
    /// so the tab keeps exactly one `DocumentLease`.
    pub fn from_borrowed_handle(
        item_id: PaneItemId,
        path: Option<PathBuf>,
        handle: DocumentHandle,
        document_id: DocumentId,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        hooks: MediaHostHooks,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(
            item_id,
            path,
            SvgSourceBacking::BorrowedHandle {
                handle,
                document_id,
            },
            initial_state,
            hooks,
            cx,
        )
    }

    /// Creates an `SvgPreviewView` from a local file path using a bounded 16 MiB disk read.
    pub fn from_path(
        item_id: PaneItemId,
        path: PathBuf,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        hooks: MediaHostHooks,
        cx: &mut Context<Self>,
    ) -> Self {
        let bytes = read_bounded_svg_bytes(&path)
            .map(Arc::<[u8]>::from)
            .map_err(|error| error.to_string());
        Self::build(
            item_id,
            Some(path),
            SvgSourceBacking::Standalone { bytes, revision: 1 },
            initial_state,
            hooks,
            cx,
        )
    }

    /// Creates an `SvgPreviewView` from in-memory SVG bytes and an explicit initial revision.
    pub fn from_bytes(
        item_id: PaneItemId,
        path: Option<PathBuf>,
        bytes: impl Into<Arc<[u8]>>,
        revision: u64,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        hooks: MediaHostHooks,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(
            item_id,
            path,
            SvgSourceBacking::Standalone {
                bytes: Ok(bytes.into()),
                revision,
            },
            initial_state,
            hooks,
            cx,
        )
    }

    fn build(
        item_id: PaneItemId,
        path: Option<PathBuf>,
        backing: SvgSourceBacking,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        hooks: MediaHostHooks,
        cx: &mut Context<Self>,
    ) -> Self {
        let restored =
            MediaViewState::from_session_view_state(MediaViewKind::SvgPreview, initial_state);
        let pending_scroll_restore = (restored.scroll_x != 0.0 || restored.scroll_y != 0.0)
            .then_some(point(px(restored.scroll_x), px(restored.scroll_y)));
        let mut view = Self {
            item_id,
            path,
            backing,
            cache: SvgRasterCache::new(),
            active_asset: None,
            last_valid_asset: None,
            active_render_key: None,
            pending_render_key: None,
            raster_generation: 0,
            raster_task: None,
            controller_events: None,
            save_state_registration: None,
            controller_event_task: Task::ready(()),
            zoom: sanitize_zoom(restored.zoom),
            backdrop_mode: MediaBackdropMode::AutoChecker,
            drag_pan: MediaDragPanState::default(),
            embedded_in_split: false,
            scroll_handle: ScrollHandle::new(),
            pending_scroll_restore,
            focus_handle: cx.focus_handle(),
            toolbar_focus_handles: std::array::from_fn(|_| cx.focus_handle()),
            backdrop_focus_handle: cx.focus_handle(),
            source_switch_focus_handle: cx.focus_handle(),
            hooks,
            last_dimensions: None,
            last_has_transparency: None,
            last_error: None,
            deleted_from_disk: false,
            last_fit_scale: 1.0,
            last_actual_scale: sanitize_zoom(restored.zoom),
            observed_viewport: Arc::new(Mutex::new(None)),
            last_notified_status: None,
            source_switch_requested_count: 0,
        };
        view.start_shared_controller_subscription(cx);
        view.schedule_raster_if_needed(2, false, cx);
        view
    }

    /// Returns the stable `PaneItemId` bound to this SVG preview.
    #[must_use]
    pub const fn item_id(&self) -> PaneItemId {
        self.item_id
    }

    /// Returns the file path associated with this SVG preview, if any.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Returns the shared `DocumentId` when backed by a shared `DocumentController`.
    #[must_use]
    pub fn shared_document_id(&self) -> Option<DocumentId> {
        self.backing.shared_handle().map(|(_, id)| id)
    }

    /// Acquires a fresh `DocumentLease` on the same shared document for `fork_view`.
    #[must_use]
    pub fn fork_shared_lease(&self) -> Option<(DocumentLease, DocumentId)> {
        self.backing
            .shared_handle()
            .map(|(handle, id)| (handle.lease(), id))
    }

    /// Returns a cloned copy of standalone source bytes and revision when not lease-backed.
    #[must_use]
    pub fn standalone_source(&self) -> Option<StandaloneSvgSource> {
        match &self.backing {
            SvgSourceBacking::Standalone { bytes, revision } => Some((bytes.clone(), *revision)),
            SvgSourceBacking::SharedLease { .. } | SvgSourceBacking::BorrowedHandle { .. } => None,
        }
    }

    /// Synchronizes the displayed file path when an enclosing [`crate::SvgDocumentView`] saves or renames.
    pub(crate) fn sync_path_from_host(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        self.path = path;
        self.deleted_from_disk = false;
        self.invalidate_raster_cache(cx);
    }

    /// Sets whether this preview is currently embedded in the right pane of `SvgDocumentView::Split`.
    pub(crate) fn set_embedded_in_split(&mut self, in_split: bool, cx: &mut Context<Self>) {
        if self.embedded_in_split != in_split {
            self.embedded_in_split = in_split;
            cx.notify();
        }
    }

    /// Returns whether this preview is currently embedded inside a Split layout.
    #[must_use]
    pub const fn is_embedded_in_split(&self) -> bool {
        self.embedded_in_split
    }

    /// Returns the active canvas backdrop mode (`AutoChecker` / `Light` / `Dark`).
    #[must_use]
    pub const fn backdrop_mode(&self) -> MediaBackdropMode {
        self.backdrop_mode
    }

    /// Cycles the canvas backdrop (`AutoChecker -> Light -> Dark -> AutoChecker`).
    pub fn cycle_backdrop_mode(&mut self, cx: &mut Context<Self>) {
        self.backdrop_mode = self.backdrop_mode.next();
        cx.notify();
    }

    /// Returns a cloned copy of this view's runtime hooks for `fork_view`.
    #[must_use]
    pub fn hooks(&self) -> MediaHostHooks {
        self.hooks.clone()
    }

    /// Returns the display title derived from the SVG file name.
    #[must_use]
    pub fn title(&self) -> SharedString {
        self.path
            .as_deref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "SVG".to_owned())
            .into()
    }

    /// Returns the current fit-width-relative zoom multiplier.
    #[must_use]
    pub const fn zoom(&self) -> f32 {
        self.zoom
    }

    /// Returns the effective actual scale (`fit_scale * zoom`) matching the floating zoom toolbar.
    #[must_use]
    pub const fn actual_scale(&self) -> f32 {
        self.last_actual_scale
    }

    /// Returns whether the backing shared SVG document has unsaved edits.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.backing
            .shared_handle()
            .and_then(|(handle, _)| {
                handle
                    .lock()
                    .ok()
                    .map(|controller| controller.session().dirty)
            })
            .unwrap_or(false)
    }

    /// Returns the last parsed SVG logical dimensions `(width, height)`.
    #[must_use]
    pub const fn dimensions(&self) -> Option<(u32, u32)> {
        self.last_dimensions
    }

    /// Returns whether the last rasterized SVG contained any pixel with `alpha < 255`.
    #[must_use]
    pub const fn has_transparency(&self) -> Option<bool> {
        self.last_has_transparency
    }

    /// Returns the last parse/raster error, if any.
    #[must_use]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Returns whether the workspace reported that the backing SVG file was deleted from disk.
    #[must_use]
    pub const fn is_deleted_from_disk(&self) -> bool {
        self.deleted_from_disk
    }

    /// Returns the internal `(path, revision)` raster cache for inspection in tests.
    #[must_use]
    pub const fn raster_cache(&self) -> &SvgRasterCache {
        &self.cache
    }

    /// Returns the zoom toolbar focus handles in exact tab order:
    /// `[ZoomOut, ActualSize, ZoomIn, FitWidth]`.
    #[must_use]
    pub fn toolbar_focus_handles(&self) -> &[FocusHandle; 4] {
        &self.toolbar_focus_handles
    }

    /// Returns the focus handle for the "Switch to Source" toolbar button.
    #[must_use]
    pub fn source_switch_focus_handle(&self) -> &FocusHandle {
        &self.source_switch_focus_handle
    }

    /// Returns how many times a switch-to-source request has been emitted by this view.
    #[must_use]
    pub const fn source_switch_requested_count(&self) -> usize {
        self.source_switch_requested_count
    }

    /// Updates the standalone SVG source bytes and bumps the revision, invalidating `(path, revision)` cache.
    pub fn update_standalone_source(
        &mut self,
        bytes: impl Into<Arc<[u8]>>,
        revision: u64,
        cx: &mut Context<Self>,
    ) {
        self.backing = SvgSourceBacking::Standalone {
            bytes: Ok(bytes.into()),
            revision,
        };
        cx.notify();
    }

    /// Sets the independent zoom factor for this SVG preview.
    pub fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        let max_zoom = media_max_zoom_for_fit_scale(self.last_fit_scale);
        self.zoom = if zoom.is_finite() {
            zoom.clamp(MEDIA_MIN_ZOOM, max_zoom)
        } else {
            1.0
        };
        self.last_actual_scale = self.last_fit_scale * self.zoom;
        cx.notify();
    }

    /// Applies a discrete toolbar zoom action relative to `fit_scale`.
    pub fn apply_zoom_action(
        &mut self,
        action: MediaZoomAction,
        fit_scale: f32,
        cx: &mut Context<Self>,
    ) {
        self.zoom = media_zoom_for_action(self.zoom, fit_scale, action);
        self.last_fit_scale = fit_scale;
        self.last_actual_scale = self.last_fit_scale * self.zoom;
        if action == MediaZoomAction::FitWidth {
            self.scroll_handle.set_offset(point(px(0.0), px(0.0)));
        }
        cx.notify();
    }

    /// Applies a zoom action using the most recently computed `fit_scale`.
    pub fn apply_zoom_action_with_last_fit(
        &mut self,
        action: MediaZoomAction,
        cx: &mut Context<Self>,
    ) {
        self.apply_zoom_action(action, self.last_fit_scale, cx);
    }

    /// Requests switching this SVG view to source editing mode via the host callback.
    ///
    /// Schedules the host callback through `window.defer` so UI clicks never synchronously
    /// re-enter `Workbench` while this entity is borrowed.
    pub fn request_switch_to_source(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.source_switch_requested_count = self.source_switch_requested_count.saturating_add(1);
        let request = SvgSourceSwitchRequest {
            item_id: self.item_id,
            path: self.path.clone(),
            document_id: self.shared_document_id(),
            view_state: self.serialize_view_state(),
        };
        if let Some(callback) = self.hooks.on_svg_switch_to_source.clone() {
            window.defer(cx, move |window, cx| {
                callback(request, window, cx);
            });
            cx.notify();
            return true;
        }
        let message = MediaStrings::for_app(cx).source_switch_unavailable_notice();
        self.emit_notice(NoticeLevel::Warning, message, window, cx);
        cx.notify();
        false
    }

    /// Serializes zoom and scroll offsets into `WorkspaceSessionPaneViewState`.
    #[must_use]
    pub fn serialize_view_state(&self) -> WorkspaceSessionPaneViewState {
        let offset = self
            .pending_scroll_restore
            .unwrap_or_else(|| self.scroll_handle.offset());
        MediaViewState::svg(self.zoom, f32::from(offset.x), f32::from(offset.y))
            .to_session_view_state()
    }
}

impl Focusable for SvgPreviewView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
