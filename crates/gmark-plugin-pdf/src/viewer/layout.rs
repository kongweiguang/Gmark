// @author kongweiguang

//! Continuous vertical PDF page layout, O(log N) visibility queries, fit modes,
//! and cursor-anchored zoom geometry.

use std::ops::Range;

use gmark_ui::paged_canvas::{PageMetrics, PagedLayout};
use serde::{Deserialize, Serialize};

use crate::engine::PageSize;
use crate::engine::text::PageRect;

/// Outer margin around the continuous page column in logical pixels.
pub const PAGE_MARGIN: f32 = 24.0;
/// Vertical gap between consecutive pages in logical pixels.
pub const PAGE_GAP: f32 = 16.0;
/// Conversion factor from PDF points (72 pt/in) to logical pixels (96 lpx/in).
pub const PT_TO_LPX: f32 = 96.0 / 72.0;
/// Minimum supported logical zoom factor (25%).
pub const MIN_ZOOM: f32 = 0.25;
/// Maximum supported logical zoom factor (500%).
pub const MAX_ZOOM: f32 = 5.0;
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
const FIT_WIDTH_SMALL_PAGE_THRESHOLD: f32 = 1.5;
const FIT_WIDTH_SMALL_PAGE_CLAMP: f32 = 1.25;

/// Viewport-relative geometry for the interactive vertical scrollbar.
///
/// Shared between `canvas.rs` painting and `state_codec.rs` hit-testing / dragging so
/// visual thumb position and pointer interaction can never drift apart.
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

/// Standard discrete zoom presets cycled by toolbar buttons and Ctrl+= / Ctrl+-.
pub const ZOOM_STEPS: &[f32] = &[
    0.25, 0.33, 0.5, 0.67, 0.75, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0,
];

/// Viewport scaling strategy for the PDF reader.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitMode {
    /// Fit pages to the viewport width (clamping tiny pages to 125%).
    #[default]
    Width,
    /// Fit the active page completely inside the viewport both horizontally and vertically.
    Page,
    /// Explicit user-chosen zoom factor.
    Manual,
}

/// Laid-out page rectangle in document logical-pixel coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutRect {
    pub x: f32,
    pub y: f64,
    pub width: f32,
    pub height: f32,
}

/// Continuous vertical layout and scroll state for a multi-page PDF document.
///
/// The underlying prefix sums, total height, logarithmic hit testing, and visible-page clipping are uniformly delegated to `gmark_ui::paged_canvas::PagedLayout`,
/// so zoom changes do not require recomputing offsets for the whole table.
#[derive(Clone, Debug)]
pub struct PdfLayout {
    pages: Vec<PageSize>,
    paged: PagedLayout,
    viewport_w: f32,
    viewport_h: f32,
    zoom: f32,
    fit_mode: FitMode,
    scroll_x: f32,
    scroll_y: f64,
}

impl Default for PdfLayout {
    fn default() -> Self {
        Self::new()
    }
}

