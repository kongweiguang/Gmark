// @author kongweiguang

//! GFM table axis operations (inserting rows above/below, deleting rows, inserting columns on the left/right, deleting columns, column alignment), merging table fragments, and inserting resource titles.

use std::path::Path;

use gmark_infrastructure::resource_io::resource_markdown_for_path;
use gmark_plugin_sdk::NoticeLevel;
use gpui::{App, Context, Entity, EntityId, Focusable, Window, point, px};

use crate::blocks::render::TableUiOverlayStore;
use crate::blocks::{Block, BlockKind, TableAxisAction};
use crate::markdown::table::{TableAxisKind, TableCellPosition, TableColumnAlignment, TableData};

pub use crate::markdown::table::merge_markdown_table_fragments;

use super::{
    MarkdownView, PendingStickyHeaderJump, PendingTableCellReveal, PendingTableNavigationVerify,
};

impl MarkdownView {
    /// Table cell horizontal navigation (Tab / Shift+Tab / left/right arrow keys), stepping linearly between the table header and table cells.
    pub(super) fn move_table_cell_horizontal(
        &mut self,
        cell_id: EntityId,
        delta: i32,
        cx: &mut Context<Self>,
    ) {
        if delta == 0 {
            return;
        }
        let Some(binding) = self.table_cells.get(&cell_id).cloned() else {
            return;
        };
        let Some(runtime) = binding.table_block.read(cx).table_runtime.clone() else {
            return;
        };
        let cols = runtime.header.len();
        let total_rows = 1 + runtime.rows.len();
        if cols == 0 || total_rows == 0 {
            return;
        }
        let total_cells = total_rows * cols;
        let current_linear = binding.position.row * cols + binding.position.column;
        let next_linear = current_linear as isize + delta as isize;
        if next_linear < 0 || next_linear as usize >= total_cells {
            return;
        }
        let next_pos = TableCellPosition {
            row: (next_linear as usize) / cols,
            column: (next_linear as usize) % cols,
        };
        if self.tree.is_virtual() && next_pos.row > 0 {
            // TableCellPosition.row refers to the visual row containing the table header, while at runtime, rows start from 0, corresponding to the first table body row.
            let body_row = next_pos.row.saturating_sub(1);
            self.ensure_virtual_table_rows_materialized(
                &binding.table_block,
                body_row..body_row.saturating_add(1),
                cx,
            );
        }
        let runtime = binding
            .table_block
            .read(cx)
            .table_runtime
            .clone()
            .unwrap_or(runtime);
        if let Some(target_cell) = runtime.cell(next_pos) {
            let target_id = target_cell.entity_id();
            target_cell.update(cx, |blk, cx| {
                let offset = if delta > 0 {
                    0
                } else {
                    blk.display_text().len()
                };
                blk.move_to_with_preferred_x(offset, None, cx);
            });
            self.focus_table_cell_and_reveal(&binding.table_block, target_id, next_pos, cx);
        }
    }

    /// Tab steps through the table cells: If it reaches the last row and column, a new row will be automatically added and focus will be set on `(new_row, 0)`.
    pub(super) fn tab_advance_table_cell(&mut self, cell_id: EntityId, cx: &mut Context<Self>) {
        let Some(binding) = self.table_cells.get(&cell_id).cloned() else {
            return;
        };
        let Some(runtime) = binding.table_block.read(cx).table_runtime.clone() else {
            return;
        };
        let cols = runtime.header.len();
        let total_rows = 1 + runtime.rows.len();
        if cols == 0 || total_rows == 0 {
            return;
        }
        let at_last_cell =
            binding.position.row + 1 == total_rows && binding.position.column + 1 == cols;
        if at_last_cell {
            self.append_table_row_and_focus(&binding.table_block, cx);
        } else {
            self.move_table_cell_horizontal(cell_id, 1, cx);
        }
    }

    /// Add a new empty row and automatically focus the caret at the beginning of the new row `(new_row, 0)`.
    pub(super) fn append_table_row_and_focus(
        &mut self,
        table_block: &Entity<Block>,
        cx: &mut Context<Self>,
    ) {
        if self.is_rendered_read_only() {
            return;
        }
        if !self.ensure_full_tree_for_structural_command(cx) {
            return;
        }
        self.active_block_id = Some(table_block.entity_id());
        self.append_table_row(table_block, cx);
        let Some(runtime) = table_block.read(cx).table_runtime.clone() else {
            return;
        };
        let new_row = runtime.rows.len();
        let position = TableCellPosition {
            row: new_row,
            column: 0,
        };
        if let Some(first_cell) = runtime.cell(position) {
            let target_id = first_cell.entity_id();
            first_cell.update(cx, |blk, cx| {
                blk.move_to_with_preferred_x(0, None, cx);
            });
            self.focus_table_cell_and_reveal(table_block, target_id, position, cx);
        }
    }

