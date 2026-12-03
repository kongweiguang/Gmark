// @author kongweiguang

//! Unified CSV/TSV grid geometry constants, typography-scaled dimensions, and O(visible cols)
//! continuous horizontal scroll slice calculation.
//!
//! Single source of truth shared by the sticky header row, every virtualized `uniform_list` data
//! row, horizontal scrollbar, and keyboard navigation so narrow windows, Split panes, custom
//! column widths, and 10–40px / 100–300% typography stay pixel-aligned with zero header/body drift.

use std::ops::Range;

use gmark_plugin_source::source_row_height_px;

use super::model::{DEFAULT_COLUMN_WINDOW, MAX_COLUMN_WIDTH, MIN_COLUMN_WIDTH, TabularModel};

/// Baseline row height for sticky header and virtualized data rows (ensures zero `TextInput` clip).
pub const TABULAR_ROW_HEIGHT: f32 = 34.0;
/// Fixed baseline width of the leading row-number (`#`) gutter column at default font size.
pub const TABULAR_ROW_NUMBER_WIDTH: f32 = 52.0;
/// Fixed baseline width of every data and header column cell at default font size (`<= 16px`).
pub const TABULAR_CELL_WIDTH: f32 = 160.0;

pub(super) const BASE_TEXT_SIZE: f32 = 16.0;
const INLINE_INPUT_MIN_ROW_HEIGHT: f32 = 34.0;

/// Single-source-of-truth horizontal geometry slice shared by sticky header and virtualized rows.
#[derive(Clone, Debug, PartialEq)]
pub struct HorizontalColumnSlice {
    /// Width of the leading `#` row-number gutter.
    pub row_number_width_px: f32,
    /// Number of pinned leading columns (`0` or `1`).
    pub pinned_count: usize,
    /// Pixel widths of pinned columns (`len == pinned_count`).
    pub pinned_widths: Vec<f32>,
    /// Combined pixel width of all pinned columns.
    pub pinned_total_width_px: f32,
    /// Available horizontal viewport width for scrollable columns.
    pub scrollable_viewport_width_px: f32,
    /// Clipped pixel width rendered for the scrollable region (`<= scrollable_viewport_width_px`).
    pub scrollable_clip_width_px: f32,
    /// Scrollable column indices intersecting `[scroll_x, scroll_x + scrollable_viewport_width_px]`.
    pub visible_scrollable: Range<usize>,
    /// Pixel width for each column in [`Self::visible_scrollable`].
    pub visible_scrollable_widths: Vec<f32>,
    /// X offset of `visible_scrollable.start` minus clamped `scroll_x` (`<= 0.0` for smooth scroll).
    pub left_offset_px: f32,
    /// Combined pixel width of all scrollable columns (`pinned_count..total_cols`).
    pub total_scrollable_width_px: f32,
    /// Clamped horizontal scroll offset used to compute this slice.
    pub scroll_x: f32,
    /// Maximum reachable horizontal scroll offset (`(total_scrollable - viewport).max(0.0)`).
    pub max_scroll_x: f32,
    /// Rendered outer width of the table row (`min(viewport, row_num + pinned + total_scrollable)`).
    pub rendered_grid_width_px: f32,
}

impl HorizontalColumnSlice {
    /// Returns the 1-based inclusive `[first, last]` column numbers currently visible in the viewport.
    #[must_use]
    pub fn visible_column_display_bounds(&self, total_cols: usize) -> (usize, usize) {
        if total_cols == 0 {
            return (0, 0);
        }
        if !self.visible_scrollable.is_empty() {
            let first = if self.pinned_count > 0 {
                1
            } else {
                self.visible_scrollable.start + 1
            };
            let last = self.visible_scrollable.end.min(total_cols);
            return (first, last);
        }
        if self.pinned_count > 0 {
            return (1, self.pinned_count.min(total_cols));
        }
        (1, 1)
    }
}

/// Computes table row height from theme typography (`text_size` 10–40px, `line_height` 1.0–3.0),
/// guaranteeing enough vertical room for inline `TextInput` cells without clipping.
#[must_use]
pub fn tabular_row_height_px(text_size: f32, line_height_ratio: f32) -> f32 {
    let safe_size = if text_size.is_finite() {
        text_size.clamp(10.0, 40.0)
    } else {
        BASE_TEXT_SIZE
    };
    let safe_ratio = if line_height_ratio.is_finite() {
        line_height_ratio.clamp(1.0, 3.0)
    } else {
        1.5
    };
    (source_row_height_px(safe_size, safe_ratio) + 6.0).max(INLINE_INPUT_MIN_ROW_HEIGHT)
}

