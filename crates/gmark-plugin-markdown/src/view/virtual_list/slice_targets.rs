// @author kongweiguang

use super::*;

impl MarkdownView {
    /// Resolves the code/table block owning a target source line: GoToLine may land on an outer Callout root first,
    /// so traverse down to the actual sliced child block and return `(entity, line_offset_in_block)`.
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

    /// GoToLine: The stable entity ID after the target is resolved to a specific slice sub-block. Regular blocks remain as they were before.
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

    /// Use the source code line to locate the exact target slice row of the giant code/table;
    /// return None for ordinary blocks, and let the caller handle the fallback situation. The line
    /// number is relative to the starting line of the block: the first line of the code serves as a
    /// fence line, while the table includes table headers and separator lines.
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

    /// To explicitly validate the blocking of table body rows for each source line; table headers, code, and ordinary blocks will no longer be subject to the old table validation rules.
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

    /// Parse the physical window coordinates of each source line within the target slice, as well as the visual row metadata in the table (without considering the top-of-page offset).
    ///
    /// The returned coordinates should be purely physical positions. For row jumps, use
    /// `is_header_row` to distinguish between table headers/delimiters (`top_inset = 0.0`) and
    /// table rows (top-of-page table headers can be adjusted as needed).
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

    /// Whether the set of rendered rows from the previous frame includes the target row (including buffer and focus preservation rows).
    pub(in super::super) fn rendered_row_is_materialized(&self, row_index: usize) -> bool {
        self.rendered_virtual.is_row_rendered(row_index)
    }

    /// Build a stable mapping from the virtual render to the currently materialized entities; only traverse limited window entities, without scanning the entire logical block.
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

    /// The currently actually constructed/active table cells (including the visible cells of the
    /// rendered table slices) are used by the J layout cache and K resource scheduling. These cells
    /// are only traversed within the bounded set of viewports, thereby avoiding the need to revert
    /// the entire tree structure.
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

    /// The anchor only concerns the members of the top-level row in the group, and does not include the table cells.
    ///
    /// `List::layout_items` will be called for the rows that are partially drawn above or below the
    /// current frame. `render_item` only performs height measurement without rendering any pixels.
    /// These unrendered rows retain the values from the previous frame. `last_bounds` can break the
    /// monotonicity of `rendered_anchor_block`'s binary search method. Therefore,
    /// `rendered_anchor_block` should be used when there is already a valid rendered area.
    /// `painted_row_range()` is only used during the first frame or before resetting, and it
    /// returns the materialized set only then.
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

    /// The mapping of actual entities to virtual line numbers; the anchor determines whether the target block already has valid geometry for this frame.
    ///
    /// Same origin as `rendered_reading_blocks`: Excludes rows that are only partially drawn but
    /// not actually painted. This prevents the use of outdated `reading_bounds()` information,
    /// which could lead to incorrect restoration of the scroll position.
    pub(in super::super) fn rendered_reading_row_map(&self) -> HashMap<EntityId, usize> {
        let plan = self.rendered_virtual.plan();
        let painted = self.rendered_virtual.painted_row_range();
        // `render/controls.rs`: The call point has not been passed in `cx`. When the first frame is not drawn, a compatibility path with only geometric collapse is used.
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

    /// Resource requirements: Only collect the actual materialized/activated row entities (including visible table slice cells), to avoid traversing the entire tree.
    pub(in super::super) fn rendered_asset_entities(&self, cx: &gpui::App) -> Vec<Entity<Block>> {
        self.rendered_materialized_blocks(cx)
            .into_iter()
            .map(|visible| visible.entity)
            .collect()
    }

    /// Using the stable block UUID allows for an O(1) time complexity lookup of specific entities within the current virtual row plan. The entire tree is not scanned during this process.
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

    /// The number of lines rendered in the latest frame; used to test and ensure that the virtual list does not degrade to full build status.
    pub fn rendered_virtual_row_count(&self) -> usize {
        self.rendered_virtual.plan().len()
    }

    /// Actual number of retest requests; used for regression confirmation that changes in table cells only affect the target slice, while changes in selections do not require retesting.
    pub fn rendered_remeasure_row_count(&self) -> u64 {
        self.rendered_virtual.remeasure_row_request_count()
    }

    /// The number of times the cache for visible blocks/entities is recreated during folding; normal scrolling/input frames should remain unchanged.
    pub fn visible_render_cache_rebuild_count(&self) -> u64 {
        self.visible_render_cache_rebuilds
    }

    /// The variant tag of the Callout group row in the current plan; used to ensure that the plan is recreated after menu switching.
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

    /// Stabilize the virtual row where the entity is currently located; after the table/code is segmented, the first segment is returned for establishing row-level re-test contracts by J/K/L.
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

    /// Real and virtual list states; J/K/L access requires re-testing and reading anchors, during which the handle is read-only.
    pub fn rendered_list_state(&self) -> &ListState {
        self.rendered_virtual.list_state()
    }

    /// The real scroll offset of the current render session (negative values indicate upward direction); compatible with old pixel sessions and for debugging purposes.
    pub fn rendered_scroll_offset_y(&self) -> f32 {
        self.rendered_virtual.scroll_offset_y()
    }

    /// The maximum scroll distance of the current render column (positive value).
    pub fn rendered_max_scroll_offset_y(&self) -> f32 {
        self.rendered_virtual.max_scroll_offset_y()
    }

    /// The current render is displayed within the viewport boundary; the old `ScrollHandle::bounds` is no longer updated by List, and the caller has switched to this interface.
    pub fn rendered_viewport_bounds(&self) -> Bounds<Pixels> {
        self.rendered_virtual.viewport_bounds()
    }

    /// Render the columns by pixel count (downward direction), allowing for local adjustments and reuse of anchor points and layout cache.
    pub fn rendered_scroll_by_px(&self, delta_y: f32) {
        self.rendered_virtual.scroll_by_px(delta_y);
    }

    /// Current source anchor point: stable root UUID, entity, source code bytes/line, and pixel offset. These fields can be used as optional fields beyond session v10.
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

/// The anchor point for reading the source code of the current render column; `record_id` is the UUID of the stable block, while `entity_id` represents the current GPUI entity.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderedSourceAnchor {
    pub record_id: Option<uuid::Uuid>,
    pub entity_id: Option<gpui::EntityId>,
    pub source_line: usize,
    pub source_byte: Option<u64>,
    pub viewport_offset_y: f32,
}

/// The visual row metadata after parsing the source code into table slices; `visual_row == 0` overwrites both the table header rows and the separator rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct TableSliceRowTarget {
    pub(in super::super) table_entity_id: gpui::EntityId,
    pub(in super::super) visual_row: usize,
    pub(in super::super) is_header_row: bool,
}

/// The physical window's vertical coordinate after locating the source code line to the target
/// slice, along with the optional table visual row metadata. The coordinates remain purely physical
/// window coordinates, and whether to apply top-avoiding table headers is determined by the caller
/// based on the table header/table body settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct SliceTargetGeometry {
    pub(in super::super) window_y: f32,
    pub(in super::super) table: Option<TableSliceRowTarget>,
}

/// The offset of the source code lines within the table block is mapped to the visual row: `0`
/// (table header) and `1` (separating line) are both assigned to the table header visual row `0`.
/// The table body rows are reduced by 1, and are clamped according to the planned maximum number of
/// rows. This ensures that the slicing location is consistent with the physical row probe diameter.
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
