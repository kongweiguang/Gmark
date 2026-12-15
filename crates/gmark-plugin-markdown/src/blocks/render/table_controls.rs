// @author kongweiguang

//! 零抖动表格外挂控件层（顶部列 `⋯`、左侧行 `⋯`、右侧与底部 `+` 细条）。

use std::collections::{HashMap, HashSet};

use gpui::{EntityId, ScrollHandle};
use uuid::Uuid;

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
}

#[derive(Default)]
pub struct TableUiOverlayStore {
    entries: HashMap<Uuid, TableUiEntry>,
    /// 表格探针几何按实体身份（每个视图独立实体）保存；读锚点与控件层只读取
    /// 当前视图上次绘制的行坐标，不能用稳定 UUID 共享不同窗格的绝对坐标。
    geometry: HashMap<EntityId, TableGeometryEntry>,
    /// 分块表格共用同一水平滚动句柄，滚动任意段后其余段下一帧保持相同列偏移。
    horizontal_scroll: HashMap<Uuid, ScrollHandle>,
}

impl TableUiOverlayStore {
    pub(super) fn entry(table_id: Uuid, cx: &App) -> TableUiEntry {
        cx.try_global::<Self>()
            .and_then(|store| store.entries.get(&table_id))
            .cloned()
            .unwrap_or_default()
    }

    pub fn open_menu_for(table_id: Uuid, cx: &App) -> Option<(TableAxisKind, usize)> {
        cx.try_global::<Self>()
            .and_then(|store| store.entries.get(&table_id))
            .and_then(|entry| entry.open_menu)
    }

    pub fn has_open_menu(cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|store| {
            store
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

    /// 清除单个块实体的几何条目；块实体释放时调用，防止反复重开累积。
    pub(crate) fn remove_block_geometry(entity_id: EntityId, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            cx.global_mut::<Self>().geometry.remove(&entity_id);
        }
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

    pub(super) fn set_hovered_cell(
        table_id: Uuid,
        cell: Option<(usize, usize)>,
        cx: &mut App,
    ) -> bool {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let entry = cx.global_mut::<Self>().entries.entry(table_id).or_default();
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

    /// 返回表格共享水平滚动句柄；视图层的目标单元格揭示也需按同一实体键调整水平滚动，
    /// 因此保持 crate 内可见，实体释放时随 `remove_block` 一起清理，避免跨文档累计。
    pub(crate) fn horizontal_scroll_handle(table_id: Uuid, cx: &mut App) -> ScrollHandle {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        cx.global_mut::<Self>()
            .horizontal_scroll
            .entry(table_id)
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

    pub fn toggle_menu(table_id: Uuid, kind: TableAxisKind, index: usize, cx: &mut App) {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let store = cx.global_mut::<Self>();
        let already_open = store
            .entries
            .get(&table_id)
            .is_some_and(|entry| entry.open_menu == Some((kind, index)));
        for entry in store.entries.values_mut() {
            entry.open_menu = None;
        }
        if !already_open {
            store.entries.entry(table_id).or_default().open_menu = Some((kind, index));
        }
    }

    pub(super) fn set_zone_hovered(table_id: Uuid, hovered: bool, cx: &mut App) -> bool {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let entry = cx.global_mut::<Self>().entries.entry(table_id).or_default();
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
        for entry in cx.global_mut::<Self>().entries.values_mut() {
            entry.open_menu = None;
            if !entry.zone_hovered {
                entry.hovered_cell = None;
            }
        }
        true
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