/// Computes column cell width scaled smoothly when `text_size > 16px`, keeping `160px` at default.
#[must_use]
pub fn tabular_cell_width_px(text_size: f32) -> f32 {
    if !text_size.is_finite() || text_size <= BASE_TEXT_SIZE {
        return TABULAR_CELL_WIDTH;
    }
    let scale = (text_size.clamp(10.0, 40.0) / BASE_TEXT_SIZE).max(1.0);
    (TABULAR_CELL_WIDTH * scale).round()
}

/// Computes row-number gutter width scaled smoothly when `text_size > 16px`, keeping `52px` at default.
#[must_use]
pub fn tabular_row_number_width_px(text_size: f32) -> f32 {
    if !text_size.is_finite() || text_size <= BASE_TEXT_SIZE {
        return TABULAR_ROW_NUMBER_WIDTH;
    }
    let scale = (text_size.clamp(10.0, 40.0) / BASE_TEXT_SIZE).max(1.0);
    (TABULAR_ROW_NUMBER_WIDTH * scale).round()
}

/// Computes how many default-width columns fit inside `viewport_width` at the given `text_size`.
#[must_use]
pub fn tabular_visible_column_capacity_for_font(viewport_width: f32, text_size: f32) -> usize {
    if !viewport_width.is_finite() || viewport_width <= 0.0 {
        return DEFAULT_COLUMN_WINDOW;
    }
    let cell_w = tabular_cell_width_px(text_size);
    let num_w = tabular_row_number_width_px(text_size);
    let usable = (viewport_width - num_w).max(cell_w);
    let cols = (usable / cell_w).floor() as usize;
    cols.clamp(1, DEFAULT_COLUMN_WINDOW)
}

/// Computes how many `TABULAR_CELL_WIDTH` columns fit cleanly inside `viewport_width` alongside
/// the fixed `TABULAR_ROW_NUMBER_WIDTH` row-number gutter.
#[must_use]
pub fn tabular_visible_column_capacity(viewport_width: f32) -> usize {
    tabular_visible_column_capacity_for_font(viewport_width, BASE_TEXT_SIZE)
}

/// Computes the exact pixel width occupied by the row-number gutter plus `visible_columns` cells
/// at the given `text_size`.
#[must_use]
pub fn tabular_grid_width_for_font(visible_columns: usize, text_size: f32) -> f32 {
    tabular_row_number_width_px(text_size)
        + visible_columns as f32 * tabular_cell_width_px(text_size)
}

/// Computes the exact pixel width occupied by the row-number gutter plus `visible_columns` cells.
#[must_use]
pub fn tabular_grid_width(visible_columns: usize) -> f32 {
    tabular_grid_width_for_font(visible_columns, BASE_TEXT_SIZE)
}

