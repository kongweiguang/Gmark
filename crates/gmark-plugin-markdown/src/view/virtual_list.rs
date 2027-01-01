// @author kongweiguang

//! 2.2 `ListState` Virtual list status and details of lightweight row planning.
//!
//! Design constraints:
//! - The row plan only preserves the identity of stable blocks and lightweight grouping/slice metadata. The actual GPUI elements are created only near the `ListState` render viewport.
//! - Only the structure changes require reconstruction at the `ListState` row. Content changes only affect the row where the target block is located, and `remeasure_items` is called for that row. The scrolling anchor points and the row heights that remain unchanged are preserved.
//! - The old `ScrollHandle` is only used as a compatible image for sessions/tests. Real scrolling, maximum offset, and viewport boundaries shall be determined by `ListState`;
//! - The focus block only assigns a `FocusHandle` to the row it belongs to, allowing input entities entered outside the viewport or combined inputs to continue being rendered. This prevents the need for a full table scan for focus.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    Bounds, Entity, EntityId, FocusHandle, ListAlignment, ListOffset, ListState, Pixels,
    ScrollHandle, px,
};

use crate::blocks::{Block, BlockKind};
use crate::tree::{VisibleBlock, virtual_row_key};

use super::MarkdownView;
use super::virtual_rows::{
    RowBlockId, RowBlockKind, RowBlockMeta, RowBlockSlice, RowBody, RowGapConfig, RowPlanOptions,
    VIRTUAL_VIEWPORT_OVERDRAW_PX, VirtualRow, VirtualRowPlan, build_row_plan,
};
use viewport::{VirtualReadinessSnapshot, is_row_materialized};

/// Determine whether the two rows, one old and one new, represent the same valid table slice: The
/// range, total number of rows, segment position, and source code lines must be consistent. This
/// check is performed as an O(1) guarantee only when there is a possibility that the table anchor
/// will be assigned to the wrong slice. It does not affect decisions regarding other block types.
fn table_slice_anchor_matches(old_row: &VirtualRow, new_row: &VirtualRow) -> bool {
    match (&old_row.body, &new_row.body) {
        (
            RowBody::TableSlice {
                body_rows: old_rows,
                body_row_count: old_count,
                part: old_part,
                ..
            },
            RowBody::TableSlice {
                body_rows: new_rows,
                body_row_count: new_count,
                part: new_part,
                ..
            },
        ) => {
            old_row.source_line == new_row.source_line
                && old_rows == new_rows
                && old_count == new_count
                && old_part == new_part
        }
        _ => false,
    }
}

/// Deduplicate by using stable entities; use materialization blocks. Independent functions rather than closures, to avoid borrowing the output collection simultaneously with table slicing and collection operations.
fn push_plain_block(
    entity: Entity<Block>,
    out: &mut Vec<VisibleBlock>,
    seen: &mut HashSet<EntityId>,
) {
    if seen.insert(entity.entity_id()) {
        out.push(VisibleBlock { entity });
    }
}

/// Collect the table entities and the cell entities of the currently visible slices. Do not clone
/// the entire table's runtime row tables to avoid large tables becoming full-table traversals
/// during each frame's J/K synchronization.
fn push_table_visible_cells(
    table: &Entity<Block>,
    cx: &gpui::App,
    body_slice: Option<(&Range<usize>, bool)>,
    out: &mut Vec<VisibleBlock>,
    seen: &mut HashSet<EntityId>,
) {
    let mut push = |entity: Entity<Block>| {
        if seen.insert(entity.entity_id()) {
            out.push(VisibleBlock { entity });
        }
    };
    push(table.clone());
    let block = table.read(cx);
    if block.kind() != BlockKind::Table {
        return;
    }
    let Some(runtime) = block.table_runtime.as_ref() else {
        return;
    };
    match body_slice {
        Some((body_rows, include_header)) => {
            if include_header {
                for cell in &runtime.header {
                    push(cell.clone());
                }
            }
            for row in runtime
                .rows
                .iter()
                .skip(body_rows.start)
                .take(body_rows.len())
            {
                for cell in row {
                    push(cell.clone());
                }
            }
        }
        None => {
            for cell in &runtime.header {
                push(cell.clone());
            }
            for row in &runtime.rows {
                for cell in row {
                    push(cell.clone());
                }
            }
        }
    }
}

