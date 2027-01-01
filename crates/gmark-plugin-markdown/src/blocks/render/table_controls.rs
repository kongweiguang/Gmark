// @author kongweiguang

//! 零抖动表格外挂控件层（顶部列 `⋯`、左侧行 `⋯`、右侧与底部 `+` 细条）。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{EntityId, ScrollHandle};
use uuid::Uuid;

use super::table_axis_menu::{AxisPopoverArgs, render_axis_popover};
use super::*;
use crate::markdown::table::TableColumnAlignment;
pub use crate::markdown::table::layout::TableHeaderHeightCache;
use crate::markdown::table::layout::TableHeaderHeightSignature;

/// 单帧内实际 prepaint 的表格切片表面几何；按当前视图独立收集，
/// 防止跨帧过期坐标或 GPUI 自动滚动回滚的离屏探针伪装为当前可见几何。
#[derive(Debug, Clone, PartialEq)]
pub struct TableChunkSurfaceMetrics {
    pub entity_id: EntityId,
    pub record_id: Uuid,
    pub chunk_key: usize,
    /// 用于与 `list_state.rendered_range()` 对照，过滤当前未绘制的离屏切片。
    pub row_index: Option<usize>,
    pub surface_top: f32,
    pub surface_bottom: f32,
    pub header_top: Option<f32>,
    pub header_height: Option<f32>,
    pub host_left: f32,
    pub host_right: f32,
    pub table_width: f32,
    pub content_width: f32,
    pub resolved_layout: Option<Arc<crate::markdown::table::layout::ResolvedTableLayout>>,
    pub is_first: bool,
    pub is_last: bool,
    pub body_row_count: usize,
}

/// 单窗格单帧的表格渲染状态：隔离多窗格的表面几何与宽度重测请求，
/// 避免在 `List::prepaint` 期间写入全局存储导致跨窗格吞请求或跨帧脏数据。
#[derive(Debug, Default)]
pub struct TableFrameState {
    pub surfaces: Vec<TableChunkSurfaceMetrics>,
    pub pending_remeasure: HashSet<EntityId>,
}

impl TableFrameState {
    /// 帧开始时清空本窗格上一帧的表面几何与待重测请求。
    pub fn clear(&mut self) {
        self.surfaces.clear();
        self.pending_remeasure.clear();
    }
}

/// 由单个 `MarkdownView` 持有的帧级表格状态共享句柄。
pub type SharedTableFrameState = Rc<RefCell<TableFrameState>>;

pub(super) const TABLE_SAFE_MARGIN_Y: f32 = 14.0;
pub(super) const TABLE_HOVER_BLEED_LEFT: f32 = 22.0;
pub(super) const TABLE_HOVER_BLEED_RIGHT: f32 = 20.0;
const MORE_HORIZONTAL_ICON: &str = "icon/ui/more-horizontal.svg";

/// 表格横向容器声明纯横向事件归属：同元素上自定义 `on_scroll` 先注册、内置滚动处理器后注册，
/// 冒泡反序使内置先按 restrict 轴应用偏移，随后本监听停止纯横向事件继续冒泡，
/// 避免祖先容器把 x 再映射为 y；普通纵滚与双轴触控板事件仍继续冒泡。
/// 判定只按事件轴，不依赖速度、步长或平台来源。
#[cfg(feature = "native-html-render")]
pub(super) fn claim_table_horizontal_scroll_event(
    event: &ScrollEvent,
    window: &mut Window,
    cx: &mut App,
) {
    claim_table_horizontal_scroll_event_for_entity(None, event, window, cx);
}

/// 按实际滚动表格记录用户纯横向输入，隔离兄弟窗格与其他表格。
pub(super) fn claim_table_horizontal_scroll_event_for_entity(
    table_entity_id: Option<EntityId>,
    event: &ScrollEvent,
    _window: &mut Window,
    cx: &mut App,
) {
    let horizontal_only = match event.delta {
        ScrollDelta::Pixels(delta) => f32::from(delta.x) != 0.0 && f32::from(delta.y) == 0.0,
        ScrollDelta::Lines(delta) => delta.x != 0.0 && delta.y == 0.0,
    };
    if horizontal_only {
        if let Some(entity_id) = table_entity_id {
            TableUiOverlayStore::record_user_horizontal_scroll_input_for_entity(entity_id, cx);
        }
        cx.stop_propagation();
    }
}

#[derive(Clone, Default)]
pub(super) struct TableUiEntry {
    pub(super) hovered_cell: Option<(usize, usize)>,
    pub(super) zone_hovered: bool,
    pub(super) open_menu: Option<(TableAxisKind, usize)>,
}

