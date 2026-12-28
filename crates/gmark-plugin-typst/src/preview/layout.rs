// @author kongweiguang

//! Continuous vertical virtualized page layout for Typst preview.
//!
//! Provides O(log N) binary-search visibility queries, 1-screen lookahead prefetch ranges,
//! `Fit Width` / `Fit Page` / `Manual` zoom modes (25%..400%), cursor-anchored zooming,
//! click-to-page-point hit-testing, and vertical scrollbar geometry.

use std::ops::Range;

use gmark_typst::TypstPageMeta;

pub use super::layout_geometry::{
    MAX_ZOOM, MIN_ZOOM, PAGE_GAP, PAGE_MARGIN, PT_TO_LPX, PageLayoutRect, SCROLLBAR_ACTIVE_WIDTH,
    SCROLLBAR_HIT_WIDTH, SCROLLBAR_MARGIN, SCROLLBAR_MIN_THUMB, SCROLLBAR_WIDTH, ScrollbarGeometry,
    TypstFitMode, ZOOM_STEPS,
};
use super::layout_geometry::{
    clamp_zoom, compute_fit_page_zoom, compute_fit_width_zoom, compute_scrollbar_geometry,
    page_height_lpx, page_width_lpx, sanitize_dpr,
};

/// Continuous vertical virtualized layout and scroll state for compiled Typst pages.
#[derive(Clone, Debug)]
pub struct TypstPreviewLayout {
    pages: Vec<TypstPageMeta>,
    offsets: Vec<f64>,
    total_height: f64,
    max_width: f32,
    viewport_w: f32,
    viewport_h: f32,
    zoom: f32,
    fit_mode: TypstFitMode,
    scroll_x: f32,
    scroll_y: f64,
}

impl Default for TypstPreviewLayout {
    fn default() -> Self {
        Self::new()
    }
}

