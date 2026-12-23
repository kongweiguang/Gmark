// @author kongweiguang

//! 零抖动表格外挂控件层（顶部列 `⋯`、左侧行 `⋯`、右侧与底部 `+` 细条）。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui::{EntityId, ScrollHandle};
use uuid::Uuid;

/// 单帧内实际 prepaint 的表格切片表面几何；按当前视图独立收集，
/// 防止跨帧过期坐标或 GPUI 自动滚动回滚的离屏探针伪装为当前可见几何。
#[derive(Debug, Clone, PartialEq)]
pub struct TableChunkSurfaceMetrics {
    pub entity_id: EntityId,
    pub record_id: Uuid,
    pub chunk_key: usize,
    pub row_index: Option<usize>,
    pub surface_top: f32,
    pub surface_bottom: f32,
    pub header_top: Option<f32>,
    pub header_height: Option<f32>,
    pub host_left: f32,
    pub host_right: f32,
    pub table_width: f32,
    pub content_width: f32,
    pub is_first: bool,
    pub is_last: bool,
    pub body_row_count: usize,
}

/// 帧级表格表面几何收集器，在 `List` prepaint 期间写入、在 post-`List` 浮层 prepaint 期间消费。
pub type FrameTableSurfaceCollector = Rc<RefCell<Vec<TableChunkSurfaceMetrics>>>;

/// 表头高度缓存：不随 chunk 0 滚出视口被裁剪，仅在列宽/内容/样式签名变化时失效。
#[derive(Debug, Clone, PartialEq)]
pub struct TableHeaderHeightCache {
    pub layout_signature: u64,
    pub height_px: f32,
}

use super::table_axis_menu::{AxisPopoverArgs, render_axis_popover};
use super::*;
use crate::markdown::table::TableColumnAlignment;

pub(super) const TABLE_SAFE_MARGIN_Y: f32 = 14.0;
pub(super) const TABLE_HOVER_BLEED_LEFT: f32 = 22.0;
pub(super) const TABLE_HOVER_BLEED_RIGHT: f32 = 20.0;
const MORE_HORIZONTAL_ICON: &str = "icon/ui/more-horizontal.svg";