/// 单视图内的表格行/分块窗口坐标；按块实体身份隔离，避免同文档多窗格互相覆盖。
#[derive(Clone, Default)]
struct TableGeometryEntry {
    table_top_y: Option<f32>,
    chunk_tops: HashMap<usize, f32>,
    row_metrics: HashMap<usize, (f32, f32)>,
    /// 各切片 host 的窗口横向可见边界；多切片共用同一块实体时必须按目标段自身比较，
    /// 不能复用首段离屏后的旧坐标，否则横向揭示会把目标列滚到错误位置。
    chunk_viewports: HashMap<usize, (f32, f32)>,
    /// 上一帧实际绘制的焦点单元格包装层横向边界；仅保存一个单元格，随切片有界。
    focused_cell_horizontal: Option<(usize, usize, f32, f32)>,
    /// 最近一次测得的有效表头高度；chunk 0 滚出视口时故意保留，仅随整实体释放或签名变更刷新。
    last_header_height: Option<TableHeaderHeightCache>,
}

impl TableGeometryEntry {
    /// 读取指定切片顶边；仅首段允许回退到 `table_top_y`，避免非首段借用错误基准。
    fn chunk_top(&self, chunk_key: usize) -> Option<f32> {
        self.chunk_tops
            .get(&chunk_key)
            .copied()
            .or_else(|| (chunk_key == 0).then_some(self.table_top_y).flatten())
    }
}

#[derive(Default)]
pub struct TableUiOverlayStore {
    /// 按块实体身份隔离的表格外挂 UI 态（悬停单元格、热区悬停、打开的轴菜单），避免同文档多窗格串扰。
    entity_entries: HashMap<EntityId, TableUiEntry>,
    /// 表格探针几何按实体身份（每个视图独立实体）保存；读锚点与控件层只读取
    /// 当前视图上次绘制的行坐标，不能用稳定 UUID 共享不同窗格的绝对坐标。
    geometry: HashMap<EntityId, TableGeometryEntry>,
    /// 按块实体隔离的水平滚动句柄；分块表格在同一窗格内共享偏移，多窗格彼此独立。
    entity_horizontal_scroll: HashMap<EntityId, ScrollHandle>,
    /// 按表格实体隔离的用户纯横向滚动输入序号。
    entity_horizontal_scroll_seq: HashMap<EntityId, u64>,
}

impl TableUiOverlayStore {
    /// 懒初始化并返回全局存储可变引用，集中消除重复初始化样板。
    fn ensure_mut(cx: &mut App) -> &mut Self {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        cx.global_mut::<Self>()
    }

    /// 读取指定表格实体的用户纯横向滚动输入序号。
    pub(crate) fn user_horizontal_scroll_seq_for_entity(entity_id: EntityId, cx: &App) -> u64 {
        cx.try_global::<Self>()
            .and_then(|store| store.entity_horizontal_scroll_seq.get(&entity_id))
            .copied()
            .unwrap_or_default()
    }

    /// 记录指定表格实体的一次用户纯横向滚动输入。
    pub(crate) fn record_user_horizontal_scroll_input_for_entity(
        entity_id: EntityId,
        cx: &mut App,
    ) {
        let sequence = Self::ensure_mut(cx)
            .entity_horizontal_scroll_seq
            .entry(entity_id)
            .or_default();
        *sequence = sequence.wrapping_add(1);
    }

    /// 读取指定表格块实体的外挂 UI 态（多窗格隔离）。
    pub(super) fn entry_for_entity(table_entity_id: EntityId, cx: &App) -> TableUiEntry {
        cx.try_global::<Self>()
            .and_then(|store| store.entity_entries.get(&table_entity_id))
            .cloned()
            .unwrap_or_default()
    }

    /// 查询指定表格块实体当前打开的轴菜单（多窗格隔离）。
    pub fn open_menu_for_entity(
        table_entity_id: EntityId,
        cx: &App,
    ) -> Option<(TableAxisKind, usize)> {
        cx.try_global::<Self>()
            .and_then(|store| store.entity_entries.get(&table_entity_id))
            .and_then(|entry| entry.open_menu)
    }

