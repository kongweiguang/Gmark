// @author kongweiguang

//! Standalone read-only raster `ImagePreviewView` (PNG/JPG/JPEG/GIF/WEBP/BMP).
//!
//! Owns independent per-view zoom and scroll state without creating any document lease
//! or transaction. Renders `gmark_ui::transparency_backdrop_canvas` strictly when
//! decoded pixels contain `alpha < 255`, leaving opaque photos completely borderless.

mod canvas;
mod commands;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gmark_config::WorkspaceSessionPaneViewState;
use gmark_ui::theme::{Theme, ThemeManager};
use gmark_plugin_sdk::PaneItemId;
use gpui::{prelude::FluentBuilder as _, *};

use crate::actions::MediaHostHooks;
use crate::i18n::current_strings;
use crate::image_decode::{
    ImagePreviewAssetLoader, ImagePreviewTileLoader, ImagePreviewTileSource,
    image_format_label_from_path,
};
use crate::image_toolbar::{
    ZoomToolbarProps, render_viewport_bounds_probe, render_zoom_toolbar,
};
use crate::view_state::{MediaViewKind, MediaViewState, sanitize_zoom};
use crate::zoom::{
    AnchoredZoomParams, MEDIA_PREVIEW_PADDING, MEDIA_TOOLBAR_SAFE_HEIGHT, MediaZoomAction,
    compute_fit_stage_layout, media_offset_after_anchored_zoom, media_zoom_after_wheel,
    media_zoom_for_action, media_zoom_for_key, should_fit_image_height,
};

use canvas::{render_image_message, render_tiled_image_canvas};

/// Read-only GPUI view displaying a local raster image with bounded tiling and independent zoom.
pub struct ImagePreviewView {
    item_id: PaneItemId,
    path: PathBuf,
    hooks: MediaHostHooks,
    zoom: f32,
    scroll_handle: ScrollHandle,
    pending_scroll_restore: Option<Point<Pixels>>,
    focus_handle: FocusHandle,
    toolbar_focus_handles: [FocusHandle; 4],
    tracked_tile_ids: Vec<u64>,
    last_dimensions: Option<(u32, u32)>,
    last_has_transparency: Option<bool>,
    last_format_label: Option<&'static str>,
    last_error: Option<String>,
    deleted_from_disk: bool,
    last_fit_scale: f32,
    last_actual_scale: f32,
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
        Self {
            item_id,
            path,
            hooks,
            zoom: sanitize_zoom(restored.zoom),
            scroll_handle: ScrollHandle::new(),
            pending_scroll_restore,
            focus_handle: cx.focus_handle(),
            toolbar_focus_handles: std::array::from_fn(|_| cx.focus_handle()),
            tracked_tile_ids: Vec::new(),
            last_dimensions: None,
            last_has_transparency: None,
            last_format_label: format_label,
            last_error: None,
            deleted_from_disk: false,
            last_fit_scale: 1.0,
            last_actual_scale: sanitize_zoom(restored.zoom),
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

    /// Returns the detected uppercase raster image format label (`PNG`/`JPEG`/`WEBP`/`GIF`/`BMP`).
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
        self.zoom = sanitize_zoom(zoom);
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
        self.last_error = None;
        self.last_dimensions = None;
        self.last_has_transparency = None;
        cx.notify();
    }

    /// Removes the image source and every tracked tile key from GPUI's global asset cache.
    pub fn release_assets(&mut self, cx: &mut App) {
        cx.remove_asset::<ImagePreviewAssetLoader>(&self.path);
        for id in self.tracked_tile_ids.drain(..) {
            cx.remove_asset::<ImagePreviewTileLoader>(&ImagePreviewTileSource::cache_key(id));
        }
    }

