// @author kongweiguang

//! The O(log N) vertical continuous layout of paginated documents and the calculation of anchor scaling.
//!
//! Unify the conversion of page coordinates for PDF and Typst preview, using cumulative prefixes
//! and `page_tops` to support logarithmic time hit testing and clip of visible page ranges for
//! documents of any number of pages.

use std::ops::Range;

/// The unscaled logical size of a single page (unit: document points/logical pixels).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageMetrics {
    pub width: f32,
    pub height: f32,
}

impl PageMetrics {
    /// Constructing measures for secure page dimensions, protecting against zero values and non-finite floating-point numbers.
    #[must_use]
    pub fn new(width: f32, height: f32) -> Self {
        Self {
            width: sanitize_positive(width, 1.0),
            height: sanitize_positive(height, 1.0),
        }
    }
}

/// The rectangular boundary in the canvas coordinate system after scaling a certain page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageRect {
    pub page_index: usize,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Continuous vertical pagination layout index.
#[derive(Clone, Debug, Default)]
pub struct PagedLayout {
    pages: Vec<PageMetrics>,
    /// The offset of the top edge of each page in the canvas when not scaled (only includes the cumulative height of the page, excluding the fixed `page_gap` after scaling).
    unscaled_tops: Vec<f32>,
    unscaled_total_height: f32,
    max_page_width: f32,
    /// The pixel spacing between adjacent pages on the screen.
    page_gap: f32,
    /// The white space at the beginning and end of the document, in terms of screen pixels.
    vertical_padding: f32,
}

impl PagedLayout {
    /// Create a continuous pagination layout from the page size list.
    #[must_use]
    pub fn new(pages: Vec<PageMetrics>, page_gap: f32, vertical_padding: f32) -> Self {
        let mut layout = Self {
            pages: Vec::new(),
            unscaled_tops: Vec::new(),
            unscaled_total_height: 0.0,
            max_page_width: 0.0,
            page_gap: sanitize_non_negative(page_gap),
            vertical_padding: sanitize_non_negative(vertical_padding),
        };
        layout.set_pages(pages);
        layout
    }

    /// Replace the page size list and rebuild the O(log N) prefix and index.
    pub fn set_pages(&mut self, pages: Vec<PageMetrics>) {
        self.pages.clear();
        self.pages.reserve(pages.len());
        self.unscaled_tops.clear();
        self.unscaled_tops.reserve(pages.len());
        let mut cursor = 0.0_f32;
        let mut max_w = 0.0_f32;
        for page in pages {
            let clean = PageMetrics::new(page.width, page.height);
            self.unscaled_tops.push(cursor);
            cursor += clean.height;
            max_w = max_w.max(clean.width);
            self.pages.push(clean);
        }
        self.unscaled_total_height = cursor;
        self.max_page_width = max_w;
    }

    /// Return the total number of pages.
    #[must_use]
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Returns whether the layout is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    /// Return page spacing (in pixels).
    #[must_use]
    pub const fn page_gap(&self) -> f32 {
        self.page_gap
    }

    /// Return to the blank space above and below (in pixels).
    #[must_use]
    pub const fn vertical_padding(&self) -> f32 {
        self.vertical_padding
    }

    /// Returns the maximum width of a page when it is not scaled.
    #[must_use]
    pub const fn max_page_width(&self) -> f32 {
        self.max_page_width
    }

    /// Returns the unscaled metrics for the specified page.
    #[must_use]
    pub fn page_metrics(&self, page_index: usize) -> Option<PageMetrics> {
        self.pages.get(page_index).copied()
    }

    /// Calculate the total height of the document at the given scaling ratio, including any margins and page spacing.
    #[must_use]
    pub fn total_height(&self, zoom: f32) -> f32 {
        let z = sanitize_positive(zoom, 1.0);
        if self.pages.is_empty() {
            return 0.0;
        }
        let gaps = self.page_gap * self.pages.len().saturating_sub(1) as f32;
        self.vertical_padding * 2.0 + self.unscaled_total_height * z + gaps
    }

    /// Calculate the widest page width possible at the given scaling factor.
    #[must_use]
    pub fn max_scaled_width(&self, zoom: f32) -> f32 {
        self.max_page_width * sanitize_positive(zoom, 1.0)
    }