impl PdfLayout {
    /// Creates an empty layout positioned at the top-left in `FitMode::Width`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            pages: Vec::new(),
            paged: PagedLayout::new(Vec::new(), PAGE_GAP, PAGE_MARGIN),
            viewport_w: 0.0,
            viewport_h: 0.0,
            zoom: 1.0,
            fit_mode: FitMode::Width,
            scroll_x: 0.0,
            scroll_y: 0.0,
        }
    }

    /// Replaces the document's page size list and rebuilds prefix-sum offsets.
    pub fn set_pages(&mut self, pages: Vec<PageSize>) {
        let metrics = pages
            .iter()
            .map(|size| {
                PageMetrics::new(
                    size.width.max(1.0) * PT_TO_LPX,
                    size.height.max(1.0) * PT_TO_LPX,
                )
            })
            .collect();
        self.pages = pages;
        self.paged.set_pages(metrics);
        self.recompute_fit_zoom();
        self.clamp_scroll();
    }

    #[must_use]
    pub fn pages(&self) -> &[PageSize] {
        &self.pages
    }
    #[must_use]
    pub fn page_count(&self) -> u32 {
        u32::try_from(self.pages.len()).unwrap_or(u32::MAX)
    }
    #[must_use]
    pub const fn zoom(&self) -> f32 {
        self.zoom
    }
    #[must_use]
    pub const fn fit_mode(&self) -> FitMode {
        self.fit_mode
    }
    #[must_use]
    pub const fn scroll_x(&self) -> f32 {
        self.scroll_x
    }
    #[must_use]
    pub const fn scroll_y(&self) -> f64 {
        self.scroll_y
    }
    #[must_use]
    pub const fn viewport_size(&self) -> (f32, f32) {
        (self.viewport_w, self.viewport_h)
    }
    #[must_use]
    pub fn content_width(&self) -> f32 {
        self.viewport_w
            .max(self.paged.max_scaled_width(self.zoom) + 2.0 * PAGE_MARGIN)
    }
    #[must_use]
    pub fn total_height(&self) -> f64 {
        f64::from(self.paged.total_height(self.zoom))
    }
    #[must_use]
    pub fn max_scroll_x(&self) -> f32 {
        (self.content_width() - self.viewport_w).max(0.0)
    }
    #[must_use]
    pub fn max_scroll_y(&self) -> f64 {
        (self.total_height() - f64::from(self.viewport_h)).max(0.0)
    }

    /// Updates viewport dimensions; returns `true` when geometry or auto-fit zoom changed.
    ///
    /// Skips scroll-anchor re-projection when transitioning out of an uninitialized `(0, 0)`
    /// viewport so session restoration and split-pane forking never inherit a bogus offset shift.
    pub fn set_viewport(&mut self, width: f32, height: f32) -> bool {
        let width = if width.is_finite() {
            width.max(0.0)
        } else {
            0.0
        };
        let height = if height.is_finite() {
            height.max(0.0)
        } else {
            0.0
        };
        if (self.viewport_w - width).abs() < 0.5 && (self.viewport_h - height).abs() < 0.5 {
            return false;
        }
        let had_viewport = self.viewport_w > 1.0 && self.viewport_h > 1.0;
        let anchor = had_viewport.then(|| self.capture_scroll_anchor()).flatten();
        self.viewport_w = width;
        self.viewport_h = height;
        let prev_zoom = self.zoom;
        self.recompute_fit_zoom();
        if (self.zoom - prev_zoom).abs() > 1e-4 && had_viewport {
            self.restore_scroll_anchor(anchor);
        }
        self.clamp_scroll();
        true
    }

    /// Computes viewport-relative vertical scrollbar track and thumb geometry, or `None` when not scrollable.
    #[must_use]
    pub fn scrollbar_geometry(&self) -> Option<ScrollbarGeometry> {
        let view_h = f64::from(self.viewport_h);
        let total_h = self.total_height();
        if total_h <= view_h + 1.0
            || self.viewport_h <= SCROLLBAR_MIN_THUMB
            || self.viewport_w <= SCROLLBAR_HIT_WIDTH
        {
            return None;
        }
        let track_h = (view_h - f64::from(SCROLLBAR_MARGIN * 2.0)).max(1.0);
        let thumb_h = ((view_h / total_h) * track_h).clamp(f64::from(SCROLLBAR_MIN_THUMB), track_h);
        let ratio = (self.scroll_y / self.max_scroll_y().max(1.0)).clamp(0.0, 1.0);
        let thumb_top = SCROLLBAR_MARGIN + ((track_h - thumb_h) * ratio) as f32;
        Some(ScrollbarGeometry {
            track_top: SCROLLBAR_MARGIN,
            track_height: track_h as f32,
            thumb_top,
            thumb_height: thumb_h as f32,
            hit_left: (self.viewport_w - SCROLLBAR_HIT_WIDTH).max(0.0),
        })
    }

    /// Applies an explicit fit mode while preserving the active reading anchor.
    pub fn set_fit_mode(&mut self, mode: FitMode) {
        let anchor = self.capture_scroll_anchor();
        self.fit_mode = mode;
        self.recompute_fit_zoom();
        self.restore_scroll_anchor(anchor);
        self.clamp_scroll();
    }

    /// Applies restored fit mode and zoom prior to/after page sizes arrive.
    pub fn apply_initial_zoom(&mut self, fit_mode: FitMode, zoom: f32) {
        self.fit_mode = fit_mode;
        self.zoom = clamp_zoom(zoom);
        self.recompute_fit_zoom();
        self.clamp_scroll();
    }

    /// Switches to `FitMode::Manual` at `zoom`, anchored around viewport center.
    pub fn set_manual_zoom(&mut self, zoom: f32) {
        self.zoom_at(zoom, (self.viewport_w * 0.5, self.viewport_h * 0.5));
    }

    /// Advances to the next discrete step in [`ZOOM_STEPS`].
    pub fn step_zoom_in(&mut self) {
        let next = ZOOM_STEPS
            .iter()
            .copied()
            .find(|&s| s > self.zoom + 0.005)
            .unwrap_or(MAX_ZOOM);
        self.set_manual_zoom(next);
    }

    /// Steps down to the previous discrete step in [`ZOOM_STEPS`].
    pub fn step_zoom_out(&mut self) {
        let prev = ZOOM_STEPS
            .iter()
            .copied()
            .rev()
            .find(|&s| s < self.zoom - 0.005)
            .unwrap_or(MIN_ZOOM);
        self.set_manual_zoom(prev);
    }

    /// Zooms smoothly to `new_zoom` while keeping `cursor_in_viewport` fixed on the same document point.
    pub fn zoom_at(&mut self, new_zoom: f32, cursor_in_viewport: (f32, f32)) {
        let target_zoom = clamp_zoom(new_zoom);
        let old_zoom = self.zoom;
        self.fit_mode = FitMode::Manual;
        if (target_zoom - old_zoom).abs() < 1e-4 {
            return;
        }
        let (cx, cy) = cursor_in_viewport;
        let doc_x = f64::from(self.scroll_x) + f64::from(cx);
        let doc_y = self.scroll_y + f64::from(cy);
        let page_anchor = self.page_at_doc_y(doc_y).and_then(|page| {
            let rect = self.page_rect(page)?;
            let fx = if rect.width > 0.0 {
                (doc_x - f64::from(rect.x)) / f64::from(rect.width)
            } else {
                0.5
            };
            let fy = if rect.height > 0.0 {
                (doc_y - rect.y) / f64::from(rect.height)
            } else {
                0.0
            };
            Some((page, fx, fy))
        });

        self.zoom = target_zoom;

        if let Some((page, fx, fy)) = page_anchor
            && let Some(rect) = self.page_rect(page)
        {
            let new_doc_x = f64::from(rect.x) + fx * f64::from(rect.width);
            let new_doc_y = rect.y + fy * f64::from(rect.height);
            self.scroll_x = (new_doc_x - f64::from(cx)) as f32;
            self.scroll_y = new_doc_y - f64::from(cy);
        } else if old_zoom > 0.0 {
            let ratio = f64::from(target_zoom / old_zoom);
            self.scroll_x = (doc_x * ratio - f64::from(cx)) as f32;
            self.scroll_y = doc_y * ratio - f64::from(cy);
        }
        self.clamp_scroll();
    }

    /// Re-fit the new current page when scrolling across pages while preserving the reading anchor.
    pub fn scroll_by(&mut self, dx: f32, dy: f64) {
        let previous_page = self.current_page();
        if dx.is_finite() {
            self.scroll_x += dx;
        }
        if dy.is_finite() {
            self.scroll_y += dy;
        }
        self.clamp_scroll();
        if self.fit_mode == FitMode::Page && self.current_page() != previous_page {
            self.set_fit_mode(FitMode::Page);
        }
    }

    /// Sets scroll offsets directly and clamps to document bounds.
    pub fn set_scroll(&mut self, x: f32, y: f64) {
        if x.is_finite() {
            self.scroll_x = x;
        }
        if y.is_finite() {
            self.scroll_y = y;
        }
        self.clamp_scroll();
    }

    /// Returns the laid-out rectangle of `page` (0-based) in document logical coordinates.
    #[must_use]
    pub fn page_rect(&self, page: u32) -> Option<LayoutRect> {
        let idx = usize::try_from(page).ok()?;
        let rect = self.paged.page_rect(idx, self.zoom, self.content_width())?;
        let width = rect.width.max(1.0);
        let height = rect.height.max(1.0);
        let x = ((self.content_width() - width) * 0.5).max(PAGE_MARGIN);
        Some(LayoutRect {
            x,
            y: f64::from(rect.y),
            width,
            height,
        })
    }

    /// Returns the `[start..end)` range of 0-based page indices intersecting `[scroll_y, scroll_y + viewport_h]`.
    #[must_use]
    pub fn visible_pages(&self, scroll_y: f64, viewport_h: f32) -> Range<u32> {
        if self.pages.is_empty() || viewport_h <= 0.0 {
            return 0..0;
        }
        let range = self
            .paged
            .visible_pages(scroll_y as f32, viewport_h, self.zoom, 0.0);
        let view_top = scroll_y;
        let view_bottom = scroll_y + f64::from(viewport_h);
        let mut start = range.start;
        while start < range.end {
            let Some(top) = self.paged.page_top(start, self.zoom) else {
                break;
            };
            let bottom = f64::from(top) + f64::from(page_height_lpx(self.pages[start], self.zoom));
            if bottom > view_top {
                break;
            }
            start += 1;
        }
        let mut end = range.end;
        while end > start {
            let Some(top) = self.paged.page_top(end - 1, self.zoom) else {
                break;
            };
            if f64::from(top) < view_bottom {
                break;
            }
            end -= 1;
        }
        let s = u32::try_from(start.min(self.pages.len())).unwrap_or(u32::MAX);
        let e = u32::try_from(end.min(self.pages.len())).unwrap_or(u32::MAX);
        s..e.max(s)
    }

    /// Returns the 0-based active page index using the 35% viewport rule.
    #[must_use]
    pub fn current_page(&self) -> u32 {
        if self.pages.is_empty() {
            return 0;
        }
        self.page_at_doc_y(self.scroll_y + f64::from(self.viewport_h) * 0.35)
            .unwrap_or(0)
    }

    /// Scrolls smoothly to the top of `page` (0-based).
    /// When fitting a page, compute the zoom from the target page size first and then position, avoiding reusing the previous page's ratio.
    pub fn scroll_to_page(&mut self, page: u32) {
        if self.pages.is_empty() {
            return;
        }
        let clamped = page.min(self.page_count().saturating_sub(1));
        if self.fit_mode == FitMode::Page {
            self.recompute_page_fit_zoom(clamped);
        }
        if let Some(rect) = self.page_rect(clamped) {
            self.scroll_y = (rect.y - f64::from(PAGE_MARGIN)).max(0.0);
            self.clamp_scroll();
        }
    }

    /// The specified page avoids computing the fit ratio from the old current page before the layout changes.
    fn recompute_page_fit_zoom(&mut self, page: u32) {
        if self.viewport_w <= 2.0 * PAGE_MARGIN || self.viewport_h <= 2.0 * PAGE_MARGIN {
            return;
        }
        if let Some(page) = self.pages.get(page as usize) {
            let width = (self.viewport_w - 2.0 * PAGE_MARGIN).max(32.0);
            let height = (self.viewport_h - 2.0 * PAGE_MARGIN).max(32.0);
            self.zoom = clamp_zoom(
                (width / (page.width.max(1.0) * PT_TO_LPX))
                    .min(height / (page.height.max(1.0) * PT_TO_LPX)),
            );
        }
    }

    /// Ensures a PDF-point rectangle on `page` is comfortably visible inside the viewport.
    pub fn reveal_rect(&mut self, page: u32, rect: PageRect) {
        let Some(pr) = self.page_rect(page) else {
            return;
        };
        let scale = PT_TO_LPX * self.zoom;
        let (rx0, rx1) = (
            f64::from(pr.x) + f64::from(rect.x0 * scale),
            f64::from(pr.x) + f64::from(rect.x1 * scale),
        );
        let (ry0, ry1) = (
            pr.y + f64::from(rect.y0 * scale),
            pr.y + f64::from(rect.y1 * scale),
        );
        let pad = f64::from(PAGE_MARGIN * 1.5);
        if ry0 < self.scroll_y + pad || ry1 > self.scroll_y + f64::from(self.viewport_h) - pad {
            self.scroll_y = 0.5 * (ry0 + ry1) - f64::from(self.viewport_h) * 0.35;
        }
        if rx0 < f64::from(self.scroll_x) + pad
            || rx1 > f64::from(self.scroll_x + self.viewport_w) - pad
        {
            self.scroll_x = (0.5 * (rx0 + rx1) - f64::from(self.viewport_w) * 0.5) as f32;
        }
        self.clamp_scroll();
    }

    /// Maps a point in viewport logical coordinates to `(page, x_pt, y_pt)` inside a page.
    #[must_use]
    pub fn hit_test_page(&self, x_in_viewport: f32, y_in_viewport: f32) -> Option<(u32, f32, f32)> {
        let doc_x = self.scroll_x + x_in_viewport;
        let doc_y = self.scroll_y + f64::from(y_in_viewport);
        let page = self.page_at_doc_y(doc_y)?;
        let rect = self.page_rect(page)?;
        if doc_x < rect.x
            || doc_x > rect.x + rect.width
            || doc_y < rect.y
            || doc_y > rect.y + f64::from(rect.height)
        {
            return None;
        }
        let inv = 1.0 / (PT_TO_LPX * self.zoom).max(1e-4);
        Some((
            page,
            (doc_x - rect.x) * inv,
            ((doc_y - rect.y) as f32) * inv,
        ))
    }

    /// Maps a viewport point to the nearest page with clamped PDF-point coordinates for smooth drag selection.
    #[must_use]
    pub fn nearest_page_point(
        &self,
        x_in_viewport: f32,
        y_in_viewport: f32,
    ) -> Option<(u32, f32, f32)> {
        let doc_x = self.scroll_x + x_in_viewport;
        let doc_y = self.scroll_y + f64::from(y_in_viewport);
        let page = self.page_at_doc_y(doc_y)?;
        let rect = self.page_rect(page)?;
        let size = self.pages.get(page as usize)?;
        let inv = 1.0 / (PT_TO_LPX * self.zoom).max(1e-4);
        Some((
            page,
            ((doc_x - rect.x) * inv).clamp(0.0, size.width.max(0.0)),
            (((doc_y - rect.y) as f32) * inv).clamp(0.0, size.height.max(0.0)),
        ))
    }

    /// Converts a PDF-point [`PageRect`] on `page` into viewport-relative logical `(x, y, w, h)`.
    #[must_use]
    pub fn page_rect_to_viewport(&self, page: u32, rect: PageRect) -> Option<(f32, f32, f32, f32)> {
        let pr = self.page_rect(page)?;
        let scale = PT_TO_LPX * self.zoom;
        Some((
            pr.x - self.scroll_x + rect.x0 * scale,
            (pr.y - self.scroll_y) as f32 + rect.y0 * scale,
            rect.width() * scale,
            rect.height() * scale,
        ))
    }

    /// Quantizes active zoom and display scale factor into 1/1000 render scale (`1000 == 1.0x`).
    #[must_use]
    pub fn render_scale(&self, device_scale: f32) -> u32 {
        let dpr = if device_scale.is_finite() && device_scale > 0.25 {
            device_scale
        } else {
            1.0
        };
        ((self.zoom * dpr * 1000.0).round() as u32).clamp(100, 20_000)
    }

    fn page_at_doc_y(&self, doc_y: f64) -> Option<u32> {
        self.paged
            .page_at_y(doc_y as f32, self.zoom)
            .and_then(|idx| u32::try_from(idx).ok())
    }

    fn capture_scroll_anchor(&self) -> Option<(u32, f64)> {
        let page = self.current_page();
        let rect = self.page_rect(page)?;
        let probe = self.scroll_y + f64::from(self.viewport_h) * 0.35;
        let frac = if rect.height > 0.0 {
            ((probe - rect.y) / f64::from(rect.height)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        Some((page, frac))
    }

    fn restore_scroll_anchor(&mut self, anchor: Option<(u32, f64)>) {
        if let Some((page, frac)) = anchor
            && let Some(rect) = self.page_rect(page)
        {
            self.scroll_y =
                rect.y + frac * f64::from(rect.height) - f64::from(self.viewport_h) * 0.35;
        }
    }

    fn recompute_fit_zoom(&mut self) {
        if self.pages.is_empty() || self.viewport_w <= 2.0 * PAGE_MARGIN {
            return;
        }
        match self.fit_mode {
            FitMode::Manual => self.zoom = clamp_zoom(self.zoom),
            FitMode::Width => {
                let avail_w = (self.viewport_w - 2.0 * PAGE_MARGIN).max(32.0);
                let ref_w = self
                    .pages
                    .iter()
                    .map(|p| p.width)
                    .fold(0.0_f32, f32::max)
                    .max(1.0);
                let raw = avail_w / (ref_w * PT_TO_LPX);
                self.zoom = clamp_zoom(if raw > FIT_WIDTH_SMALL_PAGE_THRESHOLD {
                    FIT_WIDTH_SMALL_PAGE_CLAMP
                } else {
                    raw
                });
            }
            FitMode::Page => {
                let avail_w = (self.viewport_w - 2.0 * PAGE_MARGIN).max(32.0);
                let avail_h = (self.viewport_h - 2.0 * PAGE_MARGIN).max(32.0);
                let page = self
                    .pages
                    .get(self.current_page() as usize)
                    .or_else(|| self.pages.first())
                    .copied()
                    .unwrap_or(PageSize::new(612.0, 792.0));
                let zw = avail_w / (page.width.max(1.0) * PT_TO_LPX);
                let zh = avail_h / (page.height.max(1.0) * PT_TO_LPX);
                self.zoom = clamp_zoom(zw.min(zh));
            }
        }
    }

    fn clamp_scroll(&mut self) {
        self.scroll_x = self.scroll_x.clamp(0.0, self.max_scroll_x());
        self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll_y());
    }
}

fn page_height_lpx(size: PageSize, zoom: f32) -> f32 {
    (size.height.max(1.0) * PT_TO_LPX * zoom).max(1.0)
}
fn clamp_zoom(zoom: f32) -> f32 {
    if zoom.is_finite() && zoom > 0.0 {
        zoom.clamp(MIN_ZOOM, MAX_ZOOM)
    } else {
        1.0
    }
}
