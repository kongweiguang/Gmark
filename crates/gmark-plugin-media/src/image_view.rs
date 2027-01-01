// @author kongweiguang

//! Standalone read-only raster `ImagePreviewView` (PNG/JPG/JPEG/GIF/WEBP/BMP/ICO).
//!
//! Owns independent per-view zoom, rotation, backdrop, drag-pan, and scroll state without
//! creating any document lease or transaction. Renders `gmark_ui::transparency_backdrop_canvas`
//! strictly via clipped solid `PaintQuad` and releases refcounted assets on drop.

mod canvas;
mod commands;
mod render;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gmark_config::WorkspaceSessionPaneViewState;
use gmark_plugin_sdk::PaneItemId;
use gmark_ui::theme::{Theme, ThemeManager};
use gmark_ui::zoom_gesture::{pinch_zoom_factor, wheel_zoom_factor};
use gpui::*;

use crate::actions::MediaHostHooks;
use crate::image_decode::{
    ImageAssetKey, ImageAssetRefGuard, ImagePreviewAsset, ImagePreviewAssetLoader,
    ImagePreviewTileLoader, ImagePreviewTileSource, image_format_label_from_path,
};
use crate::media_controls::{ImageRotation, MediaBackdropMode, MediaDragPanState};
use crate::view_state::{MediaViewKind, MediaViewState, sanitize_zoom};
use crate::zoom::{
    AnchoredZoomParams, MEDIA_MIN_ZOOM, MediaZoomAction, compute_fit_stage_layout,
    media_max_zoom_for_fit_scale, media_offset_after_anchored_zoom, media_zoom_for_action,
    media_zoom_for_key_with_fit, should_fit_image_height,
};

