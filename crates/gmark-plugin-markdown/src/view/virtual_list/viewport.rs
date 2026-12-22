// @author kongweiguang

//! 虚拟列表视口范围计算、占位高度估算与按需测量就绪快照。
//!
//! 拆离原因：将与 `ListState` 视口物化窗口和未物化切片限流相关的纯计算集中管理，
//! 让主文件聚焦于行计划协调、滚动镜像与焦点保活。

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use gpui::{Entity, px};

use crate::blocks::Block;

use super::super::render_virtual::VIRTUAL_UNMATERIALIZED_ROW_HEIGHT_PX;
use super::super::virtual_rows::{RowBody, RowCalloutItem, VirtualRow, VirtualRowPlan};
use super::RenderedVirtualState;

/// 表格单行估算高度（px），与 `blocks::render::table_rows::UNMATERIALIZED_TABLE_ROW_HEIGHT_PX` 保持一致。
const ESTIMATED_TABLE_ROW_HEIGHT_PX: f32 = 30.0;

/// 按轻量行计划估算未布局或塌缩切片的像素高度，避免跳转前后的物化窗口退化为 0 行
/// 或把尚未物化单元格的 ~2px 表格切片批量吞入视口集合。
pub(super) fn estimate_virtual_row_height_px(row: &VirtualRow) -> f32 {
    match &row.body {
        RowBody::TableSlice {
            body_rows, part, ..
        } => ((body_rows.len() + usize::from(part.is_first())) as f32
            * ESTIMATED_TABLE_ROW_HEIGHT_PX)
            .max(VIRTUAL_UNMATERIALIZED_ROW_HEIGHT_PX),
        RowBody::CodeSlice { lines, .. } => {
            (lines.len() as f32 * 20.0).max(VIRTUAL_UNMATERIALIZED_ROW_HEIGHT_PX)
        }
        _ => VIRTUAL_UNMATERIALIZED_ROW_HEIGHT_PX,
    }
}

/// 判断虚拟行关联的全部块是否均已物化；避免分组行（Callout/脚注）因仅部分子块物化
/// 或表格切片首行单元格尚未创建而把偏矮占位高度永久锁死为 `Measured`。
pub(super) fn is_row_materialized(
    row: &VirtualRow,
    entities: &HashMap<u64, Entity<Block>>,
    cx: &gpui::App,
) -> bool {
    match &row.body {
        RowBody::Block { id, .. } | RowBody::CodeSlice { id, .. } => {
            entities.contains_key(&id.entity_id)
        }
        RowBody::TableSlice { id, body_rows, .. } => {
            let Some(entity) = entities.get(&id.entity_id) else {
                return false;
            };
            let block = entity.read(cx);
            if let Some(rt) = block.table_runtime.as_ref()
                && !body_rows.is_empty()
            {
                return rt.rows.get(body_rows.start).is_some_and(|r| !r.is_empty());
            }
            true
        }
        RowBody::Callout { items, .. } => {
            let mut count = 0usize;
            for item in items {
                match item {
                    RowCalloutItem::Block(entry) => {
                        count += 1;
                        if !entities.contains_key(&entry.id.entity_id) {
                            return false;
                        }
                    }
                    RowCalloutItem::Footnote { blocks, .. } => {
                        for entry in blocks {
                            count += 1;
                            if !entities.contains_key(&entry.id.entity_id) {
                                return false;
                            }
                        }
                    }
                }
            }
            count > 0
        }
        RowBody::Footnote { items, .. } => {
            !items.is_empty()
                && items
                    .iter()
                    .all(|entry| entities.contains_key(&entry.id.entity_id))
        }
    }
}

/// `set_virtual_readiness` 接收的行计划与实体表轻量快照元组。
pub(in crate::view) type VirtualReadinessInput =
    (Rc<VirtualRowPlan>, Rc<HashMap<u64, Entity<Block>>>);

/// 虚拟化模式下的按需测量就绪快照，只持有轻量 `Rc` 引用以避免每帧全量扫描行计划。
pub(super) struct VirtualReadinessSnapshot {
    pub(super) plan: Rc<VirtualRowPlan>,
    pub(super) entities: Rc<HashMap<u64, Entity<Block>>>,
}

