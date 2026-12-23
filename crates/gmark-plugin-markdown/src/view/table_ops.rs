// @author kongweiguang

//! GFM 表格轴操作（上方/下方插行、删除行、左/右侧插列、删除列、列对齐）、表格碎片合并与资源标题插入。

use std::path::Path;

use gmark_infrastructure::resource_io::resource_markdown_for_path;
use gmark_plugin_sdk::NoticeLevel;
use gpui::{Context, Entity, EntityId};

use crate::blocks::{Block, BlockKind, TableAxisAction};
use crate::markdown::table::{TableAxisKind, TableCellPosition, TableColumnAlignment, TableData};

pub use crate::markdown::table::merge_markdown_table_fragments;

use super::MarkdownView;

mod navigation;
pub(super) use navigation::table_target_vertical_bounds;

impl MarkdownView {
    /// 表格单元格水平导航（Tab / Shift+Tab / 边界左右键），在表头与表体单元格间线性步进。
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
            // TableCellPosition.row 是含表头的视觉行，而运行时 rows 从 0 对应首条表体行。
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

    /// Tab 步进表格单元格：若已在末行末列则自动新增一行并聚焦 `(new_row, 0)`。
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

    /// 追加一行空表体并自动将光标聚焦到新行首格 `(new_row, 0)`。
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

    /// 表格单元格垂直导航：首行按 Up 自然跳出至上一块，末行按 Down 自然跳出至下一块。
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

    /// 解析当前轴操作目标表格块（优先 `table_axis_selection`，回落当前活动块所属表格或文档首个表格）。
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

    /// 在指定视觉行上方插入空行（`visual_row == 0` 表示表头）。
    pub fn insert_table_row_above(&mut self, visual_row: usize, cx: &mut Context<Self>) -> bool {
        self.mutate_target_table(cx, |table| table.insert_empty_visual_row(visual_row))
    }

    /// 在指定视觉行下方插入空行（`visual_row == 0` 表示表头，插在首行表体处）。
    pub fn insert_table_row_below(&mut self, visual_row: usize, cx: &mut Context<Self>) -> bool {
        self.mutate_target_table(cx, |table| table.insert_empty_visual_row(visual_row + 1))
    }

    /// 删除指定视觉行：表头行通过提升首表体行移除；仅剩表头行时保持结构合法不损坏表格。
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

    /// 在指定列左侧插入空列（继承相邻列对齐）。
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

    /// 在指定列右侧插入空列（继承当前列对齐）。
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

    /// 删除指定列（保证至少保留 1 列，避免非法空表）。
    pub fn delete_table_column(&mut self, column: usize, cx: &mut Context<Self>) -> bool {
        self.mutate_target_table(cx, |table| {
            if table.column_count() <= 1 || column >= table.column_count() {
                return false;
            }
            table.remove_column(column);
            true
        })
    }

    /// 设置指定列的水平对齐方式（左/中/右）。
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

    /// 复制指定视觉行。
    pub fn duplicate_table_row(&mut self, visual_row: usize, cx: &mut Context<Self>) -> bool {
        self.mutate_target_table(cx, |table| table.duplicate_row(visual_row))
    }

    /// 清空指定视觉行所有单元格。
    pub fn clear_table_row(&mut self, visual_row: usize, cx: &mut Context<Self>) -> bool {
        self.mutate_target_table(cx, |table| table.clear_row(visual_row))
    }

    /// 上下移动指定视觉行（`delta < 0` 上移，`delta > 0` 下移）。
    pub fn move_table_row(
        &mut self,
        visual_row: usize,
        delta: i32,
        cx: &mut Context<Self>,
    ) -> bool {
        self.mutate_target_table(cx, |table| table.move_row(visual_row, delta))
    }

    /// 复制指定列。
    pub fn duplicate_table_column(&mut self, column: usize, cx: &mut Context<Self>) -> bool {
        self.mutate_target_table(cx, |table| table.duplicate_column(column))
    }

    /// 清空指定列所有单元格。
    pub fn clear_table_column(&mut self, column: usize, cx: &mut Context<Self>) -> bool {
        self.mutate_target_table(cx, |table| table.clear_column(column))
    }

    /// 左右移动指定列（`delta < 0` 左移，`delta > 0` 右移）。
    pub fn move_table_column(&mut self, column: usize, delta: i32, cx: &mut Context<Self>) -> bool {
        self.mutate_target_table(cx, |table| table.move_column(column, delta))
    }

    /// 删除目标整张表格块（若为文档唯一块则降级为空段落）。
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

    /// 响应外挂 `⋯` 菜单的完整表格轴操作。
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

    /// 将当前表格后方紧邻的孤立管道表格碎片行（如被空行拆散的 `| a | b |` 段落）合并入标准 GFM 表格。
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

    /// 插入带指定标题的资源 Markdown 链接（对应模态确认命令 `markdown:insert_resource_with_title:<title>`）。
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

    /// 响应窗口级外部图片拖放命令（`markdown:insert_dropped_image:<path>`）：
    /// 按 `MarkdownEditorSettings::image_paste_behavior` 复用 `resource_markdown_for_path` 落盘，失败时清理临时副本并报错。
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
