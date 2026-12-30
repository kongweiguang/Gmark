// @author kongweiguang

use super::*;

impl MarkdownView {
    /// 解析目标源码行所属的代码/表格块：GoToLine 可能先落到外层 Callout 根，
    /// 这里在跳转路径中向下定位到真实切片子块；返回 `(实体, 块内行偏移)`。
    pub(super) fn resolved_slice_target_block(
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
    pub(in super::super) fn rendered_slice_target_entity(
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
    pub(in super::super) fn rendered_slice_row_for_source_line(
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
                plan.row_for_code_line(id, line_in_block.saturating_sub(1))
            }
            BlockKind::Table => {
                let max_visual = plan.table_row_count(id).unwrap_or(0);
                let visual_row = table_visual_row_for_line(line_in_block, max_visual);
                plan.row_for_table_row(id, visual_row)
            }
            _ => None,
        }
    }

    /// 为显式源码行跳转登记表体行遮挡校验；表头、代码和普通块会取消旧表格校验。
    pub(in super::super) fn arm_table_navigation_verify_for_source_line(
        &mut self,
        entity_id: gpui::EntityId,
        source_line: usize,
        cx: &gpui::App,
    ) {
        let Some((entity, id, kind, line_in_block)) =
            self.resolved_slice_target_block(entity_id, source_line, cx)
        else {
            self.cancel_pending_table_navigation_verify();
            return;
        };
        if kind == BlockKind::Table {
            let max_visual = self
                .rendered_virtual
                .plan()
                .table_row_count(id)
                .unwrap_or(0);
            let visual_row = table_visual_row_for_line(line_in_block, max_visual);
            self.arm_pending_table_navigation_verify(entity.entity_id(), visual_row);
        } else {
            self.cancel_pending_table_navigation_verify();
        }
    }

