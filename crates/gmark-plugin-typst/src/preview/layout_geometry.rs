// @author kongweiguang

//! Shared geometry constants, fit modes, page rectangles, and scrollbar math for Typst layout.

use gmark_typst::TypstPageMeta;
use serde::{Deserialize, Serialize};

/// Outer margin around the continuous page column in logical pixels.
pub const PAGE_MARGIN: f32 = 24.0;
/// Vertical gap between consecutive pages in logical pixels.
pub const PAGE_GAP: f32 = 16.0;
/// Conversion factor from Typst points (`72 pt/in`) to logical pixels (`96 lpx/in`).
pub const PT_TO_LPX: f32 = 96.0 / 72.0;
/// Minimum supported logical zoom factor (25%).
pub const MIN_ZOOM: f32 = 0.25;
/// Maximum supported logical zoom factor (400%).
pub const MAX_ZOOM: f32 = 4.0;
/// Resting visual width of the vertical scrollbar thumb in logical pixels.
pub const SCROLLBAR_WIDTH: f32 = 6.0;
/// Hovered/active visual width of the vertical scrollbar thumb in logical pixels.
pub const SCROLLBAR_ACTIVE_WIDTH: f32 = 8.0;
/// Margin between scrollbar track and viewport edges in logical pixels.
pub const SCROLLBAR_MARGIN: f32 = 4.0;
/// Minimum vertical scrollbar thumb length in logical pixels.
pub const SCROLLBAR_MIN_THUMB: f32 = 28.0;
/// Pointer hit-test strip width along the right edge of the viewport in logical pixels.
pub const SCROLLBAR_HIT_WIDTH: f32 = 16.0;

pub(super) const FIT_WIDTH_SMALL_PAGE_THRESHOLD: f32 = 1.5;
pub(super) const FIT_WIDTH_SMALL_PAGE_CLAMP: f32 = 1.25;

/// Standard discrete zoom presets cycled by toolbar buttons and keyboard shortcuts.
pub const ZOOM_STEPS: &[f32] = &[
    0.25, 0.33, 0.5, 0.67, 0.75, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0,
];

/// Viewport scaling strategy for the Typst preview canvas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypstFitMode {
    /// Fit pages to the viewport width (clamping tiny pages to 125%).
    #[default]
    Width,
    /// Fit the active page completely inside the viewport horizontally and vertically.
    Page,
    /// Explicit user-chosen zoom factor.
    Manual,
}

/// Laid-out page rectangle in document logical-pixel coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageLayoutRect {
    pub x: f32,
    pub y: f64,
    pub width: f32,
    pub height: f32,
}

/// Viewport-relative geometry for the interactive vertical scrollbar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollbarGeometry {
    pub track_top: f32,
    pub track_height: f32,
    pub thumb_top: f32,
    pub thumb_height: f32,
    pub hit_left: f32,
}

impl ScrollbarGeometry {
    /// Returns `true` when `(local_x, local_y)` falls within the vertical scrollbar hit strip.
    #[must_use]
    pub fn hit_track(&self, local_x: f32, local_y: f32) -> bool {
        local_x >= self.hit_left
            && local_y >= self.track_top
            && local_y <= self.track_top + self.track_height
    }

    /// Returns `true` when `(local_x, local_y)` directly hits the draggable thumb.
    #[must_use]
    pub fn hit_thumb(&self, local_x: f32, local_y: f32) -> bool {
        local_x >= self.hit_left
            && local_y >= self.thumb_top
            && local_y <= self.thumb_top + self.thumb_height
    }

    /// Maps a desired viewport-relative thumb top position into a clamped document `scroll_y`.
    #[must_use]
    pub fn scroll_y_for_thumb_top(&self, thumb_top: f32, max_scroll_y: f64) -> f64 {
        let travel = (self.track_height - self.thumb_height).max(1.0);
        let ratio = ((thumb_top - self.track_top) / travel).clamp(0.0, 1.0);
        f64::from(ratio) * max_scroll_y.max(0.0)
    }
}

pub(super) fn page_width_lpx(meta: &TypstPageMeta, zoom: f32) -> f32 {
    (meta.width_pt.max(1.0) * PT_TO_LPX * zoom).max(1.0)
}

pub(super) fn page_height_lpx(meta: &TypstPageMeta, zoom: f32) -> f32 {
    (meta.height_pt.max(1.0) * PT_TO_LPX * zoom).max(1.0)
}

pub(super) fn clamp_zoom(zoom: f32) -> f32 {
    if zoom.is_finite() && zoom > 0.0 {
        zoom.clamp(MIN_ZOOM, MAX_ZOOM)
    } else {
        1.0
    }
}

pub(super) fn sanitize_dpr(device_scale: f32) -> f32 {
    if device_scale.is_finite() && device_scale > 0.25 {
        device_scale
    } else {
        1.0
    }
}

pub(super) fn compute_fit_width_zoom(pages: &[TypstPageMeta], viewport_w: f32) -> Option<f32> {
    if pages.is_empty() || viewport_w <= 2.0 * PAGE_MARGIN {
        return None;
    }
    let avail_w = (viewport_w - 2.0 * PAGE_MARGIN).max(32.0);
    let ref_w = pages
        .iter()
        .map(|p| p.width_pt)
        .fold(0.0_f32, f32::max)
        .max(1.0);
    let raw = avail_w / (ref_w * PT_TO_LPX);
    Some(clamp_zoom(if raw > FIT_WIDTH_SMALL_PAGE_THRESHOLD {
        FIT_WIDTH_SMALL_PAGE_CLAMP
    } else {
        raw
    }))
}

pub(super) fn compute_fit_page_zoom(
    page: &TypstPageMeta,
    viewport_w: f32,
    viewport_h: f32,
) -> Option<f32> {
    if viewport_w <= 2.0 * PAGE_MARGIN || viewport_h <= 2.0 * PAGE_MARGIN {
        return None;
    }
    let width = (viewport_w - 2.0 * PAGE_MARGIN).max(32.0);
    let height = (viewport_h - 2.0 * PAGE_MARGIN).max(32.0);
    Some(clamp_zoom(
        (width / (page.width_pt.max(1.0) * PT_TO_LPX))
            .min(height / (page.height_pt.max(1.0) * PT_TO_LPX)),
    ))
}

pub(super) fn compute_scrollbar_geometry(
    viewport_w: f32,
    viewport_h: f32,
    total_height: f64,
    scroll_y: f64,
    max_scroll_y: f64,
) -> Option<ScrollbarGeometry> {
    let view_h = f64::from(viewport_h);
    if total_height <= view_h + 1.0
        || viewport_h <= SCROLLBAR_MIN_THUMB
        || viewport_w <= SCROLLBAR_HIT_WIDTH
    {
        return None;
    }
    let track_h = (view_h - f64::from(SCROLLBAR_MARGIN * 2.0)).max(1.0);
    let thumb_h =
        ((view_h / total_height) * track_h).clamp(f64::from(SCROLLBAR_MIN_THUMB), track_h);
    let ratio = (scroll_y / max_scroll_y.max(1.0)).clamp(0.0, 1.0);
    let thumb_top = SCROLLBAR_MARGIN + ((track_h - thumb_h) * ratio) as f32;
    Some(ScrollbarGeometry {
        track_top: SCROLLBAR_MARGIN,
        track_height: track_h as f32,
        thumb_top,
        thumb_height: thumb_h as f32,
        hit_left: (viewport_w - SCROLLBAR_HIT_WIDTH).max(0.0),
    })
}
