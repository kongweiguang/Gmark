// @author kongweiguang

//! Per-column width management, first-column pinning, horizontal scroll clamping, viewport
//! synchronization, and logical `Tab` / `Shift+Tab` cell stepping for [`TabularModel`].

use super::layout::{
    BASE_TEXT_SIZE, compute_horizontal_slice, tabular_cell_width_px,
    tabular_visible_column_capacity_for_font,
};
use super::model::{MAX_COLUMN_WIDTH, MIN_COLUMN_WIDTH, TabularCellCoord, TabularModel};

impl TabularModel {
    /// Returns the resolved pixel width of `column` at `text_size` (user override or font default).
    #[must_use]
    pub fn column_width(&self, column: usize, text_size: f32) -> f32 {
        self.column_widths
            .get(&column)
            .copied()
            .filter(|w| w.is_finite())
            .map(|w| w.clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH))
            .unwrap_or_else(|| tabular_cell_width_px(text_size))
    }

    /// Sets an explicit user column width clamped to `[MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH]`.
    pub fn set_column_width(&mut self, column: usize, width: f32) -> bool {
        if column >= self.column_count() || !width.is_finite() {
            return false;
        }
        let clamped = width.clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH).round();
        let changed = self
            .column_widths
            .get(&column)
            .is_none_or(|&prev| (prev - clamped).abs() >= 0.5);
        if changed {
            self.column_widths.insert(column, clamped);
            self.clamp_horizontal_scroll_to_last_viewport();
        }
        changed
    }

    /// Resets `column` back to the typography-derived default width.
    pub fn reset_column_width(&mut self, column: usize) -> bool {
        let removed = self.column_widths.remove(&column).is_some();
        if removed {
            self.clamp_horizontal_scroll_to_last_viewport();
        }
        removed
    }

    /// Returns active pinned column count (`0` or `1`, clamped to `column_count().min(1)`).
    #[must_use]
    pub fn effective_pinned_columns(&self) -> usize {
        self.pinned_columns.min(self.column_count().min(1))
    }

    /// Sets pinned leading column count (`0` or `1`), clamping horizontal scroll to the new range.
    pub fn set_pinned_columns(&mut self, count: usize) -> bool {
        let next = count.min(self.column_count().min(1));
        if self.pinned_columns == next {
            return false;
        }
        self.pinned_columns = next;
        self.clamp_horizontal_scroll_to_last_viewport();
        true
    }

    /// Toggles freezing column 0 alongside the `#` row-number gutter; returns new pinned state.
    pub fn toggle_pin_first_column(&mut self) -> bool {
        if self.column_count() == 0 {
            self.pinned_columns = 0;
            return false;
        }
        let next = usize::from(self.effective_pinned_columns() == 0);
        self.set_pinned_columns(next);
        self.effective_pinned_columns() == 1
    }

    /// Returns the horizontal `(start_x, end_x)` span of `column` within the scrollable region,
    /// or `None` if `column` is pinned or out of bounds.
    #[must_use]
    pub fn column_x_span_in_scrollable(&self, column: usize, text_size: f32) -> Option<(f32, f32)> {
        let total = self.column_count();
        let pinned = self.effective_pinned_columns();
        if column < pinned || column >= total {
            return None;
        }
        let default_w = tabular_cell_width_px(text_size);
        let mut x = (column - pinned) as f32 * default_w;
        for (_, &raw_w) in self.column_widths.range(pinned..column) {
            if raw_w.is_finite() {
                x += raw_w.clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH) - default_w;
            }
        }
        let w = self.column_width(column, text_size);
        Some((x, x + w))
    }

    /// Clamps `horizontal_scroll_px` against the last known viewport width and font size.
    pub fn clamp_horizontal_scroll_to_last_viewport(&mut self) {
        if !self.horizontal_scroll_px.is_finite() || self.horizontal_scroll_px < 0.0 {
            self.horizontal_scroll_px = 0.0;
        }
        if self.last_viewport_width > 1.0 {
            let slice =
                compute_horizontal_slice(self, self.last_viewport_width, self.last_text_size);
            self.horizontal_scroll_px = slice.scroll_x;
        }
    }

    /// Sets `horizontal_scroll_px` clamped to `[0.0, max_scroll_x]` for the given viewport/font.
    pub fn set_horizontal_scroll(
        &mut self,
        scroll_x: f32,
        viewport_width: f32,
        text_size: f32,
    ) -> bool {
        if viewport_width.is_finite() && viewport_width > 1.0 {
            self.last_viewport_width = viewport_width;
        }
        if text_size.is_finite() {
            self.last_text_size = text_size.clamp(10.0, 40.0);
        }
        let slice = compute_horizontal_slice(self, viewport_width, text_size);
        let next = if scroll_x.is_finite() {
            scroll_x.clamp(0.0, slice.max_scroll_x)
        } else {
            0.0
        };
        if (next - self.horizontal_scroll_px).abs() < 0.25 {
            return false;
        }
        self.horizontal_scroll_px = next;
        let updated = compute_horizontal_slice(self, viewport_width, text_size);
        if !updated.visible_scrollable.is_empty() {
            self.column_window_start = updated.visible_scrollable.start;
        }
        true
    }

    /// Adjusts `horizontal_scroll_px` by `delta_px` (positive scrolls right, negative scrolls left).
    pub fn scroll_horizontal_by(
        &mut self,
        delta_px: f32,
        viewport_width: f32,
        text_size: f32,
    ) -> bool {
        if !delta_px.is_finite() {
            return false;
        }
        self.set_horizontal_scroll(
            self.horizontal_scroll_px + delta_px,
            viewport_width,
            text_size,
        )
    }

    /// Synchronizes `column_window_size`, cached viewport width, and clamped scroll offset.
    pub fn sync_viewport_width_for_font(&mut self, viewport_width: f32, text_size: f32) -> bool {
        let next_size = tabular_visible_column_capacity_for_font(viewport_width, text_size);
        let total = self.column_count();
        let max_start = total.saturating_sub(next_size);
        let next_start = self.column_window_start.min(max_start);
        let prev_scroll = self.horizontal_scroll_px;
        if viewport_width.is_finite() && viewport_width > 1.0 {
            self.last_viewport_width = viewport_width;
        }
        if text_size.is_finite() {
            self.last_text_size = text_size.clamp(10.0, 40.0);
        }
        let window_changed =
            self.column_window_size != next_size || self.column_window_start != next_start;
        self.column_window_size = next_size;
        self.column_window_start = next_start;
        self.clamp_horizontal_scroll_to_last_viewport();
        window_changed || (self.horizontal_scroll_px - prev_scroll).abs() >= 0.5
    }

    /// Synchronizes `column_window_size` to fit `viewport_width` and clamps scroll/window bounds.
    pub fn sync_viewport_width(&mut self, viewport_width: f32) -> bool {
        self.sync_viewport_width_for_font(viewport_width, BASE_TEXT_SIZE)
    }

    /// Returns `true` when hidden columns exist to the left of the current visible window.
    #[must_use]
    pub fn can_shift_columns_prev(&self) -> bool {
        self.column_window_start > 0 || self.horizontal_scroll_px > 0.5
    }

    /// Returns `true` when hidden columns exist to the right of the current visible window.
    #[must_use]
    pub fn can_shift_columns_next(&self) -> bool {
        self.visible_column_range().end < self.column_count()
    }

    /// Smoothly scrolls horizontally so `column` is fully visible inside `viewport_width`.
    pub fn ensure_column_visible_in_viewport(
        &mut self,
        column: usize,
        viewport_width: f32,
        text_size: f32,
    ) -> bool {
        let total = self.column_count();
        if column >= total {
            return false;
        }
        if column < self.effective_pinned_columns() {
            return false;
        }
        let mut changed = self.ensure_column_window_contains(column);
        let slice = compute_horizontal_slice(self, viewport_width, text_size);
        let Some((col_start, col_end)) = self.column_x_span_in_scrollable(column, text_size) else {
            return changed;
        };
        let next_scroll = if col_start < slice.scroll_x {
            col_start
        } else if col_end > slice.scroll_x + slice.scrollable_viewport_width_px {
            (col_end - slice.scrollable_viewport_width_px).max(0.0)
        } else {
            slice.scroll_x
        };
        let clamped = next_scroll.clamp(0.0, slice.max_scroll_x);
        if (clamped - self.horizontal_scroll_px).abs() >= 0.5 {
            self.horizontal_scroll_px = clamped;
            changed = true;
        }
        changed
    }

    /// Ensures `column` is visible in both the sliding window and the horizontal scroll viewport.
    pub fn ensure_column_visible(&mut self, column: usize) -> bool {
        let viewport = self.last_viewport_width;
        let text_size = self.last_text_size;
        if viewport > 1.0 {
            self.ensure_column_visible_in_viewport(column, viewport, text_size)
        } else {
            self.ensure_column_window_contains(column)
        }
    }

    fn ensure_column_window_contains(&mut self, column: usize) -> bool {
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

    /// Computes the next or previous logical cell coordinate for `Tab` / `Shift+Tab` stepping.
    #[must_use]
    pub fn adjacent_cell(
        &self,
        current: TabularCellCoord,
        forward: bool,
    ) -> Option<TabularCellCoord> {
        let cols = self.column_count();
        let rows = self.visible_row_count();
        if cols == 0 {
            return None;
        }
        if current.record.is_none() {
            if forward {
                if current.column + 1 < cols {
                    return Some(TabularCellCoord {
                        record: None,
                        column: current.column + 1,
                    });
                }
                return self.record_at_display_row(0).map(|rec| TabularCellCoord {
                    record: Some(rec),
                    column: 0,
                });
            }
            return (current.column > 0).then_some(TabularCellCoord {
                record: None,
                column: current.column.saturating_sub(1),
            });
        }
        let cur_display = current
            .record
            .and_then(|rec| self.display_row_for_record(rec))?;
        if forward {
            if current.column + 1 < cols {
                Some(TabularCellCoord {
                    record: current.record,
                    column: current.column + 1,
                })
            } else if cur_display + 1 < rows {
                self.record_at_display_row(cur_display + 1)
                    .map(|rec| TabularCellCoord {
                        record: Some(rec),
                        column: 0,
                    })
            } else {
                None
            }
        } else if current.column > 0 {
            Some(TabularCellCoord {
                record: current.record,
                column: current.column - 1,
            })
        } else if cur_display > 0 {
            self.record_at_display_row(cur_display - 1)
                .map(|rec| TabularCellCoord {
                    record: Some(rec),
                    column: cols - 1,
                })
        } else if self.has_headers {
            Some(TabularCellCoord {
                record: None,
                column: cols - 1,
            })
        } else {
            None
        }
    }
}