    /// 解析源码行在目标切片内的物理窗口纵坐标及表格视觉行元数据（不做吸顶偏移）。
    ///
    /// 保持返回坐标为纯物理位置，供行跳转收敛按 `is_header_row` 区分表头/分隔行
    /// （`top_inset = 0.0`）与表体行（可按需施加吸顶表头避让）。
    pub(in super::super) fn rendered_slice_target_for_source_line(
        &self,
        entity_id: gpui::EntityId,
        source_line: usize,
        cx: &gpui::App,
    ) -> Option<SliceTargetGeometry> {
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
                let window_y = block.reading_code_line_y(code_line, 0.0)?;
                Some(SliceTargetGeometry {
                    window_y,
                    table: None,
                })
            }
            BlockKind::Table => {
                let max_visual = plan.table_row_count(id).unwrap_or(0);
                let visual_row = table_visual_row_for_line(line_in_block, max_visual);
                let chunk_key =
                    crate::blocks::render::TableUiOverlayStore::table_chunk_key_for_visual_row(
                        visual_row,
                    );
                let table_entity_id = entity.entity_id();
                let (window_y, _height) =
                    crate::blocks::render::TableUiOverlayStore::table_visual_row_window_bounds(
                        table_entity_id,
                        visual_row,
                        chunk_key,
                        cx,
                    )?;
                Some(SliceTargetGeometry {
                    window_y,
                    table: Some(TableSliceRowTarget {
                        table_entity_id,
                        visual_row,
                        is_header_row: visual_row == 0,
                    }),
                })
            }
            _ => None,
        }
    }

    /// 当前上一帧已物化渲染行集合是否包含目标行（含缓冲区与焦点保活行）。
    pub(in super::super) fn rendered_row_is_materialized(&self, row_index: usize) -> bool {
        self.rendered_virtual.is_row_rendered(row_index)
    }

    /// 为虚拟渲染构建稳定行键到当前已物化实体的映射；只遍历有限窗口实体，不扫描全量逻辑块。
    pub(in super::super) fn virtual_row_entities_for_render(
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
    pub(in super::super) fn rendered_materialized_blocks(
        &self,
        cx: &gpui::App,
    ) -> Vec<VisibleBlock> {
        let plan = self.rendered_virtual.plan();
        let row_indices = self.rendered_virtual.materialized_row_indices(cx);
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
                            super::super::virtual_rows::RowCalloutItem::Block(entry) => {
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
                            super::super::virtual_rows::RowCalloutItem::Footnote {
                                blocks, ..
                            } => {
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

    /// 阅读锚点只关心分组顶层行成员，不包含表格单元格。
    ///
    /// `List::layout_items` 会为上下 overdraw 行调用 `render_item` 仅做高度测量而不绘制，
    /// 这些未绘制行保留旧帧 `last_bounds` 会破坏 `rendered_anchor_block` 二分查找的单调性；
    /// 因此已有真实绘制范围时优先使用 `painted_row_range()`，仅在首帧或重置前退回物化集合。
    pub(in super::super) fn rendered_reading_blocks(&self, cx: &gpui::App) -> Vec<VisibleBlock> {
        let plan = self.rendered_virtual.plan();
        let painted = self.rendered_virtual.painted_row_range();
        let row_indices: Vec<usize> = if !painted.is_empty() {
            painted.collect()
        } else {
            self.rendered_virtual.materialized_row_indices(cx)
        };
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

    /// 实际绘制实体到虚拟行号的映射；阅读锚点据此判断目标块是否已有本帧有效几何。
    ///
    /// 与 `rendered_reading_blocks` 同源：排除仅被 overdraw 测量但未绘制的行，
    /// 避免恢复路径误用旧滚动位置的陈旧 `reading_bounds()`。
    pub(in super::super) fn rendered_reading_row_map(&self) -> HashMap<EntityId, usize> {
        let plan = self.rendered_virtual.plan();
        let painted = self.rendered_virtual.painted_row_range();
        // `render/controls.rs` 调用点暂未传入 `cx`，未绘制首帧时走仅几何塌缩的兼容路径。
        let row_indices: Vec<usize> = if !painted.is_empty() {
            painted.collect()
        } else {
            self.rendered_virtual
                .materialized_row_indices_without_readiness()
        };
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
    pub(in super::super) fn rendered_asset_entities(&self, cx: &gpui::App) -> Vec<Entity<Block>> {
        self.rendered_materialized_blocks(cx)
            .into_iter()
            .map(|visible| visible.entity)
            .collect()
    }

    /// 通过稳定块 UUID 在当前虚拟行计划内 O(1) 反查实体；不扫描整棵树。
    pub(in super::super) fn rendered_entity_for_record_id(
        &self,
        record_id: u128,
    ) -> Option<Entity<Block>> {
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

/// 源码行解析到表格切片后的视觉行元数据；`visual_row == 0` 同时覆盖表头行与分隔行。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct TableSliceRowTarget {
    pub(in super::super) table_entity_id: gpui::EntityId,
    pub(in super::super) visual_row: usize,
    pub(in super::super) is_header_row: bool,
}

/// 源码行定位到切片目标后的物理窗口纵坐标与可选表格视觉行元数据；
/// 坐标保持纯物理窗口坐标，由调用方按表头/表体决定是否施加吸顶表头避让。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct SliceTargetGeometry {
    pub(in super::super) window_y: f32,
    pub(in super::super) table: Option<TableSliceRowTarget>,
}

/// 表格块内源码行偏移映射到视觉行：`0`（表头）与 `1`（分隔行）均归入表头视觉行 `0`，
/// 表体行减 1 并按计划行数上限夹取，保证切片定位与物理行探针口径一致。
fn table_visual_row_for_line(line_in_block: usize, max_visual: usize) -> usize {
    let raw = if line_in_block == 0 {
        0
    } else {
        line_in_block.saturating_sub(1)
    };
    raw.min(max_visual)
}

pub(super) fn callout_variant_tag(variant: crate::blocks::CalloutVariant) -> u8 {
    match variant {
        crate::blocks::CalloutVariant::Note => 0,
        crate::blocks::CalloutVariant::Tip => 1,
        crate::blocks::CalloutVariant::Important => 2,
        crate::blocks::CalloutVariant::Warning => 3,
        crate::blocks::CalloutVariant::Caution => 4,
    }
}