/// Computes the single-source-of-truth horizontal column slice in O(`custom_widths + visible_cols`)
/// time so 5,000-column CSVs scroll smoothly at 60fps without scanning off-screen columns.
#[must_use]
pub fn compute_horizontal_slice(
    model: &TabularModel,
    viewport_width: f32,
    text_size: f32,
) -> HorizontalColumnSlice {
    let total_cols = model.column_count();
    let row_number_width_px = tabular_row_number_width_px(text_size);
    let default_w = tabular_cell_width_px(text_size);
    let pinned_count = model.effective_pinned_columns();
    let pinned_widths: Vec<f32> = (0..pinned_count)
        .map(|col| model.column_width(col, text_size))
        .collect();
    let pinned_total_width_px: f32 = pinned_widths.iter().sum();

    let scrollable_count = total_cols.saturating_sub(pinned_count);
    let mut total_scrollable = scrollable_count as f32 * default_w;
    for (_, &raw_w) in model.column_widths.range(pinned_count..total_cols) {
        if raw_w.is_finite() {
            total_scrollable += raw_w.clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH) - default_w;
        }
    }
    let total_scrollable_width_px = total_scrollable.max(0.0);

    let effective_viewport = if viewport_width.is_finite() && viewport_width > 1.0 {
        viewport_width
    } else if model.last_viewport_width.is_finite() && model.last_viewport_width > 1.0 {
        model.last_viewport_width
    } else {
        row_number_width_px
            + pinned_total_width_px
            + total_scrollable_width_px.min(DEFAULT_COLUMN_WINDOW as f32 * default_w)
    };

    let scrollable_viewport_width_px =
        (effective_viewport - row_number_width_px - pinned_total_width_px).max(0.0);
    let max_scroll_x = (total_scrollable_width_px - scrollable_viewport_width_px).max(0.0);
    let scroll_x = if model.horizontal_scroll_px.is_finite() {
        model.horizontal_scroll_px.clamp(0.0, max_scroll_x)
    } else {
        0.0
    };
    let total_content_width =
        row_number_width_px + pinned_total_width_px + total_scrollable_width_px;
    let rendered_grid_width_px = total_content_width.min(effective_viewport);
    let scrollable_clip_width_px =
        (rendered_grid_width_px - row_number_width_px - pinned_total_width_px).max(0.0);

    if scrollable_count == 0 || scrollable_clip_width_px <= 0.0 {
        return HorizontalColumnSlice {
            row_number_width_px,
            pinned_count,
            pinned_widths,
            pinned_total_width_px,
            scrollable_viewport_width_px,
            scrollable_clip_width_px,
            visible_scrollable: pinned_count..pinned_count,
            visible_scrollable_widths: Vec::new(),
            left_offset_px: 0.0,
            total_scrollable_width_px,
            scroll_x,
            max_scroll_x,
            rendered_grid_width_px,
        };
    }

    let (mut start, mut x) =
        find_first_scrollable_column(model, pinned_count, total_cols, default_w, scroll_x);
    if start >= total_cols {
        start = total_cols.saturating_sub(1);
        x = (total_scrollable_width_px - model.column_width(start, text_size)).max(0.0);
    }

    let left_offset_px = x - scroll_x;
    let right_edge = scroll_x + scrollable_clip_width_px;
    let mut end = start;
    let mut visible_scrollable_widths = Vec::new();
    while end < total_cols {
        let w = model.column_width(end, text_size);
        visible_scrollable_widths.push(w);
        x += w;
        end += 1;
        if x >= right_edge {
            break;
        }
    }

    HorizontalColumnSlice {
        row_number_width_px,
        pinned_count,
        pinned_widths,
        pinned_total_width_px,
        scrollable_viewport_width_px,
        scrollable_clip_width_px,
        visible_scrollable: start..end,
        visible_scrollable_widths,
        left_offset_px,
        total_scrollable_width_px,
        scroll_x,
        max_scroll_x,
        rendered_grid_width_px,
    }
}

fn find_first_scrollable_column(
    model: &TabularModel,
    pinned_count: usize,
    total_cols: usize,
    default_w: f32,
    scroll_x: f32,
) -> (usize, f32) {
    let mut col = pinned_count;
    let mut x = 0.0_f32;
    let mut found_start = false;
    for (&custom_col, &raw_w) in model.column_widths.range(pinned_count..total_cols) {
        let gap_cols = custom_col.saturating_sub(col);
        if gap_cols > 0 {
            let gap_w = gap_cols as f32 * default_w;
            if x + gap_w <= scroll_x {
                x += gap_w;
                col = custom_col;
            } else {
                let skip = ((scroll_x - x).max(0.0) / default_w).floor() as usize;
                let skip = skip.min(gap_cols.saturating_sub(1));
                col += skip;
                x += skip as f32 * default_w;
                found_start = true;
                break;
            }
        }
        let cw = if raw_w.is_finite() {
            raw_w.clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH)
        } else {
            default_w
        };
        if x + cw <= scroll_x {
            x += cw;
            col = custom_col + 1;
        } else {
            found_start = true;
            break;
        }
    }
    if !found_start && col < total_cols {
        let rem = total_cols - col;
        let skip = ((scroll_x - x).max(0.0) / default_w).floor() as usize;
        let skip = skip.min(rem.saturating_sub(1));
        col += skip;
        x += skip as f32 * default_w;
    }
    (col, x)
}
