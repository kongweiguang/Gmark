// @author kongweiguang

//! Interactive CSV/TSV actions on [`StructuredSurfaceView`]: column resize drag, auto-fit,
//! horizontal scrollbar & trackpad/`Shift+Wheel` scrolling, first-column pinning, and atomic
//! row/column mutations routed through `SourceSurfaceView::replace_document_range`.

use gmark_ui::theme::ThemeManager;
use gpui::{Context, ScrollEvent, px};

use crate::i18n;
use crate::view::{StructuredDomain, StructuredSurfaceView};

use super::model::TabularCellCoord;
use super::mutations::{
    default_inserted_column_name, prepare_delete_column, prepare_delete_row, prepare_insert_column,
    prepare_insert_row,
};
use super::state::{ColumnResizeDrag, HorizontalScrollDrag};

impl StructuredSurfaceView {
    /// Toggles freezing column 1 alongside the `#` row-number gutter.
    pub fn tabular_toggle_pin_first_column(&mut self, cx: &mut Context<Self>) {
        if let StructuredDomain::Tabular(tabular) = &mut self.domain {
            tabular.model.toggle_pin_first_column();
            cx.notify();
        }
    }

    /// Auto-fits `column`'s width from its header and up to the first 128 visible rows.
    pub fn tabular_auto_fit_column(&mut self, column: usize, cx: &mut Context<Self>) {
        let text_size = current_text_size(cx);
        if let StructuredDomain::Tabular(tabular) = &mut self.domain {
            tabular.last_text_size = text_size;
            if tabular
                .model
                .auto_fit_column_width(column, text_size)
                .is_some()
            {
                cx.notify();
            }
        }
    }

    /// Sets an explicit pixel width for `column` (clamped to `[MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH]`).
    pub fn tabular_set_column_width(&mut self, column: usize, width: f32, cx: &mut Context<Self>) {
        if let StructuredDomain::Tabular(tabular) = &mut self.domain
            && tabular.model.set_column_width(column, width)
        {
            cx.notify();
        }
    }

    /// Sets horizontal scroll position in pixels (clamped to `[0.0, max_scroll_x]`).
    pub fn tabular_set_horizontal_scroll(&mut self, scroll_x: f32, cx: &mut Context<Self>) {
        let text_size = current_text_size(cx);
        if let StructuredDomain::Tabular(tabular) = &mut self.domain {
            let viewport = tabular.measured_viewport_width();
            if tabular
                .model
                .set_horizontal_scroll(scroll_x, viewport, text_size)
            {
                cx.notify();
            }
        }
    }

    /// Resets `column`'s width back to the typography-derived default width.
    pub fn tabular_reset_column_width(&mut self, column: usize, cx: &mut Context<Self>) {
        if let StructuredDomain::Tabular(tabular) = &mut self.domain
            && tabular.model.reset_column_width(column)
        {
            cx.notify();
        }
    }

    /// Begins a column-width drag resize captured by the priority-95 window backdrop.
    pub(crate) fn tabular_begin_column_resize(
        &mut self,
        column: usize,
        start_x: f32,
        start_width: f32,
        cx: &mut Context<Self>,
    ) {
        if let StructuredDomain::Tabular(tabular) = &mut self.domain {
            tabular.hscroll_drag = None;
            tabular.column_resize_drag = Some(ColumnResizeDrag {
                column,
                start_x,
                start_width,
            });
            cx.notify();
        }
    }

    /// Begins a horizontal scrollbar thumb drag captured by the priority-95 window backdrop.
    pub(crate) fn tabular_begin_hscroll_drag(
        &mut self,
        drag: HorizontalScrollDrag,
        cx: &mut Context<Self>,
    ) {
        if let StructuredDomain::Tabular(tabular) = &mut self.domain {
            tabular.column_resize_drag = None;
            tabular.hscroll_drag = Some(drag);
            cx.notify();
        }
    }