impl TypstPreviewLayout {
    /// Creates an empty layout positioned at `(0, 0)` in `TypstFitMode::Width`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            pages: Vec::new(),
            offsets: Vec::new(),
            total_height: 0.0,
            max_width: 0.0,
            viewport_w: 0.0,
            viewport_h: 0.0,
            zoom: 1.0,
            fit_mode: TypstFitMode::Width,
            scroll_x: 0.0,
            scroll_y: 0.0,
        }
    }

    /// Replaces the compiled page metadata list and rebuilds prefix-sum offsets,
    /// preserving the current scroll position cleanly across live recompiles.
    pub fn set_pages(&mut self, pages: Vec<TypstPageMeta>) {
        self.pages = pages;
        self.recompute_fit_zoom();
        self.rebuild_offsets();
        self.clamp_scroll();
    }

    #[must_use]
    pub fn pages(&self) -> &[TypstPageMeta] {
        &self.pages
    }

    #[must_use]
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    #[must_use]
    pub const fn zoom(&self) -> f32 {
        self.zoom
    }

    #[must_use]
    pub const fn fit_mode(&self) -> TypstFitMode {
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
        self.viewport_w.max(self.max_width + 2.0 * PAGE_MARGIN)
    }

    #[must_use]
    pub const fn total_height(&self) -> f64 {
        self.total_height
    }

    #[must_use]
    pub fn max_scroll_x(&self) -> f32 {
        (self.content_width() - self.viewport_w).max(0.0)
    }

    #[must_use]
    pub fn max_scroll_y(&self) -> f64 {
        (self.total_height - f64::from(self.viewport_h)).max(0.0)
    }

    /// Updates viewport dimensions; returns `true` when geometry or auto-fit zoom changed.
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
        if (self.zoom - prev_zoom).abs() > 1e-4 {
            self.rebuild_offsets();
            if had_viewport {
                self.restore_scroll_anchor(anchor);
            }
        }
        self.clamp_scroll();
        true
    }

    /// Computes viewport-relative vertical scrollbar geometry, or `None` when content fits.
    #[must_use]
    pub fn scrollbar_geometry(&self) -> Option<ScrollbarGeometry> {
        compute_scrollbar_geometry(
            self.viewport_w,
            self.viewport_h,
            self.total_height,
            self.scroll_y,
            self.max_scroll_y(),
        )
    }

    /// Applies an explicit fit mode while preserving the active reading anchor.
    pub fn set_fit_mode(&mut self, mode: TypstFitMode) {
        let anchor = self.capture_scroll_anchor();
        self.fit_mode = mode;
        self.recompute_fit_zoom();
        self.rebuild_offsets();
        self.restore_scroll_anchor(anchor);
        self.clamp_scroll();
    }

    /// Applies restored fit mode and zoom prior to or after page metadata arrives.
    pub fn apply_initial_zoom(&mut self, fit_mode: TypstFitMode, zoom: f32) {
        self.fit_mode = fit_mode;
        self.zoom = clamp_zoom(zoom);
        self.recompute_fit_zoom();
        self.rebuild_offsets();
        self.clamp_scroll();
    }

    /// Switches to `TypstFitMode::Manual` at `zoom`, anchored around the viewport center.
    pub fn set_manual_zoom(&mut self, zoom: f32) {
        self.zoom_at(zoom, (self.viewport_w * 0.5, self.viewport_h * 0.5));
    }

    /// Advances to the next discrete zoom step in [`ZOOM_STEPS`].
    pub fn step_zoom_in(&mut self) {
        let next = ZOOM_STEPS
            .iter()
            .copied()
            .find(|&s| s > self.zoom + 0.005)
            .unwrap_or(MAX_ZOOM);
        self.set_manual_zoom(next);
    }

    /// Steps down to the previous discrete zoom step in [`ZOOM_STEPS`].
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
        self.fit_mode = TypstFitMode::Manual;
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
        self.rebuild_offsets();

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

    /// Scrolls by `(dx, dy)` in logical pixels and re-fits active page when in `FitMode::Page`.
    pub fn scroll_by(&mut self, dx: f32, dy: f64) {
        let previous_page = self.current_page();
        if dx.is_finite() {
            self.scroll_x += dx;
        }
        if dy.is_finite() {
            self.scroll_y += dy;
        }
        self.clamp_scroll();
        if self.fit_mode == TypstFitMode::Page && self.current_page() != previous_page {
            self.set_fit_mode(TypstFitMode::Page);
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

    /// Returns the laid-out rectangle of `page_index` (0-based) in document logical coordinates.
    #[must_use]
    pub fn page_rect(&self, page_index: usize) -> Option<PageLayoutRect> {
        let meta = self.pages.get(page_index)?;
        let y = *self.offsets.get(page_index)?;
        let width = page_width_lpx(meta, self.zoom);
        let height = page_height_lpx(meta, self.zoom);
        let x = ((self.content_width() - width) * 0.5).max(PAGE_MARGIN);
        Some(PageLayoutRect {
            x,
            y,
            width,
            height,
        })
    }

    /// Returns the `[start..end)` range of 0-based page indices intersecting `[scroll_y, scroll_y + viewport_h]`.
    #[must_use]
    pub fn visible_pages(&self, scroll_y: f64, viewport_h: f32) -> Range<usize> {
        if self.pages.is_empty() || viewport_h <= 0.0 {
            return 0..0;
        }
        let view_top = scroll_y;
        let view_bottom = scroll_y + f64::from(viewport_h);
        let first = self.offsets.partition_point(|&top| top < view_top);
        let start = if first > 0 {
            let prev = first - 1;
            let prev_bottom =
                self.offsets[prev] + f64::from(page_height_lpx(&self.pages[prev], self.zoom));
            if prev_bottom > view_top { prev } else { first }
        } else {
            0
        };
        let end = self.offsets.partition_point(|&top| top < view_bottom);
        let s = start.min(self.pages.len());
        let e = end.min(self.pages.len()).max(s);
        s..e
    }

    /// Returns the expanded prefetch page range (1.0 screen ahead, 0.5 screen behind).
    #[must_use]
    pub fn prefetch_pages(&self, scroll_dir_down: bool) -> Range<usize> {
        if self.pages.is_empty() || self.viewport_h <= 0.0 {
            return 0..0;
        }
        let vh = f64::from(self.viewport_h);
        let (ahead, behind) = (vh, vh * 0.5);
        let (top, bottom) = if scroll_dir_down {
            (
                (self.scroll_y - behind).max(0.0),
                self.scroll_y + vh + ahead,
            )
        } else {
            (
                (self.scroll_y - ahead).max(0.0),
                self.scroll_y + vh + behind,
            )
        };
        self.visible_pages(top, (bottom - top).max(1.0) as f32)
    }

    /// Returns the 0-based active page index using the 35% viewport probe rule.
    #[must_use]
    pub fn current_page(&self) -> usize {
        if self.pages.is_empty() {
            return 0;
        }
        self.page_at_doc_y(self.scroll_y + f64::from(self.viewport_h) * 0.35)
            .unwrap_or(0)
    }

    /// Scrolls smoothly to the top of `page_index` (0-based).
    pub fn scroll_to_page(&mut self, page_index: usize) {
        self.scroll_to_page_offset(page_index, 0.0);
    }

    /// Scrolls to `(page_index, y_pt)` (0-based page index, Typst points from page top).
    pub fn scroll_to_page_offset(&mut self, page_index: usize, y_pt: f32) {
        if self.pages.is_empty() {
            return;
        }
        let clamped = page_index.min(self.pages.len().saturating_sub(1));
        if self.fit_mode == TypstFitMode::Page {
            self.recompute_page_fit_zoom(clamped);
            self.rebuild_offsets();
        }
        if let Some(rect) = self.page_rect(clamped) {
            let offset_lpx = if y_pt.is_finite() && y_pt > 0.0 {
                f64::from(y_pt * PT_TO_LPX * self.zoom)
            } else {
                0.0
            };
            self.scroll_y = (rect.y + offset_lpx - f64::from(PAGE_MARGIN)).max(0.0);
            self.clamp_scroll();
        }
    }

    /// Scrolls to `(page_index, x_pt, y_pt)` (0-based page index, Typst points from page top-left),
    /// bringing the horizontal target comfortably into view when horizontal overflow exists.
    pub fn scroll_to_page_location(&mut self, page_index: usize, x_pt: f32, y_pt: f32) {
        self.scroll_to_page_offset(page_index, y_pt);
        if self.pages.is_empty() || self.max_scroll_x() <= 0.0 || !x_pt.is_finite() {
            return;
        }
        let clamped = page_index.min(self.pages.len().saturating_sub(1));
        if let Some(rect) = self.page_rect(clamped) {
            let target_x_lpx = rect.x + x_pt.max(0.0) * PT_TO_LPX * self.zoom;
            let margin = 24.0_f32;
            let visible_left = self.scroll_x + margin;
            let visible_right = self.scroll_x + self.viewport_w - margin;
            if self.viewport_w > 0.0
                && (visible_left >= visible_right
                    || target_x_lpx < visible_left
                    || target_x_lpx > visible_right)
            {
                self.scroll_x = target_x_lpx - self.viewport_w * 0.5;
                self.clamp_scroll();
            }
        }
    }

    /// Maps a point in viewport logical coordinates to `(page_index, x_pt, y_pt)` in Typst points.
    #[must_use]
    pub fn hit_test_page(
        &self,
        x_in_viewport: f32,
        y_in_viewport: f32,
    ) -> Option<(usize, f32, f32)> {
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

    /// Quantizes active zoom and display scale factor into 1/1000 scale (`1000 == 1.0x`).
    #[must_use]
    pub fn render_scale_milli(&self, device_scale: f32) -> u32 {
        let dpr = sanitize_dpr(device_scale);
        ((self.zoom * dpr * 1000.0).round() as u32).clamp(100, 16_000)
    }

    /// Returns pixels-per-point (`scale`) to pass directly to `gmark_typst::render_page_straight_bgra`.
    #[must_use]
    pub fn pixels_per_pt(&self, device_scale: f32) -> f32 {
        let dpr = sanitize_dpr(device_scale);
        (PT_TO_LPX * self.zoom * dpr).clamp(0.1, 20.0)
    }

    fn page_at_doc_y(&self, doc_y: f64) -> Option<usize> {
        if self.pages.is_empty() {
            return None;
        }
        let idx = self
            .offsets
            .partition_point(|&top| top <= doc_y)
            .saturating_sub(1)
            .min(self.pages.len() - 1);
        Some(idx)
    }

    fn capture_scroll_anchor(&self) -> Option<(usize, f64)> {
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

    fn restore_scroll_anchor(&mut self, anchor: Option<(usize, f64)>) {
        if let Some((page, frac)) = anchor
            && let Some(rect) = self.page_rect(page)
        {
            self.scroll_y =
                rect.y + frac * f64::from(rect.height) - f64::from(self.viewport_h) * 0.35;
        }
    }

    fn recompute_page_fit_zoom(&mut self, page_index: usize) {
        if let Some(page) = self.pages.get(page_index)
            && let Some(zoom) = compute_fit_page_zoom(page, self.viewport_w, self.viewport_h)
        {
            self.zoom = zoom;
        }
    }

    fn recompute_fit_zoom(&mut self) {
        if self.pages.is_empty() || self.viewport_w <= 2.0 * PAGE_MARGIN {
            return;
        }
        match self.fit_mode {
            TypstFitMode::Manual => self.zoom = clamp_zoom(self.zoom),
            TypstFitMode::Width => {
                if let Some(zoom) = compute_fit_width_zoom(&self.pages, self.viewport_w) {
                    self.zoom = zoom;
                }
            }
            TypstFitMode::Page => {
                self.recompute_page_fit_zoom(self.current_page());
            }
        }
    }

    fn rebuild_offsets(&mut self) {
        self.offsets.clear();
        self.offsets.reserve(self.pages.len());
        let mut cursor_y = f64::from(PAGE_MARGIN);
        let mut max_w = 0.0_f32;
        for (idx, meta) in self.pages.iter().enumerate() {
            if idx > 0 {
                cursor_y += f64::from(PAGE_GAP);
            }
            self.offsets.push(cursor_y);
            max_w = max_w.max(page_width_lpx(meta, self.zoom));
            cursor_y += f64::from(page_height_lpx(meta, self.zoom));
        }
        self.max_width = max_w;
        self.total_height = if self.pages.is_empty() {
            0.0
        } else {
            cursor_y + f64::from(PAGE_MARGIN)
        };
    }

    fn clamp_scroll(&mut self) {
        self.scroll_x = self.scroll_x.clamp(0.0, self.max_scroll_x());
        self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll_y());
    }
}
