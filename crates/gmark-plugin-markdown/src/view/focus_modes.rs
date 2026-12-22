// @author kongweiguang

//! 专注模式（`focus_mode`）与打字机模式（`typewriter_mode`）的纯展示与滚动辅助。
//!
//! 设计约束：
//! - 只改变渲染不透明度、视口上下留白与滚动位置，绝不改写共享文档正文或触发脏状态；
//! - 专注模式柔和淡化非活动块（标题保持略高于正文的不透明度以维持结构锚点），当前活动块始终保持 `1.0`；
//! - 打字机模式在 Live / Split 渲染列计算居中上下留白，并在光标或活动块切换时将当前行滚动至视口 45% 舒适区。

use gpui::{App, Context, EntityId, Window, px};

use super::{MarkdownView, MarkdownViewMode};

/// 打字机模式目标垂直位置占视口高度的比例（与原版 `main` `focus_modes.rs` 一致）。
pub const TYPEWRITER_VIEWPORT_RATIO: f32 = 0.45;
/// 打字机模式最小顶部留白，确保首行仍可停留在舒适视觉区。
pub const TYPEWRITER_MIN_TOP_PADDING: f32 = 120.0;
const FOCUS_HEADING_OPACITY: f32 = 0.68;
const FOCUS_BODY_OPACITY: f32 = 0.48;

/// 计算专注模式下单行或分组外壳的不透明度。
#[must_use]
pub fn focus_row_opacity(focus_mode: bool, active: bool, heading: bool) -> f32 {
    if !focus_mode || active {
        1.0
    } else if heading {
        FOCUS_HEADING_OPACITY
    } else {
        FOCUS_BODY_OPACITY
    }
}

/// 计算渲染列顶部留白：仅在 Live / Split 且开启打字机模式时放大顶部留白以允许首行居中。
#[must_use]
pub fn editor_top_padding(
    mode: MarkdownViewMode,
    typewriter_mode: bool,
    viewport_height: f32,
    default_padding: f32,
) -> f32 {
    if typewriter_mode && matches!(mode, MarkdownViewMode::Live | MarkdownViewMode::Split) {
        (viewport_height.max(0.0) * TYPEWRITER_VIEWPORT_RATIO).max(TYPEWRITER_MIN_TOP_PADDING)
    } else {
        default_padding
    }
}

/// 计算渲染列底部留白：开启打字机模式时补充半屏底部空间，使末行也能滚动到居中舒适区。
#[must_use]
pub fn editor_bottom_padding(
    typewriter_mode: bool,
    viewport_height: f32,
    default_padding: f32,
) -> f32 {
    if typewriter_mode {
        default_padding + viewport_height.max(0.0) * 0.5
    } else {
        default_padding
    }
}

/// 计算打字机模式的目标光标纵坐标（视口顶边向下 `45%`）。
#[must_use]
pub fn typewriter_target_y(viewport_top: f32, viewport_height: f32) -> f32 {
    viewport_top + viewport_height.max(0.0) * TYPEWRITER_VIEWPORT_RATIO
}

impl MarkdownView {
    /// 查询指定块在当前 `focus_mode` 与活跃块状态下应呈现的不透明度。
    #[must_use]
    pub fn rendered_row_opacity_for_block(&self, entity_id: EntityId, cx: &App) -> f32 {
        let is_active = self.active_block_id == Some(entity_id);
        let is_heading = self
            .tree
            .block_entity_by_id(entity_id)
            .is_some_and(|block| block.read(cx).kind().heading_level().is_some());
        focus_row_opacity(self.focus_mode, is_active, is_heading)
    }

    /// 返回当前视图模式与打字机开关下的 `(top_padding, bottom_padding)` 像素值。
    #[must_use]
    pub fn rendered_vertical_padding_px(
        &self,
        viewport_height: f32,
        default_padding: f32,
    ) -> (f32, f32) {
        (
            editor_top_padding(
                self.view_mode,
                self.typewriter_mode,
                viewport_height,
                default_padding,
            ),
            editor_bottom_padding(self.typewriter_mode, viewport_height, default_padding),
        )
    }

    /// 标记下一帧需要将活动光标/活动块居中至打字机舒适区。
    pub(super) fn request_typewriter_scroll(&mut self) {
        if self.typewriter_mode {
            self.pending_typewriter_scroll = true;
        }
    }

    /// 解析实体当前应使用的虚拟行号；超长代码块按光标所在硬行定位对应 `CodeSlice`，
    /// 若编辑刚追加新行导致旧计划尚未包含该行号则退回该块末切片而非首切片 0，
    /// 避免编辑或 IME 触发的离屏检查/揭示误跳回切片 0。
    pub(super) fn cursor_aware_virtual_row_for_entity(
        &self,
        entity_id: EntityId,
        cx: &App,
    ) -> Option<usize> {
        let plan = self.rendered_virtual.plan();
        if let Some(block_entity) = self.tree.block_entity_by_id(entity_id) {
            let block = block_entity.read(cx);
            if block.kind().is_code_block() {
                let record_id = block.record.id.as_u128();
                let id = plan.block_id_for_record_id(record_id).unwrap_or_else(|| {
                    super::virtual_rows::RowBlockId::new(
                        record_id,
                        if self.tree.is_virtual() {
                            crate::tree::virtual_row_key(record_id)
                        } else {
                            entity_id.as_u64()
                        },
                    )
                });
                let cursor = block.cursor_offset();
                let line = block.code_line_for_byte_offset(cursor);
                if let Some(row) = plan.row_for_code_line(id, line) {
                    return Some(row);
                }
                // 新追加硬行尚未重建行计划时，优先落回末切片而非首切片，避免跳回代码顶部。
                if let Some(old_count) = plan.code_line_count(id)
                    && line >= old_count
                    && let Some(&last_row) = plan.row_indices_for_block(id).last()
                {
                    return Some(last_row);
                }
            }
        }
        self.rendered_row_index_for_entity(entity_id)
    }

