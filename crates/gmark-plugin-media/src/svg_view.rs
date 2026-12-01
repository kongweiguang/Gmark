// @author kongweiguang

//! Resident SVG preview view (`SvgPreviewView`) with restricted `resvg` parsing,
//! `(path, revision)` raster caching, transparency checkerboard backdrop, zoom controls,
//! and a clean switch-to-source handoff interface.
//!
//! Oversized (>16 MiB) SVG files are automatically routed to `plugin-source` by
//! `OpenRouter`; if a standalone view encounters >16 MiB bytes on disk it rejects
//! them without unbounded memory reads and offers switching to source mode.

mod persistence;
mod render;
mod sync;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_runtime::{DocumentId, DocumentLease};
use gmark_workbench::{NoticeLevel, PaneItemId};
use gpui::*;

use crate::actions::{MediaHostHooks, SvgSourceSwitchRequest};
use crate::i18n::MediaStrings;
use crate::svg_raster::{
    SvgPreviewAsset, SvgRasterCache, SvgRasterCacheKey, read_bounded_svg_bytes,
};
use crate::view_state::{MediaViewKind, MediaViewState, sanitize_zoom};
use crate::zoom::{
    AnchoredZoomParams, MediaZoomAction, compute_fit_stage_layout,
    media_offset_after_anchored_zoom, media_zoom_after_wheel, media_zoom_for_action,
    media_zoom_for_key,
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
    /// Standalone bounded byte buffer read from disk (or injected directly in tests).
    Standalone {
        bytes: std::result::Result<Arc<[u8]>, String>,
        revision: u64,
    },
}

/// GPUI view rendering a resident SVG with `(path, revision)` raster caching and zoom.
pub struct SvgPreviewView {
    item_id: PaneItemId,
    path: Option<PathBuf>,
    backing: SvgSourceBacking,
    cache: SvgRasterCache,
    pub(super) zoom: f32,
    pub(super) scroll_handle: ScrollHandle,
    pub(super) pending_scroll_restore: Option<Point<Pixels>>,
    pub(super) focus_handle: FocusHandle,
    pub(super) toolbar_focus_handles: [FocusHandle; 4],
    pub(super) source_switch_focus_handle: FocusHandle,
    hooks: MediaHostHooks,
    pub(super) last_dimensions: Option<(u32, u32)>,
    pub(super) last_has_transparency: Option<bool>,
    pub(super) last_error: Option<String>,
    pub(super) deleted_from_disk: bool,
    pub(super) last_fit_scale: f32,
    pub(super) last_actual_scale: f32,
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
        Self {
            item_id,
            path,
            backing,
            cache: SvgRasterCache::new(),
            zoom: sanitize_zoom(restored.zoom),
            scroll_handle: ScrollHandle::new(),
            pending_scroll_restore,
            focus_handle: cx.focus_handle(),
            toolbar_focus_handles: std::array::from_fn(|_| cx.focus_handle()),
            source_switch_focus_handle: cx.focus_handle(),
            hooks,
            last_dimensions: None,
            last_has_transparency: None,
            last_error: None,
            deleted_from_disk: false,
            last_fit_scale: 1.0,
            last_actual_scale: sanitize_zoom(restored.zoom),
            last_notified_status: None,
            source_switch_requested_count: 0,
        }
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

    /// Returns the shared `DocumentId` when backed by a `DocumentLease`.
    #[must_use]
    pub fn shared_document_id(&self) -> Option<DocumentId> {
        match &self.backing {
            SvgSourceBacking::SharedLease { document_id, .. } => Some(*document_id),
            SvgSourceBacking::Standalone { .. } => None,
        }
    }

    /// Acquires a fresh `DocumentLease` on the same shared document for `fork_view`.
    #[must_use]
    pub fn fork_shared_lease(&self) -> Option<(DocumentLease, DocumentId)> {
        match &self.backing {
            SvgSourceBacking::SharedLease { lease, document_id } => {
                Some((lease.handle().lease(), *document_id))
            }
            SvgSourceBacking::Standalone { .. } => None,
        }
    }