    /// Vertical navigation of table cells: The first row can be naturally jumped to the previous block by pressing Up, and the last row can be naturally jumped to the next block by pressing Down.
    pub(super) fn move_table_cell_vertical(
        &mut self,
        cell_id: EntityId,
        delta: i32,
        cx: &mut Context<Self>,
    ) {
        if delta == 0 {
            return;
        }
        let Some(binding) = self.table_cells.get(&cell_id).cloned() else {
            return;
        };
        let Some(runtime) = binding.table_block.read(cx).table_runtime.clone() else {
            return;
        };
        let total_rows = 1 + runtime.rows.len();
        let next_row = binding.position.row as isize + delta as isize;
        if next_row < 0 {
            self.focus_adjacent_block(binding.table_block.entity_id(), false, None, false, cx);
            return;
        }
        if next_row as usize >= total_rows {
            self.focus_adjacent_block(binding.table_block.entity_id(), true, None, false, cx);
            return;
        }
        let next_pos = TableCellPosition {
            row: next_row as usize,
            column: binding.position.column,
        };
        if self.tree.is_virtual() && next_pos.row > 0 {
            let body_row = next_pos.row.saturating_sub(1);
            self.ensure_virtual_table_rows_materialized(
                &binding.table_block,
                body_row..body_row.saturating_add(1),
                cx,
            );
        }
        let runtime = binding
            .table_block
            .read(cx)
            .table_runtime
            .clone()
            .unwrap_or(runtime);
        if let Some(target_cell) = runtime.cell(next_pos) {
            let target_id = target_cell.entity_id();
            target_cell.update(cx, |blk, cx| {
                let offset = blk.display_text().len();
                blk.move_to_with_preferred_x(offset, None, cx);
            });
            self.focus_table_cell_and_reveal(&binding.table_block, target_id, next_pos, cx);
        }
    }

    /// Parsing the target table block for current axis operations (prioritizing `table_axis_selection`; if necessary, switching to the first table or document belonging to the currently active block).
    fn target_table_block(&self, cx: &Context<Self>) -> Option<Entity<Block>> {
        if let Some(axis) = self.table_axis_selection
            && let Some(entity) = self.tree.block_entity_by_id(axis.table_block_id)
            && entity.read(cx).kind() == BlockKind::Table
        {
            return Some(entity);
        }
        if let Some(active_id) = self.active_block_id {
            if let Some(binding) = self.table_cells.get(&active_id) {
                return Some(binding.table_block.clone());
            }
            if let Some(entity) = self.tree.block_entity_by_id(active_id)
                && entity.read(cx).kind() == BlockKind::Table
            {
                return Some(entity);
            }
        }
        self.tree
            .visible_blocks()
            .iter()
            .find(|visible| visible.entity.read(cx).kind() == BlockKind::Table)
            .map(|visible| visible.entity.clone())
    }

    /// Insert an empty line above the specified visual row (`visual_row == 0` indicates the table header).
    pub fn insert_table_row_above(&mut self, visual_row: usize, cx: &mut Context<Self>) -> bool {
        self.mutate_target_table(cx, |table| table.insert_empty_visual_row(visual_row))
    }

    /// Insert an empty line below the specified visual row (`visual_row == 0` indicates the table header, which should be inserted at the beginning of the table body).
    pub fn insert_table_row_below(&mut self, visual_row: usize, cx: &mut Context<Self>) -> bool {
        self.mutate_target_table(cx, |table| table.insert_empty_visual_row(visual_row + 1))
    }

    /// Delete the specified visual row: The table header row is removed by elevating the first table body row. When only the table header row remains, the structure remains intact without damaging the table.
    pub fn delete_table_row(&mut self, visual_row: usize, cx: &mut Context<Self>) -> bool {
        self.mutate_target_table(cx, |table| {
            if visual_row == 0 {
                table.remove_header_row()
            } else if let Some(body_idx) = visual_row.checked_sub(1)
                && body_idx < table.rows.len()
            {
                table.remove_body_row(body_idx);
                true
            } else {
                false
            }
        })
    }

    /// Insert an empty column to the left of the specified column (the column will align with the adjacent column).
    pub fn insert_table_column_left(&mut self, column: usize, cx: &mut Context<Self>) -> bool {
        self.mutate_target_table(cx, |table| {
            let align = table
                .alignments
                .get(column)
                .copied()
                .unwrap_or(TableColumnAlignment::Default);
            table.insert_empty_column(column, align)
        })
    }

    /// Insert an empty column to the right of the specified column (the contents of this column will be aligned with those of the current column).
    pub fn insert_table_column_right(&mut self, column: usize, cx: &mut Context<Self>) -> bool {
        self.mutate_target_table(cx, |table| {
            let align = table
                .alignments
                .get(column)
                .copied()
                .unwrap_or(TableColumnAlignment::Default);
            let target_col = (column + 1).min(table.column_count());
            table.insert_empty_column(target_col, align)
        })
    }

    /// Delete the specified columns. Make sure to keep at least one column, to prevent creating an empty table.
    pub fn delete_table_column(&mut self, column: usize, cx: &mut Context<Self>) -> bool {
        self.mutate_target_table(cx, |table| {
            if table.column_count() <= 1 || column >= table.column_count() {
                return false;
            }
            table.remove_column(column);
            true
        })
    }

    /// Set the horizontal alignment of the specified column (left/middle/right).
    pub fn align_table_column(
        &mut self,
        column: usize,
        alignment: TableColumnAlignment,
        cx: &mut Context<Self>,
    ) -> bool {
        self.mutate_target_table(cx, |table| {
            if column >= table.column_count() {
                return false;
            }
            table.set_column_alignment(column, alignment);
            true
        })
    }

    /// Copy the specified visual rows.
    pub fn duplicate_table_row(&mut self, visual_row: usize, cx: &mut Context<Self>) -> bool {
        self.mutate_target_table(cx, |table| table.duplicate_row(visual_row))
    }

    /// Clear all table cells in the specified visual row.
    pub fn clear_table_row(&mut self, visual_row: usize, cx: &mut Context<Self>) -> bool {
        self.mutate_target_table(cx, |table| table.clear_row(visual_row))
    }

    /// Move the specified visual row up or down (`delta < 0` for moving up, `delta > 0` for moving down).
    pub fn move_table_row(
        &mut self,
        visual_row: usize,
        delta: i32,
        cx: &mut Context<Self>,
    ) -> bool {
        self.mutate_target_table(cx, |table| table.move_row(visual_row, delta))
    }

