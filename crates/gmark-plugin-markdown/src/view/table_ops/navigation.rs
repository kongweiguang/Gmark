// @author kongweiguang

use gpui::{App, Context, Entity, EntityId, Focusable, Window, point, px};

use crate::blocks::render::TableUiOverlayStore;
use crate::blocks::{Block, BlockKind};
use crate::markdown::table::TableCellPosition;

use super::super::{
    MarkdownView, PendingStickyHeaderJump, PendingTableCellReveal, PendingTableNavigationVerify,
};
/// 单元格揭示最多等待的渲染帧数；跨切片滚动后需下一帧采到行与焦点格探针，
/// 有界重试既覆盖这段布局延迟，也避免目标已删除或未物化时逐帧空转。
const TABLE_CELL_REVEAL_RETRY_LIMIT: u8 = 6;
const STICKY_HEADER_JUMP_RETRY_LIMIT: u8 = 6;
const TABLE_NAVIGATION_OCCLUSION_MARGIN_PX: f32 = 10.0;

/// 计算表格导航/揭示/恢复共用的纵向目标区间。
/// 超高折行优先追踪目标单元格的活动光标或选区端点，避免后置校验将视口拉回行顶。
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
    /// 登记表格目标单元格的聚焦与视口揭示；键盘导航只登记目标，
    /// 由渲染列在目标切片与单元格真实几何可用后做最小滚动，避免在布局未就绪时抖动。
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

    /// 登记表体行的真实吸顶遮挡校验；同一行保留重试预算并刷新目标单元格身份。
    pub(in crate::view) fn arm_pending_table_navigation_verify(
        &mut self,
        table_entity_id: EntityId,
        visual_row: usize,
    ) {
        self.arm_pending_table_navigation_verify_with_cell(table_entity_id, visual_row, None);
    }

    /// 登记带单元格目标的校验，供源码行跳转继续使用无单元格入口。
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

    /// 聚焦表格单元格并登记揭示；Tab、方向键、回车与末格追加行共用同一入口，
    /// 使目标行/列始终留在视口内且不依赖 ListState 的离屏保活渲染。
    pub(super) fn focus_table_cell_and_reveal(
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
    pub(in crate::view) fn sticky_header_top_inset_for_table(
        &self,
        table_entity_id: EntityId,
        cx: &App,
    ) -> f32 {
        self.sticky_header_occlusion_for_table(table_entity_id, cx)
            .map(|occlusion| occlusion.visible_height.max(0.0))
            .unwrap_or(0.0)
    }

    /// 跳转到指定表格的表头行并保留横向位置；异步行探针就绪后再统一对齐和聚焦。
    /// 不走普通单元格揭示，避免点击部分可见列时被横向自动平移。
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

    /// 在表头行真实测量后精确贴顶、恢复横向位置并按需聚焦；未就绪时最多等待六帧。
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

    /// 取消用户新输入覆盖前尚未完成的吸顶表头点击跳转。
    pub(in crate::view) fn cancel_pending_sticky_header_jump(&mut self) {
        self.pending_sticky_header_jump = None;
    }

    /// 有界校验冷跳转/跨切片表体行是否被真实吸顶表头遮挡，并按最小增量修正。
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

    /// 仅在遮挡校验尚未完成时消耗一次布局重试，并请求下一帧重新读取真实几何。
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

    /// 新用户操作或跳转开始时取消旧表体遮挡校验。
    pub(in crate::view) fn cancel_pending_table_navigation_verify(&mut self) {
        self.pending_table_navigation_verify = None;
    }

    /// 处理待定单元格揭示：先确保目标切片行挂载/可见，再按上一次真实绘制的行几何做纵向
    /// 最小滚动，并用焦点格包装层与切片 host 的横向边界调整表格共享水平滚动；
    /// 返回是否发生了程序化滚动或仍在等待几何，供阅读锚点避免在重排/滚动帧反向拉回。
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
                // 表头行贴视口顶部揭示，使真实表头接管并收起吸顶浮层。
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
            // 没有可用光标几何时只跟踪行顶，避免合成下边界把视口带过目标行。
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

    /// 处理非代码块的离屏揭示，集中表格遮挡与虚拟行可见性判断。
    pub(in crate::view) fn queue_non_code_reveal_if_offscreen(
        &mut self,
        entity_id: EntityId,
        block: &Entity<Block>,
        cx: &App,
    ) {
        let viewport = self.rendered_virtual.viewport_bounds();
        if let Some(binding) = self.table_cells.get(&entity_id).cloned() {
            // 吸顶表头遮挡期间，表体行仅凭 `bounds.bottom() > viewport.top()` 会被误判为可见，
            // 导致用户在被吸顶表头盖住的单元格内盲打；先于通用早退按 `safe_top` 校验并走切片级揭示。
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
            // 同帧先前的 `remeasure_rendered_entity` 会把目标行暂时标为未测量；
            // 若该行仍在上一帧实际绘制范围内，禁止误触发 reveal 把视口甩到超长切片底部。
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
