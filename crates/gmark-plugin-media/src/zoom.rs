// @author kongweiguang

//! Shared zoom math, viewport fitting, and pointer-anchored wheel scrolling for media previews.
//!
//! Zoom is expressed relative to "fit available width" (`1.0 == fit width`) so resizing a
//! pane keeps images naturally legible while preserving independent per-view zoom state.

use gmark_ui::zoom_gesture::{pinch_zoom_factor_from_delta, wheel_zoom_factor_from_pixels};
use gpui::{Bounds, Pixels, Point, Size, point, px};

/// Minimum zoom multiplier relative to fit-width.
pub const MEDIA_MIN_ZOOM: f32 = 0.25;
/// Baseline maximum zoom multiplier relative to fit-width (for images whose `fit_scale == 1.0`).
pub const MEDIA_MAX_ZOOM: f32 = 8.0;
/// Maximum actual pixel scale (`800%`) guaranteed reachable even for huge images with small `fit_scale`.
pub const MEDIA_MAX_ACTUAL_SCALE: f32 = 8.0;
/// Viewport padding around the centered media stage in logical pixels.
pub const MEDIA_PREVIEW_PADDING: f32 = 24.0;
/// Reserved top safe-area height for the right-aligned zoom toolbar band.
///
/// Keeping the zoom toolbar in a dedicated non-overlapping top band guarantees
/// SVG and raster content is never occluded in Fit, 100%, or zoomed states.
pub const MEDIA_TOOLBAR_SAFE_HEIGHT: f32 = 52.0;
/// Aspect ratio threshold above which very tall raster strips fit width rather than height.
const TALL_IMAGE_ASPECT_THRESHOLD: u32 = 3;
/// Incremental actual-scale step applied by toolbar zoom in/out controls.
const MEDIA_ZOOM_STEP: f32 = 0.1;

/// Returns the upper zoom multiplier bound for a given `fit_scale` so both `100%` actual size
/// and `800%` (`MEDIA_MAX_ACTUAL_SCALE`) remain reachable on large images where `fit_scale < 0.125`.
#[must_use]
pub fn media_max_zoom_for_fit_scale(fit_scale: f32) -> f32 {
    let safe_fit = fit_scale.max(f32::EPSILON);
    MEDIA_MAX_ZOOM.max(MEDIA_MAX_ACTUAL_SCALE / safe_fit)
}

/// Discrete toolbar and keyboard zoom actions shared by image and SVG preview views.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaZoomAction {
    ZoomOut,
    ActualSize,
    ZoomIn,
    FitWidth,
}

/// Computes the next zoom factor after a Ctrl/Cmd + wheel gesture (at baseline `fit_scale == 1.0`).
#[must_use]
pub fn media_zoom_after_wheel(current: f32, delta_y: Pixels) -> f32 {
    media_zoom_after_wheel_with_fit(current, delta_y, 1.0)
}

/// Compute the zoom factor for `Ctrl`/`Cmd` + wheel, bounded by the upper limit corresponding to `fit_scale`.
///
/// GPUI produces positive `delta_y` when scrolling up on Windows and macOS (`> 0` zooms in, `< 0` zooms out);
/// symmetric exponential scaling keeps direction and step size fully consistent with JSON Graph, PDF, and the large-image popup.
#[must_use]
pub fn media_zoom_after_wheel_with_fit(current: f32, delta_y: Pixels, fit_scale: f32) -> f32 {
    let Some(factor) = wheel_zoom_factor_from_pixels(delta_y) else {
        return current;
    };
    let max_zoom = media_max_zoom_for_fit_scale(fit_scale);
    (current * factor).clamp(MEDIA_MIN_ZOOM, max_zoom)
}

/// Compute the zoom factor after a trackpad pinch gesture (capped against a base `fit_scale == 1.0`).
#[must_use]
pub fn media_zoom_after_pinch(current: f32, pinch_delta: f32) -> f32 {
    media_zoom_after_pinch_with_fit(current, pinch_delta, 1.0)
}

/// Compute the zoom factor after a trackpad pinch gesture, bounded by the effective upper limit from `fit_scale`.
///
/// `PinchEvent.delta` is the relative factor delta (`scale_delta - 1.0`); scaling by `current * (1 + delta)`
/// follows exact trackpad/touchpad gesture ratios 1:1 across successive frames, with a protective clamp on per-frame factor.
#[must_use]
pub fn media_zoom_after_pinch_with_fit(current: f32, pinch_delta: f32, fit_scale: f32) -> f32 {
    let Some(factor) = pinch_zoom_factor_from_delta(pinch_delta) else {
        return current;
    };
    let max_zoom = media_max_zoom_for_fit_scale(fit_scale);
    (current * factor).clamp(MEDIA_MIN_ZOOM, max_zoom)
}

