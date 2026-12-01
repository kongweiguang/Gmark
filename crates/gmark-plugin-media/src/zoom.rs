// @author kongweiguang

//! Shared zoom math, viewport fitting, and pointer-anchored wheel scrolling for media previews.
//!
//! Zoom is expressed relative to "fit available width" (`1.0 == fit width`) so resizing a
//! pane keeps images naturally legible while preserving independent per-view zoom state.

use gpui::{Bounds, Pixels, Point, Size, point, px};

/// Minimum zoom multiplier relative to fit-width.
pub const MEDIA_MIN_ZOOM: f32 = 0.25;
/// Maximum zoom multiplier relative to fit-width.
pub const MEDIA_MAX_ZOOM: f32 = 8.0;
/// Viewport padding around the centered media stage in logical pixels.
pub const MEDIA_PREVIEW_PADDING: f32 = 24.0;
/// Incremental actual-scale step applied by toolbar zoom in/out controls.
const MEDIA_ZOOM_STEP: f32 = 0.1;

/// Discrete toolbar and keyboard zoom actions shared by image and SVG preview views.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaZoomAction {
    ZoomOut,
    ActualSize,
    ZoomIn,
    FitWidth,
}

/// Computes the next zoom factor after a Ctrl/Cmd + wheel gesture.
#[must_use]
pub fn media_zoom_after_wheel(current: f32, delta_y: Pixels) -> f32 {
    (current - f32::from(delta_y) / 700.0).clamp(MEDIA_MIN_ZOOM, MEDIA_MAX_ZOOM)
}

/// Computes the next zoom factor for a discrete toolbar action relative to `fit_scale`.
///
/// `ActualSize` targets `100%` of intrinsic pixel dimensions (`1.0 / fit_scale`), while
/// `FitWidth` always returns `1.0`.
#[must_use]
pub fn media_zoom_for_action(current: f32, fit_scale: f32, action: MediaZoomAction) -> f32 {
    let fit_scale = fit_scale.max(f32::EPSILON);
    let zoom = match action {
        MediaZoomAction::ZoomOut => (current * fit_scale - MEDIA_ZOOM_STEP) / fit_scale,
        MediaZoomAction::ActualSize => 1.0 / fit_scale,
        MediaZoomAction::ZoomIn => (current * fit_scale + MEDIA_ZOOM_STEP) / fit_scale,
        MediaZoomAction::FitWidth => 1.0,
    };
    zoom.clamp(MEDIA_MIN_ZOOM, MEDIA_MAX_ZOOM)
}

/// Computes the next zoom factor for a keyboard zoom shortcut (`+`/`=`, `-`, `0`).
#[must_use]
pub fn media_zoom_for_key(current: f32, key: &str) -> Option<f32> {
    let next = match key {
        "+" | "=" => Some(current * 1.1),
        "-" => Some(current / 1.1),
        "0" => Some(1.0),
        _ => None,
    };
    next.map(|value| value.clamp(MEDIA_MIN_ZOOM, MEDIA_MAX_ZOOM))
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
    let inner_width = (viewport_width - MEDIA_PREVIEW_PADDING * 2.0).max(1.0);
    let canvas_left =
        |width: f32| viewport_left + MEDIA_PREVIEW_PADDING + ((inner_width - width).max(0.0) / 2.0);

    let old_origin_x = canvas_left(params.old_canvas_width) + f32::from(params.current_offset.x);
    let old_origin_y = viewport_top + MEDIA_PREVIEW_PADDING + f32::from(params.current_offset.y);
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
    let next_y = (f32::from(params.pointer.y)
        - (viewport_top + MEDIA_PREVIEW_PADDING)
        - image_y * params.new_scale)
        .min(0.0);
    point(px(next_x), px(next_y))
}

/// Derived layout geometry for one media preview render frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaStageLayout {
    pub fitted_width: f32,
    pub fit_scale: f32,
    pub canvas_width: f32,
    pub actual_scale: f32,
    pub center_canvas: bool,
}

/// Computes stage dimensions and actual pixel scale for an image of `intrinsic_width` inside `viewport_width`.
#[must_use]
pub fn compute_stage_layout(
    viewport_width: f32,
    intrinsic_width: u32,
    zoom: f32,
) -> MediaStageLayout {
    let intrinsic_width = (intrinsic_width.max(1)) as f32;
    let inner_width = (viewport_width - MEDIA_PREVIEW_PADDING * 2.0).max(1.0);
    let fitted_width = inner_width.min(intrinsic_width);
    let fit_scale = fitted_width / intrinsic_width;
    let clamped_zoom = zoom.clamp(MEDIA_MIN_ZOOM, MEDIA_MAX_ZOOM);
    let canvas_width = (fitted_width * clamped_zoom).max(1.0);
    let actual_scale = canvas_width / intrinsic_width;
    MediaStageLayout {
        fitted_width,
        fit_scale,
        canvas_width,
        actual_scale,
        center_canvas: canvas_width <= inner_width,
    }
}