    /// Copy the specified columns.
    pub fn duplicate_table_column(&mut self, column: usize, cx: &mut Context<Self>) -> bool {
        self.mutate_target_table(cx, |table| table.duplicate_column(column))
    }

    /// Clear all cells in the specified column.
    pub fn clear_table_column(&mut self, column: usize, cx: &mut Context<Self>) -> bool {
        self.mutate_target_table(cx, |table| table.clear_column(column))
    }

    /// Move the specified column to the left or right (`delta < 0` for left shift, `delta > 0` for right shift).
    pub fn move_table_column(&mut self, column: usize, delta: i32, cx: &mut Context<Self>) -> bool {
        self.mutate_target_table(cx, |table| table.move_column(column, delta))
    }

    /// Delete the entire table block. If it is a unique block in the document, it will be degraded to an empty paragraph.
    pub fn delete_target_table(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_rendered_read_only() {
            return false;
        }
        if !self.ensure_full_tree_for_structural_command(cx) {
            return false;
        }
        let Some(table_block) = self.target_table_block(cx) else {
            return false;
        };
        let table_id = table_block.entity_id();
        self.active_block_id = Some(table_id);
        self.table_axis_selection = None;
        self.table_axis_preview = None;
        if self.tree.root_count() > 1 {
            let prev_focus = self
                .tree
                .visible_index_for_entity_id(table_id)
                .and_then(|idx| idx.checked_sub(1))
                .and_then(|prev| self.tree.visible_blocks().get(prev))
                .map(|visible| visible.entity.entity_id());
            let _ = self.tree.remove_block_by_id_raw(table_id, cx);
            self.tree.rebuild_metadata_and_snapshot(cx);
            self.rebuild_table_runtimes(cx);
            self.resubscribe_blocks(cx);
            if let Some(target) = prev_focus {
                self.focus_block_on_next_frame(target, cx);
            }
            self.commit_tree_to_shared_document(cx);
        } else {
            table_block.update(cx, |blk, cx| {
                blk.clear_table_runtime();
                blk.record.table = None;
                blk.record
                    .set_title(crate::markdown::inline::InlineTextTree::plain(""));
                blk.convert_to_paragraph(cx);
            });
            self.rebuild_table_runtimes(cx);
            self.commit_tree_to_shared_document(cx);
        }
        true
    }

    /// Respond to the actions related to the `⋯` menu in the add-on.
    pub(super) fn execute_table_axis_action(
        &mut self,
        table_id: EntityId,
        kind: TableAxisKind,
        index: usize,
        action: TableAxisAction,
        cx: &mut Context<Self>,
    ) -> bool {
        self.select_table_axis(table_id, kind, index, cx);
        use TableAxisAction as A;
        use TableAxisKind as K;
        match (kind, action) {
            (K::Row, A::InsertBefore) => self.insert_table_row_above(index, cx),
            (K::Row, A::InsertAfter) => self.insert_table_row_below(index, cx),
            (K::Row, A::Duplicate) => self.duplicate_table_row(index, cx),
            (K::Row, A::Clear) => self.clear_table_row(index, cx),
            (K::Row, A::MoveBackward) => self.move_table_row(index, -1, cx),
            (K::Row, A::MoveForward) => self.move_table_row(index, 1, cx),
            (K::Row, A::DeleteAxis) => self.delete_table_row(index, cx),
            (K::Column, A::InsertBefore) => self.insert_table_column_left(index, cx),
            (K::Column, A::InsertAfter) => self.insert_table_column_right(index, cx),
            (K::Column, A::Align(align)) => self.align_table_column(index, align, cx),
            (K::Column, A::Duplicate) => self.duplicate_table_column(index, cx),
            (K::Column, A::Clear) => self.clear_table_column(index, cx),
            (K::Column, A::MoveBackward) => self.move_table_column(index, -1, cx),
            (K::Column, A::MoveForward) => self.move_table_column(index, 1, cx),
            (K::Column, A::DeleteAxis) => self.delete_table_column(index, cx),
            (_, A::DeleteTable) => self.delete_target_table(cx),
            (K::Row, A::Align(_)) => false,
        }
    }