/// The block and entity indexes that are visible after folding are cached. They are only recreated when the tree structure, folds, or block types become dirty. The snapshot is only borrowed during rendering frames.
pub(crate) struct VisibleRenderCache {
    pub(super) blocks: Vec<VisibleBlock>,
    pub(super) entities: Rc<HashMap<u64, Entity<Block>>>,
    pub(super) visible_order: Vec<u64>,
    /// In virtual mode, all logical row metadata is preserved. Only lightweight records are stored; no physical or actual content is kept.
    pub(super) logical_metas: Option<Rc<Vec<RowBlockMeta>>>,
    pub(super) logical_block_count: usize,
}

/// The row plan of the current virtual list, the scrolling anchor, and the focus are kept active.
pub(crate) struct RenderedVirtualState {
    list_state: ListState,
    plan: Rc<VirtualRowPlan>,
    /// The previous frame is synchronized to the offset of compatibility `ScrollHandle`, which is used to distinguish between internal scrolling and external explicit `set_offset`.
    last_synced_mirror_y: f32,
    /// The external pixel offset is temporarily stored before the ListState is measured. It will be converted into a scrolling anchor after the initial layout is completed.
    pending_mirror_target_y: Option<f32>,
    pending_mirror_attempts: u8,
    /// The old `ScrollHandle` is written externally or entered via the list scroll wheel. The
    /// reading anchor determines whether the user is scrolling or navigating programmatically in
    /// the layout transition frames, ensuring that user scrolling takes precedence.
    external_scroll_generation: Rc<Cell<u64>>,
    /// The last actual renderings, including the limited buffer zones above and below the viewport, are used for selection/match testing to filter out outdated bounds.
    rendered_rows: Rc<RefCell<HashSet<usize>>>,
    /// The set of table blocks that are actually rendered in the current frame; used to clean up the row probe geometries remaining from the previous frame.
    active_table_chunks: Rc<RefCell<HashMap<gpui::EntityId, HashSet<usize>>>>,
    /// The table geometry from the previous frame has been preserved. During cleanup, only those entities/blobs that have no longer been visible on the screen will be removed.
    retained_table_geometry: RefCell<HashMap<gpui::EntityId, HashSet<usize>>>,
    /// Row-level re-measurement diagnostic counts; only the number of rows where the remeasure_items function is actually called is counted.
    remeasure_row_requests: Rc<Cell<u64>>,
    /// In the virtualization mode, snapshots are used to determine whether the O(1) judgment row measurement is ready on demand. `None` indicates that everything is ready in the non-virtualized mode.
    virtual_readiness: Rc<RefCell<Option<VirtualReadinessSnapshot>>>,
    focused_row: Option<(usize, u64)>,
    pub(super) scrollbar_drag_offset: Option<f32>,
    pub(super) scrollbar_hovered: bool,
    pub(super) scrollbar_activation_subscription: Option<gpui::Subscription>,
}

impl Default for RenderedVirtualState {
    fn default() -> Self {
        Self::new()
    }
}

