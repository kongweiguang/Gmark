// @author kongweiguang

//! The calculation of the placeholder viewport range, estimation of the placeholder height, and measurement based on actual needs are all completed for the snapshot.
//!
//! Reason for separation: The pure computing related to the materialization of the viewport for
//! `ListState` and the limiting of unmaterialized slices will be managed centrally. This allows the
//! main file to focus on row planning coordination, scrolling mirrors, and maintaining the focus.

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use gpui::{Entity, px};

use crate::blocks::Block;

use super::super::render_virtual::VIRTUAL_UNMATERIALIZED_ROW_HEIGHT_PX;
use super::super::virtual_rows::{RowBody, RowCalloutItem, VirtualRow, VirtualRowPlan};
use super::RenderedVirtualState;

/// Estimated height of the single row in the table (in pixels), to be consistent with `blocks::render::table_rows::UNMATERIALIZED_TABLE_ROW_HEIGHT_PX`.
const ESTIMATED_TABLE_ROW_HEIGHT_PX: f32 = 30.0;

/// Estimate the pixel height of unlayouted or collapsed slices according to the lightweight row
/// plan, to avoid the materialization window becoming 0 rows before and after the transition, or to
/// prevent the ~2px table slices of unmaterialized table cells from being swallowed up by the
/// viewport collection.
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

/// Determine whether all the blocks associated with the placeholder have been materialized. This
/// prevents the grouping of rows (footnotes) from being permanently locked at a low height of
/// `Measured` due to partial materialization of some sub-blocks or the absence of table slice
/// header cells.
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

/// `set_virtual_readiness` receives the row plans and lightweight snapshot tuples of entity tables.
pub(in crate::view) type VirtualReadinessInput =
    (Rc<VirtualRowPlan>, Rc<HashMap<u64, Entity<Block>>>);

/// In the virtualization mode, the snapshot that is ready for on-demand measurement only holds lightweight `Rc` references to avoid full-frame scanning for each frame.
pub(super) struct VirtualReadinessSnapshot {
    pub(super) plan: Rc<VirtualRowPlan>,
    pub(super) entities: Rc<HashMap<u64, Entity<Block>>>,
}

impl RenderedVirtualState {
    /// Return to the previous frame `ListState` to determine the actual range of lines involved in
    /// rendering/layout (constrained to the current line plan length). This is used to determine
    /// whether a line has been rendered recently after re-testing in the same frame. This differs
    /// from the materialization viewport requests based on `logical_scroll_top`.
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

    /// Check whether the queried row has been materialized in the current virtual ready snapshot
    /// (in non-virtual mode, it is directly considered ready). This helps to distinguish between
    /// "table slices that have not yet been materialized" and "rows that become invalid temporarily
    /// during re-testing."
    fn is_row_ready_in_snapshot(&self, row: &VirtualRow, cx: &gpui::App) -> bool {
        let borrow = self.virtual_readiness.borrow();
        let Some(snapshot) = borrow.as_ref() else {
            return true;
        };
        is_row_materialized(row, snapshot.entities.as_ref(), cx)
    }

    /// Calculate the viewport row range of the current request materialization using `logical_scroll_top()` as the anchor point:
    /// - The explicit anchor at the end of the text (`item_ix >= plan_len`) will scroll back one screen based on the estimated height.
    /// - When the anchor is still in the real viewport of the previous frame, it overwrites one
    ///   screen from the front to the back. This prevents unmaterialized table slices from bringing a
    ///   large number of subsequent slices into the materialization range.
    /// - When the anchor detaches from the old `rendered_range` before or after a layout or
    ///   long-distance jump, ensure that the new anchor renders an estimated height ahead by one
    ///   screen. This ensures that the target row enters the materialization window in the first
    ///   frame after the jump, rather than rendering as a blank placeholder.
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

        // Explicit anchor at the end of the text: Retrospectively move from the last line to the viewport height where the overwrite occurs (at least 1 line, up to 32 lines).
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
        // When the anchor is still within the real layout of the previous frame, it can be directly
        // used to avoid double-clicking (keypress/IME). When `bounds_for_item` is temporarily
        // cleared, the viewport may be truncated or the estimated position may be reset, leading to
        // a re-estimation of the root entity's jitter. In cases where there are unmaterialized
        // `TableSlice`s or collapsed table slices with a height less than 8px, flow control is
        // performed based on the estimated height.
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
                    // A single re-test will briefly clear the bounds of that row. Only those table
                    // slices that have not been materialized will be subject to throttling, thereby
                    // avoiding premature truncation of the viewport and resulting in jitter when
                    // re-trying actions on already materialized rows.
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

        // Before the layout or after a long-distance jump using the scroll_to function: Reanchor the element at the estimated height, showing at least 1 row and up to 32 rows.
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

    /// The set of rows that should be consumed by the view currently: the rows in the current
    /// viewport + the rows actually rendered in the previous frame + the rows that need to be kept
    /// alive during the render. The rows in the viewport must be added to the set before this
    /// render, otherwise scrolling through the first frame will only show the rows from the
    /// previous frame. The resources of newly visible blocks will be delayed by one frame, and
    /// there will be no subsequent repaints. In the first frame, only a limited number of header
    /// rows are warmed up; never all the rows in the table are processed.
    pub(in crate::view) fn materialized_row_indices(&self, cx: &gpui::App) -> Vec<usize> {
        self.materialized_row_indices_inner(Some(cx))
    }

    /// A compatibility entry without a `App` context (used by `render/controls.rs` for calling
    /// `rendered_reading_row_map`). The collapse is determined based on actual geometric
    /// measurements, and no access is made to the entity table snapshot.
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

    /// Update the plan and entity mapping snapshot used for on-demand readiness queries for the current frame; `None` indicates that all rows in the non-virtual mode are directly ready.
    pub(in crate::view) fn set_virtual_readiness(&self, snapshot: Option<VirtualReadinessInput>) {
        *self.virtual_readiness.borrow_mut() =
            snapshot.map(|(plan, entities)| VirtualReadinessSnapshot { plan, entities });
    }
}
