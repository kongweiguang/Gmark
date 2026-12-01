// @author kongweiguang

//! Unified CSV/TSV grid geometry constants and viewport-aware column window calculations.
//!
//! Single source of truth shared by header cells, data rows, and column pager controls so
//! narrow windows and Split panes stay pixel-aligned with zero column drift or stray borders.

use super::model::{DEFAULT_COLUMN_WINDOW, TabularModel};

/// Logical row height for sticky header and virtualized data rows.
pub const TABULAR_ROW_HEIGHT: f32 = 28.0;
/// Fixed width of the leading row-number (`#`) gutter column.
pub const TABULAR_ROW_NUMBER_WIDTH: f32 = 52.0;
/// Fixed width of every data and header column cell (`flex_shrink_0()`).
pub const TABULAR_CELL_WIDTH: f32 = 160.0;

/// Computes how many `TABULAR_CELL_WIDTH` columns fit cleanly inside `viewport_width` alongside
/// the fixed `TABULAR_ROW_NUMBER_WIDTH` row-number gutter.
#[must_use]
pub fn tabular_visible_column_capacity(viewport_width: f32) -> usize {
    if !viewport_width.is_finite() || viewport_width <= 0.0 {
        return DEFAULT_COLUMN_WINDOW;
    }
    let usable = (viewport_width - TABULAR_ROW_NUMBER_WIDTH).max(TABULAR_CELL_WIDTH);
    let cols = (usable / TABULAR_CELL_WIDTH).floor() as usize;
    cols.clamp(1, DEFAULT_COLUMN_WINDOW)
}

/// Computes the exact pixel width occupied by the row-number gutter plus `visible_columns` cells.
#[must_use]
pub fn tabular_grid_width(visible_columns: usize) -> f32 {
    TABULAR_ROW_NUMBER_WIDTH + visible_columns as f32 * TABULAR_CELL_WIDTH
}

impl TabularModel {
    /// Synchronizes `column_window_size` to fit `viewport_width` and clamps `column_window_start`
    /// so narrow/Split viewports page cleanly without clipping or blank trailing pages.
    pub fn sync_viewport_width(&mut self, viewport_width: f32) -> bool {
        let next_size = tabular_visible_column_capacity(viewport_width);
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
