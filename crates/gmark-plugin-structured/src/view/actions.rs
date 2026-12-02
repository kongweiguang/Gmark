// @author kongweiguang

//! Subdomain interactive action helpers for [`StructuredSurfaceView`] (JSON Graph, Tabular, JSONL).

use gmark_json_graph::JsonGraphItemId;
use gpui::{Context, Window};

use crate::json_graph::layout::{MAX_ZOOM, MIN_ZOOM, READABLE_MIN_ZOOM};
use crate::json_graph::{JsonGraphContextMenu, editing as json_editing};
use crate::tabular::{SortDirection, TabularCellCoord};

use super::{SPLIT_DIVIDER_WIDTH, StructuredDomain, StructuredSurfaceView, StructuredViewMode};

impl StructuredSurfaceView {
    /// Opens or closes the structured inspector panel.
    pub fn set_inspector_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.inspector_open != open {
            self.inspector_open = open;
            cx.notify();
        }
    }

    /// Toggles the structured inspector panel, switching out of Source-only mode if needed.
    pub fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        if self.mode == StructuredViewMode::Source {
            self.set_view_mode(StructuredViewMode::Live, cx);
            self.inspector_open = true;
        } else {
            self.inspector_open = !self.inspector_open;
        }
        cx.notify();
    }

    pub(crate) fn sync_localized_placeholders(&self, cx: &mut Context<Self>) {
        match &self.domain {
            StructuredDomain::JsonGraph(graph) => graph.sync_localized_placeholders(cx),
            StructuredDomain::Tabular(tabular) => tabular.sync_localized_placeholders(cx),
            StructuredDomain::JsonLines(jsonl) => jsonl.sync_localized_placeholders(cx),
        }
    }

    pub(crate) fn prepare_camera_after_mode_switch(
        &mut self,
        previous: StructuredViewMode,
        next: StructuredViewMode,
    ) {
        let StructuredDomain::JsonGraph(graph) = &mut self.domain else {
            return;
        };
        let ratio = self.split_state.ratio();
        if next == StructuredViewMode::Split {
            let estimated_viewport = self
                .split_state
                .bounds()
                .map(|b| {
                    let total_w = f32::from(b.size.width);
                    let right_w =
                        (total_w * (1.0 - ratio) - SPLIT_DIVIDER_WIDTH).max(240.0);
                    (right_w, f32::from(b.size.height).max(180.0))
                })
                .or_else(|| {
                    graph.canvas_bounds.lock().ok().and_then(|b| *b).map(|b| {
                        let full_w = f32::from(b.size.width);
                        let right_w =
                            (full_w * (1.0 - ratio) - SPLIT_DIVIDER_WIDTH).max(240.0);
                        (right_w, f32::from(b.size.height).max(180.0))
                    })
                });
            if let Ok(mut guard) = graph.canvas_bounds.lock() {
                *guard = None;
            }
            if let Some((est_w, est_h)) = estimated_viewport {
                graph.fit_to_viewport_dimensions(est_w, est_h, MIN_ZOOM, false);
            } else {
                graph.fit_to_viewport(MIN_ZOOM);
            }
            graph.request_auto_fit(MIN_ZOOM);
        } else if next.is_full_structured() && previous == StructuredViewMode::Split {
            if let Ok(mut guard) = graph.canvas_bounds.lock() {
                *guard = None;
            }
            graph.request_auto_fit(READABLE_MIN_ZOOM);
        }
    }

    pub(crate) fn maybe_auto_fit_json_graph(&mut self, cx: &mut Context<Self>) {
        let mode = self.mode;
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            let measured = graph
                .canvas_bounds
                .lock()
                .ok()
                .and_then(|b| *b)
                .map(|b| (f32::from(b.size.width), f32::from(b.size.height)));
            if let Some((vw, vh)) = measured
                && graph.should_auto_fit_for_viewport(vw, vh)
            {
                let min_zoom = if mode == StructuredViewMode::Split || vw < 760.0 {
                    MIN_ZOOM
                } else if graph.pending_auto_fit {
                    graph.auto_fit_min_zoom
                } else {
                    READABLE_MIN_ZOOM
                };
                graph.fit_to_viewport(min_zoom);
                cx.notify();
            }
        }
    }

    pub(crate) fn sync_tabular_viewport_columns(&mut self, cx: &mut Context<Self>) {
        if let StructuredDomain::Tabular(tabular) = &mut self.domain
            && tabular.sync_viewport_column_window()
        {
            cx.notify();
        }
    }

    // ---- JSON Graph interactive helpers ----

    /// Selects a JSON Graph node or field and dismisses any open context menu.
    pub fn select_json_graph_item(&mut self, id: JsonGraphItemId, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            graph.selected_item = Some(id);
            graph.context_menu = None;
            cx.notify();
        }
    }

    /// Toggles collapsed state for a JSON Graph container node.
    pub fn toggle_json_graph_collapse(&mut self, node_id: &str, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            graph.toggle_collapse(node_id);
            cx.notify();
        }
    }

    /// Expands the visible row budget for one JSON Graph card.
    pub fn expand_json_graph_rows(&mut self, node_id: &JsonGraphItemId, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            graph.expand_more_rows(node_id);
            cx.notify();
        }
    }

    /// Advances to the next JSON Graph filter match.
    pub fn json_graph_find_next(&mut self, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            graph.find_next();
            cx.notify();
        }
    }

    /// Moves to the previous JSON Graph filter match.
    pub fn json_graph_find_previous(&mut self, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            graph.find_previous();
            cx.notify();
        }
    }

    /// Fits the JSON Graph camera into the canvas viewport.
    pub fn json_graph_fit(&mut self, min_zoom: f32, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            graph.fit_to_viewport(min_zoom);
            cx.notify();
        }
    }

    /// Adjusts the JSON Graph zoom by `delta` clamped to `[MIN_ZOOM, MAX_ZOOM]`.
    pub fn json_graph_adjust_zoom(&mut self, delta: f32, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            let next = (graph.zoom + delta).clamp(MIN_ZOOM, MAX_ZOOM);
            graph.set_zoom(next);
            cx.notify();
        }
    }

    /// Resets the JSON Graph camera to 100% actual size centered around the current viewport focus.
    pub fn json_graph_reset_actual_size(&mut self, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            let (vw, vh) = graph
                .canvas_bounds
                .lock()
                .ok()
                .and_then(|b| *b)
                .map(|b| (f32::from(b.size.width), f32::from(b.size.height)))
                .filter(|(w, h)| *w > 1.0 && *h > 1.0)
                .unwrap_or((960.0, 600.0));
            let world_x = (vw * 0.5 - graph.camera_x) / graph.zoom.max(f32::EPSILON);
            let world_y = (vh * 0.5 - graph.camera_y) / graph.zoom.max(f32::EPSILON);
            graph.zoom = 1.0;
            graph.camera_x = vw * 0.5 - world_x;
            graph.camera_y = vh * 0.5 - world_y;
            cx.notify();
        }
    }

    /// Opens the right-click context menu anchored at `(x, y)` for `item_id`.
    pub fn open_json_context_menu(
        &mut self,
        item_id: JsonGraphItemId,
        x: f32,
        y: f32,
        cx: &mut Context<Self>,
    ) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            graph.selected_item = Some(item_id.clone());
            graph.context_menu = Some(JsonGraphContextMenu { item_id, x, y });
            cx.notify();
        }
    }

    /// Dismisses the active JSON Graph right-click context menu if open.
    pub fn dismiss_json_context_menu(&mut self, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain
            && graph.context_menu.is_some()
        {
            graph.context_menu = None;
            cx.notify();
        }
    }

    /// Starts editing the JSON Graph node or scalar field identified by `item_id`.
    ///
    /// Blocked in read-only `Preview` mode so projections can never mutate the document.
    pub fn begin_json_graph_edit_for(
        &mut self,
        item_id: &JsonGraphItemId,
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
        let target = match &self.domain {
            StructuredDomain::JsonGraph(graph) => graph
                .snapshot
                .as_ref()
                .and_then(|snap| json_editing::resolve_edit_target(snap, item_id)),
            _ => None,
        };
        let Some(target) = target else {
            return false;
        };
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            json_editing::begin_edit(graph, &doc, read_only, target, window, cx);
            cx.notify();
            return true;
        }
        false
    }

    /// Commits the active JSON Graph edit via a revision-checked source `Transaction`.
    pub fn commit_json_graph_edit(&mut self, cx: &mut Context<Self>) {
        if self.mode.is_read_only_projection() {
            return;
        }
        let (doc, read_only) = {
            let src = self.source_surface.read(cx);
            (src.document().clone(), src.is_read_only())
        };
        let epoch = self.document_epoch;
        let committed = match &mut self.domain {
            StructuredDomain::JsonGraph(graph) => {
                json_editing::commit_edit(graph, &doc, epoch, read_only, cx)
            }
            _ => false,
        };
        if committed {
            self.pending_focus_restore = true;
            self.sync_after_structured_mutation(cx);
        } else {
            cx.notify();
        }
    }

    /// Cancels the active JSON Graph edit modal.
    pub fn cancel_json_graph_edit(&mut self, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            json_editing::cancel_edit(graph);
            self.pending_focus_restore = true;
            cx.notify();
        }
    }

    // ---- Tabular interactive helpers ----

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
        if click_count >= 2 && !self.is_read_only_effective(cx) {
            if let StructuredDomain::Tabular(tabular) = &mut self.domain
                && let Some((prev_col, prev_sort)) = tabular.last_header_click_prev_sort.take()
                && prev_col == column
            {
                tabular.model.restore_sort(prev_sort);
            }
            let _ = self.begin_tabular_cell_edit(
                TabularCellCoord {
                    record: None,
                    column,
                },
                Some(window),
                cx,
            );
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

    /// Commits the active CSV/TSV inline cell edit to the shared source document.
    pub fn commit_tabular_cell_edit(&mut self, cx: &mut Context<Self>) -> bool {
        if self.mode.is_read_only_projection() {
            return false;
        }
        let (doc, read_only) = {
            let src = self.source_surface.read(cx);
            (src.document().clone(), src.is_read_only())
        };
        let committed = match &mut self.domain {
            StructuredDomain::Tabular(tabular) => tabular.commit_cell_edit(&doc, read_only, cx),
            _ => false,
        };
        if committed {
            self.pending_focus_restore = true;
            self.source_surface.update(cx, |source, cx| {
                source.sync_from_shared_document(cx);
            });
            self.last_projected_revision = Some(doc.revision());
        }
        cx.notify();
        committed
    }

    // ---- JSON Lines interactive helpers ----

    /// Selects a JSONL record, or starts inline editing if already selected (disabled in `Preview`).
    pub fn jsonl_select_or_edit_record(
        &mut self,
        record_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        if let StructuredDomain::JsonLines(jsonl) = &mut self.domain {
            let ok = jsonl.begin_record_edit(record_idx, &doc, read_only, window, cx);
            cx.notify();
            return ok;
        }
        false
    }

    /// Commits the active JSONL record edit via source `Transaction`.
    pub fn commit_jsonl_record_edit(&mut self, cx: &mut Context<Self>) -> bool {
        if self.mode.is_read_only_projection() {
            return false;
        }
        let (doc, read_only) = {
            let src = self.source_surface.read(cx);
            (src.document().clone(), src.is_read_only())
        };
        let committed = match &mut self.domain {
            StructuredDomain::JsonLines(jsonl) => jsonl.commit_record_edit(&doc, read_only, cx),
            _ => false,
        };
        if committed {
            self.pending_focus_restore = true;
            self.sync_after_structured_mutation(cx);
        } else {
            cx.notify();
        }
        committed
    }
}