impl RenderedVirtualState {
    /// 返回上一帧 `ListState` 实际参与绘制/布局的行范围（钳制到当前行计划长度），
    /// 供同帧重测后判断某行是否刚被绘制过，与基于 `logical_scroll_top` 的物化视口请求区分。
    pub(in crate::view) fn painted_row_range(&self) -> Range<usize> {
        let plan_len = self.plan.len();
        if plan_len == 0 {
            return 0..0;
        }
        let rendered = self.list_state.rendered_range();
        let start = rendered.start.min(plan_len);
        let end = rendered.end.min(plan_len).max(start);
        start..end
    }

    /// 查询行在当前虚拟就绪快照中是否已完成物化（非虚拟模式直接视为就绪），
    /// 用于区分“真正未物化的表格切片”与“按键重测时临时失效的已测量行”。
    fn is_row_ready_in_snapshot(&self, row: &VirtualRow, cx: &gpui::App) -> bool {
        let borrow = self.virtual_readiness.borrow();
        let Some(snapshot) = borrow.as_ref() else {
            return true;
        };
        is_row_materialized(row, snapshot.entities.as_ref(), cx)
    }

    /// 以 `logical_scroll_top()` 为锚点计算当前请求物化的视口行范围：
    /// - 显式文末锚点（`item_ix >= plan_len`）按估算高度从文末回溯一屏；
    /// - 锚点仍在上一帧真实视口内时按有效高度（实测与估算取大）向前后覆盖一屏，
    ///   防止未物化表格切片把大量后续切片拉入物化范围；
    /// - 布局前或远距离跳转后锚点脱离旧 `rendered_range` 时，从新锚点按估算高度前瞻一屏，
    ///   确保目标行在跳转后的首帧即进入物化窗口而不是渲染空白占位。
    pub(in crate::view) fn viewport_row_range(&self, cx: &gpui::App) -> Range<usize> {
        self.viewport_row_range_inner(Some(cx))
    }