    pub fn has_open_menu(cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|store| {
            store
                .entity_entries
                .values()
                .any(|entry| entry.open_menu.is_some())
        })
    }

    /// 按视图同步表格几何：保留上一帧实际渲染的实体/分块，清理该视图上一轮遗留的
    /// 离屏实体与分块；只操作当前视图记录的实体键，不触碰其他窗格的几何。
    pub(crate) fn sync_active_table_geometry(
        previously_retained: &HashMap<EntityId, HashSet<usize>>,
        active: &HashMap<EntityId, HashSet<usize>>,
        cx: &mut App,
    ) {
        if cx.try_global::<Self>().is_none() {
            return;
        }
        let store = cx.global_mut::<Self>();
        for entity_id in previously_retained.keys() {
            match active.get(entity_id) {
                Some(chunks) => {
                    if let Some(entry) = store.geometry.get_mut(entity_id) {
                        Self::prune_geometry_chunks(entry, chunks);
                    }
                }
                None => {
                    store.geometry.remove(entity_id);
                }
            }
        }
        for (entity_id, chunks) in active {
            if let Some(entry) = store.geometry.get_mut(entity_id) {
                Self::prune_geometry_chunks(entry, chunks);
            }
        }
    }

    /// 行/分块探针按当前可见切片键裁剪，避免滚动后旧切片坐标仍参与锚点命中。
    /// `last_header_height` 必须跨越 chunk 0 离屏保留，供吸顶表头在深滚时维持稳定高度。
    fn prune_geometry_chunks(entry: &mut TableGeometryEntry, chunks: &HashSet<usize>) {
        if !chunks.contains(&0) {
            entry.table_top_y = None;
        }
        entry.chunk_tops.retain(|chunk, _| chunks.contains(chunk));
        entry
            .chunk_viewports
            .retain(|chunk, _| chunks.contains(chunk));
        entry.row_metrics.retain(|&visual_row, _| {
            chunks.contains(&Self::table_chunk_key_for_visual_row(visual_row))
        });
        if let Some((visual_row, _, _, _)) = entry.focused_cell_horizontal
            && !chunks.contains(&Self::table_chunk_key_for_visual_row(visual_row))
        {
            entry.focused_cell_horizontal = None;
        }
    }

    /// 清除单个块实体的几何、外挂 UI 态与水平滚动句柄；块实体释放时调用，防止反复重开累积。
    pub(crate) fn remove_block_geometry(entity_id: EntityId, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            let store = cx.global_mut::<Self>();
            store.geometry.remove(&entity_id);
            store.entity_entries.remove(&entity_id);
            store.entity_horizontal_scroll.remove(&entity_id);
            store.entity_horizontal_scroll_seq.remove(&entity_id);
        }
    }

    /// 记录指定表格实体的最新有效表头高度缓存，供 chunk 0 离屏后吸顶表头继续使用。
    pub(crate) fn record_header_height(
        table_entity_id: EntityId,
        signature: TableHeaderHeightSignature,
        height_px: f32,
        cx: &mut App,
    ) {
        if height_px <= 0.0 || !height_px.is_finite() {
            return;
        }
        Self::ensure_mut(cx)
            .geometry
            .entry(table_entity_id)
            .or_default()
            .last_header_height = Some(TableHeaderHeightCache {
            signature,
            height_px,
        });
    }

    /// 读取指定表格实体持久保存的表头高度缓存（不受 chunk 0 裁剪影响）。
    pub(crate) fn last_header_height(
        table_entity_id: EntityId,
        cx: &App,
    ) -> Option<TableHeaderHeightCache> {
        cx.try_global::<Self>()?
            .geometry
            .get(&table_entity_id)?
            .last_header_height
    }

    /// 表格切片按 `MAX_TABLE_BODY_ROWS_PER_ROW` 分段；由视觉行推导所属段键，
    /// 使阅读锚点/跳转无需扫描全表即可查行几何与目标段。
    pub(crate) fn table_chunk_key_for_visual_row(visual_row: usize) -> usize {
        if visual_row == 0 {
            0
        } else {
            let body_row = visual_row - 1;
            let step = crate::view::MAX_TABLE_BODY_ROWS_PER_ROW.max(1);
            (body_row / step) * step
        }
    }

    /// 查询已绘制表格视觉行相对窗口的顶边与行高；仅返回本状态表上次绘制可见切片行，
    /// 不遍历整张表运行时；调用方传入当前块实体身份以隔离多窗格坐标。
    pub(crate) fn table_visual_row_window_bounds(
        table_entity_id: EntityId,
        visual_row: usize,
        chunk_key: usize,
        cx: &App,
    ) -> Option<(f32, f32)> {
        let entry = cx.try_global::<Self>()?.geometry.get(&table_entity_id)?;
        let &(relative_top, height) = entry.row_metrics.get(&visual_row)?;
        let chunk_top = entry.chunk_top(chunk_key)?;
        Some((chunk_top + relative_top, height))
    }

    /// 由真实表格行探针几何反查视口顶部落入的视觉行；仅遍历当前视图已绘制行探针。
    pub(crate) fn table_visual_row_at_window_y(
        table_entity_id: EntityId,
        window_y: f32,
        cx: &App,
    ) -> Option<(usize, f32, f32)> {
        let entry = cx.try_global::<Self>()?.geometry.get(&table_entity_id)?;
        let mut covering: Option<(usize, f32, f32)> = None;
        let mut nearest_before: Option<(usize, f32, f32)> = None;
        for (&visual_row, &(relative_top, height)) in &entry.row_metrics {
            let Some(chunk_top) = entry.chunk_top(Self::table_chunk_key_for_visual_row(visual_row))
            else {
                continue;
            };
            let top = chunk_top + relative_top;
            let bottom = top + height;
            if top <= window_y + 0.5 && bottom > window_y {
                // 同键多探针重叠时取顶边最接近视口顶的行，避免 HashMap 顺序决定锚点行。
                if covering.is_none_or(|(_, best_top, _)| top > best_top) {
                    covering = Some((visual_row, top, height));
                }
            } else if top <= window_y
                && nearest_before.is_none_or(|(_, best_top, _)| top > best_top)
            {
                nearest_before = Some((visual_row, top, height));
            }
        }
        if covering.is_some() {
            return covering;
        }
        if nearest_before.is_some() {
            return nearest_before;
        }
        entry
            .row_metrics
            .iter()
            .filter_map(|(&visual_row, &(relative_top, height))| {
                let chunk_top =
                    entry.chunk_top(Self::table_chunk_key_for_visual_row(visual_row))?;
                Some((visual_row, chunk_top + relative_top, height))
            })
            .min_by(|left, right| left.1.total_cmp(&right.1))
    }

    /// 读取目标视觉行在当前视图已绘制切片中的相对度量；无几何时由调用方给保守回退。
    pub(super) fn row_metric(
        table_entity_id: EntityId,
        visual_row: usize,
        cx: &App,
    ) -> Option<(f32, f32)> {
        cx.try_global::<Self>()?
            .geometry
            .get(&table_entity_id)?
            .row_metrics
            .get(&visual_row)
            .copied()
    }

    /// 设置指定表格块实体的悬停单元格（多窗格隔离）。
    pub(super) fn set_hovered_cell_for_entity(
        table_entity_id: EntityId,
        cell: Option<(usize, usize)>,
        cx: &mut App,
    ) -> bool {
        let entry = Self::ensure_mut(cx)
            .entity_entries
            .entry(table_entity_id)
            .or_default();
        if entry.hovered_cell == cell {
            return false;
        }
        entry.hovered_cell = cell;
        true
    }

    /// 记录当前切片 host 的窗口横向可见区间；host 探针不含水平滚动位移，
    /// 供目标单元格横向揭示把 cell 边界与该切片真实视口比较。
    pub(crate) fn record_chunk_viewport_horizontal(
        table_entity_id: EntityId,
        chunk_key: usize,
        left: f32,
        right: f32,
        cx: &mut App,
    ) {
        Self::ensure_mut(cx)
            .geometry
            .entry(table_entity_id)
            .or_default()
            .chunk_viewports
            .insert(chunk_key, (left, right));
    }

    /// 读取指定切片 host 的横向可见区间；离屏段已被裁剪时返回 None 由揭示逻辑等待。
    pub(crate) fn table_chunk_viewport_horizontal(
        table_entity_id: EntityId,
        chunk_key: usize,
        cx: &App,
    ) -> Option<(f32, f32)> {
        cx.try_global::<Self>()?
            .geometry
            .get(&table_entity_id)?
            .chunk_viewports
            .get(&chunk_key)
            .copied()
    }

    /// 记录焦点单元格包装层的窗口横向边界；每帧由当前焦点格覆盖，
    /// 使横向揭示能按列的真实外边界做最小滚动而不依赖文本宽度猜测。
    pub(crate) fn record_focused_cell_horizontal(
        table_entity_id: EntityId,
        visual_row: usize,
        column: usize,
        left: f32,
        right: f32,
        cx: &mut App,
    ) {
        Self::ensure_mut(cx)
            .geometry
            .entry(table_entity_id)
            .or_default()
            .focused_cell_horizontal = Some((visual_row, column, left, right));
    }

    /// 读取指定焦点单元格包装层的横向边界；行列不匹配时返回 None，避免复用上一焦点的陈旧几何。
    pub(crate) fn focused_cell_horizontal_bounds(
        table_entity_id: EntityId,
        visual_row: usize,
        column: usize,
        cx: &App,
    ) -> Option<(f32, f32)> {
        let (row, col, left, right) = cx
            .try_global::<Self>()?
            .geometry
            .get(&table_entity_id)?
            .focused_cell_horizontal?;
        (row == visual_row && col == column).then_some((left, right))
    }

    /// 记录某一表格切片顶边；按块实体身份隔离视图坐标并在段内使用相对定位。
    pub(super) fn record_chunk_top(
        table_entity_id: EntityId,
        chunk_key: usize,
        top_y: f32,
        cx: &mut App,
    ) {
        let entry = Self::ensure_mut(cx)
            .geometry
            .entry(table_entity_id)
            .or_default();
        entry.chunk_tops.insert(chunk_key, top_y);
        if chunk_key == 0 {
            entry.table_top_y = Some(top_y);
        }
    }

    /// 返回按块实体隔离的表格共享水平滚动句柄；同窗格分块表格共享列偏移，多窗格互不干扰。
    pub(crate) fn horizontal_scroll_handle_for_entity(
        table_entity_id: EntityId,
        cx: &mut App,
    ) -> ScrollHandle {
        Self::ensure_mut(cx)
            .entity_horizontal_scroll
            .entry(table_entity_id)
            .or_default()
            .clone()
    }

    /// 记录视觉行相对所属切片顶边的位置与高度。
    /// 非首段切片必须等自己的切片顶边写入后再换算，不能借用另一段的 `table_top_y`，
    /// 否则混用两段坐标会产生错误的行几何并误导揭示或阅读锚点。
    pub(super) fn record_row_bounds(
        table_entity_id: EntityId,
        chunk_key: usize,
        visual_row: usize,
        top_y: f32,
        height: f32,
        cx: &mut App,
    ) -> bool {
        let entry = Self::ensure_mut(cx)
            .geometry
            .entry(table_entity_id)
            .or_default();
        let Some(chunk_top) = entry.chunk_top(chunk_key) else {
            return false;
        };
        let rel_top = (top_y - chunk_top).max(0.0);
        let next = (rel_top, height.max(1.0));
        let changed = entry
            .row_metrics
            .get(&visual_row)
            .is_none_or(|prev| (prev.0 - next.0).abs() > 1.0 || (prev.1 - next.1).abs() > 1.0);
        entry.row_metrics.insert(visual_row, next);
        changed
    }

    /// 切换指定表格块实体的轴操作菜单，同时关闭其他窗格上的已开菜单。
    pub fn toggle_menu_for_entity(
        table_entity_id: EntityId,
        kind: TableAxisKind,
        index: usize,
        cx: &mut App,
    ) {
        let store = Self::ensure_mut(cx);
        let already_open = store
            .entity_entries
            .get(&table_entity_id)
            .is_some_and(|entry| entry.open_menu == Some((kind, index)));
        for entry in store.entity_entries.values_mut() {
            entry.open_menu = None;
        }
        if !already_open {
            store
                .entity_entries
                .entry(table_entity_id)
                .or_default()
                .open_menu = Some((kind, index));
        }
    }

    /// 设置指定表格块实体的外扩热区悬停态（多窗格隔离）。
    pub(super) fn set_zone_hovered_for_entity(
        table_entity_id: EntityId,
        hovered: bool,
        cx: &mut App,
    ) -> bool {
        let entry = Self::ensure_mut(cx)
            .entity_entries
            .entry(table_entity_id)
            .or_default();
        if entry.zone_hovered == hovered {
            return false;
        }
        entry.zone_hovered = hovered;
        true
    }

    /// 仅关闭指定表格块实体的轴操作菜单（多窗格隔离）。
    pub fn close_menu_for_entity(table_entity_id: EntityId, cx: &mut App) {
        if cx.try_global::<Self>().is_some()
            && let Some(entry) = cx
                .global_mut::<Self>()
                .entity_entries
                .get_mut(&table_entity_id)
        {
            entry.open_menu = None;
            if !entry.zone_hovered {
                entry.hovered_cell = None;
            }
        }
    }

    pub fn close_all(cx: &mut App) -> bool {
        if !Self::has_open_menu(cx) {
            return false;
        }
        let store = cx.global_mut::<Self>();
        for entry in store.entity_entries.values_mut() {
            entry.open_menu = None;
            if !entry.zone_hovered {
                entry.hovered_cell = None;
            }
        }
        true
    }
}

