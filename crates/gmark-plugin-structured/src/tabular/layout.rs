// @author kongweiguang

//! Unified CSV/TSV grid geometry constants and viewport/typography-aware column calculations.
//!
//! Single source of truth shared by header cells, data rows, and column pager controls so
//! narrow windows, Split panes, and 10–40px / 100–300% typography stay pixel-aligned with zero
//! column drift or `TextInput` vertical clipping.

use gmark_plugin_source::source_row_height_px;

use super::model::{DEFAULT_COLUMN_WINDOW, TabularModel};

/// Baseline row height for sticky header and virtualized data rows (ensures zero `TextInput` clip).
pub const TABULAR_ROW_HEIGHT: f32 = 34.0;
/// Fixed baseline width of the leading row-number (`#`) gutter column at default font size.
pub const TABULAR_ROW_NUMBER_WIDTH: f32 = 52.0;
/// Fixed baseline width of every data and header column cell at default font size (`<= 16px`).
pub const TABULAR_CELL_WIDTH: f32 = 160.0;

const BASE_TEXT_SIZE: f32 = 16.0;
const INLINE_INPUT_MIN_ROW_HEIGHT: f32 = 34.0;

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

/// Computes how many columns fit cleanly inside `viewport_width` at the given `text_size`.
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
    tabular_row_number_width_px(text_size) + visible_columns as f32 * tabular_cell_width_px(text_size)
}

/// Computes the exact pixel width occupied by the row-number gutter plus `visible_columns` cells.
#[must_use]
pub fn tabular_grid_width(visible_columns: usize) -> f32 {
    tabular_grid_width_for_font(visible_columns, BASE_TEXT_SIZE)
}

impl TabularModel {
    /// Synchronizes `column_window_size` to fit `viewport_width` at the active `text_size`.
    pub fn sync_viewport_width_for_font(&mut self, viewport_width: f32, text_size: f32) -> bool {
        let next_size = tabular_visible_column_capacity_for_font(viewport_width, text_size);
        let total = self.column_count();
        let max_start = total.saturating_sub(next_size);
        let next_start = self.column_window_start.min(max_start);
        if self.column_window_size == next_size && self.column_window_start == next_start {
            return false;
        }
        self.column_window_size = next_size;
        self.column_window_start = next_start;
        true
    }

    /// Synchronizes `column_window_size` to fit `viewport_width` and clamps `column_window_start`
    /// so narrow/Split viewports page cleanly without clipping or blank trailing pages.
    pub fn sync_viewport_width(&mut self, viewport_width: f32) -> bool {
        self.sync_viewport_width_for_font(viewport_width, BASE_TEXT_SIZE)
    }

    /// Returns `true` when hidden columns exist to the left of the current visible window.
    #[must_use]
    pub fn can_shift_columns_prev(&self) -> bool {
        self.column_window_start > 0
    }

    /// Returns `true` when hidden columns exist to the right of the current visible window.
    #[must_use]
    pub fn can_shift_columns_next(&self) -> bool {
        self.visible_column_range().end < self.column_count()
    }

    /// Shifts `column_window_start` if needed so `column` is inside `visible_column_range()`.
    pub fn ensure_column_visible(&mut self, column: usize) -> bool {
        let total = self.column_count();
        if column >= total {
            return false;
        }
        let range = self.visible_column_range();
        if range.contains(&column) {
            return false;
        }
        let max_start = total.saturating_sub(self.column_window_size);
        let next_start = if column < range.start {
            column
        } else {
            column
                .saturating_add(1)
                .saturating_sub(self.column_window_size)
                .min(max_start)
        };
        if self.column_window_start != next_start {
            self.column_window_start = next_start;
            return true;
        }
        false
    }
}
