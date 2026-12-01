// @author kongweiguang

//! 专注模式（`focus_mode`）与打字机模式（`typewriter_mode`）的纯展示与滚动辅助。
//!
//! 设计约束：
//! - 只改变渲染不透明度、视口上下留白与滚动位置，绝不改写共享文档正文或触发脏状态；
//! - 专注模式柔和淡化非活动块（标题保持略高于正文的不透明度以维持结构锚点），当前活动块始终保持 `1.0`；
//! - 打字机模式在 Live / Split 渲染列计算居中上下留白，并在光标或活动块切换时将当前行滚动至视口 45% 舒适区。

use gpui::{App, EntityId, Window, px};

use crate::blocks::BlockKind;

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
            .is_some_and(|block| matches!(block.read(cx).kind(), BlockKind::Heading { .. }));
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
            if matches!(
                self.view_mode,
                MarkdownViewMode::Source | MarkdownViewMode::Split
            ) {
                self.source_scroll_handle
                    .scroll_to_item(self.active_source_line, gpui::ScrollStrategy::Center);
            }
        }
    }

    /// 在打字机模式下根据当前焦点/活动块几何边界平滑调整渲染列滚动偏移。
    pub(super) fn ensure_typewriter_caret_centered(&mut self, window: &Window, cx: &App) -> bool {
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
        let active_bounds = block.read_with(cx, |blk, _| {
            blk.active_range_or_cursor_bounds().or(blk.last_bounds)
        });
        let viewport = self.rendered_scroll_handle.bounds();
        let viewport_height = f32::from(viewport.size.height);
        if viewport_height <= 1.0 {
            return false;
        }
        let Some(active_bounds) = active_bounds else {
            return false;
        };
        self.pending_typewriter_scroll = false;
        let target = px(typewriter_target_y(
            f32::from(viewport.top()),
            viewport_height,
        ));
        let delta = target - active_bounds.bottom();
        if f32::from(delta).abs() <= 0.5 {
            return false;
        }
        let mut offset = self.rendered_scroll_handle.offset();
        offset.y += delta;
        let max_offset_y = self.rendered_scroll_handle.max_offset().y.max(px(0.0));
        offset.y = offset.y.min(px(0.0)).max(-max_offset_y);
        self.rendered_scroll_handle.set_offset(offset);
        true
    }
}