impl RenderedVirtualState {
    /// The list state is initialized only once; the number of rows is determined by the first `reconcile` write, to avoid the initial placeholder rows being included in the layout.
    pub(super) fn new() -> Self {
        let list_state = ListState::new(0, ListAlignment::Top, px(VIRTUAL_VIEWPORT_OVERDRAW_PX))
            .with_uniform_item_height(px(32.0));
        let rendered_rows = Rc::new(RefCell::new(HashSet::new()));
        let active_table_chunks = Rc::new(RefCell::new(HashMap::new()));
        let remeasure_row_requests = Rc::new(Cell::new(0));
        let virtual_readiness: Rc<RefCell<Option<VirtualReadinessSnapshot>>> =
            Rc::new(RefCell::new(None));
        let readiness_for_list = Rc::clone(&virtual_readiness);
        // The overdrawn rows that are not yet materialized under the virtual large document only
        // return a placeholder height. Marking them as not ready prevents the List from permanently
        // locking them at `Measured`. This ensures that the actual height can be replaced with the
        // estimated height when scrolling to the end of the document. Querying on demand avoids
        // O(N) scanning per frame. Additionally, grouping rows requires all sub-blocks to be
        // materialized before the height can be locked.
        list_state.set_item_measurement_readiness(move |row_index, cx| {
            let borrow = readiness_for_list.borrow();
            let Some(snapshot) = borrow.as_ref() else {
                return true;
            };
            snapshot
                .plan
                .rows()
                .get(row_index)
                .is_some_and(|row| is_row_materialized(row, snapshot.entities.as_ref(), cx))
        });
        let external_scroll_generation = Rc::new(Cell::new(0u64));
        let external_scroll_gen_for_handler = Rc::clone(&external_scroll_generation);
        // `ListState::scroll_handler` Only triggers when a real scroll event occurs on the mouse
        // wheel/touchpad. The generation is incremented to ensure immediate invalidation. Read the
        // anchor's recovery grace period to prevent minor user scrolling from being lost due to
        // programmed positioning delays.
        list_state.set_scroll_handler(move |_event, _, _| {
            external_scroll_gen_for_handler
                .set(external_scroll_gen_for_handler.get().wrapping_add(1));
        });
        Self {
            list_state,
            plan: Rc::new(VirtualRowPlan::default()),
            last_synced_mirror_y: 0.0,
            pending_mirror_target_y: None,
            pending_mirror_attempts: 0,
            external_scroll_generation,
            rendered_rows,
            active_table_chunks,
            retained_table_geometry: RefCell::new(HashMap::new()),
            remeasure_row_requests,
            virtual_readiness,
            focused_row: None,
            scrollbar_drag_offset: None,
            scrollbar_hovered: false,
            scrollbar_activation_subscription: None,
        }
    }

    pub(super) fn list_state(&self) -> &ListState {
        &self.list_state
    }

    pub(super) fn plan(&self) -> &VirtualRowPlan {
        self.plan.as_ref()
    }

    /// Rendering a closure that holds a planned snapshot requires `'static`; the plan itself is replaced according to structural changes. Only references are cloned, not the entire row of data.
    pub(super) fn plan_arc(&self) -> Rc<VirtualRowPlan> {
        Rc::clone(&self.plan)
    }

    /// Clear the rendered row collection before each frame rendering, and the list render_item will refill it during actual rendering.
    pub(super) fn begin_frame(&self) -> Rc<RefCell<HashSet<usize>>> {
        self.rendered_rows.borrow_mut().clear();
        Rc::clone(&self.rendered_rows)
    }

    pub(super) fn active_table_chunks_handle(
        &self,
    ) -> Rc<RefCell<HashMap<gpui::EntityId, HashSet<usize>>>> {
        Rc::clone(&self.active_table_chunks)
    }

    /// Clean up the table geometries that have been removed from the current view during the
    /// previous round, and reset the active collection for this frame. Only keep/clip the entity
    /// keys that belong to the current view, to avoid overlapping coordinates when multiple panes
    /// share the same table UUID.
    pub(super) fn prune_table_reading_metrics(&self, cx: &mut gpui::App) {
        let active = std::mem::take(&mut *self.active_table_chunks.borrow_mut());
        let mut retained = self.retained_table_geometry.borrow_mut();
        crate::blocks::render::TableUiOverlayStore::sync_active_table_geometry(
            &retained, &active, cx,
        );
        *retained = active;
    }

    pub(super) fn is_row_rendered(&self, row_index: usize) -> bool {
        self.rendered_rows.borrow().contains(&row_index)
    }

    pub(super) fn rendered_row_indices(&self) -> Vec<usize> {
        let mut rows = self
            .rendered_rows
            .borrow()
            .iter()
            .copied()
            .collect::<Vec<_>>();
        rows.sort_unstable();
        rows
    }

    pub(super) fn focused(&self) -> Option<(usize, u64)> {
        self.focused_row
    }