impl Global for TableUiOverlayStore {}

/// 将同一切片的表面、host 与表头探针合并到窗格本帧的表面快照。
pub(super) fn upsert_frame_table_surface(
    state: &SharedTableFrameState,
    default: TableChunkSurfaceMetrics,
    update: impl FnOnce(&mut TableChunkSurfaceMetrics),
) {
    let mut frame = state.borrow_mut();
    if let Some(existing) = frame
        .surfaces
        .iter_mut()
        .find(|item| item.entity_id == default.entity_id && item.chunk_key == default.chunk_key)
    {
        update(existing);
    } else {
        let mut item = default;
        update(&mut item);
        frame.surfaces.push(item);
    }
}

/// 将重测请求写入所属窗格的帧状态，避免多窗格共享全局待办集合。
pub(crate) fn request_frame_table_remeasure(state: &SharedTableFrameState, entity_id: EntityId) {
    state.borrow_mut().pending_remeasure.insert(entity_id);
}

/// 宽表横向滚动时外挂 `+` 条与列胶囊的可见右边界，绝不超出视口容器 `host_width`。
pub fn table_visible_right_edge(table_width: f32, host_width: f32) -> f32 {
    table_width.min(host_width).max(0.0)
}

/// 将列 `⋯` 胶囊 X 坐标约束在 `[0.0, (visible_right_edge - pill_width).max(0.0)]` 内。
pub fn clamped_table_column_pill_left(
    col_left: f32,
    col_width: f32,
    pill_width: f32,
    visible_right_edge: f32,
) -> f32 {
    let max_left = (visible_right_edge - pill_width).max(0.0);
    (col_left + (col_width - pill_width) / 2.0).clamp(0.0, max_left)
}

