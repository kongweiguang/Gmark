// @author kongweiguang

//! 2.2 `ListState` 虚拟列表状态与轻量行计划接线。
//!
//! 设计约束：
//! - 行计划只保存稳定块身份与轻量分组/切片元数据，实际 GPUI 元素仅在 `ListState` 渲染视口附近时创建；
//! - 结构变化才重建 `ListState` 行，内容变化只对目标块所在行调用 `remeasure_items`，保留滚动锚点与未变行高度；
//! - 旧 `ScrollHandle` 仅作为会话/测试兼容镜像，真实滚动、最大偏移与视口边界以 `ListState` 为准；
//! - 聚焦块只给所在行挂一个 `FocusHandle`，让视口外输入/组合输入实体继续被渲染，避免全表扫描焦点。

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

/// 判断新旧两行是否为同一有效表格切片：范围、总行数、段位置和源码行必须一致。
/// 仅在已有映射可能把表格锚点配到错误切片时作为 O(1) 证据，不参与其他块类型决策。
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

/// 按稳定实体去重加入物化块；独立函数而非闭包，避免与表格切片收集同时借用输出集合。
fn push_plain_block(
    entity: Entity<Block>,
    out: &mut Vec<VisibleBlock>,
    seen: &mut HashSet<EntityId>,
) {
    if seen.insert(entity.entity_id()) {
        out.push(VisibleBlock { entity });
    }
}

/// 收集表格实体及当前可见切片的单元格实体；不克隆整张表的运行时行表，
/// 避免超大表格在每帧 J/K 同步中退化为全表遍历。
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

/// 折叠后可见块与实体索引缓存；仅在树结构/折叠/块种类脏时重建，渲染帧只借用快照。
pub(crate) struct VisibleRenderCache {
    pub(super) blocks: Vec<VisibleBlock>,
    pub(super) entities: Rc<HashMap<u64, Entity<Block>>>,
    pub(super) visible_order: Vec<u64>,
    /// 虚拟模式全量逻辑行元数据；只保存轻量记录，不持有离屏实体或正文。
    pub(super) logical_metas: Option<Rc<Vec<RowBlockMeta>>>,
    pub(super) logical_block_count: usize,
}