    /// When replacing the focus handle of a single line, keep the offset within the scrolling
    /// anchor: `ListState::splice_focusable` will be overwritten when covering the current anchor
    /// row; in the case of a giant table, an entire section acts as a list row. Therefore,
    /// focus/transparent navigation will directly return to the top of the slice. Remember the old
    /// anchor here, and only restore the same position after the concatenation is rewritten.
    fn splice_row_focus_preserving_scroll(
        &self,
        range: Range<usize>,
        handles: impl IntoIterator<Item = Option<FocusHandle>>,
    ) {
        let before = self.list_state.logical_scroll_top();
        self.list_state.splice_focusable(range, handles);
        if self.list_state.logical_scroll_top() != before {
            self.list_state.scroll_to(before);
        }
    }

    /// Only the handle of the focused line is updated, without affecting the line plan or scroll anchors; this is used when the cursor moves within the viewport while the plan remains unchanged.
    pub(super) fn update_focused_row(
        &mut self,
        focused: Option<(usize, u64)>,
        mut focus_handle_for_row: impl FnMut(usize) -> Option<FocusHandle>,
    ) {
        if self.focused_row == focused {
            return;
        }
        let old_row = self.focused_row.map(|(row, _)| row);
        let new_row = focused.map(|(row, _)| row);
        if old_row != new_row {
            // Do not convert the old row into a handle with no dimensions:
            // `ListState::splice_focusable` will replace this row with an item that has no measured
            // size and no sizehint. After slicing across, the old slice is no longer visible on the
            // screen, and its height becomes permanently zero. This causes the total content
            // height/scrolling limit to become distorted, and the target row may be clipped back to
            // the wrong position. The handle of the old row that was previously focused on is lost,
            // so it won't trigger any preservation rendering. The new row only needs to be replaced
            // once.
            if let Some(new_row) = new_row
                && new_row < self.list_state.item_count()
            {
                let handle = focus_handle_for_row(new_row);
                self.splice_row_focus_preserving_scroll(new_row..new_row + 1, [handle]);
            }
        } else if let Some(row) = new_row
            && row < self.list_state.item_count()
        {
            // When switching between table cells within the same table slice, only the handle is replaced once to avoid duplicate testing of anchor rows caused by removing and reinserting the handle.
            let handle = focus_handle_for_row(row);
            self.splice_row_focus_preserving_scroll(row..row + 1, [handle]);
        }
        self.focused_row = focused;
    }

    /// The view itself has already registered the mirror baseline when the actual ListState is rolled to the target offset, thereby avoiding duplicate applications by the compatibility bridge.
    pub(super) fn note_internal_scroll(&mut self, offset_y: f32) {
        self.last_synced_mirror_y = offset_y;
        self.pending_mirror_target_y = None;
        self.pending_mirror_attempts = 0;
    }

    /// Explicit user actions or external row jumps must override the unfinished reading anchor restoration and previous jumps.
    pub(super) fn note_user_scroll(&self) {
        self.external_scroll_generation
            .set(self.external_scroll_generation.get().wrapping_add(1));
    }

