// @author kongweiguang

//! CSV/TSV Tabular and JSON Lines interactive action helpers for [`StructuredSurfaceView`].
//!
//! Routes every cell and record mutation through `SourceSurfaceView::replace_document_range`
//! so recovery journaling, `ContentChanged`, and `DirtyChanged` remain strictly synchronized,
//! and supports focus-loss auto-commit plus `Tab`/`Shift+Tab` cell stepping.

use gpui::{Context, ScrollStrategy, Window};

use crate::json_lines::model::PreparedJsonLinesOutcome;
use crate::tabular::state::PreparedTabularOutcome;
use crate::tabular::{SortDirection, TabularCellCoord};

use super::{PendingFocusTarget, StructuredDomain, StructuredSurfaceView};

impl StructuredSurfaceView {
    // ---- Tabular interactive helpers ----

    /// Toggles whether row 1 is treated as column headers (`has_headers`), rebuilding the index.
    pub fn tabular_toggle_has_headers(&mut self, cx: &mut Context<Self>) {
        let doc = self.source_surface.read(cx).document().clone();
        if let StructuredDomain::Tabular(tabular) = &mut self.domain {
            tabular.cancel_cell_edit();
            tabular.model.has_headers = !tabular.model.has_headers;
            tabular.rebuild_from_document(&doc);
            cx.notify();
        }
    }

    /// Advances or rewinds the horizontal column sliding window in CSV/TSV tables.
    pub fn tabular_shift_columns(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let StructuredDomain::Tabular(tabular) = &mut self.domain {
            tabular.model.shift_column_window(forward);
            cx.notify();
        }
    }

    /// Cycles column sort order (`None -> Ascending -> Descending -> None`).
    pub fn tabular_toggle_sort(&mut self, column: usize, cx: &mut Context<Self>) {
        if let StructuredDomain::Tabular(tabular) = &mut self.domain {
            tabular.model.toggle_sort(column);
            cx.notify();
        }
    }

    /// Explicitly sets a column's sort direction (used by right-click context menu).
    pub fn tabular_set_sort(
        &mut self,
        column: usize,
        direction: SortDirection,
        cx: &mut Context<Self>,
    ) {
        if let StructuredDomain::Tabular(tabular) = &mut self.domain {
            tabular.model.set_sort(column, direction);
            cx.notify();
        }
    }

