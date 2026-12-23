// @author kongweiguang

//! GFM 表格轴操作（上方/下方插行、删除行、左/右侧插列、删除列、列对齐）、表格碎片合并与资源标题插入。

use std::path::Path;

use gmark_infrastructure::resource_io::resource_markdown_for_path;
use gmark_plugin_sdk::NoticeLevel;
use gpui::{App, Context, Entity, EntityId, Focusable, Window, point, px};

use crate::blocks::render::TableUiOverlayStore;
use crate::blocks::{Block, BlockKind, TableAxisAction};
use crate::markdown::table::{TableAxisKind, TableCellPosition, TableColumnAlignment, TableData};

pub use crate::markdown::table::merge_markdown_table_fragments;

use super::{MarkdownView, PendingTableCellReveal};

/// 单元格揭示最多等待的渲染帧数；跨切片滚动后需下一帧采到行与焦点格探针，
/// 有界重试既覆盖这段布局延迟，也避免目标已删除或未物化时逐帧空转。
const TABLE_CELL_REVEAL_RETRY_LIMIT: u8 = 6;

impl MarkdownView {
    /// 登记表格目标单元格的聚焦与视口揭示；键盘导航只登记目标，
    /// 由渲染列在目标切片与单元格真实几何可用后做最小滚动，避免在布局未就绪时抖动。
    pub(super) fn arm_table_cell_reveal(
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
    }

    /// 聚焦表格单元格并登记揭示；Tab、方向键、回车与末格追加行共用同一入口，
    /// 使目标行/列始终留在视口内且不依赖 ListState 的离屏保活渲染。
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

    /// 返回指定表格表体行在当前视口顶部需要避让的吸顶表头高度（物理像素）。
    ///
    /// 复用 `MarkdownView::sticky_header_occlusion_for_table` 单一契约：
    /// 仅取当前实际遮挡高度 `visible_height`（含 push-up 裁剪），避免在未遮挡时误留空白。
    pub(super) fn sticky_header_top_inset_for_table(
        &self,
        table_entity_id: EntityId,
        cx: &App,
    ) -> f32 {
        self.sticky_header_occlusion_for_table(table_entity_id, cx)
            .map(|occlusion| occlusion.visible_height.max(0.0))
            .unwrap_or(0.0)
    }

    /// 跳转到指定表格的表头行（视觉行 0）并对齐视口顶部，保持当前横向滚动位置；
    /// 当 `focus_for_edit` 为真时同步物化/聚焦目标表头单元格并登记 `top_inset = 0.0` 的揭示，
    /// 使真实表头贴顶显示并自然退出吸顶镜像状态。
    pub(super) fn jump_to_table_header_cell(
        &mut self,
        table_entity_id: EntityId,
        col: usize,
        focus_for_edit: bool,
        window: &mut Window,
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
        let preserved_x =
            TableUiOverlayStore::horizontal_scroll_handle_for_entity(table_entity_id, cx)
                .offset()
                .x;
        let header_row_bounds = target_row
            .filter(|&row| self.rendered_row_is_materialized(row))
            .and_then(|_| {
                TableUiOverlayStore::table_visual_row_window_bounds(table_entity_id, 0, 0, cx)
            });
        if let Some(target_row) = target_row {
            let mut aligned_by_bounds = false;
            if let Some((row_top, _row_height)) = header_row_bounds {
                let viewport_top = f32::from(self.reading_viewport_bounds().top());
                let actual_y = self.rendered_virtual.scroll_offset_y();
                let max_scroll = self.rendered_virtual.max_scroll_offset_y().max(0.0);
                if actual_y >= -max_scroll - 0.5 {
                    let desired_y = (actual_y + viewport_top - row_top).clamp(-max_scroll, 0.0);
                    if (desired_y - actual_y).abs() > 0.5 {
                        self.set_reading_scroll_y(desired_y);
                    }
                    aligned_by_bounds = true;
                }
            }
            if !aligned_by_bounds {
                self.rendered_virtual.scroll_to_row(target_row);
                self.sync_rendered_scroll_after_programmatic_scroll(cx);
            }
        }
        let h_handle =
            TableUiOverlayStore::horizontal_scroll_handle_for_entity(table_entity_id, cx);
        let h_offset = h_handle.offset();
        if (f32::from(h_offset.x) - f32::from(preserved_x)).abs() > 0.5 {
            h_handle.set_offset(point(preserved_x, h_offset.y));
        }
        if focus_for_edit {
            if self.tree.is_virtual() {
                self.ensure_virtual_table_rows_materialized(&table_block, 0..0, cx);
            }
            let header_cell = table_block
                .read(cx)
                .table_runtime
                .as_ref()
                .and_then(|runtime| runtime.header.get(col).cloned());
            if let Some(header_cell) = header_cell {
                let header_id = header_cell.entity_id();
                let pos = TableCellPosition {
                    row: 0,
                    column: col,
                };
                self.arm_table_cell_reveal(&table_block, header_id, pos);
                if header_row_bounds.is_some() {
                    self.active_block_id = Some(header_id);
                    header_cell.read(cx).focus_handle(cx).focus(window, cx);
                    self.sync_live_cursor_and_selection(cx);
                    self.bump_accessibility_revision();
                } else {
                    self.focus_block_on_next_frame(header_id, cx);
                }
            }
        }
        cx.notify();
    }