/// 表格横向容器声明纯横向事件归属：同元素上自定义 `on_scroll` 先注册、内置滚动处理器后注册，
/// 冒泡反序使内置先按 restrict 轴应用偏移，随后本监听停止纯横向事件继续冒泡，
/// 避免祖先容器把 x 再映射为 y；普通纵滚与双轴触控板事件仍继续冒泡。
/// 判定只按事件轴，不依赖速度、步长或平台来源。
pub(super) fn claim_table_horizontal_scroll_event(
    event: &ScrollEvent,
    _window: &mut Window,
    cx: &mut App,
) {
    let horizontal_only = match event.delta {
        ScrollDelta::Pixels(delta) => f32::from(delta.x) != 0.0 && f32::from(delta.y) == 0.0,
        ScrollDelta::Lines(delta) => delta.x != 0.0 && delta.y == 0.0,
    };
    if horizontal_only {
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
    /// 各切片的最新完整表面几何（含纵向顶底与横向 host 边界），按切片键随可见集裁剪。
    chunk_surfaces: HashMap<usize, TableChunkSurfaceMetrics>,
}

#[derive(Default)]
pub struct TableUiOverlayStore {
    /// 按块实体身份隔离的表格外挂 UI 态（悬停单元格、热区悬停、打开的轴菜单），避免同文档多窗格串扰。
    entity_entries: HashMap<EntityId, TableUiEntry>,
    /// 保留给既有 UUID 测试入口的兼容存储；运行时渲染与交互统一走 `*_for_entity`。
    entries: HashMap<Uuid, TableUiEntry>,
    /// 表格探针几何按实体身份（每个视图独立实体）保存；读锚点与控件层只读取
    /// 当前视图上次绘制的行坐标，不能用稳定 UUID 共享不同窗格的绝对坐标。
    geometry: HashMap<EntityId, TableGeometryEntry>,
    /// 按块实体隔离的水平滚动句柄；分块表格在同一窗格内共享偏移，多窗格彼此独立。
    entity_horizontal_scroll: HashMap<EntityId, ScrollHandle>,
    /// 保留给旧 UUID 调用方的兼容滚动句柄；待视图层迁移后可整体移除。
    horizontal_scroll: HashMap<Uuid, ScrollHandle>,
    /// 在 `List::prepaint` 期间检测到真实容器宽度变化的表格实体集合；
    /// 由 `MarkdownView` 在 prepaint 外安全排空并触发重测，避免在 prepaint 内调用 `ListState`。
    pending_width_remeasure: HashSet<EntityId>,
}

impl TableUiOverlayStore {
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

    pub fn open_menu_for(table_id: Uuid, cx: &App) -> Option<(TableAxisKind, usize)> {
        cx.try_global::<Self>()
            .and_then(|store| store.entries.get(&table_id))
            .and_then(|entry| entry.open_menu)
    }

    pub fn has_open_menu(cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|store| {
            store
                .entity_entries
                .values()
                .any(|entry| entry.open_menu.is_some())
                || store
                    .entries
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
        entry
            .chunk_surfaces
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
            store.pending_width_remeasure.remove(&entity_id);
        }
    }

    /// 记录指定表格实体的最新有效表头高度缓存，供 chunk 0 离屏后吸顶表头继续使用。
    pub(crate) fn record_header_height(
        table_entity_id: EntityId,
        layout_signature: u64,
        height_px: f32,
        cx: &mut App,
    ) {
        if height_px <= 0.0 || !height_px.is_finite() {
            return;
        }
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let entry = cx
            .global_mut::<Self>()
            .geometry
            .entry(table_entity_id)
            .or_default();
        entry.last_header_height = Some(TableHeaderHeightCache {
            layout_signature,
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
            .clone()
    }

    /// 更新指定切片的表面纵向边界（顶底坐标与元数据），保留同切片已写入的横向 host 边界。
    pub(crate) fn record_chunk_surface_bounds(
        table_entity_id: EntityId,
        chunk_key: usize,
        surface_top: f32,
        surface_bottom: f32,
        default: TableChunkSurfaceMetrics,
        cx: &mut App,
    ) {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let entry = cx
            .global_mut::<Self>()
            .geometry
            .entry(table_entity_id)
            .or_default();
        let slot = entry
            .chunk_surfaces
            .entry(chunk_key)
            .or_insert_with(|| default.clone());
        slot.record_id = default.record_id;
        slot.row_index = default.row_index;
        slot.surface_top = surface_top;
        slot.surface_bottom = surface_bottom;
        slot.table_width = default.table_width;
        slot.content_width = default.content_width;
        slot.is_first = default.is_first;
        slot.is_last = default.is_last;
        slot.body_row_count = default.body_row_count;
        if slot.header_height.is_none() {
            slot.header_height = default.header_height;
        }
    }

    /// 更新指定切片的 host 横向边界，保留同切片已写入的纵向表面边界与表头测量。
    pub(crate) fn record_chunk_surface_host(
        table_entity_id: EntityId,
        chunk_key: usize,
        host_left: f32,
        host_right: f32,
        default: TableChunkSurfaceMetrics,
        cx: &mut App,
    ) {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let entry = cx
            .global_mut::<Self>()
            .geometry
            .entry(table_entity_id)
            .or_default();
        let slot = entry
            .chunk_surfaces
            .entry(chunk_key)
            .or_insert_with(|| default.clone());
        slot.record_id = default.record_id;
        slot.row_index = default.row_index;
        slot.host_left = host_left;
        slot.host_right = host_right;
        slot.table_width = default.table_width;
        slot.content_width = default.content_width;
        slot.is_first = default.is_first;
        slot.is_last = default.is_last;
        slot.body_row_count = default.body_row_count;
        if slot.header_height.is_none() {
            slot.header_height = default.header_height;
        }
    }

    /// 在 `List::prepaint` 期间标记某表格实体的真实 host 宽度发生变化，
    /// 供视图层在安全阶段调用 `remeasure_rendered_entity`，避免在 prepaint 内重入 `ListState`。
    pub(crate) fn request_width_remeasure(table_entity_id: EntityId, cx: &mut App) {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        cx.global_mut::<Self>()
            .pending_width_remeasure
            .insert(table_entity_id);
    }

    /// 查询是否存在等待重测宽度的表格实体，供 post-`List` 浮层安全触发延迟视图通知。
    pub(crate) fn has_pending_width_remeasure(cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|store| !store.pending_width_remeasure.is_empty())
    }

    /// 排空所有待重测宽度的表格实体 ID。
    pub(crate) fn drain_width_remeasure_requests(cx: &mut App) -> Vec<EntityId> {
        if cx.try_global::<Self>().is_none() {
            return Vec::new();
        }
        cx.global_mut::<Self>()
            .pending_width_remeasure
            .drain()
            .collect()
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
        let store = cx.try_global::<Self>()?;
        let entry = store.geometry.get(&table_entity_id)?;
        let &(relative_top, height) = entry.row_metrics.get(&visual_row)?;
        let chunk_top = entry
            .chunk_tops
            .get(&chunk_key)
            .copied()
            .or_else(|| (chunk_key == 0).then_some(entry.table_top_y).flatten())?;
        Some((chunk_top + relative_top, height))
    }

    /// 由真实表格行探针几何反查视口顶部落入的视觉行；仅遍历当前视图已绘制行探针。
    pub(crate) fn table_visual_row_at_window_y(
        table_entity_id: EntityId,
        window_y: f32,
        cx: &App,
    ) -> Option<(usize, f32, f32)> {
        let store = cx.try_global::<Self>()?;
        let entry = store.geometry.get(&table_entity_id)?;
        let mut covering: Option<(usize, f32, f32)> = None;
        let mut nearest_before: Option<(usize, f32, f32)> = None;
        for (&visual_row, &(relative_top, height)) in &entry.row_metrics {
            let chunk_key = Self::table_chunk_key_for_visual_row(visual_row);
            let Some(chunk_top) = entry
                .chunk_tops
                .get(&chunk_key)
                .copied()
                .or_else(|| (chunk_key == 0).then_some(entry.table_top_y).flatten())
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
                let chunk_key = Self::table_chunk_key_for_visual_row(visual_row);
                let chunk_top = entry
                    .chunk_tops
                    .get(&chunk_key)
                    .copied()
                    .or_else(|| (chunk_key == 0).then_some(entry.table_top_y).flatten())?;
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
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let entry = cx
            .global_mut::<Self>()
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
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let entry = cx
            .global_mut::<Self>()
            .geometry
            .entry(table_entity_id)
            .or_default();
        entry.chunk_viewports.insert(chunk_key, (left, right));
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
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let entry = cx
            .global_mut::<Self>()
            .geometry
            .entry(table_entity_id)
            .or_default();
        entry.focused_cell_horizontal = Some((visual_row, column, left, right));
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
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let entry = cx
            .global_mut::<Self>()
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
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        cx.global_mut::<Self>()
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
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let entry = cx
            .global_mut::<Self>()
            .geometry
            .entry(table_entity_id)
            .or_default();
        let Some(chunk_top) = entry
            .chunk_tops
            .get(&chunk_key)
            .copied()
            .or_else(|| (chunk_key == 0).then_some(entry.table_top_y).flatten())
        else {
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

    /// 切换指定表格块实体的轴操作菜单，同时关闭其他窗格/兼容存储上的已开菜单。
    pub fn toggle_menu_for_entity(
        table_entity_id: EntityId,
        kind: TableAxisKind,
        index: usize,
        cx: &mut App,
    ) {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let store = cx.global_mut::<Self>();
        let already_open = store
            .entity_entries
            .get(&table_entity_id)
            .is_some_and(|entry| entry.open_menu == Some((kind, index)));
        for entry in store.entity_entries.values_mut() {
            entry.open_menu = None;
        }
        for entry in store.entries.values_mut() {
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

    pub fn toggle_menu(table_id: Uuid, kind: TableAxisKind, index: usize, cx: &mut App) {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let store = cx.global_mut::<Self>();
        let already_open = store
            .entries
            .get(&table_id)
            .is_some_and(|entry| entry.open_menu == Some((kind, index)));
        for entry in store.entity_entries.values_mut() {
            entry.open_menu = None;
        }
        for entry in store.entries.values_mut() {
            entry.open_menu = None;
        }
        if !already_open {
            store.entries.entry(table_id).or_default().open_menu = Some((kind, index));
        }
    }

    /// 设置指定表格块实体的外扩热区悬停态（多窗格隔离）。
    pub(super) fn set_zone_hovered_for_entity(
        table_entity_id: EntityId,
        hovered: bool,
        cx: &mut App,
    ) -> bool {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let entry = cx
            .global_mut::<Self>()
            .entity_entries
            .entry(table_entity_id)
            .or_default();
        if entry.zone_hovered == hovered {
            return false;
        }
        entry.zone_hovered = hovered;
        true
    }

    pub fn remove_block(table_id: Uuid, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            let store = cx.global_mut::<Self>();
            store.entries.remove(&table_id);
            store.horizontal_scroll.remove(&table_id);
        }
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

    pub fn close_menu(table_id: Uuid, cx: &mut App) {
        if cx.try_global::<Self>().is_some()
            && let Some(entry) = cx.global_mut::<Self>().entries.get_mut(&table_id)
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
        for entry in store.entries.values_mut() {
            entry.open_menu = None;
            if !entry.zone_hovered {
                entry.hovered_cell = None;
            }
        }
        true
    }
}

/// 在本帧收集器中按 `(entity_id, chunk_key)` 合并写入切片表面几何，
/// 确保 `table_top_probe`、`host_bounds_probe` 与 `row_probe(0)` 汇聚为同一条完整记录。
pub(super) fn upsert_frame_table_surface(
    collector: &FrameTableSurfaceCollector,
    default: TableChunkSurfaceMetrics,
    update: impl FnOnce(&mut TableChunkSurfaceMetrics),
) {
    let mut list = collector.borrow_mut();
    if let Some(existing) = list
        .iter_mut()
        .find(|item| item.entity_id == default.entity_id && item.chunk_key == default.chunk_key)
    {
        update(existing);
    } else {
        let mut item = default;
        update(&mut item);
        list.push(item);
    }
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

mod external_controls;
pub(super) use external_controls::*;

impl Global for TableUiOverlayStore {}