    /// 在打字机模式下根据当前焦点/活动块几何边界平滑调整渲染列滚动偏移。
    /// 若目标行不在当前视口内，先将列表滚动到该行并保留待居中标志，避免使用离屏焦点保活的合成坐标计算增量。
    pub(super) fn ensure_typewriter_caret_centered(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.typewriter_mode || !self.pending_typewriter_scroll {
            return false;
        }
        let target_block = self
            .tree
            .visible_blocks()
            .iter()
            .find(|visible| visible.entity.read(cx).focus_handle.is_focused(window))
            .map(|visible| visible.entity.clone())
            .or_else(|| {
                self.active_block_id
                    .and_then(|id| self.tree.block_entity_by_id(id))
            });
        let Some(block) = target_block else {
            self.pending_typewriter_scroll = false;
            return false;
        };
        let viewport = self.rendered_virtual.viewport_bounds();
        let viewport_height = f32::from(viewport.size.height);
        if viewport_height <= 1.0 {
            return false;
        }
        let block_id = block.entity_id();
        if let Some(binding) = self.table_cells.get(&block_id).cloned() {
            let cell_visible = block.read(cx).last_bounds.is_some_and(|bounds| {
                bounds.bottom() > viewport.top() && bounds.top() < viewport.bottom()
            });
            if !cell_visible {
                self.arm_table_cell_reveal(&binding.table_block, block_id, binding.position);
                self.pending_typewriter_scroll = false;
                return true;
            }
        } else if let Some(row_index) = self.cursor_aware_virtual_row_for_entity(block_id, cx) {
            let row_bounds = self
                .rendered_virtual
                .list_state()
                .bounds_for_item(row_index);
            let row_visible = row_bounds.is_some_and(|bounds| {
                bounds.bottom() > viewport.top() && bounds.top() < viewport.bottom()
            });
            if !row_visible {
                let before_offset = self.rendered_virtual.scroll_offset_y();
                self.rendered_virtual.scroll_to_row(row_index);
                self.sync_rendered_scroll_after_programmatic_scroll(cx);
                let after_offset = self.rendered_virtual.scroll_offset_y();
                // 未测量行需要等下一帧真实布局后再居中；已测量但在极限矮窗口中无法再移动时停止重试以免空转。
                let keep_pending =
                    row_bounds.is_none() || (after_offset - before_offset).abs() > 0.5;
                self.pending_typewriter_scroll = keep_pending;
                if keep_pending {
                    cx.notify();
                }
                return true;
            }
        }
        let is_code_block = block.read(cx).kind().is_code_block();
        let is_focused = block.read(cx).focus_handle.is_focused(window);
        let is_read_only = block.read(cx).is_read_only();
        let active_bounds = block.read_with(cx, |blk, _| {
            if is_code_block && is_focused && !is_read_only {
                blk.active_range_or_cursor_bounds()
            } else {
                blk.active_range_or_cursor_bounds().or(blk.last_bounds)
            }
        });
        let Some(active_bounds) = active_bounds else {
            // 仅在可编辑且已聚焦的代码切片暂缺光标几何时保留待居中标志，避免只读/失焦态空转重绘。
            if is_code_block && is_focused && !is_read_only {
                self.pending_typewriter_scroll = true;
                cx.notify();
            } else {
                self.pending_typewriter_scroll = false;
            }
            return false;
        };
        let target = px(typewriter_target_y(
            f32::from(viewport.top()),
            viewport_height,
        ));
        let delta = target - active_bounds.bottom();
        if f32::from(delta).abs() <= 0.5 {
            self.pending_typewriter_scroll = false;
            return false;
        }
        let current_offset = self.rendered_virtual.scroll_offset_y();
        let max_offset_y = self.rendered_virtual.max_scroll_offset_y().max(0.0);
        let next_offset = (current_offset + f32::from(delta))
            .min(0.0)
            .max(-max_offset_y);
        let moved = (current_offset - next_offset).abs() > 0.5;
        self.rendered_virtual
            .scroll_by_px(current_offset - next_offset);
        if is_code_block {
            // 光标仍未落入视口且本帧确实还能滚动时保留 pending，等待下一帧真实布局复验；
            // 已到达 0 或 max_scroll 无法继续移动时停止重试避免空转。
            let expected_bottom = active_bounds.bottom() + px(next_offset - current_offset);
            let expected_top = active_bounds.top() + px(next_offset - current_offset);
            let settles_in_viewport =
                expected_bottom > viewport.top() && expected_top < viewport.bottom();
            self.pending_typewriter_scroll = !settles_in_viewport && moved;
            if self.pending_typewriter_scroll {
                cx.notify();
            }
        } else {
            self.pending_typewriter_scroll = false;
        }
        true
    }
}