    /// Handles single-click sort and double-click inline rename on CSV/TSV column headers.
    ///
    /// Restores the pre-first-click sort state on `click_count >= 2` so double-clicking a header
    /// to edit its name never leaves the table unexpectedly re-sorted.
    pub fn tabular_handle_header_click(
        &mut self,
        column: usize,
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target_coord = TabularCellCoord {
            record: None,
            column,
        };
        if matches!(
            &self.domain,
            StructuredDomain::Tabular(t) if t.editing_cell == Some(target_coord)
        ) {
            return;
        }
        if matches!(
            &self.domain,
            StructuredDomain::Tabular(t) if t.editing_cell.is_some()
        ) {
            self.commit_or_cancel_tabular_edit_on_blur(cx);
        }
        let has_headers = matches!(
            &self.domain,
            StructuredDomain::Tabular(t) if t.model.has_headers
        );
        if click_count >= 2 && has_headers && !self.is_read_only_effective(cx) {
            if let StructuredDomain::Tabular(tabular) = &mut self.domain
                && let Some((prev_col, prev_sort)) = tabular.last_header_click_prev_sort.take()
                && prev_col == column
            {
                tabular.model.restore_sort(prev_sort);
            }
            let _ = self.begin_tabular_cell_edit(target_coord, Some(window), cx);
        } else if click_count == 1
            && let StructuredDomain::Tabular(tabular) = &mut self.domain
        {
            tabular.last_header_click_prev_sort = Some((column, tabular.model.sort));
            tabular.model.toggle_sort(column);
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    /// Selects a cell, or starts inline editing if it was already selected (disabled in `Preview`).
    pub fn tabular_select_or_edit_cell(
        &mut self,
        coord: TabularCellCoord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(
            &self.domain,
            StructuredDomain::Tabular(t) if t.editing_cell == Some(coord)
        ) {
            return;
        }
        if matches!(
            &self.domain,
            StructuredDomain::Tabular(t) if t.editing_cell.is_some()
        ) {
            self.commit_or_cancel_tabular_edit_on_blur(cx);
        }
        let already_selected = matches!(
            &self.domain,
            StructuredDomain::Tabular(t) if t.selected_cell == Some(coord)
        );
        if already_selected && !self.mode.is_read_only_projection() {
            let _ = self.begin_tabular_cell_edit(coord, Some(window), cx);
        } else if let StructuredDomain::Tabular(tabular) = &mut self.domain {
            tabular.selected_cell = Some(coord);
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    /// Opens inline `TextInput` editing for a CSV/TSV cell (blocked in read-only `Preview`).
    pub fn begin_tabular_cell_edit(
        &mut self,
        coord: TabularCellCoord,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.mode.is_read_only_projection() {
            return false;
        }
        let read_only = self.source_surface.read(cx).is_read_only();
        if let StructuredDomain::Tabular(tabular) = &mut self.domain {
            let ok = tabular.begin_cell_edit(coord, read_only, window, cx);
            cx.notify();
            return ok;
        }
        false
    }

    /// Commits the active CSV/TSV inline cell edit through `SourceSurfaceView::replace_document_range`.
    pub fn commit_tabular_cell_edit(&mut self, cx: &mut Context<Self>) -> bool {
        self.commit_tabular_cell_edit_inner(true, cx)
    }

    /// Auto-commits (or cancels on error) the active CSV/TSV inline cell edit when focus leaves
    /// the cell input, without stealing focus back from the newly focused control.
    pub(crate) fn commit_or_cancel_tabular_edit_on_blur(&mut self, cx: &mut Context<Self>) {
        let _ = self.commit_tabular_cell_edit_inner(false, cx);
        if let StructuredDomain::Tabular(tabular) = &mut self.domain
            && tabular.editing_cell.is_some()
        {
            tabular.cancel_cell_edit();
            cx.notify();
        }
    }

    /// Commits the active cell edit and advances (`Tab`) or retreats (`Shift+Tab`) to the adjacent cell.
    pub(crate) fn tabular_step_edit_cell(&mut self, forward: bool, cx: &mut Context<Self>) {
        let current = match &self.domain {
            StructuredDomain::Tabular(t) => t.editing_cell,
            _ => None,
        };
        let Some(current) = current else {
            return;
        };
        let _ = self.commit_tabular_cell_edit_inner(false, cx);
        if matches!(&self.domain, StructuredDomain::Tabular(t) if t.editing_cell.is_some()) {
            return;
        }
        let read_only = self.is_read_only_effective(cx);
        let next_coord = match &self.domain {
            StructuredDomain::Tabular(t) => t.adjacent_cell(current, forward),
            _ => None,
        };
        if let Some(next) = next_coord {
            if let StructuredDomain::Tabular(tabular) = &mut self.domain {
                tabular.reveal_cell(next);
                if tabular.begin_cell_edit(next, read_only, None, cx) {
                    self.pending_focus = Some(PendingFocusTarget::TabularCellInput);
                } else {
                    self.pending_focus = Some(PendingFocusTarget::Surface);
                }
            }
        } else {
            self.pending_focus = Some(PendingFocusTarget::Surface);
        }
        cx.notify();
    }

    fn commit_tabular_cell_edit_inner(
        &mut self,
        restore_surface_focus: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.mode.is_read_only_projection() {
            return false;
        }
        let (doc, read_only) = {
            let src = self.source_surface.read(cx);
            (src.document().clone(), src.is_read_only())
        };
        let prepared = match &mut self.domain {
            StructuredDomain::Tabular(tabular) => tabular.prepare_cell_edit(&doc, read_only, cx),
            _ => return false,
        };
        let mut committed = false;
        match prepared {
            PreparedTabularOutcome::Apply(edit) => {
                let applied = self.source_surface.update(cx, |source, cx| {
                    source.replace_document_range(
                        edit.document_range.clone(),
                        &edit.replacement,
                        cx,
                    )
                });
                if applied {
                    if let StructuredDomain::Tabular(tabular) = &mut self.domain {
                        tabular.finish_committed_edit(&edit);
                    }
                    self.last_projected_revision = Some(doc.revision());
                    self.notify_dirty_if_changed(cx);
                    if restore_surface_focus {
                        self.pending_focus = Some(PendingFocusTarget::Surface);
                    }
                    committed = true;
                }
            }
            PreparedTabularOutcome::Unchanged => {
                if restore_surface_focus {
                    self.pending_focus = Some(PendingFocusTarget::Surface);
                }
            }
            PreparedTabularOutcome::Rejected => {}
        }
        cx.notify();
        committed
    }

    // ---- JSON Lines interactive helpers ----

    /// Append an empty object record (`{}`) at the end of a JSONL document and automatically select it into inline editing state.
    ///
    /// Lets a newly created blank JSONL document in the default Live mode accept input immediately without switching to Source; writes are refused in read-only or Preview mode.
    pub fn jsonl_append_record(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_read_only_effective(cx) {
            return false;
        }
        if matches!(
            &self.domain,
            StructuredDomain::JsonLines(j) if j.editing_record.is_some()
        ) {
            self.commit_or_cancel_jsonl_edit_on_blur(cx);
        }
        let doc = self.source_surface.read(cx).document().clone();
        let edit = crate::json_lines::JsonLinesState::prepare_append_record(&doc);
        let applied = self.source_surface.update(cx, |source, cx| {
            source.replace_document_range(edit.range, &edit.replacement, cx)
        });
        if !applied {
            return false;
        }
        self.rebuild_projection(cx);
        let (doc, read_only) = {
            let src = self.source_surface.read(cx);
            (src.document().clone(), self.is_read_only_effective(cx))
        };
        let epoch = self.document_epoch;
        if let StructuredDomain::JsonLines(jsonl) = &mut self.domain
            && let Some(last_idx) = jsonl.records().len().checked_sub(1)
        {
            jsonl.selected_record = Some(last_idx);
            if let Some(display_row) = jsonl.display_row_for_record(last_idx) {
                jsonl
                    .scroll_handle
                    .scroll_to_item(display_row, ScrollStrategy::Nearest);
            }
            if jsonl.begin_record_edit(last_idx, &doc, epoch, read_only, None, cx) {
                self.pending_focus = Some(PendingFocusTarget::JsonLinesEditInput);
            }
        }
        cx.notify();
        true
    }

    /// Selects a JSONL record, or starts inline editing if already selected (disabled in `Preview`).
    pub fn jsonl_select_or_edit_record(
        &mut self,
        record_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(
            &self.domain,
            StructuredDomain::JsonLines(j) if j.editing_record == Some(record_idx)
        ) {
            return;
        }
        if matches!(
            &self.domain,
            StructuredDomain::JsonLines(j) if j.editing_record.is_some()
        ) {
            self.commit_or_cancel_jsonl_edit_on_blur(cx);
        }
        let already_selected = matches!(
            &self.domain,
            StructuredDomain::JsonLines(j) if j.selected_record == Some(record_idx)
        );
        if already_selected && !self.mode.is_read_only_projection() {
            let _ = self.begin_jsonl_record_edit(record_idx, Some(window), cx);
        } else if let StructuredDomain::JsonLines(jsonl) = &mut self.domain {
            jsonl.selected_record = Some(record_idx);
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    /// Opens inline `TextInput` editing for one JSONL line (blocked in read-only `Preview`).
    pub fn begin_jsonl_record_edit(
        &mut self,
        record_idx: usize,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.mode.is_read_only_projection() {
            return false;
        }
        let (doc, read_only) = {
            let src = self.source_surface.read(cx);
            (src.document().clone(), src.is_read_only())
        };
        let epoch = self.document_epoch;
        if let StructuredDomain::JsonLines(jsonl) = &mut self.domain {
            let ok = jsonl.begin_record_edit(record_idx, &doc, epoch, read_only, window, cx);
            cx.notify();
            return ok;
        }
        false
    }

    /// Commits the active JSONL record edit through `SourceSurfaceView::replace_document_range`.
    pub fn commit_jsonl_record_edit(&mut self, cx: &mut Context<Self>) -> bool {
        self.commit_jsonl_record_edit_inner(true, cx)
    }

    /// Auto-commits (or cancels on validation error) the active JSONL edit when focus leaves
    /// the edit input so keyboard navigation can never deadlock.
    pub(crate) fn commit_or_cancel_jsonl_edit_on_blur(&mut self, cx: &mut Context<Self>) {
        let _ = self.commit_jsonl_record_edit_inner(false, cx);
        if let StructuredDomain::JsonLines(jsonl) = &mut self.domain
            && jsonl.editing_record.is_some()
        {
            jsonl.cancel_record_edit();
            cx.notify();
        }
    }

    /// Commits the active JSONL edit and steps (`Tab` / `Shift+Tab`) to the adjacent visible record.
    pub(crate) fn jsonl_step_edit_record(&mut self, forward: bool, cx: &mut Context<Self>) {
        let current = match &self.domain {
            StructuredDomain::JsonLines(j) => j.editing_record,
            _ => None,
        };
        let Some(current) = current else {
            return;
        };
        let _ = self.commit_jsonl_record_edit_inner(false, cx);
        if matches!(&self.domain, StructuredDomain::JsonLines(j) if j.editing_record.is_some()) {
            return;
        }
        let next_idx = match &self.domain {
            StructuredDomain::JsonLines(j) => {
                let visible = j.visible_count();
                let cur_display = j.display_row_for_record(current);
                match (cur_display, forward) {
                    (Some(row), true) if row + 1 < visible => j.record_index_at_display(row + 1),
                    (Some(row), false) if row > 0 => j.record_index_at_display(row - 1),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(next) = next_idx {
            let (doc, read_only) = {
                let src = self.source_surface.read(cx);
                (src.document().clone(), self.is_read_only_effective(cx))
            };
            let epoch = self.document_epoch;
            if let StructuredDomain::JsonLines(jsonl) = &mut self.domain {
                if let Some(display_row) = jsonl.display_row_for_record(next) {
                    jsonl
                        .scroll_handle
                        .scroll_to_item(display_row, ScrollStrategy::Nearest);
                }
                if jsonl.begin_record_edit(next, &doc, epoch, read_only, None, cx) {
                    self.pending_focus = Some(PendingFocusTarget::JsonLinesEditInput);
                } else {
                    self.pending_focus = Some(PendingFocusTarget::Surface);
                }
            }
        } else {
            self.pending_focus = Some(PendingFocusTarget::Surface);
        }
        cx.notify();
    }

    fn commit_jsonl_record_edit_inner(
        &mut self,
        restore_surface_focus: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.mode.is_read_only_projection() {
            return false;
        }
        let (doc, read_only) = {
            let src = self.source_surface.read(cx);
            (src.document().clone(), src.is_read_only())
        };
        let epoch = self.document_epoch;
        let prepared = match &mut self.domain {
            StructuredDomain::JsonLines(jsonl) => {
                jsonl.prepare_record_edit(&doc, epoch, read_only, cx)
            }
            _ => return false,
        };
        let mut committed = false;
        match prepared {
            PreparedJsonLinesOutcome::Apply(edit) => {
                let applied = self.source_surface.update(cx, |source, cx| {
                    source.replace_document_range(edit.range, &edit.replacement, cx)
                });
                if applied {
                    if let StructuredDomain::JsonLines(jsonl) = &mut self.domain {
                        jsonl.finish_committed_edit();
                    }
                    if restore_surface_focus {
                        self.pending_focus = Some(PendingFocusTarget::Surface);
                    }
                    self.rebuild_projection(cx);
                    committed = true;
                }
            }
            PreparedJsonLinesOutcome::Unchanged => {
                if restore_surface_focus {
                    self.pending_focus = Some(PendingFocusTarget::Surface);
                }
            }
            PreparedJsonLinesOutcome::Rejected => {}
        }
        cx.notify();
        committed
    }
}