/// Computes the next zoom factor for a discrete toolbar action relative to `fit_scale`.
///
/// `ActualSize` targets `100%` of intrinsic pixel dimensions (`1.0 / fit_scale`), while
/// `FitWidth` always returns `1.0`.
#[must_use]
pub fn media_zoom_for_action(current: f32, fit_scale: f32, action: MediaZoomAction) -> f32 {
    let fit_scale = fit_scale.max(f32::EPSILON);
    let max_zoom = media_max_zoom_for_fit_scale(fit_scale);
    let zoom = match action {
        MediaZoomAction::ZoomOut => (current * fit_scale - MEDIA_ZOOM_STEP) / fit_scale,
        MediaZoomAction::ActualSize => 1.0 / fit_scale,
        MediaZoomAction::ZoomIn => (current * fit_scale + MEDIA_ZOOM_STEP) / fit_scale,
        MediaZoomAction::FitWidth => 1.0,
    };
    zoom.clamp(MEDIA_MIN_ZOOM, max_zoom)
}

/// Computes the next zoom factor for a keyboard zoom shortcut (`+`/`=`, `-`, `0`).
#[must_use]
pub fn media_zoom_for_key(current: f32, key: &str) -> Option<f32> {
    media_zoom_for_key_with_fit(current, key, 1.0)
}

/// Computes the next zoom factor for a keyboard zoom shortcut respecting `fit_scale`'s upper bound.
#[must_use]
pub fn media_zoom_for_key_with_fit(current: f32, key: &str, fit_scale: f32) -> Option<f32> {
    let max_zoom = media_max_zoom_for_fit_scale(fit_scale);
    let next = match key {
        "+" | "=" => Some(current * 1.1),
        "-" => Some(current / 1.1),
        "0" => Some(1.0),
        _ => None,
    };
    next.map(|value| value.clamp(MEDIA_MIN_ZOOM, max_zoom))
}

/// Inputs describing a pointer-anchored zoom transition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnchoredZoomParams {
    pub current_offset: Point<Pixels>,
    pub pointer: Point<Pixels>,
    pub viewport: Bounds<Pixels>,
    pub image_size: Size<f32>,
    pub old_canvas_width: f32,
    pub old_scale: f32,
    pub new_canvas_width: f32,
    pub new_scale: f32,
}

/// Computes the updated scroll offset so the pixel under `pointer` remains stationary during zoom.
///
/// Maps the pointer back to intrinsic image coordinates before projecting into the new
/// canvas scale, preventing horizontal jumps when crossing the viewport centering threshold.
#[must_use]
pub fn media_offset_after_anchored_zoom(params: AnchoredZoomParams) -> Point<Pixels> {
    let viewport_left = f32::from(params.viewport.left());
    let viewport_top = f32::from(params.viewport.top());
    let viewport_width = f32::from(params.viewport.size.width);
    let viewport_height = f32::from(params.viewport.size.height);
    let inner_width = (viewport_width - MEDIA_PREVIEW_PADDING * 2.0).max(1.0);
    let inner_height = (viewport_height - MEDIA_PREVIEW_PADDING * 2.0).max(1.0);
    let canvas_left =
        |width: f32| viewport_left + MEDIA_PREVIEW_PADDING + ((inner_width - width).max(0.0) / 2.0);
    let canvas_top = |height: f32| {
        viewport_top + MEDIA_PREVIEW_PADDING + ((inner_height - height).max(0.0) / 2.0)
    };

    let old_canvas_height = params.image_size.height * params.old_scale;
    let new_canvas_height = params.image_size.height * params.new_scale;
    let old_origin_x = canvas_left(params.old_canvas_width) + f32::from(params.current_offset.x);
    let old_origin_y = canvas_top(old_canvas_height) + f32::from(params.current_offset.y);
    let image_x = ((f32::from(params.pointer.x) - old_origin_x)
        / params.old_scale.max(f32::EPSILON))
    .clamp(0.0, params.image_size.width);
    let image_y = ((f32::from(params.pointer.y) - old_origin_y)
        / params.old_scale.max(f32::EPSILON))
    .clamp(0.0, params.image_size.height);
    let next_x = (f32::from(params.pointer.x)
        - canvas_left(params.new_canvas_width)
        - image_x * params.new_scale)
        .min(0.0);
    let next_y =
        (f32::from(params.pointer.y) - canvas_top(new_canvas_height) - image_y * params.new_scale)
            .min(0.0);
    point(px(next_x), px(next_y))
}