    /// Synchronize compatibility with scroll handles and recognize external explicit scrolling requests.
    ///
    /// `ScrollHandle::set_offset` is still called by the session, footnote jumps, and old
    /// integration tests directly. The height of ListState before the first layout is not measured.
    /// First, the target pixels are retained. Once the actual viewport is ready, they can be
    /// converted into scrolling anchors. This prevents the target offset from being incorrectly
    /// placed when the unmeasured items have a height of 0.
    pub(super) fn sync_scroll_mirror(&mut self, mirror: &ScrollHandle) {
        let actual = self.list_state.scroll_px_offset_for_scrollbar().y;
        let actual_y = f32::from(actual);
        let mirror_y = f32::from(mirror.offset().y);
        let external_request =
            (mirror_y - self.last_synced_mirror_y).abs() > 0.5 && (mirror_y - actual_y).abs() > 0.5;
        if external_request {
            self.pending_mirror_target_y = Some(mirror_y);
            self.pending_mirror_attempts = 0;
            self.external_scroll_generation
                .set(self.external_scroll_generation.get().wrapping_add(1));
        }
        if let Some(target) = self.pending_mirror_target_y {
            let layout_ready = f32::from(self.list_state.viewport_bounds().size.height) > 1.0
                && self.list_state.item_count() > 0;
            if layout_ready {
                if (actual_y - target).abs() > 0.5 {
                    self.list_state.scroll_by(px(actual_y - target));
                }
                let synced = self.list_state.scroll_px_offset_for_scrollbar().y;
                let synced_y = f32::from(synced);
                if (synced_y - target).abs() <= 1.0 {
                    self.pending_mirror_target_y = None;
                    self.pending_mirror_attempts = 0;
                    self.last_synced_mirror_y = synced_y;
                    mirror.set_offset(gpui::point(px(0.0), synced));
                } else {
                    self.pending_mirror_attempts = self.pending_mirror_attempts.saturating_add(1);
                    if self.pending_mirror_attempts >= 8 {
                        self.pending_mirror_target_y = None;
                        self.pending_mirror_attempts = 0;
                        self.last_synced_mirror_y = synced_y;
                        mirror.set_offset(gpui::point(px(0.0), synced));
                    } else {
                        self.last_synced_mirror_y = target;
                        mirror.set_offset(gpui::point(px(0.0), px(target)));
                    }
                }
            } else {
                self.last_synced_mirror_y = target;
                mirror.set_offset(gpui::point(px(0.0), px(target)));
            }
            return;
        }
        let synced = self.list_state.scroll_px_offset_for_scrollbar().y;
        self.last_synced_mirror_y = f32::from(synced);
        mirror.set_offset(gpui::point(px(0.0), synced));
    }