    /// Returns a cloned copy of standalone source bytes and revision when not lease-backed.
    #[must_use]
    pub fn standalone_source(&self) -> Option<StandaloneSvgSource> {
        match &self.backing {
            SvgSourceBacking::Standalone { bytes, revision } => Some((bytes.clone(), *revision)),
            SvgSourceBacking::SharedLease { .. } => None,
        }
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
        match &self.backing {
            SvgSourceBacking::SharedLease { lease, .. } => lease
                .handle()
                .lock()
                .map(|controller| controller.session().dirty)
                .unwrap_or(false),
            SvgSourceBacking::Standalone { .. } => false,
        }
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
        self.zoom = sanitize_zoom(zoom);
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

    /// Resolves the current `(path, revision)` key and rasterized asset through `self.cache`.
    pub fn resolve_cached_asset(&mut self) -> std::result::Result<Arc<SvgPreviewAsset>, String> {
        let (revision, bytes) = self.read_current_source()?;
        let key = SvgRasterCacheKey {
            path: self.path.clone(),
            revision,
        };
        self.cache.get_or_rasterize(key, &bytes)
    }

    fn read_current_source(&self) -> std::result::Result<(u64, Arc<[u8]>), String> {
        match &self.backing {
            SvgSourceBacking::SharedLease { lease, .. } => {
                let handle = lease.handle();
                let controller = handle
                    .lock()
                    .map_err(|error| format!("SVG document lock failed: {error}"))?;
                let session = controller.session();
                let revision = session.store.revision().0;
                let snapshot = session.store.snapshot();
                let bytes = snapshot
                    .read_range(0..snapshot.len())
                    .map_err(|error| format!("failed to read SVG snapshot: {error}"))?;
                Ok((revision, Arc::from(bytes)))
            }
            SvgSourceBacking::Standalone { bytes, revision } => {
                bytes.clone().map(|data| (*revision, data))
            }
        }
    }

    pub(super) fn on_scroll_wheel(
        &mut self,
        event: &gpui::ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !(event.modifiers.control || event.modifiers.platform) {
            return;
        }
        let delta = event.delta.pixel_delta(px(28.0));
        let next_zoom = media_zoom_after_wheel(self.zoom, delta.y);
        if (next_zoom - self.zoom).abs() > f32::EPSILON {
            let viewport = self.scroll_handle.bounds();
            if viewport.size.width > px(1.0)
                && let Some((width, height)) = self.last_dimensions
            {
                let old_layout = compute_fit_stage_layout(
                    f32::from(viewport.size.width),
                    f32::from(viewport.size.height),
                    width,
                    height,
                    0.0,
                    true,
                    self.zoom,
                );
                let new_layout = compute_fit_stage_layout(
                    f32::from(viewport.size.width),
                    f32::from(viewport.size.height),
                    width,
                    height,
                    0.0,
                    true,
                    next_zoom,
                );
                let offset = media_offset_after_anchored_zoom(AnchoredZoomParams {
                    current_offset: self.scroll_handle.offset(),
                    pointer: event.position,
                    viewport,
                    image_size: size(width as f32, height as f32),
                    old_canvas_width: old_layout.canvas_width,
                    old_scale: old_layout.actual_scale,
                    new_canvas_width: new_layout.canvas_width,
                    new_scale: new_layout.actual_scale,
                });
                self.scroll_handle.set_offset(offset);
            }
            self.zoom = next_zoom;
            self.last_actual_scale = self.last_fit_scale * self.zoom;
            cx.notify();
        }
        cx.stop_propagation();
    }

    pub(super) fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(next_zoom) = media_zoom_for_key(self.zoom, event.keystroke.key.as_str()) {
            self.zoom = next_zoom;
            self.last_actual_scale = self.last_fit_scale * self.zoom;
            cx.notify();
            cx.stop_propagation();
        }
    }
}

impl Focusable for SvgPreviewView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