pub(super) struct TableExternalControlsArgs<'a> {
    pub(super) table_id: Uuid,
    pub(super) table_geometry_id: EntityId,
    pub(super) column_widths: &'a [f32],
    pub(super) total_rows: usize,
    pub(super) active_cell: Option<(usize, usize)>,
    pub(super) alignments: &'a [TableColumnAlignment],
    pub(super) table_width: f32,
    pub(super) host_width: f32,
    pub(super) weak_table: WeakEntity<Block>,
    pub(super) env: BlockRenderEnv<'a>,
    /// 当前虚拟切片的视觉行范围与首尾边界：只在本段渲染所属轴控件，避免同表多段重复元素。
    pub(super) rendered_visual_rows: std::ops::Range<usize>,
    pub(super) edges: SliceEdges,
}

struct AxisCapsuleSpec<'a> {
    table_id: Uuid,
    geometry_id: EntityId,
    kind: TableAxisKind,
    index: usize,
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    icon_size: f32,
    is_open: bool,
    weak_table: WeakEntity<Block>,
    theme: &'a Theme,
}

/// 统一渲染顶部列与左侧行的 `⋯` 轴操作胶囊，确保交互路由、悬停高亮与菜单互斥一致。
fn render_axis_capsule(spec: AxisCapsuleSpec<'_>) -> AnyElement {
    let wb = &spec.theme.colors.workbench;
    let (id_prefix, debug_selector) = match spec.kind {
        TableAxisKind::Column => ("table-col-capsule", "table-column-axis-capsule"),
        TableAxisKind::Row => ("table-row-capsule", "table-row-axis-capsule"),
    };
    let geometry_id = spec.geometry_id;
    let kind = spec.kind;
    let index = spec.index;
    let is_open = spec.is_open;
    let hover_block = spec.weak_table.clone();
    let click_block = spec.weak_table.clone();
    let right_block = spec.weak_table;

    div()
        .id(ElementId::Name(
            format!("{id_prefix}-{}-{index}", spec.table_id).into(),
        ))
        .debug_selector(move || debug_selector.to_owned())
        .absolute()
        .top(px(spec.top))
        .left(px(spec.left))
        .w(px(spec.width))
        .h(px(spec.height))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .border(px(1.0))
        .border_color(if is_open {
            wb.accent.opacity(0.65)
        } else {
            wb.border_subtle
        })
        .bg(if is_open {
            wb.accent_soft
        } else {
            wb.elevated_surface
        })
        .hover(|this| {
            this.bg(wb.control_hover)
                .border_color(wb.accent.opacity(0.5))
        })
        .cursor_pointer()
        .on_hover(move |hovered, _w, cx| {
            let _ = hover_block.update(cx, |_block, cx| {
                cx.emit(BlockEvent::RequestTableAxisPreview {
                    kind,
                    index,
                    hovered: *hovered,
                });
            });
        })
        .on_mouse_down(MouseButton::Left, move |_e, _w, cx| {
            cx.stop_propagation();
            crate::blocks::slash_command::BlockActionMenuStore::close_menu(cx);
            super::CalloutVariantPickerStore::close(cx);
            TableUiOverlayStore::toggle_menu_for_entity(geometry_id, kind, index, cx);
            cx.refresh_windows();
            let _ = click_block.update(cx, |_block, cx| cx.notify());
        })
        .on_mouse_down(MouseButton::Right, move |event, _w, cx| {
            cx.stop_propagation();
            TableUiOverlayStore::close_menu_for_entity(geometry_id, cx);
            let _ = right_block.update(cx, |_block, cx| {
                cx.emit(BlockEvent::RequestOpenTableAxisMenu {
                    kind,
                    index,
                    position: event.position,
                });
            });
        })
        .child(
            svg()
                .path(MORE_HORIZONTAL_ICON)
                .size(px(spec.icon_size))
                .text_color(if is_open {
                    wb.accent
                } else {
                    wb.text_secondary
                }),
        )
        .into_any_element()
}