    fn on_scroll_wheel(
        &mut self,
        event: &gpui::ScrollEvent,
        window: &mut Window,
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
                && let Some(Ok(asset)) = window.use_asset::<ImagePreviewAssetLoader>(&self.path, cx)
            {
                let fit_height = should_fit_image_height(asset.width, asset.height);
                let old_layout = compute_fit_stage_layout(
                    f32::from(viewport.size.width),
                    f32::from(viewport.size.height),
                    asset.width,
                    asset.height,
                    0.0,
                    fit_height,
                    self.zoom,
                );
                let new_layout = compute_fit_stage_layout(
                    f32::from(viewport.size.width),
                    f32::from(viewport.size.height),
                    asset.width,
                    asset.height,
                    0.0,
                    fit_height,
                    next_zoom,
                );
                let offset = media_offset_after_anchored_zoom(AnchoredZoomParams {
                    current_offset: self.scroll_handle.offset(),
                    pointer: event.position,
                    viewport,
                    image_size: size(asset.width as f32, asset.height as f32),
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

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.alt {
            return;
        }
        let key = event.keystroke.key.as_str();
        if let Some(next_zoom) = media_zoom_for_key(self.zoom, key) {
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

impl Render for ImagePreviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = current_theme(cx);
        let strings = current_strings(cx);
        if let Some(offset) = self.pending_scroll_restore.take() {
            self.scroll_handle.set_offset(offset);
        }

        let asset = window.use_asset::<ImagePreviewAssetLoader>(&self.path, cx);
        let Some(asset) = asset else {
            return render_image_message(
                "image-preview-loading",
                strings.image_loading_without_alt.clone(),
                &theme,
                &self.focus_handle,
            );
        };
        let asset = match asset {
            Ok(asset) => asset,
            Err(error) => {
                self.last_error = Some(error.to_string());
                return render_image_message(
                    "image-preview-error",
                    format!("{}: {error}", strings.file_open_failed_title),
                    &theme,
                    &self.focus_handle,
                );
            }
        };

        self.last_error = None;
        self.last_dimensions = Some((asset.width, asset.height));
        self.last_has_transparency = Some(asset.has_transparency);
        if asset.format_label.is_some() {
            self.last_format_label = asset.format_label;
        }
        self.tracked_tile_ids = asset.tile_source_ids();

        let probed_viewport = self
            .observed_viewport
            .lock()
            .ok()
            .and_then(|guard| *guard)
            .filter(|(w, h)| *w > 1.0 && *h > 1.0);
        let viewport = self.scroll_handle.bounds().size;
        let fallback_viewport = window.viewport_size();
        let (viewport_width, viewport_height) = if let Some((w, h)) = probed_viewport {
            (w, h)
        } else {
            let w = if viewport.width > px(1.0) {
                f32::from(viewport.width)
            } else {
                f32::from(fallback_viewport.width)
            };
            let h = if viewport.height > px(1.0) {
                f32::from(viewport.height)
            } else {
                (f32::from(fallback_viewport.height) - MEDIA_TOOLBAR_SAFE_HEIGHT).max(1.0)
            };
            (w, h)
        };
        let fit_height = should_fit_image_height(asset.width, asset.height);
        let layout = compute_fit_stage_layout(
            viewport_width,
            viewport_height,
            asset.width,
            asset.height,
            0.0,
            fit_height,
            self.zoom,
        );
        self.last_fit_scale = layout.fit_scale;
        self.last_actual_scale = layout.actual_scale;

        let scroll_y = (-f32::from(self.scroll_handle.offset().y)).max(0.0);
        let canvas = render_tiled_image_canvas(
            &asset,
            layout.canvas_width,
            layout.actual_scale,
            scroll_y,
            viewport_height,
            &theme,
            cx,
        );

        let weak = cx.entity().downgrade();
        let fit_scale = layout.fit_scale;
        let on_zoom = Arc::new(
            move |action: MediaZoomAction, _window: &mut Window, cx: &mut App| {
                let _ = weak.update(cx, |view, cx| {
                    view.apply_zoom_action(action, fit_scale, cx);
                });
            },
        );
        let toolbar = render_zoom_toolbar(
            ZoomToolbarProps {
                toolbar_id: "image-preview-zoom-toolbar",
                zoom_out_id: "image-preview-zoom-out",
                actual_size_id: "image-preview-actual-size",
                zoom_in_id: "image-preview-zoom-in",
                fit_width_id: "image-preview-fit-width",
                focus_handles: &self.toolbar_focus_handles,
                actual_scale: layout.actual_scale,
                theme: &theme,
                strings: &strings,
                on_zoom,
                extra_action: None,
            },
            cx,
        );

        let bounds_probe =
            render_viewport_bounds_probe(Arc::clone(&self.observed_viewport), cx.weak_entity());

        div()
            .id("image-preview")
            .debug_selector(|| "image-preview".to_owned())
            .size_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme.colors.editor_background)
            .tab_index(0)
            .track_focus(&self.focus_handle)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus_handle, cx);
                }),
            )
            .on_key_down(cx.listener(Self::on_key_down))
            .child(toolbar)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .overflow_hidden()
                    .child(bounds_probe)
                    .child(
                        div()
                            .id("image-preview-scroll")
                            .debug_selector(|| "image-preview-scroll".to_owned())
                            .size_full()
                            .overflow_scroll()
                            .track_scroll(&self.scroll_handle)
                            .scrollbar_width(px(theme.dimensions.scrollbar_width))
                            .on_scroll(cx.listener(Self::on_scroll_wheel))
                            .child(
                                div()
                                    .id("image-preview-viewport")
                                    .debug_selector(|| "image-preview-viewport".to_owned())
                                    .w_full()
                                    .min_h(px(viewport_height.max(1.0)))
                                    .p(px(MEDIA_PREVIEW_PADDING))
                                    .flex()
                                    .when(layout.center_canvas_vertically, |this| {
                                        this.items_center()
                                    })
                                    .when(!layout.center_canvas_vertically, |this| {
                                        this.items_start()
                                    })
                                    .when(layout.center_canvas, |this| this.justify_center())
                                    .child(canvas),
                            ),
                    ),
            )
            .into_any_element()
    }
}

pub(crate) fn current_theme(cx: &App) -> Arc<Theme> {
    cx.try_global::<ThemeManager>()
        .map(ThemeManager::current_arc)
        .unwrap_or_else(|| Arc::new(Theme::paper_light()))
}