    fn mutate_target_table(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut TableData) -> bool,
    ) -> bool {
        if self.is_rendered_read_only() {
            return false;
        }
        if !self.ensure_full_tree_for_structural_command(cx) {
            return false;
        }
        let Some(table_block) = self.target_table_block(cx) else {
            return false;
        };
        self.active_block_id = Some(table_block.entity_id());
        self.sync_table_record_from_runtime(&table_block, cx);
        let Some(mut table) = table_block.read(cx).record.table.clone() else {
            return false;
        };
        if !mutate(&mut table) {
            return false;
        }
        self.table_axis_selection = None;
        self.table_axis_preview = None;
        self.apply_table_structure_mutation(&table_block, table, cx);
        true
    }

    /// Merge the isolated pipe table rows located immediately behind the current table into the standard GFM table. For example, sections like `| a | b |` that are separated by empty lines will be combined appropriately.
    pub fn merge_adjacent_table_fragments(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_editing_blocked() {
            return false;
        }
        let Some((current, revision)) = self.text_snapshot_with_revision() else {
            return false;
        };
        let Some(merged) = merge_markdown_table_fragments(&current) else {
            return false;
        };
        self.commit_replaced_text_at(revision, &merged, merged.len(), cx)
    }

    /// Insert a Markdown link to the resource with the specified heading (corresponding to the modal confirmation command `markdown:insert_resource_with_title:<title>`).
    pub fn insert_resource_with_title(&mut self, title: &str, cx: &mut Context<Self>) -> bool {
        if self.is_editing_blocked() {
            return false;
        }
        let clean_title = title.trim();
        let ui = crate::i18n::markdown_strings(cx);
        let label = if clean_title.is_empty() {
            ui.resource_default_label
        } else {
            clean_title
        };
        let pending_path = self.pending_resource_path.take();
        if let Some(path) = pending_path.as_deref()
            && path.is_file()
        {
            let behavior = crate::settings::MarkdownEditorSettings::image_paste_behavior(cx);
            match resource_markdown_for_path(label, path, self.file_path.as_deref(), behavior, None)
            {
                Ok((snippet, materialized)) => {
                    let Some((current, revision)) = self.text_snapshot_with_revision() else {
                        materialized.cleanup_if_created();
                        return false;
                    };
                    let next = append_markdown_snippet(&current, &snippet);
                    if self.commit_replaced_text_at(revision, &next, next.len(), cx) {
                        return true;
                    }
                    materialized.cleanup_if_created();
                    return false;
                }
                Err(error) => {
                    self.queue_notice(
                        NoticeLevel::Error,
                        format!("{}{error}", ui.image_paste_failed_prefix),
                        cx,
                    );
                    return false;
                }
            }
        }
        let target = pending_path
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("./{label}"));
        let snippet = format!("[{label}]({target})");
        let Some((current, revision)) = self.text_snapshot_with_revision() else {
            return false;
        };
        let next = append_markdown_snippet(&current, &snippet);
        self.commit_replaced_text_at(revision, &next, next.len(), cx)
    }

    /// Responding to external image drag-and-drop commands at the window level
    /// (`markdown:insert_dropped_image:<path>`): If `MarkdownEditorSettings::image_paste_behavior` is used to reuse `resource_markdown_for_path` for persistence to disk, a temporary copy will be cleaned up in case of failure, and an error will be reported.
    pub fn insert_dropped_image(&mut self, image_path: &Path, cx: &mut Context<Self>) -> bool {
        if self.is_editing_blocked() {
            return false;
        }
        let behavior = crate::settings::MarkdownEditorSettings::image_paste_behavior(cx);
        let (snippet, materialized) = match resource_markdown_for_path(
            "",
            image_path,
            self.file_path.as_deref(),
            behavior,
            None,
        ) {
            Ok(result) => result,
            Err(error) => {
                let ui = crate::i18n::markdown_strings(cx);
                self.queue_notice(
                    NoticeLevel::Error,
                    format!("{}{error}", ui.image_paste_failed_prefix),
                    cx,
                );
                return false;
            }
        };
        let Some((current, revision)) = self.text_snapshot_with_revision() else {
            materialized.cleanup_if_created();
            return false;
        };
        let next = append_markdown_snippet(&current, &snippet);
        if self.commit_replaced_text_at(revision, &next, next.len(), cx) {
            true
        } else {
            materialized.cleanup_if_created();
            false
        }
    }
}

fn append_markdown_snippet(current: &str, snippet: &str) -> String {
    if current.trim().is_empty() {
        format!("{snippet}\n")
    } else if current.ends_with('\n') {
        format!("{current}\n{snippet}\n")
    } else {
        format!("{current}\n\n{snippet}\n")
    }
}

/// The table cell reveals the maximum number of render frames that are waiting to be processed.
/// After scrolling across slices, the next frame must capture the row and the focus cell probe. This bounded retry not only overcomes layout delays but also prevents unnecessary rendering of empty frames when the target has been deleted or not materialized yet.
const TABLE_CELL_REVEAL_RETRY_LIMIT: u8 = 6;
const STICKY_HEADER_JUMP_RETRY_LIMIT: u8 = 6;
const TABLE_NAVIGATION_OCCLUSION_MARGIN_PX: f32 = 10.0;

/// Calculate the vertically shared target range for table navigation/display/restoration.
/// Prioritize tracking the active caret or selection endpoint of the target table cell to avoid revalidating the viewport and bringing it back to the top of the row.
pub(in crate::view) fn table_target_vertical_bounds(
    row_top: f32,
    row_height: f32,
    cell: Option<&Block>,
    usable_h: f32,
) -> (f32, f32) {
    let row_h = row_height.max(1.0);
    if row_h <= usable_h {
        return (row_top, row_top + row_h);
    }
    if let Some(cell) = cell {
        if let Some(bounds) = cell.active_range_or_cursor_bounds() {
            let top = f32::from(bounds.top());
            return (top, f32::from(bounds.bottom()).max(top + 1.0));
        }
        if let Some(bounds) = cell
            .last_bounds
            .filter(|bounds| f32::from(bounds.size.height) <= usable_h)
        {
            return (f32::from(bounds.top()), f32::from(bounds.bottom()));
        }
    }
    (row_top, row_top + usable_h.min(row_h))
}

impl MarkdownView {
    /// Register the focus and viewport display of the target table cell; keyboard navigation only
    /// registers the target. The render process performs minimal scrolling after the target slice and the actual geometry of the table cell are available, to avoid jitter when the layout is not ready.
    pub(in crate::view) fn arm_table_cell_reveal(
        &mut self,
        table_block: &Entity<Block>,
        cell_id: EntityId,
        position: TableCellPosition,
    ) {
        self.pending_table_cell_reveal = Some(PendingTableCellReveal {
            cell_id,
            table_id: table_block.entity_id(),
            position,
            attempts: 0,
        });
        self.arm_pending_table_navigation_verify_with_cell(
            table_block.entity_id(),
            position.row,
            Some(cell_id),
        );
    }

    /// Validate the true top-cover protection of each table cell in the registration form; retain the retry budget for the same row and refresh the identity of the target cell.
    pub(in crate::view) fn arm_pending_table_navigation_verify(
        &mut self,
        table_entity_id: EntityId,
        visual_row: usize,
    ) {
        self.arm_pending_table_navigation_verify_with_cell(table_entity_id, visual_row, None);
    }