type ImageStatusKey = (Option<(u32, u32)>, Option<&'static str>, Option<u64>, i32);

/// Read-only GPUI view displaying a local raster image with bounded tiling and independent zoom.
pub struct ImagePreviewView {
    item_id: PaneItemId,
    path: PathBuf,
    hooks: MediaHostHooks,
    zoom: f32,
    rotation: ImageRotation,
    backdrop_mode: MediaBackdropMode,
    drag_pan: MediaDragPanState,
    reload_gen: u64,
    asset_key: ImageAssetKey,
    asset_guard: Option<ImageAssetRefGuard>,
    direct_asset: Option<Arc<ImagePreviewAsset>>,
    rotated_direct_override: Option<Arc<ImagePreviewAsset>>,
    file_len: Option<u64>,
    scroll_handle: ScrollHandle,
    pending_scroll_restore: Option<Point<Pixels>>,
    focus_handle: FocusHandle,
    toolbar_focus_handles: [FocusHandle; 4],
    extra_focus_handles: [FocusHandle; 4],
    last_dimensions: Option<(u32, u32)>,
    last_has_transparency: Option<bool>,
    last_format_label: Option<&'static str>,
    last_error: Option<String>,
    deleted_from_disk: bool,
    last_fit_scale: f32,
    last_actual_scale: f32,
    last_notified_status: Option<ImageStatusKey>,
    observed_viewport: Arc<Mutex<Option<(f32, f32)>>>,
}

impl ImagePreviewView {
    /// Creates an `ImagePreviewView` for `path`, restoring zoom and scroll from optional session state.
    pub fn new(
        path: PathBuf,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_hooks(
            PaneItemId::new(),
            path,
            initial_state,
            MediaHostHooks::default(),
            cx,
        )
    }

    /// Creates an `ImagePreviewView` bound to a specific `item_id` and runtime host hooks.
    pub fn with_hooks(
        item_id: PaneItemId,
        path: PathBuf,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        hooks: MediaHostHooks,
        cx: &mut Context<Self>,
    ) -> Self {
        let restored =
            MediaViewState::from_session_view_state(MediaViewKind::ImagePreview, initial_state);
        let pending_scroll_restore = (restored.scroll_x != 0.0 || restored.scroll_y != 0.0)
            .then_some(point(px(restored.scroll_x), px(restored.scroll_y)));
        let format_label = image_format_label_from_path(&path);
        let asset_key = ImageAssetKey::for_path(path.clone(), 0, 0);
        let file_len = asset_key.file_len;
        let asset_guard = Some(ImageAssetRefGuard::acquire_view(asset_key.clone()));
        cx.on_release(|this: &mut Self, cx: &mut App| {
            this.release_assets(cx);
        })
        .detach();
        Self {
            item_id,
            path,
            hooks,
            zoom: sanitize_zoom(restored.zoom),
            rotation: ImageRotation::Deg0,
            backdrop_mode: MediaBackdropMode::AutoChecker,
            drag_pan: MediaDragPanState::default(),
            reload_gen: 0,
            asset_key,
            asset_guard,
            direct_asset: None,
            rotated_direct_override: None,
            file_len,
            scroll_handle: ScrollHandle::new(),
            pending_scroll_restore,
            focus_handle: cx.focus_handle(),
            toolbar_focus_handles: std::array::from_fn(|_| cx.focus_handle()),
            extra_focus_handles: std::array::from_fn(|_| cx.focus_handle()),
            last_dimensions: None,
            last_has_transparency: None,
            last_format_label: format_label,
            last_error: None,
            deleted_from_disk: false,
            last_fit_scale: 1.0,
            last_actual_scale: sanitize_zoom(restored.zoom),
            last_notified_status: None,
            observed_viewport: Arc::new(Mutex::new(None)),
        }
    }

    /// Returns the stable `PaneItemId` bound to this image preview.
    #[must_use]
    pub const fn item_id(&self) -> PaneItemId {
        self.item_id
    }

    /// Returns a cloned copy of the host hooks for `fork_view`.
    #[must_use]
    pub fn hooks(&self) -> MediaHostHooks {
        self.hooks.clone()
    }

    /// Returns the disk path displayed by this preview.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the active refcounted GPUI asset cache key.
    #[must_use]
    pub fn asset_key(&self) -> &ImageAssetKey {
        &self.asset_key
    }

    /// Returns the display title derived from the image file name.
    #[must_use]
    pub fn title(&self) -> SharedString {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Image".to_owned())
            .into()
    }

    /// Returns the current fit-width-relative zoom multiplier (`1.0 == fit width`).
    #[must_use]
    pub const fn zoom(&self) -> f32 {
        self.zoom
    }

    /// Returns the most recently rendered actual pixel scale (`1.0 == 100%`).
    #[must_use]
    pub const fn actual_scale(&self) -> f32 {
        self.last_actual_scale
    }

    /// Returns the current clockwise rotation state.
    #[must_use]
    pub const fn rotation(&self) -> ImageRotation {
        self.rotation
    }

    /// Returns the active canvas backdrop mode (`AutoChecker` / `Light` / `Dark`).
    #[must_use]
    pub const fn backdrop_mode(&self) -> MediaBackdropMode {
        self.backdrop_mode
    }

    /// Returns the last observed disk byte length of the image file, if readable.
    #[must_use]
    pub const fn file_len(&self) -> Option<u64> {
        self.file_len
    }

    /// Returns the last decoded intrinsic pixel dimensions `(width, height)`, if loaded.
    #[must_use]
    pub const fn dimensions(&self) -> Option<(u32, u32)> {
        self.last_dimensions
    }

    /// Returns whether the loaded image contains any pixel with `alpha < 255`.
    #[must_use]
    pub const fn has_transparency(&self) -> Option<bool> {
        self.last_has_transparency
    }

    /// Returns the detected uppercase raster image format label (`PNG`/`JPEG`/`WEBP`/`GIF`/`BMP`/`ICO`).
    #[must_use]
    pub const fn format_label(&self) -> Option<&'static str> {
        self.last_format_label
    }

    /// Returns the last decode error recorded during rendering, if any.
    #[must_use]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Returns whether the workspace reported that the backing image file was deleted from disk.
    #[must_use]
    pub const fn is_deleted_from_disk(&self) -> bool {
        self.deleted_from_disk
    }

    /// Returns the four zoom toolbar focus handles in exact keyboard tab order:
    /// `[ZoomOut, ActualSize, ZoomIn, FitWidth]`.
    #[must_use]
    pub fn toolbar_focus_handles(&self) -> &[FocusHandle; 4] {
        &self.toolbar_focus_handles
    }

    /// Sets the fit-width-relative zoom factor (independent of any document transaction).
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

    /// Applies one discrete toolbar zoom action relative to `fit_scale`.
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

    /// Serializes zoom and scroll offsets into `WorkspaceSessionPaneViewState`.
    #[must_use]
    pub fn serialize_view_state(&self) -> WorkspaceSessionPaneViewState {
        let offset = self
            .pending_scroll_restore
            .unwrap_or_else(|| self.scroll_handle.offset());
        MediaViewState::image(self.zoom, f32::from(offset.x), f32::from(offset.y))
            .to_session_view_state()
    }

    /// Evicts cached GPUI image and tile assets so the next frame reloads from disk.
    pub fn reload_from_disk(&mut self, cx: &mut Context<Self>) {
        self.release_assets(cx);
        self.reload_gen = self.reload_gen.saturating_add(1);
        self.asset_key = ImageAssetKey::for_path(
            self.path.clone(),
            self.reload_gen,
            self.rotation.quarter_turns(),
        );
        self.file_len = self.asset_key.file_len;
        self.asset_guard = Some(ImageAssetRefGuard::acquire_view(self.asset_key.clone()));
        self.last_error = None;
        self.last_dimensions = None;
        self.last_has_transparency = None;
        self.last_notified_status = None;
        cx.notify();
    }

    /// Decrements the asset reference count via its RAII guard and removes GPUI cached image &
    /// tile assets only when no other view still references the same [`ImageAssetKey`].
    pub fn release_assets(&mut self, cx: &mut App) {
        if let Some(override_asset) = self.rotated_direct_override.take()
            && let Some(image) = override_asset.direct_image()
        {
            cx.drop_image(image, None);
        }
        self.direct_asset = None;
        self.release_asset_guard(cx);
    }

    /// Releases only the refcounted `ImageAssetKey` guard without discarding in-memory rotated pixels.
    pub(super) fn release_asset_guard(&mut self, cx: &mut App) {
        let Some(mut guard) = self.asset_guard.take() else {
            return;
        };
        if let Some(tile_ids) = guard.release_now() {
            cx.remove_asset::<ImagePreviewAssetLoader>(guard.key());
            for id in tile_ids {
                cx.remove_asset::<ImagePreviewTileLoader>(&ImagePreviewTileSource::cache_key(id));
            }
        }
    }

    /// Apply a new zoom factor around a pointer anchor and adjust scroll offset so the anchored pixel stays put.
    ///
    /// Use `self.last_dimensions` cached during rendering instead of `window.use_asset`: GPUI's `use_asset`
    /// may only be called during `prepaint`/`paint`; calling it in an input event handler triggers a `current_view` panic.
    fn apply_anchored_zoom(
        &mut self,
        next_zoom: f32,
        pointer: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if (next_zoom - self.zoom).abs() <= f32::EPSILON {
            return;
        }
        let viewport = self.scroll_handle.bounds();
        if viewport.size.width > px(1.0)
            && let Some((width, height)) = self.last_dimensions
        {
            let fit_height = should_fit_image_height(width, height);
            let old_layout = compute_fit_stage_layout(
                f32::from(viewport.size.width),
                f32::from(viewport.size.height),
                width,
                height,
                0.0,
                fit_height,
                self.zoom,
            );
            let new_layout = compute_fit_stage_layout(
                f32::from(viewport.size.width),
                f32::from(viewport.size.height),
                width,
                height,
                0.0,
                fit_height,
                next_zoom,
            );
            let offset = media_offset_after_anchored_zoom(AnchoredZoomParams {
                current_offset: self.scroll_handle.offset(),
                pointer,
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

    fn on_scroll_wheel(
        &mut self,
        event: &gpui::ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !(event.modifiers.control || event.modifiers.platform) {
            return;
        }
        if let Some(factor) = wheel_zoom_factor(event, px(28.0)) {
            let max_zoom = media_max_zoom_for_fit_scale(self.last_fit_scale);
            let next_zoom = (self.zoom * factor).clamp(MEDIA_MIN_ZOOM, max_zoom);
            self.apply_anchored_zoom(next_zoom, event.position, cx);
        }
        cx.stop_propagation();
    }

    /// Handle trackpad pinch gestures, continuously zooming the image preview around the gesture location.
    fn on_pinch(&mut self, event: &gpui::PinchEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(factor) = pinch_zoom_factor(event) {
            let max_zoom = media_max_zoom_for_fit_scale(self.last_fit_scale);
            let next_zoom = (self.zoom * factor).clamp(MEDIA_MIN_ZOOM, max_zoom);
            self.apply_anchored_zoom(next_zoom, event.position, cx);
        }
        cx.stop_propagation();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.alt {
            return;
        }
        let key = event.keystroke.key.as_str();
        if let Some(next_zoom) = media_zoom_for_key_with_fit(self.zoom, key, self.last_fit_scale) {
            self.zoom = next_zoom;
            self.last_actual_scale = self.last_fit_scale * self.zoom;
            if key == "0" {
                self.scroll_handle.set_offset(point(px(0.0), px(0.0)));
            }
            cx.notify();
            cx.stop_propagation();
        }
    }
}

impl Focusable for ImagePreviewView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

pub(crate) fn current_theme(cx: &App) -> Arc<Theme> {
    cx.try_global::<ThemeManager>()
        .map(ThemeManager::current_arc)
        .unwrap_or_else(|| Arc::new(Theme::paper_light()))
}