    /// Calculate the top-edge Y offset of the specified page on the scaled canvas.
    #[must_use]
    pub fn page_top(&self, page_index: usize, zoom: f32) -> Option<f32> {
        let z = sanitize_positive(zoom, 1.0);
        let unscaled = *self.unscaled_tops.get(page_index)?;
        Some(self.vertical_padding + unscaled * z + self.page_gap * page_index as f32)
    }

    /// Calculate the full rectangular boundary of the specified page within a horizontally centered container.
    #[must_use]
    pub fn page_rect(
        &self,
        page_index: usize,
        zoom: f32,
        container_width: f32,
    ) -> Option<PageRect> {
        let z = sanitize_positive(zoom, 1.0);
        let metrics = self.pages.get(page_index)?;
        let top = self.page_top(page_index, z)?;
        let width = metrics.width * z;
        let height = metrics.height * z;
        let x = ((sanitize_non_negative(container_width) - width) * 0.5).max(0.0);
        Some(PageRect {
            page_index,
            x,
            y: top,
            width,
            height,
        })
    }

    /// Use zero-based binary search to locate the page index containing the canvas coordinates `y` in O(log N) time (the page belonging to the previous page when there is a spacing between them).
    #[must_use]
    pub fn page_at_y(&self, y: f32, zoom: f32) -> Option<usize> {
        if self.pages.is_empty() {
            return None;
        }
        Some(self.find_page_index_at(y, zoom))
    }

    /// Calculate the range of visible pages that require texture preparation under the given viewport and pre-rendered margins (`overscan_px`).
    #[must_use]
    pub fn visible_pages(
        &self,
        scroll_top: f32,
        viewport_height: f32,
        zoom: f32,
        overscan_px: f32,
    ) -> Range<usize> {
        if self.pages.is_empty() {
            return 0..0;
        }
        let z = sanitize_positive(zoom, 1.0);
        let vp = sanitize_non_negative(viewport_height);
        let overscan = sanitize_non_negative(overscan_px);
        let start_y = (scroll_top - overscan).max(0.0);
        let end_y = scroll_top + vp + overscan;

        let first = self.find_page_index_at(start_y, z);
        let mut last = self.find_page_index_at(end_y, z) + 1;
        if last > self.pages.len() {
            last = self.pages.len();
        }
        first..last.max(first)
    }

    /// When scaling, ensure that the viewport anchor points `anchor_y` remain pointing to the same document position, and return a new value of `scroll_top`.
    #[must_use]
    pub fn anchor_scroll_for_zoom(
        &self,
        old_zoom: f32,
        new_zoom: f32,
        scroll_top: f32,
        anchor_y_in_viewport: f32,
    ) -> f32 {
        if self.pages.is_empty() {
            return 0.0;
        }
        let old_z = sanitize_positive(old_zoom, 1.0);
        let new_z = sanitize_positive(new_zoom, 1.0);
        let anchor_y = if anchor_y_in_viewport.is_finite() {
            anchor_y_in_viewport
        } else {
            0.0
        };
        let canvas_y = sanitize_non_negative(scroll_top) + anchor_y;
        let page_index = self.find_page_index_at(canvas_y, old_z);
        let Some(old_top) = self.page_top(page_index, old_z) else {
            return 0.0;
        };
        let Some(new_top) = self.page_top(page_index, new_z) else {
            return 0.0;
        };
        let local_ratio = (canvas_y - old_top) / (self.pages[page_index].height * old_z);
        let new_canvas_y = new_top + local_ratio * (self.pages[page_index].height * new_z);
        (new_canvas_y - anchor_y).max(0.0)
    }

    /// Index of the last page with `page_top(i, zoom) <= y` in zero-based binary search.
    #[must_use]
    pub fn find_page_index_at(&self, y: f32, zoom: f32) -> usize {
        if self.pages.is_empty() {
            return 0;
        }
        let z = sanitize_positive(zoom, 1.0);
        let target = if y.is_finite() { y } else { 0.0 };
        let mut lo = 0usize;
        let mut hi = self.pages.len();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let top =
                self.vertical_padding + self.unscaled_tops[mid] * z + self.page_gap * mid as f32;
            if top <= target {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo.saturating_sub(1).min(self.pages.len() - 1)
    }
}

fn sanitize_positive(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        fallback
    }
}

fn sanitize_non_negative(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}