    /// Updates an active column-resize or horizontal-scrollbar drag from window pointer movement.
    pub(crate) fn tabular_update_drag(
        &mut self,
        current_x: f32,
        dragging: bool,
        cx: &mut Context<Self>,
    ) {
        let text_size = current_text_size(cx);
        let StructuredDomain::Tabular(tabular) = &mut self.domain else {
            return;
        };
        if !dragging {
            tabular.column_resize_drag = None;
            tabular.hscroll_drag = None;
            cx.notify();
            return;
        }
        if let Some(drag) = tabular.column_resize_drag {
            let delta = current_x - drag.start_x;
            if tabular
                .model
                .set_column_width(drag.column, drag.start_width + delta)
            {
                cx.notify();
            }
            return;
        }
        if let Some(drag) = tabular.hscroll_drag {
            let max_travel = (drag.track_width - drag.thumb_width).max(1.0);
            let delta_x = current_x - drag.start_x;
            let next_scroll = drag.start_scroll_x + (delta_x / max_travel) * drag.max_scroll_x;
            let viewport = tabular.measured_viewport_width();
            if tabular
                .model
                .set_horizontal_scroll(next_scroll, viewport, text_size)
            {
                cx.notify();
            }
        }
    }

    /// Ends any active column-resize or horizontal-scrollbar drag gesture.
    pub(crate) fn tabular_end_drag(&mut self, cx: &mut Context<Self>) {
        if let StructuredDomain::Tabular(tabular) = &mut self.domain
            && (tabular.column_resize_drag.take().is_some()
                || tabular.hscroll_drag.take().is_some())
        {
            cx.notify();
        }
    }

    /// Jumps horizontal scroll position when the user clicks on the scrollbar track outside the thumb.
    pub(crate) fn tabular_jump_hscroll_track(
        &mut self,
        click_window_x: f32,
        lead_width: f32,
        track_width: f32,
        thumb_width: f32,
        max_scroll_x: f32,
        cx: &mut Context<Self>,
    ) {
        let text_size = current_text_size(cx);
        let StructuredDomain::Tabular(tabular) = &mut self.domain else {
            return;
        };
        let panel_origin_x = tabular
            .viewport_bounds
            .lock()
            .ok()
            .and_then(|b| *b)
            .map_or(0.0, |b| f32::from(b.origin.x));
        let local_track_x = (click_window_x - panel_origin_x - lead_width).clamp(0.0, track_width);
        let max_travel = (track_width - thumb_width).max(1.0);
        let centered = (local_track_x - thumb_width * 0.5).clamp(0.0, max_travel);
        let target_scroll = (centered / max_travel) * max_scroll_x;
        let viewport = tabular.measured_viewport_width();
        if tabular
            .model
            .set_horizontal_scroll(target_scroll, viewport, text_size)
        {
            cx.notify();
        }
    }

