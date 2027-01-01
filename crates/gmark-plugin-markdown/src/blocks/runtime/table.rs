// @author kongweiguang

//! Native table cell and axis runtime state.

use super::*;

impl Block {
    pub fn is_table_cell(&self) -> bool {
        self.table_cell_position.is_some()
    }

    pub fn table_cell_position(&self) -> Option<TableCellPosition> {
        self.table_cell_position
    }

    pub fn table_cell_alignment(&self) -> Option<TableColumnAlignment> {
        self.table_cell_alignment
    }

    pub fn text_align(&self) -> TextAlign {
        match self
            .table_cell_alignment()
            .unwrap_or(TableColumnAlignment::Default)
        {
            TableColumnAlignment::Default | TableColumnAlignment::Left => TextAlign::Left,
            TableColumnAlignment::Center => TextAlign::Center,
            TableColumnAlignment::Right => TextAlign::Right,
        }
    }

    pub fn set_table_cell_mode(
        &mut self,
        position: TableCellPosition,
        alignment: TableColumnAlignment,
    ) {
        self.table_cell_position = Some(position);
        self.table_cell_alignment = Some(alignment);
        self.edit_mode = EditMode::RenderedRich;
        self.clear_inline_projection();
        self.sync_render_cache();
    }

    /// After replacing the cell entity, mark the viewport as ready for synchronization. Ensure that the new entity obtains the clipping range of the corresponding text.
    ///
    /// In the first-stage contract of the main directory, `Option<TableRuntime>` is directly held.
    /// Therefore, a copy of this value is retained here. At the same time, the shared `Arc` is
    /// maintained for borrowing each frame from the second-stage virtual table slices. This
    /// prevents the need to render entire table rows during slice rendering. This entry is only
    /// used for semantic-level runtime replacement purposes. It will increment the semantic
    /// generation count and clear the automatically measured cache.
    pub fn set_table_runtime(&mut self, runtime: TableRuntime) {
        self.table_cells_toolbar_viewport_dirty = true;
        self.table_runtime_shared = Some(std::sync::Arc::new(runtime.clone()));
        self.table_runtime = Some(runtime);
        self.table_last_width_remeasure_key = None;
        self.table_header_height_cache = None;
        self.invalidate_table_measure_cache();
    }

    /// When completing the table cell that is off-screen, the handle is synchronized during runtime without changing the semantics of `TableData`.
    ///
    /// Retain the column width, table header height cache, and semantic generation. This avoids triggering a full table recalculation for each time a slice is materialized.
    pub(crate) fn sync_materialized_table_runtime(
        &mut self,
        runtime: std::sync::Arc<TableRuntime>,
    ) {
        self.table_cells_toolbar_viewport_dirty = true;
        self.table_runtime = Some((*runtime).clone());
        self.table_runtime_shared = Some(runtime);
    }

    /// Returns the snapshot of the shared table runtime used in the second-stage render. If the runtime is not set, `None` will be returned.
    ///
    /// This entry is only for virtual slice rendering and anchor/resource reading purposes. It does not replace the transaction reading semantics of the main directory by value fields.
    pub(crate) fn shared_table_runtime(&self) -> Option<std::sync::Arc<TableRuntime>> {
        self.table_runtime_shared.clone()
    }

    /// Record the effective column width signature of this frame. If it changes after the first layout, return `true` to trigger a re-test of the entire table slice.
    pub(crate) fn update_table_width_remeasure_key(&mut self, next_key: u64) -> bool {
        let needs_remeasure = self
            .table_last_width_remeasure_key
            .is_some_and(|prev_key| prev_key != next_key);
        self.table_last_width_remeasure_key = Some(next_key);
        needs_remeasure
    }

    /// When the content of a single column changes, retain the cache of other columns and table headers for incremental re-testing of the target column.
    pub(crate) fn invalidate_table_column_measure(&mut self, column: usize) {
        self.table_semantic_generation = self.table_semantic_generation.wrapping_add(1);
        self.table_preferred_widths_cache.mark_column_dirty(column);
    }

    /// When the table header, alignment, or number of columns changes, the dedicated generation is incremented and the natural high-cache becomes invalid.
    pub(crate) fn bump_table_header_generation(&mut self) {
        self.table_header_generation = self.table_header_generation.wrapping_add(1);
        self.table_header_height_cache = None;
    }

    /// When the table semantics change significantly, the column width measurement cache is cleared; the height of the table header is controlled by a dedicated generation.
    pub(crate) fn invalidate_table_measure_cache(&mut self) {
        self.table_semantic_generation = self.table_semantic_generation.wrapping_add(1);
        self.table_preferred_widths_cache.clear();
    }

    /// Explicitly set or restore the user's column width layout, while synchronizing the currently effective render layout.
    pub fn set_table_column_layout(&mut self, layout: Option<TableColumnLayout>) {
        self.user_table_column_layout = layout.clone();
        self.table_column_layout = layout;
    }

    /// Read all table cells to measure the actual number of executions; used for regression validation of slice/frame reuse cache.
    pub fn table_full_measure_count(&self) -> u64 {
        self.table_full_measure_count
    }