    /// 处理待定单元格揭示：先确保目标切片行挂载/可见，再按上一次真实绘制的行几何做纵向
    /// 最小滚动，并用焦点格包装层与切片 host 的横向边界调整表格共享水平滚动；
    /// 返回是否发生了程序化滚动或仍在等待几何，供阅读锚点避免在重排/滚动帧反向拉回。
    pub(super) fn reveal_pending_table_cell(&mut self, cx: &mut Context<Self>) -> bool {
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
        let row_bottom = row_top + row_height.max(1.0);
        let viewport = self.reading_viewport_bounds();
        let viewport_top = f32::from(viewport.top());
        let viewport_bottom = f32::from(viewport.bottom());
        if f32::from(viewport.size.height) > 1.0 {
            let margin = 18.0;
            let top_inset = if pending.position.row == 0 {
                // 表头行贴视口顶部揭示，使真实表头接管并收起吸顶浮层。
                0.0
            } else {
                self.sticky_header_top_inset_for_table(table_geometry_id, cx)
            };
            let safe_top = viewport_top + top_inset;
            let usable_h = (viewport_bottom - safe_top - margin * 2.0).max(0.0);
            let actual_y = self.rendered_virtual.scroll_offset_y();
            let desired_y = if row_height.max(1.0) > usable_h {
                // 超高折行单元格（如整段文字的表格格）无法同时容纳行顶与行底，
                // 若继续按双端越界校正会在上下边之间来回震荡；优先跟踪目标单元格光标/自身边界，
                // 仅在缺失或单元格自身也高于可用视口时对齐行顶。
                let cell_block = binding.cell.read(cx);
                let caret_or_fitting_cell =
                    cell_block.active_range_or_cursor_bounds().or_else(|| {
                        cell_block
                            .last_bounds
                            .filter(|bounds| f32::from(bounds.size.height) <= usable_h)
                    });
                if let Some(target_bounds) = caret_or_fitting_cell {
                    let target_top = f32::from(target_bounds.top());
                    let target_bottom = f32::from(target_bounds.bottom());
                    let target_h = (target_bottom - target_top).max(1.0);
                    if target_top < safe_top {
                        Some(actual_y + (safe_top + margin) - target_top)
                    } else if target_bottom > viewport_bottom {
                        if target_h > usable_h {
                            Some(actual_y + (safe_top + margin) - target_top)
                        } else {
                            Some(actual_y + (viewport_bottom - margin) - target_bottom)
                        }
                    } else {
                        None
                    }
                } else if row_top < safe_top || row_top > viewport_bottom - margin {
                    Some(actual_y + (safe_top + margin) - row_top)
                } else {
                    None
                }
            } else if row_top < safe_top {
                // 目标行已完整在安全视口内时严禁再做“边距校正”，否则点击/聚焦可见单元格
                // 会因瞬时几何或估算高度变化挪动视口；仅真正越界或被吸顶表头遮挡时按内边距滚入。
                Some(actual_y + (safe_top + margin) - row_top)
            } else if row_bottom > viewport_bottom {
                Some(actual_y + (viewport_bottom - margin) - row_bottom)
            } else {
                None
            };
            if let Some(desired_y) = desired_y {
                let max_scroll = self.rendered_virtual.max_scroll_offset_y().max(0.0);
                // 聚焦行切换会经 `ListState::splice_focusable` 临时清空该行高度，
                // 此时 max_scroll 小于当前滚动偏移；若直接夹取会把视口错误推进到后续切片，
                // 保留揭示请求等待下一次布局测量出真实行高后再最小滚动。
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