    /// The validate for registering table cell-targets is used for continued use without table cell entries in the source code.
    fn arm_pending_table_navigation_verify_with_cell(
        &mut self,
        table_entity_id: EntityId,
        visual_row: usize,
        cell_id: Option<EntityId>,
    ) {
        if visual_row == 0 {
            self.pending_table_navigation_verify = None;
            return;
        }
        if self.pending_table_navigation_verify.is_none_or(|pending| {
            pending.table_entity_id != table_entity_id || pending.visual_row != visual_row
        }) {
            self.pending_table_navigation_verify = Some(PendingTableNavigationVerify {
                table_entity_id,
                visual_row,
                cell_id,
                attempts_remaining: 4,
            });
        } else if let Some(pending) = self.pending_table_navigation_verify.as_mut() {
            pending.cell_id = cell_id;
        }
    }

    /// Focus the table cells and register them for rendering. The Tab key, arrow keys, Enter key,
    /// and adding new rows at the end all share the same entry point. This ensures that the target rows/columns remain in the viewport and do not depend on the off-screen preservation of rendering in ListState.
    fn focus_table_cell_and_reveal(
        &mut self,
        table_block: &Entity<Block>,
        cell_id: EntityId,
        position: TableCellPosition,
        cx: &mut Context<Self>,
    ) {
        self.focus_block_on_next_frame(cell_id, cx);
        self.arm_table_cell_reveal(table_block, cell_id, position);
    }

    /// Returns the height of the table header that needs to be moved above the current viewport, in physical pixels.
    ///
    /// Reuse `MarkdownView::sticky_header_occlusion_for_table` single contract: Only take the
    /// current actual occlusion height `visible_height` (including the push-up clip), to avoid leaving blank spaces when there is no occlusion.
    pub(in crate::view) fn sticky_header_top_inset_for_table(
        &self,
        table_entity_id: EntityId,
        cx: &App,
    ) -> f32 {
        self.sticky_header_occlusion_for_table(table_entity_id, cx)
            .map(|occlusion| occlusion.visible_height.max(0.0))
            .unwrap_or(0.0)
    }

    /// Jump to the table header row of the specified table and maintain its horizontal position;
    /// align and focus the elements asynchronously. Avoid using regular cell reveal, as it may cause the table to automatically scroll horizontally when clicking on partially visible columns.
    pub(in crate::view) fn jump_to_table_header_cell(
        &mut self,
        table_entity_id: EntityId,
        col: usize,
        focus_for_edit: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(table_block) = self.tree.block_entity_by_id(table_entity_id) else {
            return;
        };
        if table_block.read(cx).kind() != BlockKind::Table {
            return;
        }
        let table_record_id = table_block.read(cx).record.id.as_u128();
        let fallback_plan_id = self.row_block_id_for_entity(&table_block, cx);
        let target_row = {
            let plan = self.rendered_virtual.plan();
            let plan_id = plan
                .block_id_for_record_id(table_record_id)
                .unwrap_or(fallback_plan_id);
            plan.row_for_table_row(plan_id, 0)
                .or_else(|| plan.row_index_for_block(plan_id))
        };
        let preserved_x = f32::from(
            TableUiOverlayStore::horizontal_scroll_handle_for_entity(table_entity_id, cx)
                .offset()
                .x,
        );
        self.pending_table_cell_reveal = None;
        self.pending_table_navigation_verify = None;
        self.pending_sticky_header_jump = Some(PendingStickyHeaderJump {
            table_entity_id,
            col,
            preserved_x,
            focus_for_edit,
            start_hscroll_seq: TableUiOverlayStore::user_horizontal_scroll_seq_for_entity(
                table_entity_id,
                cx,
            ),
            attempts: 0,
        });

        if let Some(target_row) = target_row {
            if let Some((row_top, _row_height)) =
                TableUiOverlayStore::table_visual_row_window_bounds(table_entity_id, 0, 0, cx)
            {
                let viewport_top = f32::from(self.reading_viewport_bounds().top());
                let actual_y = self.reading_scroll_offset_y();
                let max_scroll = self.reading_max_scroll_y().max(0.0);
                let desired_y = (actual_y + viewport_top - row_top).clamp(-max_scroll, 0.0);
                if (desired_y - actual_y).abs() > 0.5 {
                    self.set_reading_scroll_y(desired_y);
                }
            } else {
                self.rendered_virtual.scroll_to_row(target_row);
                self.sync_rendered_scroll_after_programmatic_scroll(cx);
            }
        }
        cx.notify();
    }