    pub(super) fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.list_state.viewport_bounds()
    }

    pub(super) fn scroll_offset_y(&self) -> f32 {
        f32::from(self.list_state.scroll_px_offset_for_scrollbar().y)
    }

    pub(super) fn max_scroll_offset_y(&self) -> f32 {
        f32::from(self.list_state.max_offset_for_scrollbar().y)
    }

    pub(super) fn scroll_by_px(&self, delta_y: f32) {
        if delta_y.abs() > 0.01 {
            self.list_state.scroll_by(px(delta_y));
        }
    }

    /// Scroll to the top of the specified row. If the row does not exist, it will be clamped at the end by `ListState`.
    pub(super) fn scroll_to_row(&self, row_index: usize) {
        self.list_state.scroll_to(ListOffset {
            item_ix: row_index,
            offset_in_item: px(0.0),
        });
    }

    /// Reveal the target row with the smallest amplitude. If the target is the last row and does not completely fit within the bottom margin, then use the end anchor point to fully expose the bottom margin.
    pub(super) fn reveal_row(&self, row_index: usize, bottom_pad: f32) {
        let count = self.list_state.item_count();
        if count == 0 {
            return;
        }
        let target = row_index.min(count.saturating_sub(1));
        let viewport = self.list_state.viewport_bounds();
        let bottom_pad_px = px(bottom_pad.max(0.0));
        let last_clipped_or_below = target + 1 >= count
            && self
                .list_state
                .bounds_for_item(target)
                .is_none_or(|b| b.bottom() > viewport.bottom() - bottom_pad_px);
        if last_clipped_or_below {
            self.list_state.scroll_to_end();
        } else {
            self.list_state.scroll_to_reveal_item(target);
        }
    }

    /// Determine whether the render column has rolled to the bottom of the document (with a 2px floating tolerance).
    pub(super) fn is_at_bottom(&self) -> bool {
        let max_scroll = self.max_scroll_offset_y();
        max_scroll > 0.5 && (-self.scroll_offset_y()) >= max_scroll - 2.0
    }

    /// External image scrolling generation, used to identify users' active scrolling during the pending recovery period through anchor recognition.
    pub(super) fn external_scroll_generation(&self) -> u64 {
        self.external_scroll_generation.get()
    }

    /// Only the specified rows are rechecked; input in the table cells only triggers a single recheck for the corresponding visual row, without scanning the entire table slice.
    pub(super) fn remeasure_row(&self, row_index: usize) {
        if row_index < self.list_state.item_count() {
            self.list_state.remeasure_items(row_index..row_index + 1);
            self.remeasure_row_requests
                .set(self.remeasure_row_requests.get().saturating_add(1));
        }
    }

    pub(super) fn remeasure_row_request_count(&self) -> u64 {
        self.remeasure_row_requests.get()
    }

    /// Re-test virtual rows in batches based on continuous intervals, thereby reducing redundant calls to `ListState` for multiple adjacent slices of large tables.
    pub(super) fn remeasure_rows(&self, row_indices: &[usize]) {
        if row_indices.is_empty() {
            return;
        }
        let item_count = self.list_state.item_count();
        let mut rows: Vec<usize> = row_indices
            .iter()
            .copied()
            .filter(|row| *row < item_count)
            .collect();
        rows.sort_unstable();
        rows.dedup();
        let Some(mut start) = rows.first().copied() else {
            return;
        };
        let mut end = start + 1;
        let mut measured = 0usize;
        for row in rows.into_iter().skip(1) {
            if row == end {
                end += 1;
                continue;
            }
            self.list_state.remeasure_items(start..end);
            measured += end - start;
            start = row;
            end = row + 1;
        }
        self.list_state.remeasure_items(start..end);
        measured += end - start;
        self.remeasure_row_requests.set(
            self.remeasure_row_requests
                .get()
                .saturating_add(measured as u64),
        );
    }

    /// Only the rows related to a specific stable block are rechecked; local changes do not reset the entire list.
    pub(super) fn remeasure_entity(&self, entity_id: u64) {
        self.remeasure_rows(self.plan.row_indices_for_entity(entity_id));
    }

    /// When there are changes in font, scaling, or width budgets, re-test all rows at once. Call
    /// `ListState::remeasure()` to retain the scroll anchor proportionally, so as to avoid visual
    /// jumps caused by changes in font or row height. There is also an independent protection
    /// mechanism in the ListState for handling width changes.
    pub(super) fn remeasure_all(&self) {
        let count = self.list_state.item_count();
        if count > 0 {
            self.list_state.remeasure();
            self.remeasure_row_requests.set(
                self.remeasure_row_requests
                    .get()
                    .saturating_add(count as u64),
            );
        }
    }

    /// Update the list using the new plan atoms; only rows will be recreated if there are structural changes, and try to maintain the original scrolling anchor points and focused rows as much as possible.
    pub(super) fn reconcile(
        &mut self,
        plan: VirtualRowPlan,
        focused: Option<(usize, u64)>,
        mut focus_handle_for_row: impl FnMut(usize) -> Option<FocusHandle>,
    ) {
        let old_plan = std::mem::replace(&mut self.plan, Rc::new(plan));
        let old_count = self.list_state.item_count();
        let new_count = self.plan.len();
        let same_structure =
            old_count == new_count && old_plan.as_ref().has_same_row_structure(self.plan.as_ref());
        let mut prefix = 0usize;
        while prefix < old_count.min(new_count)
            && old_plan.rows()[prefix].identity == self.plan.rows()[prefix].identity
        {
            prefix += 1;
        }
        let mut suffix = 0usize;
        while suffix < old_count.saturating_sub(prefix)
            && suffix < new_count.saturating_sub(prefix)
            && old_plan.rows()[old_count - 1 - suffix].identity
                == self.plan.rows()[new_count - 1 - suffix].identity
        {
            suffix += 1;
        }
        let old_mid_len = old_count.saturating_sub(prefix + suffix);
        let new_mid_len = new_count.saturating_sub(prefix + suffix);
        let structure_changed = !same_structure || old_mid_len != 0 || new_mid_len != 0;
        if structure_changed {
            let old_scroll_top = (old_count > 0).then(|| self.list_state.logical_scroll_top());
            let old_scroll_height = old_scroll_top.and_then(|top| {
                self.list_state
                    .bounds_for_item(top.item_ix)
                    .map(|bounds| f32::from(bounds.size.height))
            });
            // First, clear the old focus handle; after the structure changes, re-mount with new line numbers to avoid repeatedly tracking the old entities.
            if let Some((old_focused_row, _)) = self.focused_row
                && old_focused_row < old_count
            {
                self.list_state
                    .splice_focusable(old_focused_row..old_focused_row + 1, [None]);
            }
            let mut handles = Vec::with_capacity(new_mid_len);
            for row_index in prefix..prefix + new_mid_len {
                let handle = if focused.is_some_and(|(row, _)| row == row_index) {
                    focus_handle_for_row(row_index)
                } else {
                    None
                };
                handles.push(handle);
            }
            self.list_state
                .splice_focusable(prefix..old_count.saturating_sub(suffix), handles);
            if let Some(old_scroll_top) = old_scroll_top {
                let preferred_id = self
                    .plan
                    .expanded_code()
                    .or_else(|| old_plan.expanded_code());
                let mut remapped = old_plan
                    .remap_scroll_offset(
                        old_scroll_top.item_ix,
                        f32::from(old_scroll_top.offset_in_item),
                        old_scroll_height,
                        self.plan.as_ref(),
                        preferred_id,
                    )
                    .unwrap_or_else(|| {
                        let mapped = if old_scroll_top.item_ix < prefix {
                            old_scroll_top.item_ix
                        } else if old_scroll_top.item_ix >= old_count.saturating_sub(suffix) {
                            old_scroll_top
                                .item_ix
                                .saturating_sub(old_mid_len)
                                .saturating_add(new_mid_len)
                        } else {
                            old_plan
                                .as_ref()
                                .remap_row_index(old_scroll_top.item_ix, self.plan.as_ref())
                                .unwrap_or_else(|| prefix.min(new_count))
                        };
                        (
                            mapped.min(new_count),
                            f32::from(old_scroll_top.offset_in_item),
                        )
                    });
                // Priority is given to existing mappings. Only when the old anchor point is part of
                // a table slice and the mapping result is not the same valid slice, will an O(1)
                // review be performed on the new row with the old serial number to prevent offsets
                // within the table slice from affecting subsequent slices.
                if let Some(old_row) = old_plan.rows().get(old_scroll_top.item_ix) {
                    let target_matches = self
                        .plan
                        .rows()
                        .get(remapped.0)
                        .is_some_and(|new_row| table_slice_anchor_matches(old_row, new_row));
                    if !target_matches
                        && let Some(candidate) = self.plan.rows().get(old_scroll_top.item_ix)
                        && table_slice_anchor_matches(old_row, candidate)
                    {
                        remapped = (
                            old_scroll_top.item_ix,
                            f32::from(old_scroll_top.offset_in_item),
                        );
                    }
                }
                self.list_state.scroll_to(ListOffset {
                    item_ix: remapped.0.min(new_count),
                    offset_in_item: px(remapped.1.max(0.0)),
                });
            }
            // If the focused row is not within the replacement range, the old item will be cleared during concatenation; only a new handle will be assigned to the new row.
            if let Some((focused_row, _)) = focused
                && focused_row < self.list_state.item_count()
                && !(prefix..prefix + new_mid_len).contains(&focused_row)
            {
                self.splice_row_focus_preserving_scroll(
                    focused_row..focused_row + 1,
                    [focus_handle_for_row(focused_row)],
                );
            }
            self.focused_row = focused;
            return;
        }

        // The row identity remains unchanged, but the content/metadata of a certain row changes: Only this row needs to be rechecked. Keep the row heights and scroll anchors of the remaining rows unchanged.
        for (row_index, (old_row, new_row)) in old_plan
            .rows()
            .iter()
            .zip(self.plan.rows().iter())
            .enumerate()
        {
            if old_row.body != new_row.body || old_row.top_gap != new_row.top_gap {
                self.list_state.remeasure_items(row_index..row_index + 1);
            }
        }
        if self.focused_row != focused {
            self.update_focused_row(focused, focus_handle_for_row);
        }
    }
}

mod row_plan;
#[cfg(test)]
#[path = "../../tests/unit/view/virtual_list.rs"]
mod tests;
mod viewport;

mod slice_targets;
pub use slice_targets::*;