/// Derived layout geometry for one media preview render frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaStageLayout {
    pub fitted_width: f32,
    pub fit_scale: f32,
    pub canvas_width: f32,
    pub canvas_height: f32,
    pub actual_scale: f32,
    pub center_canvas: bool,
    pub center_canvas_vertically: bool,
}

/// Computes stage dimensions and actual pixel scale for an image of `intrinsic_width` inside `viewport_width`.
#[must_use]
pub fn compute_stage_layout(
    viewport_width: f32,
    intrinsic_width: u32,
    zoom: f32,
) -> MediaStageLayout {
    compute_fit_stage_layout(
        viewport_width,
        f32::MAX,
        intrinsic_width,
        1,
        0.0,
        false,
        zoom,
    )
}

/// Returns whether a raster image should fit both width and safe viewport height in Fit mode.
///
/// Normal photos and diagrams fit both axes so the entire image is visible below the toolbar;
/// ultra-tall scrolling strips (height > 3× width, e.g. full-page screenshots) fit width so
/// they stay legible and vertically scrollable.
#[must_use]
pub const fn should_fit_image_height(intrinsic_width: u32, intrinsic_height: u32) -> bool {
    intrinsic_height <= intrinsic_width.saturating_mul(TALL_IMAGE_ASPECT_THRESHOLD)
}

/// Computes stage dimensions inside a scrollable viewport, optionally fitting both width and
/// height after reserving `top_safe_inset` and symmetric [`MEDIA_PREVIEW_PADDING`].
#[must_use]
pub fn compute_fit_stage_layout(
    viewport_width: f32,
    viewport_height: f32,
    intrinsic_width: u32,
    intrinsic_height: u32,
    top_safe_inset: f32,
    fit_height: bool,
    zoom: f32,
) -> MediaStageLayout {
    let intrinsic_w = (intrinsic_width.max(1)) as f32;
    let intrinsic_h = (intrinsic_height.max(1)) as f32;
    let inner_width = (viewport_width - MEDIA_PREVIEW_PADDING * 2.0).max(1.0);
    let width_fit = (inner_width / intrinsic_w).min(1.0);
    let fit_scale = if fit_height && viewport_height.is_finite() {
        let inner_height =
            (viewport_height - top_safe_inset.max(0.0) - MEDIA_PREVIEW_PADDING * 2.0).max(1.0);
        let height_fit = (inner_height / intrinsic_h).min(1.0);
        width_fit.min(height_fit)
    } else {
        width_fit
    };
    let fitted_width = (intrinsic_w * fit_scale).max(1.0);
    let clamped_zoom = zoom.clamp(MEDIA_MIN_ZOOM, media_max_zoom_for_fit_scale(fit_scale));
    let canvas_width = (fitted_width * clamped_zoom).max(1.0);
    let actual_scale = canvas_width / intrinsic_w;
    let canvas_height = (intrinsic_h * actual_scale).max(1.0);
    let inner_height = if viewport_height.is_finite() {
        (viewport_height - top_safe_inset.max(0.0) - MEDIA_PREVIEW_PADDING * 2.0).max(1.0)
    } else {
        f32::MAX
    };
    MediaStageLayout {
        fitted_width,
        fit_scale,
        canvas_width,
        canvas_height,
        actual_scale,
        center_canvas: canvas_width <= inner_width,
        center_canvas_vertically: viewport_height.is_finite() && canvas_height <= inner_height,
    }
}

/// Computes stage dimensions for a full media pane of `(pane_width, pane_height)` by reserving
/// [`MEDIA_TOOLBAR_SAFE_HEIGHT`] for the top toolbar band before fitting the canvas.
#[must_use]
pub fn compute_stage_layout_in_safe_viewport(
    pane_width: f32,
    pane_height: f32,
    intrinsic_width: u32,
    intrinsic_height: u32,
    fit_height: bool,
    zoom: f32,
) -> MediaStageLayout {
    compute_fit_stage_layout(
        pane_width,
        pane_height,
        intrinsic_width,
        intrinsic_height,
        MEDIA_TOOLBAR_SAFE_HEIGHT,
        fit_height,
        zoom,
    )
}