    /// After accurately positioning the object at the top of the table header row, restore its horizontal position and focus it as needed. If not ready, wait up to six frames before proceeding.
    pub(in crate::view) fn settle_pending_sticky_header_jump(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(mut pending) = self.pending_sticky_header_jump.take() else {
            return false;
        };
        if TableUiOverlayStore::user_horizontal_scroll_seq_for_entity(pending.table_entity_id, cx)
            != pending.start_hscroll_seq
        {
            return false;
        }
        let Some(table_block) = self.tree.block_entity_by_id(pending.table_entity_id) else {
            return false;
        };
        if table_block.read(cx).kind() != BlockKind::Table {
            return false;
        }
        let table_record_id = table_block.read(cx).record.id.as_u128();
        let fallback_plan_id = self.row_block_id_for_entity(&table_block, cx);
        let target_row = {
            let plan = self.rendered_virtual.plan();
            let plan_id = plan
                .block_id_for_record_id(table_record_id)
                .unwrap_or(fallback_plan_id);
            plan.row_for_table_row(plan_id, 0)
                .or_else(|| plan.row_index_for_block(plan_id))
        };
        let Some(target_row) = target_row else {
            return false;
        };
        let Some((row_top, _row_height)) =
            TableUiOverlayStore::table_visual_row_window_bounds(pending.table_entity_id, 0, 0, cx)
        else {
            self.rendered_virtual.scroll_to_row(target_row);
            self.sync_rendered_scroll_after_programmatic_scroll(cx);
            if pending.attempts < STICKY_HEADER_JUMP_RETRY_LIMIT {
                pending.attempts = pending.attempts.saturating_add(1);
                self.pending_sticky_header_jump = Some(pending);
                cx.notify();
                return true;
            }
            return false;
        };

        let viewport_top = f32::from(self.reading_viewport_bounds().top());
        let actual_y = self.reading_scroll_offset_y();
        let max_scroll = self.reading_max_scroll_y().max(0.0);
        let vertical_ready = actual_y >= -max_scroll - 0.5;
        let vertical_unsettled = if vertical_ready {
            let raw_desired_y = actual_y + viewport_top - row_top;
            let desired_y = raw_desired_y.clamp(-max_scroll, 0.0);
            let cannot_align = (raw_desired_y - desired_y).abs() > 0.5;
            if (desired_y - actual_y).abs() > 0.5 {
                self.set_reading_scroll_y(desired_y);
            }
            cannot_align || (desired_y - actual_y).abs() > 0.5
        } else {
            false
        };

        let handle =
            TableUiOverlayStore::horizontal_scroll_handle_for_entity(pending.table_entity_id, cx);
        let offset = handle.offset();
        let max_x = f32::from(handle.max_offset().x).max(0.0);
        let target_x = if pending.preserved_x.is_finite() {
            pending.preserved_x.clamp(-max_x, 0.0)
        } else {
            0.0
        };
        let horizontal_unsettled = (f32::from(offset.x) - target_x).abs() > 0.5;
        if horizontal_unsettled {
            handle.set_offset(point(px(target_x), offset.y));
        }

        let mut focused_now = false;
        if pending.focus_for_edit {
            pending.focus_for_edit = false;
            if !self.is_editing_blocked() {
                let mut header_cell = table_block
                    .read(cx)
                    .table_runtime
                    .as_ref()
                    .and_then(|runtime| runtime.header.get(pending.col).cloned());
                if header_cell.is_none() && self.tree.is_virtual() {
                    self.ensure_virtual_table_rows_materialized(&table_block, 0..1, cx);
                    header_cell = table_block
                        .read(cx)
                        .table_runtime
                        .as_ref()
                        .and_then(|runtime| runtime.header.get(pending.col).cloned());
                }
                if let Some(header_cell) = header_cell {
                    let header_id = header_cell.entity_id();
                    self.pending_sticky_header_jump = Some(pending);
                    self.active_block_id = Some(header_id);
                    header_cell.read(cx).focus_handle(cx).focus(window, cx);
                    self.sync_live_cursor_and_selection(cx);
                    self.bump_accessibility_revision();
                    self.pending_sticky_header_jump = None;
                    focused_now = true;
                }
            }
        }

        if (!vertical_ready || vertical_unsettled || horizontal_unsettled || focused_now)
            && pending.attempts < STICKY_HEADER_JUMP_RETRY_LIMIT
        {
            pending.attempts = pending.attempts.saturating_add(1);
            self.pending_sticky_header_jump = Some(pending);
            cx.notify();
            return true;
        }
        false
    }

    /// Cancel the click to jump to the table header that was not completed before the user entered new information and overwrote it.
    pub(in crate::view) fn cancel_pending_sticky_header_jump(&mut self) {
        self.pending_sticky_header_jump = None;
    }

    /// Validate whether the incremental cold redirect/transslice table body rows are actually blocked by the table header, and correct them according to the minimum incremental value.
    pub(in crate::view) fn settle_pending_table_navigation_verify(
        &mut self,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pending) = self.pending_table_navigation_verify.take() else {
            return false;
        };
        let Some(table_block) = self.tree.block_entity_by_id(pending.table_entity_id) else {
            return false;
        };
        if table_block.read(cx).kind() != BlockKind::Table {
            return false;
        }
        if self.pending_rendered_scroll_line_settle.is_some() {
            self.pending_table_navigation_verify = Some(pending);
            return true;
        }
        let chunk_key = TableUiOverlayStore::table_chunk_key_for_visual_row(pending.visual_row);
        let Some((row_top, row_height)) = TableUiOverlayStore::table_visual_row_window_bounds(
            pending.table_entity_id,
            pending.visual_row,
            chunk_key,
            cx,
        ) else {
            return self.retry_pending_table_navigation_verify(pending, cx);
        };

        let viewport = self.reading_viewport_bounds();
        let viewport_top = f32::from(viewport.top());
        let viewport_bottom = f32::from(viewport.bottom());
        let actual_inset = self
            .sticky_header_occlusion_for_table(pending.table_entity_id, cx)
            .map(|occlusion| occlusion.visible_height.max(0.0))
            .unwrap_or(0.0);
        let safe_top = viewport_top + actual_inset;
        let usable_h = (viewport_bottom - safe_top).max(0.0);
        let target_cell = pending
            .cell_id
            .and_then(|id| self.table_cells.get(&id))
            .map(|binding| binding.cell.read(cx));
        let (target_top, target_bottom) =
            table_target_vertical_bounds(row_top, row_height, target_cell, usable_h);
        let target_height = (target_bottom - target_top).max(1.0);
        let vertical_delta = if target_top < safe_top - 0.5 {
            Some(safe_top + TABLE_NAVIGATION_OCCLUSION_MARGIN_PX - target_top)
        } else if target_bottom > viewport_bottom + 0.5 {
            let delta = viewport_bottom - TABLE_NAVIGATION_OCCLUSION_MARGIN_PX - target_bottom;
            Some(if target_height <= usable_h {
                delta.max(safe_top - target_top)
            } else {
                delta
            })
        } else {
            None
        };
        let Some(vertical_delta) = vertical_delta else {
            return false;
        };