    /// Handles horizontal trackpad scroll and `Shift + Wheel` on the table panel.
    ///
    /// Returns `true` when the event should stop propagating (pure horizontal scroll or `Shift + Wheel`),
    /// leaving normal vertical scrolling untouched for `uniform_list`.
    pub fn tabular_handle_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let text_size = current_text_size(cx);
        let StructuredDomain::Tabular(tabular) = &mut self.domain else {
            return false;
        };
        let delta = event.delta.pixel_delta(px(36.0));
        let dx = f32::from(delta.x);
        let dy = f32::from(delta.y);
        let shift_horizontal = event.modifiers.shift && dx.abs() < 0.01 && dy.abs() > 0.01;
        let scroll_delta = if shift_horizontal {
            -dy
        } else if dx.abs() > 0.01 {
            -dx
        } else {
            return false;
        };
        let viewport = tabular.measured_viewport_width();
        if tabular
            .model
            .scroll_horizontal_by(scroll_delta, viewport, text_size)
        {
            cx.notify();
        }
        shift_horizontal || dx.abs() > dy.abs()
    }

    /// Atomically inserts an empty delimited row above or below `target_record` (or appends when
    /// `target_record` is `None` and `above == false`).
    pub fn tabular_insert_row(
        &mut self,
        target_record: Option<u64>,
        above: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        self.commit_or_cancel_tabular_edit_on_blur(cx);
        if self.is_read_only_effective(cx) {
            if let StructuredDomain::Tabular(tabular) = &mut self.domain {
                tabular.error = Some(i18n::tabular_read_only_error(cx));
            }
            cx.notify();
            return false;
        }
        let doc = self.source_surface.read(cx).document().clone();
        let (prepared, prev_col) = match &mut self.domain {
            StructuredDomain::Tabular(tabular) => {
                let col = tabular.selected_cell.map_or(0, |c| c.column);
                match prepare_insert_row(&tabular.model, &doc, target_record, above) {
                    Ok(edit) => (edit, col),
                    Err(err) => {
                        tabular.error = Some(err.into());
                        cx.notify();
                        return false;
                    }
                }
            }
            _ => return false,
        };
        let applied = self.source_surface.update(cx, |source, cx| {
            source.replace_document_range(
                prepared.document_range.clone(),
                &prepared.replacement,
                cx,
            )
        });
        if !applied {
            return false;
        }
        self.rebuild_projection(cx);
        if let StructuredDomain::Tabular(tabular) = &mut self.domain {
            tabular.error = None;
            if let Some(mut focus) = prepared.focus_after {
                let cols = tabular.model.column_count();
                if cols > 0 {
                    focus.column = prev_col.min(cols.saturating_sub(1));
                }
                tabular.reveal_cell(focus);
            }
        }
        cx.notify();
        true
    }

    /// Atomically deletes `target_record` through `SourceSurfaceView::replace_document_range`.
    pub fn tabular_delete_row(&mut self, target_record: u64, cx: &mut Context<Self>) -> bool {
        self.commit_or_cancel_tabular_edit_on_blur(cx);
        if self.is_read_only_effective(cx) {
            if let StructuredDomain::Tabular(tabular) = &mut self.domain {
                tabular.error = Some(i18n::tabular_read_only_error(cx));
            }
            cx.notify();
            return false;
        }
        let doc = self.source_surface.read(cx).document().clone();
        let (prepared, prev_col) = match &mut self.domain {
            StructuredDomain::Tabular(tabular) => {
                let col = tabular.selected_cell.map_or(0, |c| c.column);
                match prepare_delete_row(&tabular.model, &doc, target_record) {
                    Ok(edit) => (edit, col),
                    Err(err) => {
                        tabular.error = Some(err.into());
                        cx.notify();
                        return false;
                    }
                }
            }
            _ => return false,
        };
        let applied = self.source_surface.update(cx, |source, cx| {
            source.replace_document_range(
                prepared.document_range.clone(),
                &prepared.replacement,
                cx,
            )
        });
        if !applied {
            return false;
        }
        self.rebuild_projection(cx);
        if let StructuredDomain::Tabular(tabular) = &mut self.domain {
            tabular.error = None;
            if let Some(mut focus) = prepared.focus_after {
                let cols = tabular.model.column_count();
                if cols > 0 {
                    focus.column = prev_col.min(cols.saturating_sub(1));
                }
                tabular.reveal_cell(focus);
            } else {
                tabular.selected_cell = None;
            }
        }
        cx.notify();
        true
    }

    /// Atomically inserts a column before or after `target_col` as ONE document replacement so a
    /// single `Ctrl+Z` undoes the entire column insertion, shifting column metadata in lockstep.
    pub fn tabular_insert_column(
        &mut self,
        target_col: usize,
        before: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        self.commit_or_cancel_tabular_edit_on_blur(cx);
        if self.is_read_only_effective(cx) {
            if let StructuredDomain::Tabular(tabular) = &mut self.domain {
                tabular.error = Some(i18n::tabular_read_only_error(cx));
            }
            cx.notify();
            return false;
        }
        let doc = self.source_surface.read(cx).document().clone();
        let (prepared, insert_at, prev_row, backup) = match &mut self.domain {
            StructuredDomain::Tabular(tabular) => {
                if tabular.truncated {
                    tabular.error = Some(i18n::tabular_truncated_column_edit_error(cx));
                    cx.notify();
                    return false;
                }
                let col_count = tabular.model.column_count();
                let insert_at = if before {
                    target_col.min(col_count)
                } else {
                    target_col.saturating_add(1).min(col_count)
                };
                let header_name = default_inserted_column_name(&tabular.model);
                let prev_row = tabular.selected_cell.and_then(|c| c.record);
                let edit = match prepare_insert_column(
                    &tabular.model,
                    &doc,
                    target_col,
                    before,
                    &header_name,
                    tabular.truncated,
                ) {
                    Ok(edit) => edit,
                    Err(err) => {
                        tabular.error = Some(err.into());
                        cx.notify();
                        return false;
                    }
                };
                let backup = (
                    tabular.model.column_widths.clone(),
                    tabular.model.filter_column,
                    tabular.model.sort,
                );
                // Shift metadata BEFORE `replace_document_range` because synchronous `ContentChanged`
                // rebuilds the index immediately and prunes out-of-range keys.
                tabular.model.shift_metadata_for_column_insert(insert_at);
                (edit, insert_at, prev_row, backup)
            }
            _ => return false,
        };
        let applied = self.source_surface.update(cx, |source, cx| {
            source.replace_document_range(
                prepared.document_range.clone(),
                &prepared.replacement,
                cx,
            )
        });
        if !applied {
            if let StructuredDomain::Tabular(tabular) = &mut self.domain {
                tabular.model.column_widths = backup.0;
                tabular.model.filter_column = backup.1;
                tabular.model.sort = backup.2;
            }
            return false;
        }
        self.rebuild_projection(cx);
        if let StructuredDomain::Tabular(tabular) = &mut self.domain {
            tabular.error = None;
            let focus_rec = prev_row
                .filter(|&r| r < tabular.model.total_record_count())
                .or_else(|| prepared.focus_after.and_then(|c| c.record));
            let focus = TabularCellCoord {
                record: focus_rec,
                column: insert_at.min(tabular.model.column_count().saturating_sub(1)),
            };
            tabular.reveal_cell(focus);
        }
        cx.notify();
        true
    }

    /// Atomically deletes `target_col` across all records as ONE document replacement so a single
    /// `Ctrl+Z` restores the column losslessly, shifting column widths/sort/filter indices.
    pub fn tabular_delete_column(&mut self, target_col: usize, cx: &mut Context<Self>) -> bool {
        self.commit_or_cancel_tabular_edit_on_blur(cx);
        if self.is_read_only_effective(cx) {
            if let StructuredDomain::Tabular(tabular) = &mut self.domain {
                tabular.error = Some(i18n::tabular_read_only_error(cx));
            }
            cx.notify();
            return false;
        }
        let doc = self.source_surface.read(cx).document().clone();
        let (prepared, prev_row, backup) = match &mut self.domain {
            StructuredDomain::Tabular(tabular) => {
                if tabular.truncated {
                    tabular.error = Some(i18n::tabular_truncated_column_edit_error(cx));
                    cx.notify();
                    return false;
                }
                if tabular.model.column_count() <= 1 {
                    tabular.error = Some(i18n::tabular_last_column_delete_error(cx));
                    cx.notify();
                    return false;
                }
                let prev_row = tabular.selected_cell.and_then(|c| c.record);
                let edit = match prepare_delete_column(
                    &tabular.model,
                    &doc,
                    target_col,
                    tabular.truncated,
                ) {
                    Ok(edit) => edit,
                    Err(err) => {
                        tabular.error = Some(err.into());
                        cx.notify();
                        return false;
                    }
                };
                let backup = (
                    tabular.model.column_widths.clone(),
                    tabular.model.filter_column,
                    tabular.model.sort,
                );
                tabular.model.shift_metadata_for_column_delete(target_col);
                (edit, prev_row, backup)
            }
            _ => return false,
        };
        let applied = self.source_surface.update(cx, |source, cx| {
            source.replace_document_range(
                prepared.document_range.clone(),
                &prepared.replacement,
                cx,
            )
        });
        if !applied {
            if let StructuredDomain::Tabular(tabular) = &mut self.domain {
                tabular.model.column_widths = backup.0;
                tabular.model.filter_column = backup.1;
                tabular.model.sort = backup.2;
            }
            return false;
        }
        self.rebuild_projection(cx);
        if let StructuredDomain::Tabular(tabular) = &mut self.domain {
            tabular.error = None;
            if let Some(mut focus) = prepared.focus_after {
                focus.record = prev_row
                    .filter(|&r| r < tabular.model.total_record_count())
                    .or(focus.record);
                tabular.reveal_cell(focus);
            }
        }
        cx.notify();
        true
    }
}

fn current_text_size(cx: &gpui::App) -> f32 {
    cx.try_global::<ThemeManager>()
        .map_or(16.0, |tm| tm.current_arc().typography.text_size)
}