/// 统一渲染右侧追加列与底部追加行 `+` 细条。
fn render_append_axis_button(
    table_id: Uuid,
    kind: TableAxisKind,
    visible_right_edge: f32,
    tooltip: SharedString,
    weak_table: WeakEntity<Block>,
    theme: &Theme,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let (id_prefix, debug_selector) = match kind {
        TableAxisKind::Column => ("table-append-column-button", "table-append-column-button"),
        TableAxisKind::Row => ("table-append-row-button", "table-append-row-button"),
    };
    let base = div()
        .id(ElementId::Name(format!("{id_prefix}-{table_id}").into()))
        .debug_selector(move || debug_selector.to_owned())
        .absolute();
    let positioned = match kind {
        TableAxisKind::Column => base
            .top(px(TABLE_SAFE_MARGIN_Y))
            .bottom(px(TABLE_SAFE_MARGIN_Y))
            .left(px(visible_right_edge + 3.0))
            .w(px(13.0)),
        TableAxisKind::Row => base
            .left_0()
            .w(px(visible_right_edge))
            .bottom(px(0.0))
            .h(px(11.0)),
    };
    positioned
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .bg(wb.control_surface.opacity(0.45))
        .hover(|this| this.bg(wb.control_hover))
        .cursor_pointer()
        .tooltip(move |_w, cx| gmark_ui::ui_tooltip(tooltip.clone(), cx))
        .on_mouse_down(MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
        .on_click(move |_e, _w, cx| {
            cx.stop_propagation();
            let _ = weak_table.update(cx, |block, cx| {
                if !block.is_read_only() && block.kind() == BlockKind::Table {
                    let event = match kind {
                        TableAxisKind::Column => BlockEvent::RequestAppendTableColumn,
                        TableAxisKind::Row => BlockEvent::RequestAppendTableRow,
                    };
                    cx.emit(event);
                }
            });
        })
        .child(
            svg()
                .path(PLUS_ICON)
                .size(px(10.0))
                .text_color(wb.text_tertiary),
        )
        .into_any_element()
}

/// 控件位于表面外层，列定位采用表面边框与内部列宽共同确定的坐标。
pub(super) fn render_table_external_controls(
    args: TableExternalControlsArgs<'_>,
    cx: &mut Context<Block>,
) -> Vec<AnyElement> {
    let TableExternalControlsArgs {
        table_id,
        table_geometry_id: geometry_id,
        column_widths,
        total_rows,
        active_cell,
        alignments,
        table_width,
        host_width,
        weak_table,
        env,
        rendered_visual_rows,
        edges,
    } = args;
    let theme = env.theme;
    let strings = env.strings;
    let ui_entry = TableUiOverlayStore::entry_for_entity(geometry_id, cx);
    let open_menu = ui_entry.open_menu;
    let active_col = open_menu
        .and_then(|(kind, idx)| (kind == TableAxisKind::Column).then_some(idx))
        .or_else(|| active_cell.map(|(_, col)| col));
    let active_row = open_menu
        .and_then(|(kind, idx)| (kind == TableAxisKind::Row).then_some(idx))
        .or_else(|| active_cell.map(|(row, _)| row));

    let mut controls = Vec::with_capacity(6);
    let visible_right_edge = table_visible_right_edge(table_width, host_width);
    let pill_w = 26.0f32;
    let column_pill = active_col
        .filter(|col| *col < column_widths.len())
        .map(|col| {
            let scroll_offset_x = f32::from(
                TableUiOverlayStore::horizontal_scroll_handle_for_entity(geometry_id, cx)
                    .offset()
                    .x,
            );
            let col_start = theme.markdown_style.blocks.table_border_width
                + column_widths.iter().take(col).sum::<f32>()
                + scroll_offset_x;
            let col_end = col_start + column_widths[col];
            let is_open = open_menu == Some((TableAxisKind::Column, col));
            (col, col_start, col_end, is_open)
        });

    // 已关闭菜单只显示在当前可见列上，避免把横向滚出视口的胶囊钳到 host 边缘。
    if edges.first
        && let Some((col, col_start, col_end, is_open)) = column_pill
        && (is_open
            || !(col_end <= 0.0 || col_start >= visible_right_edge || visible_right_edge < pill_w))
    {
        let pill_h = 13.0f32;
        let pill_left = clamped_table_column_pill_left(
            col_start,
            column_widths[col],
            pill_w,
            visible_right_edge,
        )
        .max(0.0);
        controls.push(render_axis_capsule(AxisCapsuleSpec {
            table_id,
            geometry_id,
            kind: TableAxisKind::Column,
            index: col,
            left: pill_left,
            top: 0.0,
            width: pill_w,
            height: pill_h,
            icon_size: 12.0,
            is_open,
            weak_table: weak_table.clone(),
            theme,
        }));

        if is_open {
            let align = alignments
                .get(col)
                .copied()
                .unwrap_or(TableColumnAlignment::Default);
            let popover_left = pill_left.min((visible_right_edge - 184.0).max(0.0));
            controls.push(render_axis_popover(
                AxisPopoverArgs {
                    table_id,
                    table_geometry_id: geometry_id,
                    kind: TableAxisKind::Column,
                    index: col,
                    total_count: column_widths.len(),
                    current_alignment: Some(align),
                    left: popover_left,
                    top: pill_h + 4.0,
                    weak_table: weak_table.clone(),
                    theme,
                },
                cx,
            ));
        }
    }

    if rendered_visual_rows.contains(&active_row.unwrap_or(usize::MAX))
        && let Some(row) = active_row
        && row < total_rows
        && let Some((row_top, row_height)) = TableUiOverlayStore::row_metric(geometry_id, row, cx)
    {
        let pill_w = 14.0f32;
        let pill_h = 22.0f32;
        // 续段切片无顶部安全留白，仅首段叠加 `TABLE_SAFE_MARGIN_Y`，防止行 `⋯` 胶囊整体下偏。
        let top_margin = if edges.first {
            TABLE_SAFE_MARGIN_Y
        } else {
            0.0
        };
        let pill_top = top_margin + row_top + ((row_height - pill_h) / 2.0).max(0.0);
        let is_open = open_menu == Some((TableAxisKind::Row, row));
        controls.push(render_axis_capsule(AxisCapsuleSpec {
            table_id,
            geometry_id,
            kind: TableAxisKind::Row,
            index: row,
            left: -18.0,
            top: pill_top,
            width: pill_w,
            height: pill_h,
            icon_size: 11.0,
            is_open,
            weak_table: weak_table.clone(),
            theme,
        }));

        if is_open {
            controls.push(render_axis_popover(
                AxisPopoverArgs {
                    table_id,
                    table_geometry_id: geometry_id,
                    kind: TableAxisKind::Row,
                    index: row,
                    total_count: total_rows,
                    current_alignment: None,
                    left: 0.0,
                    top: pill_top,
                    weak_table: weak_table.clone(),
                    theme,
                },
                cx,
            ));
        }
    }

    // 分块表格只在首段渲染列控件、末段渲染底部追加行，避免同一元素 ID 在相邻行重复。
    if (ui_entry.zone_hovered || active_cell.is_some() || open_menu.is_some())
        && (edges.first || edges.last)
    {
        if edges.first {
            controls.push(render_append_axis_button(
                table_id,
                TableAxisKind::Column,
                visible_right_edge,
                strings.table_append_column.clone().into(),
                weak_table.clone(),
                theme,
            ));
        }
        if edges.last {
            controls.push(render_append_axis_button(
                table_id,
                TableAxisKind::Row,
                visible_right_edge,
                strings.table_append_row.clone().into(),
                weak_table,
                theme,
            ));
        }
    }

    controls
}