    /// The drag only saves the width of the starting point and the actual content; the focus is independently held by the separator line to which it belongs.
    pub fn start_table_column_resize(
        &mut self,
        boundary: usize,
        start_x: Pixels,
        table_width: f32,
        cx: &mut Context<Self>,
    ) {
        if self.is_read_only() || self.table_column_layout.is_none() {
            return;
        }
        self.table_column_resize_session =
            self.table_column_layout
                .clone()
                .map(|start_layout| TableColumnResizeSession {
                    boundary,
                    start_x,
                    start_layout,
                    table_width: table_width.max(1.0),
                    start_user_layout: self.user_table_column_layout.clone(),
                });
        cx.stop_propagation();
        cx.notify();
    }

    /// The read-only switch immediately prevents the modification of column width for existing drag sessions.
    pub fn update_table_column_resize(
        &mut self,
        pointer_x: Pixels,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_read_only() {
            return false;
        }
        let Some(session) = self.table_column_resize_session.as_ref().cloned() else {
            return false;
        };
        let mut next = session.start_layout.clone();
        let delta = f32::from(pointer_x - session.start_x);
        let minimum = 48.0;
        if !next.resize_boundary(session.boundary, delta, session.table_width, minimum) {
            let needs_restore = self.table_column_layout.as_ref() != Some(&session.start_layout)
                || self.user_table_column_layout != session.start_user_layout;
            if !needs_restore {
                return false;
            }
            self.table_column_layout = Some(session.start_layout.clone());
            self.user_table_column_layout = session.start_user_layout.clone();
            if let Some(key) = self.table_view_key.as_ref() {
                if let Some(user_layout) = session.start_user_layout.as_ref() {
                    cx.emit(BlockEvent::TableColumnLayoutChanged {
                        key: key.to_string(),
                        fractions: user_layout.fractions(),
                    });
                } else {
                    cx.emit(BlockEvent::ResetTableColumnLayout {
                        key: key.to_string(),
                    });
                }
            }
            cx.notify();
            return true;
        }
        if self.table_column_layout.as_ref() == Some(&next) {
            return false;
        }
        self.table_column_layout = Some(next.clone());
        self.user_table_column_layout = Some(next.clone());
        if let Some(key) = self.table_view_key.as_ref() {
            cx.emit(BlockEvent::TableColumnLayoutChanged {
                key: key.to_string(),
                fractions: next.fractions(),
            });
        }
        cx.notify();
        true
    }

    /// When the drag is ended, the session is cleared, but the keyboard focus remains with the current separator line.
    pub fn finish_table_column_resize(&mut self, cx: &mut Context<Self>) -> bool {
        let changed = self.table_column_resize_session.take().is_some();
        if changed {
            cx.notify();
        }
        changed
    }

    /// After the release event, the session ends without any key presses, preventing subsequent drag-and-drop operations from accidentally changing the column width.
    pub fn on_table_column_resize_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.dragging() {
            self.update_table_column_resize(event.position.x, cx);
        } else {
            self.finish_table_column_resize(cx);
        }
    }

    pub fn on_table_column_resize_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_table_column_resize(cx);
    }

    /// Resetting will cancel the current drag operation, clear the user-defined column width, and allow the next frame to automatically rebalance based on semantic caching.
    pub fn reset_table_column_layout(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        self.user_table_column_layout = None;
        self.table_column_layout = None;
        self.table_header_height_cache = None;
        self.table_column_resize_session = None;
        if let Some(key) = self.table_view_key.as_ref() {
            cx.emit(BlockEvent::ResetTableColumnLayout {
                key: key.to_string(),
            });
        }
        cx.notify();
    }

    /// Use the actual render width to adjust the column width, and uniformly handle the step size corresponding to the configurable shortcuts.
    pub fn resize_table_column_by_delta(
        &mut self,
        boundary: usize,
        content_width: f32,
        delta: f32,
        cx: &mut Context<Self>,
    ) {
        if self.is_read_only() {
            return;
        }
        let Some(layout) = self.table_column_layout.clone() else {
            return;
        };
        let mut next = layout;
        if !next.resize_boundary(boundary, delta, content_width.max(1.0), 48.0) {
            return;
        }
        self.table_column_layout = Some(next.clone());
        self.user_table_column_layout = Some(next.clone());
        if let Some(key) = self.table_view_key.as_ref() {
            cx.emit(BlockEvent::TableColumnLayoutChanged {
                key: key.to_string(),
                fractions: next.fractions(),
            });
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// When the association with the table is terminated, the transient drag operation is also released, preventing the leakage of the old document state.
    pub fn clear_table_runtime(&mut self) {
        self.table_runtime = None;
        self.table_runtime_shared = None;
        self.invalidate_table_measure_cache();
        self.table_axis_preview = None;
        self.table_axis_selection = None;
        self.table_axis_highlight = TableAxisHighlight::None;
        self.table_state = None;
        self.table_column_layout = None;
        self.user_table_column_layout = None;
        self.measured_table_host_width = None;
        self.measured_table_host_parent_budget = None;
        self.table_width_budget_hint = None;
        self.table_frame_state = None;
        self.table_frame_row_index = None;
        self.table_header_height_cache = None;
        self.table_last_width_remeasure_key = None;
        self.table_view_key = None;
        self.table_column_resize_session = None;
        self.table_column_resize_focus_handles.clear();
    }

    pub fn set_table_axis_visual_state(
        &mut self,
        preview: Option<TableAxisMarker>,
        selection: Option<TableAxisMarker>,
    ) {
        self.table_axis_preview = preview;
        self.table_axis_selection = selection;
    }

    pub fn set_table_axis_highlight(&mut self, highlight: TableAxisHighlight) {
        self.table_axis_highlight = highlight;
    }
}
