// @author kongweiguang

//! GFM 表格轴操作（上方/下方插行、删除行、左/右侧插列、删除列、列对齐）、表格碎片合并与资源标题插入。

use std::path::Path;

use gmark_infrastructure::resource_io::resource_markdown_for_path;
use gmark_plugin_sdk::NoticeLevel;
use gpui::{Context, Entity, EntityId};

use crate::blocks::{Block, BlockKind};
use crate::markdown::table::{
    TableCellPosition, TableColumnAlignment, TableData, collect_root_table_candidate_region,
    parse_table_fragment_rows, parse_table_region, serialize_table_markdown_lines,
};

use super::MarkdownView;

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
            self.focus_block_on_next_frame(target_id, cx);
        }
    }

    /// 表格单元格垂直导航（上/下方向键在同列单元格之间切换）。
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
        if next_row < 0 || next_row as usize >= total_rows {
            return;
        }
        let next_pos = TableCellPosition {
            row: next_row as usize,
            column: binding.position.column,
        };
        if let Some(target_cell) = runtime.cell(next_pos) {
            let target_id = target_cell.entity_id();
            target_cell.update(cx, |blk, cx| {
                let offset = blk.display_text().len();
                blk.move_to_with_preferred_x(offset, None, cx);
            });
            self.focus_block_on_next_frame(target_id, cx);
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
        if self.is_rendered_read_only() {
            return false;
        }
        let Some(table_block) = self.target_table_block(cx) else {
            return false;
        };
        self.sync_table_record_from_runtime(&table_block, cx);
        let Some(mut table) = table_block.read(cx).record.table.clone() else {
            return false;
        };
        let changed = if visual_row == 0 {
            table.remove_header_row()
        } else if let Some(body_idx) = visual_row.checked_sub(1)
            && body_idx < table.rows.len()
        {
            table.remove_body_row(body_idx);
            true
        } else {
            false
        };
        if !changed {
            return false;
        }
        self.table_axis_selection = None;
        self.table_axis_preview = None;
        self.apply_table_structure_mutation(&table_block, table, cx);
        true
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

    fn mutate_target_table(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut TableData) -> bool,
    ) -> bool {
        if self.is_rendered_read_only() {
            return false;
        }
        let Some(table_block) = self.target_table_block(cx) else {
            return false;
        };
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
        let current = self.document.text();
        let Some(merged) = merge_markdown_table_fragments(&current) else {
            return false;
        };
        self.commit_replaced_text(&merged, merged.len(), cx)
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
                    let next = append_markdown_snippet(&self.document.text(), &snippet);
                    if self.commit_replaced_text(&next, next.len(), cx) {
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
        let next = append_markdown_snippet(&self.document.text(), &snippet);
        self.commit_replaced_text(&next, next.len(), cx)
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
        let next = append_markdown_snippet(&self.document.text(), &snippet);
        if self.commit_replaced_text(&next, next.len(), cx) {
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

/// 扫描源码中由空行打断的相邻管道表格碎片并将其合并为一个连续 GFM 表格。
#[must_use]
pub fn merge_markdown_table_fragments(source: &str) -> Option<String> {
    let lines: Vec<String> = source.lines().map(ToOwned::to_owned).collect();
    if lines.is_empty() {
        return None;
    }
    let mut out_lines: Vec<String> = Vec::with_capacity(lines.len());
    let mut idx = 0usize;
    let mut merged_any = false;

    while idx < lines.len() {
        let region_end = collect_root_table_candidate_region(&lines, idx);
        if region_end > idx
            && let Some(mut table) = parse_table_region(&lines[idx..region_end])
        {
            let mut end = region_end;
            let mut probe = end;
            let mut table_merged = false;
            while probe < lines.len() {
                while probe < lines.len() && lines[probe].trim().is_empty() {
                    probe += 1;
                }
                if probe >= lines.len() {
                    break;
                }
                let next_end = collect_root_table_candidate_region(&lines, probe);
                if next_end > probe
                    && let Some(next_table) = parse_table_region(&lines[probe..next_end])
                {
                    table.rows.push(next_table.header);
                    table.rows.extend(next_table.rows);
                    end = next_end;
                    probe = end;
                    table_merged = true;
                    merged_any = true;
                    continue;
                }
                let frag_start = probe;
                while probe < lines.len()
                    && (lines[probe].trim().starts_with('|') || lines[probe].trim().ends_with('|'))
                {
                    probe += 1;
                }
                if probe > frag_start
                    && let Some(rows) =
                        parse_table_fragment_rows(&lines[frag_start..probe], table.column_count())
                {
                    table.rows.extend(rows);
                    end = probe;
                    table_merged = true;
                    merged_any = true;
                    continue;
                }
                break;
            }
            if table_merged {
                out_lines.extend(serialize_table_markdown_lines(&table));
            } else {
                out_lines.extend_from_slice(&lines[idx..end]);
            }
            idx = end;
            continue;
        }
        out_lines.push(lines[idx].clone());
        idx += 1;
    }

    if !merged_any {
        return None;
    }
    let mut result = out_lines.join("\n");
    if source.ends_with('\n') {
        result.push('\n');
    }
    Some(result)
}
