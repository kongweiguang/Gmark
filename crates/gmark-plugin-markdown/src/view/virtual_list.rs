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
    /// 旧 `ScrollHandle` 外部写入代次；阅读锚点据此在布局跳变帧中区分用户滚动
    /// 与程序化行定位，保证用户滚动优先。
    external_scroll_generation: u64,
    /// 最近一次实际渲染的行（含视口上下有限缓冲区），供选择/命中测试过滤陈旧 bounds。
    rendered_rows: Rc<RefCell<HashSet<usize>>>,
    /// 滚动处理器报告的可见行范围，供阅读锚点与预加载查询。
    viewport_rows: Rc<RefCell<Range<usize>>>,
    /// 当前帧实际渲染的表格分块集合；用于清理上一帧遗留的行探针几何。
    active_table_chunks: Rc<RefCell<HashMap<gpui::EntityId, HashSet<usize>>>>,
    /// 上一帧已保留的表格几何集合；清理时只移除本视图已离屏的实体/分块。
    retained_table_geometry: RefCell<HashMap<gpui::EntityId, HashSet<usize>>>,
    /// 行级重测诊断计数；只统计实际调用 remeasure_items 的行数。
    remeasure_row_requests: Rc<Cell<u64>>,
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
        let viewport_rows = Rc::new(RefCell::new(0..0));
        let active_table_chunks = Rc::new(RefCell::new(HashMap::new()));
        let remeasure_row_requests = Rc::new(Cell::new(0));
        let viewport_rows_for_handler = Rc::clone(&viewport_rows);
        list_state.set_scroll_handler(move |event, _, _| {
            *viewport_rows_for_handler.borrow_mut() = event.visible_range.clone();
        });
        Self {
            list_state,
            plan: Rc::new(VirtualRowPlan::default()),
            last_synced_mirror_y: 0.0,
            pending_mirror_target_y: None,
            pending_mirror_attempts: 0,
            external_scroll_generation: 0,
            rendered_rows,
            viewport_rows,
            active_table_chunks,
            retained_table_geometry: RefCell::new(HashMap::new()),
            remeasure_row_requests,
            focused_row: None,
            scrollbar_drag_offset: None,
            scrollbar_hovered: false,
            scrollbar_activation_subscription: None,
        }
    }

    pub(super) fn list_state(&self) -> &ListState {
        &self.list_state
    }

    /// 返回当前有效可见行范围；程序化 `scroll_to`/`scroll_by` 不触发滚动处理器，
    /// 因此需结合 `logical_scroll_top` 平移最近可见跨度，避免窗口停在旧位置。
    pub(super) fn viewport_row_range(&self) -> Range<usize> {
        let plan_len = self.plan.len();
        if plan_len == 0 {
            return 0..0;
        }
        let stored = self.viewport_rows.borrow().clone();
        let top = self
            .list_state
            .logical_scroll_top()
            .item_ix
            .min(plan_len.saturating_sub(1));
        if stored.start == top && stored.start < stored.end {
            return stored.start..stored.end.min(plan_len);
        }
        let span = if stored.start < stored.end {
            stored.end.saturating_sub(stored.start).max(1)
        } else {
            32
        };
        top..top.saturating_add(span).min(plan_len)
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

    /// 当前应由视图消费的行集合：当前视口行 + 上一帧实际渲染行 + 聚焦保活行；
    /// 视口行必须在本次渲染前进入集合，否则滚动首帧只看到上一帧集合，新可见块的资源终态会滞后一帧且无后续重绘。
    /// 首帧尚无渲染集合时仅预热计划内有限的头部行，绝不退化为整表行。
    pub(super) fn materialized_row_indices(&self) -> Vec<usize> {
        let mut rows = self.rendered_row_indices();
        let viewport = self.viewport_row_range();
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

    /// 显式用户操作必须压过尚未完成的阅读锚点恢复和旧跳转。
    pub(super) fn note_user_scroll(&mut self) {
        self.external_scroll_generation = self.external_scroll_generation.wrapping_add(1);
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
            self.external_scroll_generation = self.external_scroll_generation.wrapping_add(1);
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

    /// 外部镜像滚动代次，供阅读锚点识别用户在待恢复期间主动滚动。
    pub(super) fn external_scroll_generation(&self) -> u64 {
        self.external_scroll_generation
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

    /// 只重测某稳定块涉及的行；内容/表格列宽/代码换行等局部变化不得重置整个列表。
    pub(super) fn remeasure_entity(&self, entity_id: u64) {
        for &row_index in self.plan.row_indices_for_entity(entity_id) {
            self.remeasure_row(row_index);
        }
    }

    /// 字体、缩放或宽度预算变化时一次性重测全部行；宽度变化另有 ListState 自身失效保护。
    pub(super) fn remeasure_all(&self) {
        let count = self.list_state.item_count();
        if count > 0 {
            self.list_state.remeasure_items(0..count);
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
            *self.viewport_rows.borrow_mut() = 0..0;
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

impl MarkdownView {
    /// 返回当前折叠可见块与实体索引快照；树结构代次/折叠/块种类脏时才重建，
    /// 避免普通滚动与输入帧重复遍历整棵树并构造全量映射。
    pub(super) fn cached_visible_render_cache(&mut self, cx: &gpui::App) -> Rc<VisibleRenderCache> {
        let generation = self.tree.structure_generation();
        if let Some((cached_generation, cache)) = self.visible_render_cache.as_ref()
            && *cached_generation == generation
            && !self.visible_render_cache_dirty
        {
            return Rc::clone(cache);
        }
        self.visible_render_cache_dirty = false;
        self.rendered_plan_dirty = true;
        self.visible_render_cache_rebuilds = self.visible_render_cache_rebuilds.saturating_add(1);
        let virtual_mode = self.tree.is_virtual();
        let blocks = self.visible_blocks_after_folds(cx);
        let logical_metas = if virtual_mode {
            Some(Rc::new(self.build_virtual_logical_metas(cx)))
        } else {
            None
        };
        let visible_order: Vec<u64> = if let Some(metas) = logical_metas.as_ref() {
            metas.iter().map(|meta| meta.id.entity_id).collect()
        } else {
            blocks
                .iter()
                .map(|visible| visible.entity.entity_id().as_u64())
                .collect()
        };
        let entities: HashMap<u64, Entity<Block>> = blocks
            .iter()
            .map(|visible| {
                let block = visible.entity.read(cx);
                let key = if virtual_mode {
                    virtual_row_key(block.record.id.as_u128())
                } else {
                    visible.entity.entity_id().as_u64()
                };
                (key, visible.entity.clone())
            })
            .collect();
        let logical_block_count = logical_metas
            .as_ref()
            .map_or(blocks.len(), |metas| metas.len());
        let cache = Rc::new(VisibleRenderCache {
            blocks,
            entities: Rc::new(entities),
            visible_order,
            logical_metas,
            logical_block_count,
        });
        self.visible_render_cache = Some((generation, Rc::clone(&cache)));
        cache
    }

    /// 从全量逻辑记录构建折叠过滤后的虚拟行计划元数据；只为标题/Callout 读取折叠键文本。
    fn build_virtual_logical_metas(&mut self, cx: &gpui::App) -> Vec<RowBlockMeta> {
        use crate::blocks::CalloutVariant;
        use crate::view_state::{
            callout_view_key, heading_key_from_normalized, normalized_heading_title,
        };

        let raw = self.tree.virtual_visible_block_metas(None);
        let folding = crate::settings::MarkdownEditorSettings::code_folding(cx);
        let mut heading_counts: HashMap<(u8, String), usize> = HashMap::new();
        let mut callout_counts: HashMap<(String, String), usize> = HashMap::new();
        let mut hidden_heading_level: Option<u8> = None;
        let mut hidden_callout_anchors: HashSet<uuid::Uuid> = HashSet::new();
        let mut metas = Vec::with_capacity(raw.len());
        self.virtual_record_root_index.clear();
        for meta in raw {
            self.virtual_record_root_index
                .insert(meta.record_id.as_u128(), meta.root_index);
            let kind_tag = match &meta.kind {
                BlockKind::Paragraph => RowBlockKind::Paragraph,
                BlockKind::Heading { .. } => RowBlockKind::Heading,
                BlockKind::Callout(_) => RowBlockKind::Callout,
                BlockKind::FootnoteDefinition => RowBlockKind::Footnote,
                BlockKind::Table => RowBlockKind::Table,
                BlockKind::CodeBlock { .. } => RowBlockKind::Code,
                _ => RowBlockKind::Other,
            };
            let mut collapsed = false;
            match &meta.kind {
                BlockKind::Heading { level } => {
                    let text = meta.fold_text.clone().unwrap_or_default();
                    let normalized_title = normalized_heading_title(&text);
                    let count = heading_counts
                        .entry((*level, normalized_title.clone()))
                        .or_insert(0);
                    let occurrence = *count;
                    *count += 1;
                    let key = heading_key_from_normalized(*level, &normalized_title, occurrence);
                    collapsed = self
                        .view_state
                        .collapsed_headings
                        .get(&key)
                        .copied()
                        .unwrap_or(false);
                }
                BlockKind::Callout(variant) => {
                    let text = meta.fold_text.clone().unwrap_or_default();
                    let variant_key = variant.marker().to_owned();
                    let count = callout_counts
                        .entry((variant_key.clone(), text.clone()))
                        .or_insert(0);
                    let occurrence = *count;
                    *count += 1;
                    let key = callout_view_key(&[], &variant_key, &text, occurrence);
                    collapsed = self
                        .view_state
                        .collapsed_callouts
                        .get(&key)
                        .copied()
                        .unwrap_or(false);
                }
                _ => {}
            }
            if folding {
                if let BlockKind::Heading { level } = &meta.kind {
                    if let Some(collapsed_level) = hidden_heading_level
                        && *level <= collapsed_level
                    {
                        hidden_heading_level = None;
                    }
                    if hidden_heading_level.is_some() {
                        continue;
                    }
                } else if hidden_heading_level.is_some() {
                    continue;
                }
                if let Some(anchor) = meta.callout_anchor
                    && hidden_callout_anchors.contains(&anchor)
                    && !meta.kind.is_callout()
                {
                    continue;
                }
                if meta.kind.is_callout() && collapsed {
                    hidden_callout_anchors.insert(meta.record_id);
                }
            }
            let source_line = self
                .document
                .line_for_offset(meta.source_byte_start)
                .unwrap_or(meta.source_line);
            let callout_variant = match meta.callout_variant {
                Some(CalloutVariant::Note) => Some(0u8),
                Some(CalloutVariant::Tip) => Some(1),
                Some(CalloutVariant::Important) => Some(2),
                Some(CalloutVariant::Warning) => Some(3),
                Some(CalloutVariant::Caution) => Some(4),
                None => None,
            };
            metas.push(RowBlockMeta {
                id: RowBlockId::new(
                    meta.record_id.as_u128(),
                    virtual_row_key(meta.record_id.as_u128()),
                ),
                kind: kind_tag,
                is_root: meta.is_root,
                is_empty_paragraph: meta.is_empty_paragraph,
                is_source_blank: meta.is_source_blank,
                callout_anchor: meta.callout_anchor.map(|id| id.as_u128()),
                callout_variant,
                footnote_anchor: meta.footnote_anchor.map(|id| id.as_u128()),
                quote_group_anchor: meta.quote_group_anchor.map(|id| id.as_u128()),
                visible_quote_group_anchor: meta.visible_quote_group_anchor.map(|id| id.as_u128()),
                table_body_rows: meta.table_body_rows,
                code_line_count: meta.code_line_count,
                source_line,
            });
            if folding
                && let BlockKind::Heading { level } = &meta.kind
                && collapsed
            {
                hidden_heading_level = Some(*level);
            }
        }
        metas
    }

    /// 只有结构、折叠、预览状态、聚焦空段落或代码展开状态变化才重建行计划；普通光标/输入只重测所属行。
    pub(super) fn virtual_plan_needs_rebuild(
        &self,
        focused: Option<RowBlockId>,
        expanded_code: Option<RowBlockId>,
        is_preview: bool,
        visible_block_count: usize,
    ) -> bool {
        let plan = self.rendered_virtual.plan();
        self.rendered_plan_dirty
            || plan.rows().is_empty()
            || plan.visible_block_count() != visible_block_count
            || plan.focused_block() != focused
            || plan.expanded_code() != expanded_code
            || plan.is_preview() != is_preview
    }

    /// 从当前折叠可见块收集轻量元数据；仅代码块会读取一次缓存行索引，不复制正文。
    /// 虚拟模式直接从逻辑元数据构建行计划，不读取实体树。
    pub(super) fn build_virtual_row_plan_from_metas(
        &mut self,
        metas: &[RowBlockMeta],
        focused: Option<RowBlockId>,
        expanded_code: Option<RowBlockId>,
        is_preview: bool,
        cx: &mut gpui::App,
    ) -> VirtualRowPlan {
        let theme = cx.global::<gmark_ui::theme::ThemeManager>().current_arc();
        let gap = RowGapConfig {
            block_gap: theme.markdown_style.layout.block_gap,
            callout_header_margin_bottom: theme.markdown_style.blocks.callout_header_margin_bottom,
            callout_body_gap: theme.markdown_style.blocks.callout_body_gap,
        };
        let plan = build_row_plan(
            metas,
            RowPlanOptions {
                is_preview,
                focused_block: focused,
                expanded_code,
            },
            gap,
        );
        self.rendered_plan_dirty = false;
        plan
    }

    pub(super) fn build_virtual_row_plan(
        &mut self,
        visible: &[VisibleBlock],
        focused: Option<RowBlockId>,
        expanded_code: Option<RowBlockId>,
        is_preview: bool,
        cx: &mut gpui::App,
    ) -> VirtualRowPlan {
        let theme = cx.global::<gmark_ui::theme::ThemeManager>().current_arc();
        let gap = RowGapConfig {
            block_gap: theme.markdown_style.layout.block_gap,
            callout_header_margin_bottom: theme.markdown_style.blocks.callout_header_margin_bottom,
            callout_body_gap: theme.markdown_style.blocks.callout_body_gap,
        };
        let mut metas = Vec::with_capacity(visible.len());
        let root_source_starts = self.tree.cached_root_source_starts();
        for visible_block in visible {
            let entity = visible_block.entity.clone();
            let entity_id = entity.entity_id();
            let (
                kind,
                is_empty_paragraph,
                is_source_blank,
                callout_anchor,
                callout_variant,
                footnote_anchor,
                quote_group_anchor,
                visible_quote_group_anchor,
                table_body_rows,
                code_line_count,
                is_root,
            ) = entity.update(cx, |block, _cx| {
                let kind = block.kind();
                let is_empty_paragraph = kind == crate::blocks::BlockKind::Paragraph
                    && block.record.title.visible_text().is_empty();
                let table_body_rows = if kind == crate::blocks::BlockKind::Table {
                    block
                        .table_runtime
                        .as_ref()
                        .map(|runtime| runtime.rows.len())
                        .or_else(|| block.record.table.as_ref().map(|table| table.rows.len()))
                        .unwrap_or(0)
                } else {
                    0
                };
                let code_line_count = if kind.is_code_block() {
                    block.code_line_count()
                } else {
                    0
                };
                (
                    kind,
                    is_empty_paragraph,
                    block.record.is_source_blank(),
                    block.callout_anchor.map(|id| id.as_u128()),
                    block.callout_variant.map(callout_variant_tag),
                    block.footnote_anchor.map(|id| id.as_u128()),
                    block.quote_group_anchor.map(|id| id.as_u128()),
                    block.visible_quote_group_anchor.map(|id| id.as_u128()),
                    table_body_rows,
                    code_line_count,
                    block.record.parent.is_none(),
                )
            });
            let kind = match kind {
                crate::blocks::BlockKind::Paragraph => RowBlockKind::Paragraph,
                crate::blocks::BlockKind::Heading { .. } => RowBlockKind::Heading,
                crate::blocks::BlockKind::Callout(_) => RowBlockKind::Callout,
                crate::blocks::BlockKind::FootnoteDefinition => RowBlockKind::Footnote,
                crate::blocks::BlockKind::Table => RowBlockKind::Table,
                crate::blocks::BlockKind::CodeBlock { .. } => RowBlockKind::Code,
                _ => RowBlockKind::Other,
            };
            let source_line = self
                .tree
                .root_index_for_entity(entity_id)
                .and_then(|root_index| root_source_starts.get(root_index).copied())
                .and_then(|byte| self.document.line_for_offset(byte as u64))
                .unwrap_or(0);
            metas.push(RowBlockMeta {
                id: RowBlockId::new(entity.read(cx).record.id.as_u128(), entity_id.as_u64()),
                kind,
                is_root,
                is_empty_paragraph,
                is_source_blank,
                callout_anchor,
                callout_variant,
                footnote_anchor,
                quote_group_anchor,
                visible_quote_group_anchor,
                table_body_rows,
                code_line_count,
                source_line,
            });
        }
        let plan = build_row_plan(
            &metas,
            RowPlanOptions {
                is_preview,
                focused_block: focused,
                expanded_code,
            },
            gap,
        );
        self.rendered_plan_dirty = false;
        plan
    }

    /// 将实际 GPUI 实体映射为当前计划内的稳定行块身份；虚拟模式使用稳定 UUID 键。
    pub(super) fn row_block_id_for_entity(
        &self,
        entity: &Entity<Block>,
        cx: &gpui::App,
    ) -> RowBlockId {
        let record_id = entity.read(cx).record.id.as_u128();
        let entity_key = if self.tree.is_virtual() {
            virtual_row_key(record_id)
        } else {
            entity.entity_id().as_u64()
        };
        RowBlockId::new(record_id, entity_key)
    }

    /// 按行计划块身份解析当前已物化实体；虚拟模式按稳定 record_id 反查。
    pub(super) fn rendered_entity_for_block_id(&self, id: RowBlockId) -> Option<Entity<Block>> {
        if self.tree.is_virtual() {
            self.tree
                .block_entity_by_record_id(uuid::Uuid::from_u128(id.record_id))
        } else {
            self.tree
                .block_entity_by_id(gpui::EntityId::from(id.entity_id))
        }
    }

    /// 当前聚焦实体在行计划里的行号；表格单元格映射到包含该视觉行的表格切片，保证视口外输入仍被列表保活。
    pub(super) fn focused_virtual_row(
        &self,
        plan: &VirtualRowPlan,
        focused: Option<gpui::EntityId>,
        cx: &gpui::App,
    ) -> Option<(usize, u64)> {
        let focused = focused?;
        if let Some(binding) = self.table_cells.get(&focused) {
            let table = binding.table_block.clone();
            let record_id = table.read(cx).record.id.as_u128();
            let table_id = plan.block_id_for_record_id(record_id).unwrap_or_else(|| {
                let key = if self.tree.is_virtual() {
                    virtual_row_key(record_id)
                } else {
                    table.entity_id().as_u64()
                };
                RowBlockId::new(record_id, key)
            });
            if let Some(row) = plan.row_for_table_cell(table_id, binding.position.row) {
                return Some((row, focused.as_u64()));
            }
            if let Some(row) = plan.row_index_for_block(table_id) {
                return Some((row, focused.as_u64()));
            }
        }
        // 编辑态超长代码仍保持切片：聚焦行必须跟随全局光标/IME 所在硬行，
        // 让 ListState 只保活包含光标的切片，同时保持全局字节坐标不变。
        if let Some(block_entity) = self.tree.block_entity_by_id(focused) {
            let block = block_entity.read(cx);
            if block.kind().is_code_block() {
                let record_id = block.record.id.as_u128();
                let id = plan.block_id_for_record_id(record_id).unwrap_or_else(|| {
                    RowBlockId::new(
                        record_id,
                        if self.tree.is_virtual() {
                            virtual_row_key(record_id)
                        } else {
                            focused.as_u64()
                        },
                    )
                });
                let cursor = block.cursor_offset();
                let line = block.code_line_for_byte_offset(cursor);
                if let Some(row) = plan.row_for_code_line(id, line) {
                    return Some((row, focused.as_u64()));
                }
            }
            let record_id = block.record.id.as_u128();
            if let Some(plan_id) = plan.block_id_for_record_id(record_id)
                && let Some(row) = plan.row_index_for_block(plan_id)
            {
                return Some((row, focused.as_u64()));
            }
        }
        if !self.tree.is_virtual() {
            return plan
                .row_index_for_entity(focused.as_u64())
                .map(|row| (row, focused.as_u64()));
        }
        None
    }

    /// 只为聚焦行提供焦点句柄：ListState 需要它把视口外输入/组合输入实体继续渲染；
    /// 其余行保持 `None`，避免大文档每帧扫描全部焦点句柄。
    pub(super) fn focused_virtual_row_handle(
        &self,
        plan: &VirtualRowPlan,
        row_index: usize,
        focused: Option<gpui::EntityId>,
        cx: &gpui::App,
    ) -> Option<FocusHandle> {
        if let Some(focused) = focused {
            if let Some(binding) = self.table_cells.get(&focused) {
                return Some(binding.cell.read(cx).focus_handle.clone());
            }
            if let Some(block) = self.tree.block_entity_by_id(focused) {
                return Some(block.read(cx).focus_handle.clone());
            }
            if let Some(row) = plan.rows().get(row_index) {
                let focused_record = self
                    .tree
                    .block_entity_by_id(focused)
                    .map(|block| block.read(cx).record.id.as_u128());
                for id in row.body.block_ids() {
                    if (id.entity_id == focused.as_u64() || focused_record == Some(id.record_id))
                        && let Some(block) = self.rendered_entity_for_block_id(id)
                    {
                        return Some(block.read(cx).focus_handle.clone());
                    }
                }
            }
        }
        plan.rows()
            .get(row_index)
            .and_then(|row| row.body.block_ids().into_iter().next())
            .and_then(|id| {
                self.rendered_entity_for_block_id(id)
                    .map(|block| block.read(cx).focus_handle.clone())
            })
    }

    /// 局部内容变化只重测所属行；表格单元格/资源完成回写时映射回所属表格 block 的
    /// 目标视觉行切片，避免每次输入或移动光标重测大型表格全部切片。
    pub fn remeasure_rendered_entity(&self, entity_id: gpui::EntityId, cx: &gpui::App) {
        let plan = self.rendered_virtual.plan();
        if let Some(binding) = self.table_cells.get(&entity_id) {
            let table = binding.table_block.read(cx);
            let record_id = table.record.id.as_u128();
            let table_id = plan.block_id_for_record_id(record_id).unwrap_or_else(|| {
                RowBlockId::new(
                    record_id,
                    if self.tree.is_virtual() {
                        virtual_row_key(record_id)
                    } else {
                        binding.table_block.entity_id().as_u64()
                    },
                )
            });
            if let Some(row) = plan.row_for_table_cell(table_id, binding.position.row) {
                self.rendered_virtual.remeasure_row(row);
            } else if let Some(row) = plan.row_index_for_block(table_id) {
                self.rendered_virtual.remeasure_row(row);
            }
            return;
        }
        if self.tree.is_virtual() {
            if let Some(block) = self.tree.block_entity_by_id(entity_id) {
                let record_id = block.read(cx).record.id.as_u128();
                if let Some(plan_id) = plan.block_id_for_record_id(record_id) {
                    for &row in plan.row_indices_for_block(plan_id) {
                        self.rendered_virtual.remeasure_row(row);
                    }
                }
            }
            return;
        }
        self.rendered_virtual.remeasure_entity(entity_id.as_u64());
    }

    /// 代码换行、字体/缩放等变化由排版缓存或设置入口调用，只重测目标块而不重建行计划。
    pub fn remeasure_rendered_block(&self, block_entity: gpui::EntityId) {
        if self.tree.is_virtual() {
            // 虚拟模式由 rendered_row_index_for_entity 走稳定 UUID 映射重测。
            if let Some(row) = self.rendered_row_index_for_entity(block_entity) {
                self.rendered_virtual.remeasure_row(row);
            }
            return;
        }
        self.rendered_virtual
            .remeasure_entity(block_entity.as_u64());
    }

    /// 字体、缩放或主题度量整体变化时一次性重测；宽度变化由 ListState 自身的宽度失效保护处理。
    pub fn remeasure_all_rendered_rows(&self) {
        self.rendered_virtual.remeasure_all();
    }

    /// 当前折叠后的可见根块 UUID；供资源调度、阅读锚点与会话恢复优先处理视口内容。
    pub fn visible_root_ids(&self) -> Vec<uuid::Uuid> {
        self.rendered_virtual
            .plan()
            .visible_root_ids()
            .iter()
            .copied()
            .map(uuid::Uuid::from_u128)
            .collect()
    }

    /// 最近一帧实际构建过元素的根块 UUID（含有限缓冲区）；用于资源优先级与诊断。
    pub fn rendered_viewport_root_ids(&self, cx: &gpui::App) -> Vec<uuid::Uuid> {
        let plan = self.rendered_virtual.plan();
        let mut roots = Vec::new();
        for row_index in self.rendered_virtual.rendered_row_indices() {
            let Some(row) = plan.rows().get(row_index) else {
                continue;
            };
            for id in row.body.block_ids() {
                let root_index = if self.tree.is_virtual() {
                    self.virtual_record_root_index.get(&id.record_id).copied()
                } else {
                    self.tree
                        .root_index_for_entity(gpui::EntityId::from(id.entity_id))
                };
                let Some(root_index) = root_index else {
                    continue;
                };
                let root = if self.tree.is_virtual() {
                    self.tree.virtual_materialized_root(root_index)
                } else {
                    self.tree.root_blocks().get(root_index).cloned()
                };
                if let Some(root) = root {
                    let record_id = root.read(cx).record.id;
                    if !roots.contains(&record_id) {
                        roots.push(record_id);
                    }
                    break;
                }
            }
        }
        roots
    }

    /// 定位稳定根块 UUID 的渲染行；视口外跳转/阅读恢复统一走该接口。
    pub fn rendered_root_row_index(&self, record_id: uuid::Uuid) -> Option<usize> {
        self.rendered_virtual.plan().rows().iter().position(|row| {
            row.body
                .block_ids()
                .iter()
                .any(|id| id.record_id == record_id.as_u128())
        })
    }

    /// 滚动到稳定根块；找不到时返回 `false` 并保留当前视口，不猜测源码行。
    pub fn scroll_to_rendered_root(&self, record_id: uuid::Uuid) -> bool {
        let Some(row) = self.rendered_root_row_index(record_id) else {
            return false;
        };
        self.rendered_virtual.scroll_to_row(row);
        true
    }

    /// 当前渲染列视图口边界，供阅读锚点与排版缓存复用真实 ListState 视口。
    pub(super) fn reading_viewport_bounds(&self) -> Bounds<Pixels> {
        let bounds = self.rendered_virtual.viewport_bounds();
        if f32::from(bounds.size.width) > 1.0 && f32::from(bounds.size.height) > 1.0 {
            bounds
        } else {
            self.rendered_scroll_handle.bounds()
        }
    }

    pub(super) fn reading_scroll_offset_y(&self) -> f32 {
        self.rendered_virtual.scroll_offset_y()
    }

    pub(super) fn reading_max_scroll_y(&self) -> f32 {
        self.rendered_virtual.max_scroll_offset_y().max(0.0)
    }

    /// 程序化滚动只更新 ListState，立即回写兼容 ScrollHandle 并仅在偏移真实变化时
    /// 请求下一帧；无焦点的 Preview/TOC 跳转不会停在旧镜像，也不会因无效目标空转重绘。
    pub(super) fn sync_rendered_scroll_after_programmatic_scroll(
        &mut self,
        cx: &mut gpui::Context<Self>,
    ) {
        let previous_mirror = f32::from(self.rendered_scroll_handle.offset().y);
        let actual_y = self.rendered_virtual.scroll_offset_y();
        self.rendered_virtual.note_internal_scroll(actual_y);
        self.rendered_scroll_handle
            .set_offset(gpui::point(px(0.0), px(actual_y)));
        if (actual_y - previous_mirror).abs() > 0.5 {
            cx.notify();
        }
    }

    /// 把阅读锚点计算的像素偏移同步回真实 ListState；旧 ScrollHandle 仅保留兼容偏移。
    pub(super) fn set_reading_scroll_y(&mut self, target_y: f32) {
        let current = self.rendered_virtual.scroll_offset_y();
        self.rendered_virtual.scroll_by_px(current - target_y);
        self.rendered_virtual.note_internal_scroll(target_y);
        self.rendered_scroll_handle
            .set_offset(gpui::point(px(0.0), px(target_y)));
    }

    /// 解析目标源码行所属的代码/表格块：GoToLine 可能先落到外层 Callout 根，
    /// 这里在跳转路径中向下定位到真实切片子块；返回 `(实体, 块内行偏移)`。
    fn resolved_slice_target_block(
        &self,
        entity_id: gpui::EntityId,
        source_line: usize,
        cx: &gpui::App,
    ) -> Option<(Entity<Block>, RowBlockId, BlockKind, usize)> {
        let entity = self.tree.block_entity_by_id(entity_id)?;
        let kind = entity.read(cx).kind();
        if kind.is_code_block() || kind == BlockKind::Table {
            let id = self.row_block_id_for_entity(&entity, cx);
            let start_line = self.block_start_line_zero_based(entity.entity_id(), cx);
            return Some((entity, id, kind, source_line.saturating_sub(start_line)));
        }
        if entity.read(cx).children.is_empty() {
            return None;
        }
        let mut best: Option<(usize, Entity<Block>, RowBlockId, BlockKind)> = None;
        for visible in self.tree.visible_blocks() {
            let block = visible.entity.read(cx);
            let kind = block.kind();
            if !(kind.is_code_block() || kind == BlockKind::Table) {
                continue;
            }
            let candidate_entity = visible.entity.clone();
            let id = self.row_block_id_for_entity(&candidate_entity, cx);
            let start_line = self.block_start_line_zero_based(candidate_entity.entity_id(), cx);
            if start_line <= source_line
                && best
                    .as_ref()
                    .is_none_or(|(best_start, _, _, _)| start_line >= *best_start)
            {
                best = Some((start_line, candidate_entity, id, kind));
            }
        }
        best.map(|(start_line, entity, id, kind)| {
            (entity, id, kind, source_line.saturating_sub(start_line))
        })
    }

    /// GoToLine 目标解析到实际切片子块后的稳定实体 ID；普通块保持原实体。
    pub(super) fn rendered_slice_target_entity(
        &self,
        entity_id: gpui::EntityId,
        source_line: usize,
        cx: &gpui::App,
    ) -> gpui::EntityId {
        self.resolved_slice_target_block(entity_id, source_line, cx)
            .map(|(entity, _, _, _)| entity.entity_id())
            .unwrap_or(entity_id)
    }

    /// 以源码行定位巨型代码/表格的精确目标切片行；普通块返回 None 由调用方回退。
    /// 行号相对块起始行：代码首行为围栏行，表格含表头与分隔行。
    pub(super) fn rendered_slice_row_for_source_line(
        &self,
        entity_id: gpui::EntityId,
        source_line: usize,
        cx: &gpui::App,
    ) -> Option<usize> {
        let (_, id, kind, line_in_block) =
            self.resolved_slice_target_block(entity_id, source_line, cx)?;
        let plan = self.rendered_virtual.plan();
        match kind {
            BlockKind::CodeBlock { .. } => {
                let code_line = line_in_block.saturating_sub(1);
                plan.row_for_code_line(id, code_line)
            }
            BlockKind::Table => {
                let visual_row = if line_in_block == 0 {
                    0
                } else {
                    line_in_block.saturating_sub(1)
                };
                let max_visual = plan.table_row_count(id).unwrap_or(0);
                plan.row_for_table_row(id, visual_row.min(max_visual))
            }
            _ => None,
        }
    }

    /// 目标切片已渲染后返回该源码行对应的真实窗口纵坐标；表格按行探针，代码按切片/完整布局。
    pub(super) fn rendered_slice_y_for_source_line(
        &self,
        entity_id: gpui::EntityId,
        source_line: usize,
        cx: &gpui::App,
    ) -> Option<f32> {
        let (entity, id, kind, line_in_block) =
            self.resolved_slice_target_block(entity_id, source_line, cx)?;
        let plan = self.rendered_virtual.plan();
        match kind {
            BlockKind::CodeBlock { .. } => {
                let block = entity.read(cx);
                let code_line = line_in_block.saturating_sub(1);
                let total_lines = plan.code_line_count(id)?;
                if code_line >= total_lines {
                    return None;
                }
                block.reading_code_line_y(code_line, 0.0)
            }
            BlockKind::Table => {
                let visual_row = if line_in_block == 0 {
                    0
                } else {
                    line_in_block.saturating_sub(1)
                }
                .min(plan.table_row_count(id).unwrap_or(0));
                let chunk_key =
                    crate::blocks::render::TableUiOverlayStore::table_chunk_key_for_visual_row(
                        visual_row,
                    );
                crate::blocks::render::TableUiOverlayStore::table_visual_row_window_bounds(
                    entity.entity_id(),
                    visual_row,
                    chunk_key,
                    cx,
                )
                .map(|(top, _height)| top)
            }
            _ => None,
        }
    }

    /// 当前上一帧已物化渲染行集合是否包含目标行（含缓冲区与焦点保活行）。
    pub(super) fn rendered_row_is_materialized(&self, row_index: usize) -> bool {
        self.rendered_virtual.is_row_rendered(row_index)
    }

    /// 为虚拟渲染构建稳定行键到当前已物化实体的映射；只遍历有限窗口实体，不扫描全量逻辑块。
    pub(super) fn virtual_row_entities_for_render(
        &self,
        cx: &gpui::App,
    ) -> HashMap<u64, Entity<Block>> {
        let mut map = HashMap::new();
        for visible in self.tree.visible_blocks() {
            let record_id = visible.entity.read(cx).record.id.as_u128();
            map.insert(virtual_row_key(record_id), visible.entity.clone());
        }
        map
    }

    /// 当前实际构建/保活行的块实体（含渲染中表格切片的可见单元格），
    /// 供 J 排版缓存与 K 资源调度只遍历视口有界集合，避免回退整棵树。
    pub(super) fn rendered_materialized_blocks(&self, cx: &gpui::App) -> Vec<VisibleBlock> {
        let plan = self.rendered_virtual.plan();
        let row_indices = self.rendered_virtual.materialized_row_indices();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for row_index in row_indices {
            let Some(row) = plan.rows().get(row_index) else {
                continue;
            };
            match &row.body {
                RowBody::TableSlice {
                    id,
                    body_rows,
                    part,
                    ..
                } => {
                    let Some(table) = self.rendered_entity_for_block_id(*id) else {
                        continue;
                    };
                    push_table_visible_cells(
                        &table,
                        cx,
                        Some((body_rows, part.is_first())),
                        &mut out,
                        &mut seen,
                    );
                }
                RowBody::Block { id, .. } | RowBody::CodeSlice { id, .. } => {
                    let Some(entity) = self.rendered_entity_for_block_id(*id) else {
                        continue;
                    };
                    if entity.read(cx).kind() == BlockKind::Table {
                        push_table_visible_cells(&entity, cx, None, &mut out, &mut seen);
                    } else {
                        push_plain_block(entity, &mut out, &mut seen);
                    }
                }
                RowBody::Callout { items, .. } => {
                    for item in items {
                        match item {
                            super::virtual_rows::RowCalloutItem::Block(entry) => {
                                let Some(entity) = self.rendered_entity_for_block_id(entry.id)
                                else {
                                    continue;
                                };
                                match entry.slice.as_ref() {
                                    Some(RowBlockSlice::Table {
                                        body_rows, part, ..
                                    }) => push_table_visible_cells(
                                        &entity,
                                        cx,
                                        Some((body_rows, part.is_first())),
                                        &mut out,
                                        &mut seen,
                                    ),
                                    _ if entity.read(cx).kind() == BlockKind::Table => {
                                        push_table_visible_cells(
                                            &entity, cx, None, &mut out, &mut seen,
                                        );
                                    }
                                    _ => push_plain_block(entity, &mut out, &mut seen),
                                }
                            }
                            super::virtual_rows::RowCalloutItem::Footnote { blocks, .. } => {
                                for entry in blocks {
                                    let Some(entity) = self.rendered_entity_for_block_id(entry.id)
                                    else {
                                        continue;
                                    };
                                    match entry.slice.as_ref() {
                                        Some(RowBlockSlice::Table {
                                            body_rows, part, ..
                                        }) => push_table_visible_cells(
                                            &entity,
                                            cx,
                                            Some((body_rows, part.is_first())),
                                            &mut out,
                                            &mut seen,
                                        ),
                                        _ if entity.read(cx).kind() == BlockKind::Table => {
                                            push_table_visible_cells(
                                                &entity, cx, None, &mut out, &mut seen,
                                            );
                                        }
                                        _ => push_plain_block(entity, &mut out, &mut seen),
                                    }
                                }
                            }
                        }
                    }
                }
                RowBody::Footnote { items, .. } => {
                    for entry in items {
                        let Some(entity) = self.rendered_entity_for_block_id(entry.id) else {
                            continue;
                        };
                        match entry.slice.as_ref() {
                            Some(RowBlockSlice::Table {
                                body_rows, part, ..
                            }) => push_table_visible_cells(
                                &entity,
                                cx,
                                Some((body_rows, part.is_first())),
                                &mut out,
                                &mut seen,
                            ),
                            _ if entity.read(cx).kind() == BlockKind::Table => {
                                push_table_visible_cells(&entity, cx, None, &mut out, &mut seen);
                            }
                            _ => push_plain_block(entity, &mut out, &mut seen),
                        }
                    }
                }
            }
        }
        out
    }

    /// 阅读锚点只关心分组顶层行成员，不包含表格单元格；按计划行顺序返回已物化/保活块。
    pub(super) fn rendered_reading_blocks(&self, _cx: &gpui::App) -> Vec<VisibleBlock> {
        let plan = self.rendered_virtual.plan();
        let row_indices = self.rendered_virtual.materialized_row_indices();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for row_index in row_indices {
            let Some(row) = plan.rows().get(row_index) else {
                continue;
            };
            for id in row.body.block_ids() {
                if seen.insert(id.entity_id)
                    && let Some(entity) = self.rendered_entity_for_block_id(id)
                {
                    out.push(VisibleBlock { entity });
                }
            }
        }
        out
    }

    /// 已物化实体到虚拟行号的映射；阅读锚点据此判断目标块是否已挂载。
    pub(super) fn rendered_reading_row_map(&self) -> HashMap<EntityId, usize> {
        let plan = self.rendered_virtual.plan();
        let row_indices = self.rendered_virtual.materialized_row_indices();
        let mut map = HashMap::new();
        for row_index in row_indices {
            let Some(row) = plan.rows().get(row_index) else {
                continue;
            };
            for id in row.body.block_ids() {
                if let Some(entity) = self.rendered_entity_for_block_id(id) {
                    map.insert(entity.entity_id(), row_index);
                }
            }
        }
        map
    }

    /// 资源需求：只收集实际物化/保活行实体（含可见表格切片单元格），避免完整树遍历。
    pub(super) fn rendered_asset_entities(&self, cx: &gpui::App) -> Vec<Entity<Block>> {
        self.rendered_materialized_blocks(cx)
            .into_iter()
            .map(|visible| visible.entity)
            .collect()
    }

    /// 通过稳定块 UUID 在当前虚拟行计划内 O(1) 反查实体；不扫描整棵树。
    pub(super) fn rendered_entity_for_record_id(&self, record_id: u128) -> Option<Entity<Block>> {
        let _block_id = self
            .rendered_virtual
            .plan()
            .block_id_for_record_id(record_id)?;
        self.tree
            .block_entity_by_record_id(uuid::Uuid::from_u128(record_id))
    }

    /// 最近一帧渲染行数；供测试确认虚拟列表没有退化为全量构建。
    pub fn rendered_virtual_row_count(&self) -> usize {
        self.rendered_virtual.plan().len()
    }

    /// 实际行重测请求计数；供回归确认表格单元格变化仅重测目标切片、选区变化不重测。
    pub fn rendered_remeasure_row_count(&self) -> u64 {
        self.rendered_virtual.remeasure_row_request_count()
    }

    /// 折叠可见块/实体索引缓存重建次数；普通滚动/输入帧应保持不变。
    pub fn visible_render_cache_rebuild_count(&self) -> u64 {
        self.visible_render_cache_rebuilds
    }

    /// 当前计划中 Callout 分组行的变体 tag；供菜单切换后校验计划已同步重建。
    pub fn rendered_callout_variant_tag(&self, record_id: uuid::Uuid) -> Option<u8> {
        self.rendered_virtual
            .plan()
            .rows()
            .iter()
            .find_map(|row| match &row.body {
                RowBody::Callout {
                    anchor, variant, ..
                } if *anchor == record_id.as_u128() => Some(*variant),
                _ => None,
            })
    }

    /// 稳定实体当前所在虚拟行；表格/代码切段后返回首段，供 J/K/L 建立行级重测契约。
    pub fn rendered_row_index_for_entity(&self, entity_id: gpui::EntityId) -> Option<usize> {
        if self.tree.is_virtual() {
            let record_id = self.tree.stable_block_record_id(entity_id)?;
            let plan_id = self
                .rendered_virtual
                .plan()
                .block_id_for_record_id(record_id.as_u128())?;
            return self.rendered_virtual.plan().row_index_for_block(plan_id);
        }
        self.rendered_virtual
            .plan()
            .row_index_for_entity(entity_id.as_u64())
    }

    /// 真实虚拟列表状态；J/K/L 接入重测与阅读锚点时只读消费该句柄。
    pub fn rendered_list_state(&self) -> &ListState {
        self.rendered_virtual.list_state()
    }

    /// 当前渲染列真实滚动偏移（负值向上）；兼容旧像素会话与诊断。
    pub fn rendered_scroll_offset_y(&self) -> f32 {
        self.rendered_virtual.scroll_offset_y()
    }

    /// 当前渲染列最大滚动距离（正值）。
    pub fn rendered_max_scroll_offset_y(&self) -> f32 {
        self.rendered_virtual.max_scroll_offset_y()
    }

    /// 当前渲染列视口边界；旧 `ScrollHandle::bounds` 不再由 List 更新，调用方改用此接口。
    pub fn rendered_viewport_bounds(&self) -> Bounds<Pixels> {
        self.rendered_virtual.viewport_bounds()
    }

    /// 按像素滚动渲染列（正值向下），供阅读锚点与排版缓存局部调整复用。
    pub fn rendered_scroll_by_px(&self, delta_y: f32) {
        self.rendered_virtual.scroll_by_px(delta_y);
    }

    /// 当前源码锚点：稳定根 UUID、实体、源码字节/行与像素偏移，供会话 v10 之外的可选字段使用。
    pub fn rendered_source_anchor(&self, cx: &gpui::App) -> RenderedSourceAnchor {
        let active = self.active_block_id;
        let (entity, record_id) = active
            .and_then(|id| {
                self.table_cells
                    .get(&id)
                    .map(|binding| binding.table_block.clone())
                    .or_else(|| self.tree.block_entity_by_id(id))
            })
            .map(|block| {
                let record_id = block.read(cx).record.id;
                (Some(block.entity_id()), Some(record_id))
            })
            .unwrap_or_else(|| {
                self.tree
                    .virtual_materialized_root(0)
                    .or_else(|| self.tree.root_blocks().first().cloned())
                    .map(|block| (Some(block.entity_id()), Some(block.read(cx).record.id)))
                    .unwrap_or((None, None))
            });
        let source_line = entity
            .map(|id| self.block_start_line_zero_based(id, cx))
            .unwrap_or(0);
        let source_byte = self
            .document
            .line_range(source_line as u64)
            .map(|range| range.start);
        RenderedSourceAnchor {
            record_id,
            entity_id: entity,
            source_line,
            source_byte,
            viewport_offset_y: self.rendered_scroll_offset_y(),
        }
    }
}

/// 当前渲染列的源码阅读锚点；`record_id` 为稳定块 UUID，`entity_id` 为当前 GPUI 实体。
#[derive(Clone, Debug, PartialEq)]
pub struct RenderedSourceAnchor {
    pub record_id: Option<uuid::Uuid>,
    pub entity_id: Option<gpui::EntityId>,
    pub source_line: usize,
    pub source_byte: Option<u64>,
    pub viewport_offset_y: f32,
}

fn callout_variant_tag(variant: crate::blocks::CalloutVariant) -> u8 {
    match variant {
        crate::blocks::CalloutVariant::Note => 0,
        crate::blocks::CalloutVariant::Tip => 1,
        crate::blocks::CalloutVariant::Important => 2,
        crate::blocks::CalloutVariant::Warning => 3,
        crate::blocks::CalloutVariant::Caution => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::virtual_rows::{
        MAX_TABLE_BODY_ROWS_PER_ROW, RowBlockKind, RowBlockMeta, RowGapConfig, RowPlanOptions,
        build_row_plan,
    };

    fn table_meta(rows: usize) -> RowBlockMeta {
        RowBlockMeta {
            id: RowBlockId::new(7, 70),
            kind: RowBlockKind::Table,
            is_root: true,
            is_empty_paragraph: false,
            is_source_blank: false,
            callout_anchor: None,
            callout_variant: None,
            footnote_anchor: None,
            quote_group_anchor: None,
            visible_quote_group_anchor: None,
            table_body_rows: rows,
            code_line_count: 0,
            source_line: 0,
        }
    }

    #[test]
    fn focused_row_splice_preserves_scroll_offset_inside_large_slice() {
        let mut state = RenderedVirtualState::new();
        state.list_state.splice(0..0, 4);
        let _ = state.list_state.clone().with_uniform_item_height(px(120.0));
        state.list_state.scroll_to(ListOffset {
            item_ix: 2,
            offset_in_item: px(840.0),
        });
        let before = state.list_state.logical_scroll_top();
        state.update_focused_row(Some((2, 42)), |_| None);
        assert_eq!(
            state.list_state.logical_scroll_top(),
            before,
            "attaching a focus handle to the table slice row must keep its inner scroll offset"
        );
    }

    #[test]
    fn table_slice_plan_keeps_every_visual_row_covered() {
        let plan = build_row_plan(
            &[table_meta(MAX_TABLE_BODY_ROWS_PER_ROW * 3 + 11)],
            RowPlanOptions::default(),
            RowGapConfig {
                block_gap: 10.0,
                callout_header_margin_bottom: 4.0,
                callout_body_gap: 6.0,
            },
        );
        let state = RenderedVirtualState::new();
        // 直接断言纯计划本身已覆盖，不依赖 GPUI 绘制；列表状态在真实应用中由 render 入口填充。
        let mut covered = 0usize;
        for row in plan.rows() {
            let crate::view::virtual_rows::RowBody::TableSlice { body_rows, .. } = &row.body else {
                panic!("expected table slice");
            };
            assert_eq!(body_rows.start, covered);
            covered = body_rows.end;
        }
        assert_eq!(covered, MAX_TABLE_BODY_ROWS_PER_ROW * 3 + 11);
        assert_eq!(state.list_state().item_count(), 0);
    }

    #[test]
    fn table_slice_anchor_evidence_requires_same_range_and_source_line_only() {
        let gap = RowGapConfig {
            block_gap: 10.0,
            callout_header_margin_bottom: 4.0,
            callout_body_gap: 6.0,
        };
        let old_meta = table_meta(MAX_TABLE_BODY_ROWS_PER_ROW * 3);
        let old_plan = build_row_plan(
            std::slice::from_ref(&old_meta),
            RowPlanOptions::default(),
            gap,
        );
        let same_plan = build_row_plan(&[old_meta], RowPlanOptions::default(), gap);
        let mut moved_meta = table_meta(MAX_TABLE_BODY_ROWS_PER_ROW * 3);
        moved_meta.source_line = 12;
        let moved_plan = build_row_plan(&[moved_meta], RowPlanOptions::default(), gap);
        let old_row = &old_plan.rows()[0];
        let same_row = &same_plan.rows()[0];
        assert!(table_slice_anchor_matches(old_row, same_row));
        assert!(
            !table_slice_anchor_matches(old_row, &same_plan.rows()[1]),
            "different table slice ranges must not match"
        );
        assert!(
            !table_slice_anchor_matches(old_row, &moved_plan.rows()[0]),
            "shifted source line must not be treated as the same slice evidence"
        );
        let mut paragraph = table_meta(0);
        paragraph.id = RowBlockId::new(9, 90);
        paragraph.kind = RowBlockKind::Paragraph;
        let paragraph_plan = build_row_plan(&[paragraph], RowPlanOptions::default(), gap);
        assert!(
            !table_slice_anchor_matches(old_row, &paragraph_plan.rows()[0]),
            "non-table row must never be treated as a table slice anchor match"
        );
    }
}