        let actual_y = self.reading_scroll_offset_y();
        let max_scroll = self.reading_max_scroll_y().max(0.0);
        if actual_y >= -max_scroll - 0.5 {
            let desired_y = (actual_y + vertical_delta).clamp(-max_scroll, 0.0);
            if (desired_y - actual_y).abs() > 0.5 {
                self.set_reading_scroll_y(desired_y);
            }
        }
        self.retry_pending_table_navigation_verify(pending, cx)
    }

    /// The layout is only consumed once when the validation process is not yet completed, and a request is made to read the real geometry from the next frame.
    fn retry_pending_table_navigation_verify(
        &mut self,
        mut pending: PendingTableNavigationVerify,
        cx: &mut Context<Self>,
    ) -> bool {
        if pending.attempts_remaining <= 1 {
            return false;
        }
        pending.attempts_remaining -= 1;
        self.pending_table_navigation_verify = Some(pending);
        cx.notify();
        true
    }

    /// When new users start operating or navigating, the validation for blocking the old table body is canceled.
    pub(in crate::view) fn cancel_pending_table_navigation_verify(&mut self) {
        self.pending_table_navigation_verify = None;
    }

    /// Handle the pending table cell revelation: First, ensure that the target slice row is
    /// mounted/visible. Then, perform a vertical minimum reflow based on the row geometry drawn
    /// last time. Use the focus table cell to adjust the horizontal boundary of the slice host, thereby enabling horizontal scrolling for table sharing. Check whether there has been programmed scrolling or if it is still waiting for the geometry, so that the reading anchor can avoid being pulled back in reverse during reflow/scrolling frames.
    pub(in crate::view) fn reveal_pending_table_cell(&mut self, cx: &mut Context<Self>) -> bool {
        if self.pending_sticky_header_jump.is_some() {
            return false;
        }
        let Some(mut pending) = self.pending_table_cell_reveal.take() else {
            return false;
        };
        let Some(binding) = self.table_cells.get(&pending.cell_id).cloned() else {
            return false;
        };
        if binding.table_block.entity_id() != pending.table_id
            || binding.position != pending.position
        {
            return false;
        }
        let table_block = binding.table_block.clone();
        let table_record_id = table_block.read(cx).record.id.as_u128();
        let fallback_plan_id = self.row_block_id_for_entity(&table_block, cx);
        let target_row = {
            let plan = self.rendered_virtual.plan();
            let plan_id = plan
                .block_id_for_record_id(table_record_id)
                .unwrap_or(fallback_plan_id);
            plan.row_for_table_cell(plan_id, pending.position.row)
                .or_else(|| plan.row_index_for_block(plan_id))
        };
        let Some(target_row) = target_row else {
            return false;
        };
        let current_top = self.rendered_virtual.list_state().logical_scroll_top();
        let table_geometry_id = table_block.entity_id();
        let chunk_key = TableUiOverlayStore::table_chunk_key_for_visual_row(pending.position.row);
        let row_bounds = TableUiOverlayStore::table_visual_row_window_bounds(
            table_geometry_id,
            pending.position.row,
            chunk_key,
            cx,
        );
        let mut changed = false;
        let (row_top, row_height) = match row_bounds {
            Some(bounds) => bounds,
            None => {
                if current_top.item_ix != target_row {
                    self.rendered_virtual.scroll_to_row(target_row);
                    self.sync_rendered_scroll_after_programmatic_scroll(cx);
                    changed = true;
                }
                if pending.attempts < TABLE_CELL_REVEAL_RETRY_LIMIT {
                    pending.attempts = pending.attempts.saturating_add(1);
                    self.pending_table_cell_reveal = Some(pending);
                    cx.notify();
                    return true;
                }
                return changed;
            }
        };
        let viewport = self.reading_viewport_bounds();
        let viewport_top = f32::from(viewport.top());
        let viewport_bottom = f32::from(viewport.bottom());
        if f32::from(viewport.size.height) > 1.0 {
            let margin = 18.0;
            let top_inset = if pending.position.row == 0 {
                // The table header row sticks to the top of the viewport, allowing the actual table header to take over and hide the overlay.
                0.0
            } else {
                self.sticky_header_top_inset_for_table(table_geometry_id, cx)
            };
            let safe_top = viewport_top + top_inset;
            let usable_h = (viewport_bottom - safe_top - margin * 2.0).max(0.0);
            let actual_y = self.rendered_virtual.scroll_offset_y();
            let cell_block = binding.cell.read(cx);
            let (target_top, target_bottom) =
                table_target_vertical_bounds(row_top, row_height, Some(cell_block), usable_h);
            let row_top_is_fallback_target =
                row_height.max(1.0) > usable_h && target_top == row_top;
            // When no cursor geometry is available, only the top of the line is tracked to avoid bringing the viewport past the target line by synthesizing the lower boundary.
            let desired_y = if row_top_is_fallback_target {
                if row_top < safe_top || row_top > viewport_bottom - margin {
                    Some(actual_y + (safe_top + margin - row_top))
                } else {
                    None
                }
            } else {
                let target_h = (target_bottom - target_top).max(1.0);
                if target_top < safe_top {
                    Some(actual_y + (safe_top + margin - target_top))
                } else if target_bottom > viewport_bottom {
                    if target_h > usable_h {
                        Some(actual_y + (safe_top + margin - target_top))
                    } else {
                        Some(actual_y + (viewport_bottom - margin - target_bottom))
                    }
                } else {
                    None
                }
            };
            if let Some(desired_y) = desired_y {
                let max_scroll = self.rendered_virtual.max_scroll_offset_y().max(0.0);
                // When focusing and switching rows, the row height will be temporarily cleared by
                // `ListState::splice_focusable`. In this case, max_scroll is less than the current
                // scroll offset. If the rows are selected directly, the viewport will be incorrectly advanced to the next slice. The request for revelation will be retained until the next layout measurement determines the actual row height, at which point the scrolling will be adjusted to the minimum possible value.
                if actual_y < -max_scroll - 0.5 {
                    if pending.attempts < TABLE_CELL_REVEAL_RETRY_LIMIT {
                        pending.attempts = pending.attempts.saturating_add(1);
                        self.pending_table_cell_reveal = Some(pending);
                        cx.notify();
                        return true;
                    }
                    return changed;
                }
                let desired_y = desired_y.clamp(-max_scroll, 0.0);
                if (desired_y - actual_y).abs() > 0.5 {
                    self.set_reading_scroll_y(desired_y);
                    changed = true;
                }
            }
        }
        let cell_horizontal = TableUiOverlayStore::focused_cell_horizontal_bounds(
            table_geometry_id,
            pending.position.row,
            pending.position.column,
            cx,
        );
        let host_horizontal =
            TableUiOverlayStore::table_chunk_viewport_horizontal(table_geometry_id, chunk_key, cx);
        let mut horizontal_pending = false;
        if let (Some((cell_left, cell_right)), Some((host_left, host_right))) =
            (cell_horizontal, host_horizontal)
        {
            let handle =
                TableUiOverlayStore::horizontal_scroll_handle_for_entity(table_geometry_id, cx);
            let offset = handle.offset();
            let current_x = f32::from(offset.x);
            let margin = 16.0;
            let mut target_x = current_x;
            if cell_left < host_left + margin {
                target_x = current_x + (host_left + margin - cell_left);
            } else if cell_right > host_right - margin {
                target_x = current_x - (cell_right - (host_right - margin));
            }
            let max_x = f32::from(handle.max_offset().x).max(0.0);
            let target_x = target_x.clamp(-max_x, 0.0);
            if (target_x - current_x).abs() > 0.5 {
                handle.set_offset(point(px(target_x), offset.y));
                cx.notify();
                changed = true;
            }
        } else {
            horizontal_pending = true;
        }
        if horizontal_pending && pending.attempts < TABLE_CELL_REVEAL_RETRY_LIMIT {
            pending.attempts = pending.attempts.saturating_add(1);
            self.pending_table_cell_reveal = Some(pending);
            cx.notify();
            return true;
        }
        changed
    }

    /// Handle non-code block off-screen display, focusing on table occlusion and virtual row visibility determination.
    pub(in crate::view) fn queue_non_code_reveal_if_offscreen(
        &mut self,
        entity_id: EntityId,
        block: &Entity<Block>,
        cx: &App,
    ) {
        let viewport = self.rendered_virtual.viewport_bounds();
        if let Some(binding) = self.table_cells.get(&entity_id).cloned() {
            // During the period when the table header covers the table body, the table body row may
            // be misjudged as visible based solely on `bounds.bottom() > viewport.top()`, resulting in users typing blindly in the table cells covered by the table header. This issue is validated using `safe_top` and addressed at the slice level.
            let top_inset = if binding.position.row == 0 {
                0.0
            } else {
                self.sticky_header_top_inset_for_table(binding.table_block.entity_id(), cx)
            };
            let safe_top = viewport.top() + px(top_inset);
            let safe_bottom = viewport.bottom();
            let usable_h = (safe_bottom - safe_top).max(px(0.0));
            let cell_bounds = block.read(cx).last_bounds;
            let cell_visible = if cell_bounds.is_some_and(|bounds| bounds.size.height > usable_h) {
                block
                    .read(cx)
                    .active_range_or_cursor_bounds()
                    .is_some_and(|caret_bounds| {
                        caret_bounds.top() >= safe_top + px(0.5)
                            && caret_bounds.bottom() <= safe_bottom - px(0.5)
                    })
            } else {
                cell_bounds.is_some_and(|bounds| {
                    bounds.bottom() > safe_top + px(0.5)
                        && bounds.top() < safe_bottom - px(0.5)
                        && (top_inset <= 0.0 || bounds.top() >= safe_top)
                })
            };
            if !cell_visible {
                self.arm_table_cell_reveal(&binding.table_block, entity_id, binding.position);
            }
            return;
        }
        let own_bounds_visible = block.read(cx).last_bounds.is_some_and(|bounds| {
            bounds.bottom() > viewport.top() + px(0.5) && bounds.top() < viewport.bottom() - px(0.5)
        });
        if own_bounds_visible {
            return;
        }
        let Some(row_index) = self.cursor_aware_virtual_row_for_entity(entity_id, cx) else {
            return;
        };
        let visible = match self
            .rendered_virtual
            .list_state()
            .bounds_for_item(row_index)
        {
            Some(bounds) => {
                bounds.bottom() > viewport.top() + px(0.5)
                    && bounds.top() < viewport.bottom() - px(0.5)
            }
            // In the same frame, the previous `remeasure_rendered_entity` will temporarily mark the
            // target line as unmeasured. If this line is still within the actual rendering range of the previous frame, it prevents accidental triggering of the reveal function, and the viewport will be shifted to the bottom of the oversized slice.
            None => self
                .rendered_virtual
                .painted_row_range()
                .contains(&row_index),
        };
        if !visible {
            self.pending_rendered_reveal_target = Some(entity_id);
        }
    }
}