/// 当前虚拟列表的行计划、滚动锚点与焦点保活状态。
pub(crate) struct RenderedVirtualState {
    list_state: ListState,
    plan: Rc<VirtualRowPlan>,
    /// 上一帧同步到兼容 `ScrollHandle` 的偏移，用于区分内部滚动与外部显式 `set_offset`。
    last_synced_mirror_y: f32,
    /// 外部像素偏移在 ListState 尚未测量前暂存，等首轮真实布局后再换算为滚动锚点。
    pending_mirror_target_y: Option<f32>,
    pending_mirror_attempts: u8,
    /// 旧 `ScrollHandle` 外部写入或列表滚轮输入代次；阅读锚点据此在布局跳变帧中
    /// 区分用户滚动与程序化行定位，保证用户滚动优先。
    external_scroll_generation: Rc<Cell<u64>>,
    /// 最近一次实际渲染的行（含视口上下有限缓冲区），供选择/命中测试过滤陈旧 bounds。
    rendered_rows: Rc<RefCell<HashSet<usize>>>,
    /// 当前帧实际渲染的表格分块集合；用于清理上一帧遗留的行探针几何。
    active_table_chunks: Rc<RefCell<HashMap<gpui::EntityId, HashSet<usize>>>>,
    /// 上一帧已保留的表格几何集合；清理时只移除本视图已离屏的实体/分块。
    retained_table_geometry: RefCell<HashMap<gpui::EntityId, HashSet<usize>>>,
    /// 行级重测诊断计数；只统计实际调用 remeasure_items 的行数。
    remeasure_row_requests: Rc<Cell<u64>>,
    /// 虚拟化模式下用于按需 O(1) 判断行测量是否就绪的快照；`None` 表示非虚拟模式全部就绪。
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
    /// 列表状态只初始化一次；行数由首次 `reconcile` 写入，避免初始占位行参与布局。
    pub(super) fn new() -> Self {
        let list_state = ListState::new(0, ListAlignment::Top, px(VIRTUAL_VIEWPORT_OVERDRAW_PX))
            .with_uniform_item_height(px(32.0));
        let rendered_rows = Rc::new(RefCell::new(HashSet::new()));
        let active_table_chunks = Rc::new(RefCell::new(HashMap::new()));
        let remeasure_row_requests = Rc::new(Cell::new(0));
        let virtual_readiness: Rc<RefCell<Option<VirtualReadinessSnapshot>>> =
            Rc::new(RefCell::new(None));
        let readiness_for_list = Rc::clone(&virtual_readiness);
        // 虚拟大文档下未物化的 overdraw 行只返回占位高度，标记为未就绪可防止 List 将其永久
        // 锁死为 `Measured`，确保滚动至文末时真实高度能替换估算高度；按需查询避免每帧 O(N) 扫描，
        // 且分组行要求全部子块已物化后才锁定高度。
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
        // `ListState::scroll_handler` 仅在真实滚轮/触控板滚动事件路径触发，递增代次以立即失效
        // 阅读锚点恢复宽限帧，防止小幅用户滚动被程序化定位宽限吞掉。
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

    /// 渲染闭包持有计划快照需要 `'static`；计划本身按结构变化替换，克隆引用而非整份行数据。
    pub(super) fn plan_arc(&self) -> Rc<VirtualRowPlan> {
        Rc::clone(&self.plan)
    }

    /// 每帧绘制前清空已渲染行集合，由列表 render_item 在真实绘制时回填。
    pub(super) fn begin_frame(&self) -> Rc<RefCell<HashSet<usize>>> {
        self.rendered_rows.borrow_mut().clear();
        Rc::clone(&self.rendered_rows)
    }

    pub(super) fn active_table_chunks_handle(
        &self,
    ) -> Rc<RefCell<HashMap<gpui::EntityId, HashSet<usize>>>> {
        Rc::clone(&self.active_table_chunks)
    }

    /// 清理本视图上一轮已离屏的表格几何并重置本帧活跃集合；
    /// 只保留/裁剪当前视图自己的实体键，避免多窗格共享表 UUID 时互相覆盖坐标。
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

    /// 替换单行焦点句柄时保留滚动锚点内偏移：`ListState::splice_focusable` 在替换区间
    /// 覆盖当前锚点行时会把 `offset_in_item` 归零；巨型表格整段是一个列表行，聚焦/跨格
    /// 导航会因此直接跳回切片顶部。这里记住旧锚点，仅在拼接改写后恢复同一位置。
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

    /// 只更新聚焦行焦点句柄，不触碰行计划与滚动锚点；用于光标在视口内移动而计划未变的情况。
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
            // 不把旧行 splice 成无尺寸句柄：`ListState::splice_focusable` 会把该行替换为
            // 未测量且 size_hint 为空的项，跨切片后旧切片已离屏不会再重测，其高度会永久塌成 0，
            // 导致内容总高/滚动上限失真并把目标行夹回错误位置。旧行保留的焦点句柄已失去焦点，
            // 不会触发保活渲染；新行只替换一次即可。
            if let Some(new_row) = new_row
                && new_row < self.list_state.item_count()
            {
                let handle = focus_handle_for_row(new_row);
                self.splice_row_focus_preserving_scroll(new_row..new_row + 1, [handle]);
            }
        } else if let Some(row) = new_row
            && row < self.list_state.item_count()
        {
            // 同一表格切片内切换单元格时只替换一次句柄，避免先移除再加回导致重复重测锚点行。
            let handle = focus_handle_for_row(row);
            self.splice_row_focus_preserving_scroll(row..row + 1, [handle]);
        }
        self.focused_row = focused;
    }

    /// 视图自身已把真实 ListState 滚到目标偏移时登记镜像基线，避免兼容桥重复应用。
    pub(super) fn note_internal_scroll(&mut self, offset_y: f32) {
        self.last_synced_mirror_y = offset_y;
        self.pending_mirror_target_y = None;
        self.pending_mirror_attempts = 0;
    }

    /// 显式用户操作或外部行跳转必须压过尚未完成的阅读锚点恢复和旧跳转。
    pub(super) fn note_user_scroll(&self) {
        self.external_scroll_generation
            .set(self.external_scroll_generation.get().wrapping_add(1));
    }

    /// 同步兼容滚动句柄并识别外部显式滚动请求。
    ///
    /// `ScrollHandle::set_offset` 仍被会话恢复、脚注跳转和旧集成测试直接调用；
    /// ListState 首次布局前高度未测量，先保留目标像素，待真实视口就绪后再换算为滚动锚点，
    /// 避免未测量项高度为 0 时把目标偏移误夹到错误位置。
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

    /// 滚动到指定行顶部；行不存在时由 `ListState` 钳制到末尾。
    pub(super) fn scroll_to_row(&self, row_index: usize) {
        self.list_state.scroll_to(ListOffset {
            item_ix: row_index,
            offset_in_item: px(0.0),
        });
    }

    /// 最小幅度揭示目标行；若目标为末行且未完整位于底部留白之上，则走末尾锚点以完整暴露底部留白。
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

    /// 判断渲染列是否已滚至文档最底部（保留 2px 浮点收敛容差）。
    pub(super) fn is_at_bottom(&self) -> bool {
        let max_scroll = self.max_scroll_offset_y();
        max_scroll > 0.5 && (-self.scroll_offset_y()) >= max_scroll - 2.0
    }

    /// 外部镜像滚动代次，供阅读锚点识别用户在待恢复期间主动滚动。
    pub(super) fn external_scroll_generation(&self) -> u64 {
        self.external_scroll_generation.get()
    }

    /// 只重测指定行；表格单元格输入只触发所在视觉行的单片重测，不扫描整张表切片。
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

    /// 按连续区间批量重测虚拟行，减少大表多个相邻切片对 `ListState` 的重复调用。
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

    /// 只重测某稳定块涉及的行；局部变化不重置整个列表。
    pub(super) fn remeasure_entity(&self, entity_id: u64) {
        self.remeasure_rows(self.plan.row_indices_for_entity(entity_id));
    }

    /// 字体、缩放或宽度预算变化时一次性重测全部行；调用 `ListState::remeasure()` 按比例保留
    /// 滚动锚点，避免字体或行高变化造成视口跳变；宽度变化另有 ListState 自身失效保护。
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

    /// 用新计划原子更新列表；仅结构变化才重建行，并尽可能保持原滚动锚点与聚焦行。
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
            // 先清掉旧的聚焦行句柄；结构变化后再按新行号重新挂载，避免重复 track 旧实体。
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
                // 已有映射优先；仅当旧锚点本行是表格切片且映射结果不是同一有效切片时，
                // 才用旧序号新行做一次 O(1) 复核，防止表格切片段内偏移落到后续切片。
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
            // 聚焦行若不在替换区间，拼接时其旧 item 已被清空；重新只给新行挂一个句柄。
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

        // 行身份不变但某行内容/切片元数据变化：只重测该行，保留其余行高度与滚动锚点。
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