    fn viewport_row_range_inner(&self, cx: Option<&gpui::App>) -> Range<usize> {
        let plan_len = self.plan.len();
        if plan_len == 0 {
            return 0..0;
        }
        let rows = self.plan.rows();
        let viewport_bounds = self.list_state.viewport_bounds();
        let viewport_h = f32::from(viewport_bounds.size.height);
        let target_h = if viewport_h > 1.0 { viewport_h } else { 640.0 };
        let scroll_top = self.list_state.logical_scroll_top();

        // 显式文末锚点：从末行回溯至覆盖目标视口高度（至少 1 行、至多 32 行）。
        if scroll_top.item_ix >= plan_len {
            let mut start = plan_len;
            let mut acc = 0.0f32;
            let mut count = 0usize;
            while start > 0 && count < 32 {
                start -= 1;
                count += 1;
                acc += estimate_virtual_row_height_px(&rows[start]);
                if acc >= target_h {
                    break;
                }
            }
            return start..plan_len;
        }

        let top = scroll_top.item_ix;
        let rendered = self.list_state.rendered_range();
        let rendered_start = rendered.start.min(plan_len);
        let rendered_end = rendered.end.min(plan_len).max(rendered_start);
        // 锚点仍在上一帧真实布局范围内时，直接沿用该区间以避免单行重测（keypress/IME）
        // 暂时清空 `bounds_for_item` 时截断视口或回退估算导致根实体抖动重建；
        // 遇到尚未物化的 `TableSlice` 或高度 < 8px 的坍缩表格切片时按估算高度限流。
        if viewport_h > 1.0
            && rendered_start < rendered_end
            && (rendered_start..rendered_end).contains(&top)
        {
            let mut start = rendered_start;
            let mut end = rendered_end;
            let mut saw_collapsed = false;
            let mut acc = 0.0f32;
            for (ix, row) in rows
                .iter()
                .enumerate()
                .take(rendered_end)
                .skip(rendered_start)
            {
                let Some(b) = self.list_state.bounds_for_item(ix) else {
                    // 单行重测会短暂清除该行 bounds；仅真正未物化的表格切片才开启限流，
                    // 避免按键重测已物化行时提前截断视口造成抖动。
                    if matches!(&row.body, RowBody::TableSlice { .. })
                        && cx.is_some_and(|cx| !self.is_row_ready_in_snapshot(row, cx))
                    {
                        saw_collapsed = true;
                    }
                    acc += estimate_virtual_row_height_px(row);
                    if saw_collapsed && acc >= viewport_h + 64.0 {
                        end = (ix + 1).max(top + 1).min(rendered_end);
                        break;
                    }
                    continue;
                };
                if b.bottom() <= viewport_bounds.top() + px(0.5) {
                    if ix < top {
                        start = ix + 1;
                    }
                    continue;
                }
                if b.top() >= viewport_bounds.bottom() - px(0.5) {
                    end = ix.max(top + 1).min(rendered_end);
                    break;
                }
                let raw_h = f32::from(b.size.height);
                let effective_h = if raw_h < 8.0 && matches!(&row.body, RowBody::TableSlice { .. })
                {
                    saw_collapsed = true;
                    estimate_virtual_row_height_px(row)
                } else {
                    raw_h.max(0.0)
                };
                acc += effective_h;
                if saw_collapsed && acc >= viewport_h + 64.0 {
                    end = (ix + 1).max(top + 1).min(rendered_end);
                    break;
                }
            }
            if end < start {
                start = top.min(plan_len.saturating_sub(1));
                end = (start + 1).min(plan_len);
            }
            return start..end.max(start + 1).min(plan_len);
        }

        // 布局前或滚动条/scroll_to 远距离跳转后：按估算高度从新锚点前瞻一屏（至少 1 行、至多 32 行）。
        let mut end = top;
        let mut acc = 0.0f32;
        let mut count = 0usize;
        while end < plan_len && count < 32 {
            acc += estimate_virtual_row_height_px(&rows[end]);
            end += 1;
            count += 1;
            if acc >= target_h {
                break;
            }
        }
        top..end
    }

    /// 当前应由视图消费的行集合：当前视口行 + 上一帧实际渲染行 + 聚焦保活行；
    /// 视口行必须在本次渲染前进入集合，否则滚动首帧只看到上一帧集合，新可见块的资源终态会滞后一帧且无后续重绘。
    /// 首帧尚无渲染集合时仅预热计划内有限的头部行，绝不退化为整表行。
    pub(in crate::view) fn materialized_row_indices(&self, cx: &gpui::App) -> Vec<usize> {
        self.materialized_row_indices_inner(Some(cx))
    }

    /// 无 `App` 上下文时的兼容入口（供 `render/controls.rs` 调用的 `rendered_reading_row_map`
    /// 使用），仅按实测几何判定塌缩，不访问实体表快照。
    pub(in crate::view) fn materialized_row_indices_without_readiness(&self) -> Vec<usize> {
        self.materialized_row_indices_inner(None)
    }

    fn materialized_row_indices_inner(&self, cx: Option<&gpui::App>) -> Vec<usize> {
        let mut rows = self.rendered_row_indices();
        let viewport = self.viewport_row_range_inner(cx);
        if viewport.start < viewport.end {
            rows.extend(viewport);
        }
        if let Some((focused_row, _)) = self.focused_row
            && !rows.contains(&focused_row)
        {
            rows.push(focused_row);
        }
        if rows.is_empty() {
            rows.extend(0..self.plan.len().min(32));
        }
        rows.sort_unstable();
        rows.dedup();
        rows
    }

    /// 更新当前帧按需就绪查询所用的计划与实体映射快照；`None` 代表非虚拟模式全部行直接就绪。
    pub(in crate::view) fn set_virtual_readiness(&self, snapshot: Option<VirtualReadinessInput>) {
        *self.virtual_readiness.borrow_mut() =
            snapshot.map(|(plan, entities)| VirtualReadinessSnapshot { plan, entities });
    }
}
