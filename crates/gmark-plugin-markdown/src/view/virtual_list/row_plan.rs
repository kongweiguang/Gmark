// @author kongweiguang

use super::*;

impl MarkdownView {
    /// Returns the snapshot of the currently foldable blocks and entity indexes. The snapshot is
    /// recreated only when the generation, fold, or block type of the tree structure becomes dirty,
    /// to avoid redundant traversal of the entire tree during normal scrolling and input frames,
    /// thereby avoiding the need to construct a full mapping.
    pub(in super::super) fn cached_visible_render_cache(
        &mut self,
        cx: &gpui::App,
    ) -> Rc<VisibleRenderCache> {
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

    /// Construct the virtual row plan metadata after fold and filter based on all logical records; determine the state machine that reused the same materialization path.
    pub(super) fn build_virtual_logical_metas(&mut self, cx: &gpui::App) -> Vec<RowBlockMeta> {
        use crate::blocks::CalloutVariant;

        let raw = self.tree.virtual_visible_block_metas(None);
        let folding = crate::settings::MarkdownEditorSettings::code_folding(cx);
        let fold_states =
            super::super::fold_visibility::virtual_fold_states(&raw, &self.view_state);
        let outcomes = if folding {
            let entries: Vec<super::super::fold_visibility::FoldVisibilityEntry<'_>> = raw
                .iter()
                .zip(fold_states.iter())
                .map(|(meta, (fold_key, collapsed))| {
                    super::super::fold_visibility::FoldVisibilityEntry {
                        record_id: meta.record_id,
                        kind: &meta.kind,
                        collapsed: *collapsed,
                        fold_key: fold_key.as_deref(),
                        list_heading_anchor: meta.list_heading_anchor,
                        callout_anchor: meta.callout_anchor,
                    }
                })
                .collect();
            super::super::fold_visibility::evaluate_fold_visibility(&entries)
        } else {
            Vec::new()
        };
        let mut metas = Vec::with_capacity(raw.len());
        self.virtual_record_root_index.clear();
        for (index, meta) in raw.into_iter().enumerate() {
            self.virtual_record_root_index
                .insert(meta.record_id.as_u128(), meta.root_index);
            if folding
                && outcomes
                    .get(index)
                    .is_some_and(|outcome| !outcome.is_visible())
            {
                continue;
            }
            let kind_tag = match &meta.kind {
                BlockKind::Paragraph => RowBlockKind::Paragraph,
                BlockKind::Heading { .. } | BlockKind::HeadingListItem { .. } => {
                    RowBlockKind::Heading
                }
                BlockKind::Callout(_) => RowBlockKind::Callout,
                BlockKind::FootnoteDefinition => RowBlockKind::Footnote,
                BlockKind::Table => RowBlockKind::Table,
                BlockKind::CodeBlock { .. } => RowBlockKind::Code,
                _ => RowBlockKind::Other,
            };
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
        }
        metas
    }

    /// Only changes in structure, fold, preview state, focus on empty paragraphs, or code expansion state will rebuild the line plan; regular carves/inputs only re-test the corresponding lines.
    pub(in super::super) fn virtual_plan_needs_rebuild(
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

    /// Collect lightweight metadata from the currently folded visible blocks; only the code block
    /// reads the cache line index once, without copying the text. In virtual mode, row plans are
    /// directly constructed from logical metadata, without reading the entity tree.
    pub(in super::super) fn build_virtual_row_plan_from_metas(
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

    pub(in super::super) fn build_virtual_row_plan(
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
                crate::blocks::BlockKind::Heading { .. }
                | crate::blocks::BlockKind::HeadingListItem { .. } => RowBlockKind::Heading,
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

    /// Map the actual GPUI entities to the stable block identities planned for the current project. In the virtual mode, a stable UUID key is used.
    pub(in super::super) fn row_block_id_for_entity(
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

    /// Parse the currently materialized entities based on their block identities; in virtual mode, retrieve them using the stable record_id.
    pub(in super::super) fn rendered_entity_for_block_id(
        &self,
        id: RowBlockId,
    ) -> Option<Entity<Block>> {
        if self.tree.is_virtual() {
            self.tree
                .block_entity_by_record_id(uuid::Uuid::from_u128(id.record_id))
        } else {
            self.tree
                .block_entity_by_id(gpui::EntityId::from(id.entity_id))
        }
    }

    /// The current focused entity's row number in the row plan; the table cell is mapped to the table slice that contains this visual row, ensuring that inputs from outside the viewport are still retained in the list.
    pub(in super::super) fn focused_virtual_row(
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
        // In the editing state, even if the code is extremely long, slicing is still required: The
        // focus line must follow the position of the global caret/IME. This ensures that the
        // ListState only maintains the slice that contains the caret, while keeping the global byte
        // coordinates unchanged.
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

    /// The focus handle is only provided for the focus row: ListState needs it to continue
    /// rendering entities inputted outside the viewport or combined inputs; the rest of the rows
    /// remain at `None` to avoid scanning all focus handles in large documents every frame.
    pub(in super::super) fn focused_virtual_row_handle(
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

    /// For local content changes, only the row to which it belongs needs to be rechecked. When the
    /// table cell/resource is updated, the target visual row slice of the corresponding table block
    /// is mapped back, avoiding the need to recheck all slices of the large table every time the
    /// cursor is moved or input is performed.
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
                    self.rendered_virtual
                        .remeasure_rows(plan.row_indices_for_block(plan_id));
                }
            }
            return;
        }
        self.rendered_virtual.remeasure_entity(entity_id.as_u64());
    }

    /// Changes such as line wrapping and font size adjustments are handled by the layout cache or settings entry. Only the target block is rechecked, without reconstructing the line plan.
    pub fn remeasure_rendered_block(&self, block_entity: gpui::EntityId) {
        if self.tree.is_virtual() {
            // The virtual mode is mapped to a stable UUID through rendered_row_index_for_entity.
            if let Some(row) = self.rendered_row_index_for_entity(block_entity) {
                self.rendered_virtual.remeasure_row(row);
            }
            return;
        }
        self.rendered_virtual
            .remeasure_entity(block_entity.as_u64());
    }

    /// Re-test the font, scaling, or theme metrics when there are significant changes. The width changes are handled by the ListState's own width invalidation mechanism.
    pub fn remeasure_all_rendered_rows(&self) {
        self.rendered_virtual.remeasure_all();
    }

    /// The UUID of the visible root block after folding; used for prioritizing the processing of viewport content in resource scheduling, reading anchors, and session restoration.
    pub fn visible_root_ids(&self) -> Vec<uuid::Uuid> {
        self.rendered_virtual
            .plan()
            .visible_root_ids()
            .iter()
            .copied()
            .map(uuid::Uuid::from_u128)
            .collect()
    }

    /// The UUID of the root block containing the elements that have been actually constructed in the most recent frame (including a limited buffer area). This value is used for resource prioritization and troubleshooting purposes.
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

    /// Render the rendering row for the stable root block UUID; all jumps outside the viewport/reading restoration processes go through this interface.
    pub fn rendered_root_row_index(&self, record_id: uuid::Uuid) -> Option<usize> {
        self.rendered_virtual.plan().rows().iter().position(|row| {
            row.body
                .block_ids()
                .iter()
                .any(|id| id.record_id == record_id.as_u128())
        })
    }

    /// Scroll to the stable root block; if not found, return `false` and retain the current viewport without guessing the source line.
    ///
    /// Increase the external generation to prevent explicit jumps after a mode switch from being pulled back to the old position by the pending anchors that have not yet been processed.
    pub fn scroll_to_rendered_root(&self, record_id: uuid::Uuid) -> bool {
        let Some(row) = self.rendered_root_row_index(record_id) else {
            return false;
        };
        self.rendered_virtual.note_user_scroll();
        self.rendered_virtual.scroll_to_row(row);
        true
    }

    /// The current render viewport boundary is used to read the anchor and layout cache, which reuse the real ListState viewport.
    pub(in super::super) fn reading_viewport_bounds(&self) -> Bounds<Pixels> {
        let bounds = self.rendered_virtual.viewport_bounds();
        if f32::from(bounds.size.width) > 1.0 && f32::from(bounds.size.height) > 1.0 {
            bounds
        } else {
            self.rendered_scroll_handle.bounds()
        }
    }

    pub(in super::super) fn reading_scroll_offset_y(&self) -> f32 {
        self.rendered_virtual.scroll_offset_y()
    }

    pub(in super::super) fn reading_max_scroll_y(&self) -> f32 {
        self.rendered_virtual.max_scroll_offset_y().max(0.0)
    }

    /// Programmatic scrolling only updates the ListState. It immediately writes back to the
    /// compatible ScrollHandle and requests the next frame only when the offset actually changes.
    /// Previews/TOCs without a focus will not stop at the old image, nor will they be repainted due
    /// to invalid targets causing unnecessary rendering.
    pub(in super::super) fn sync_rendered_scroll_after_programmatic_scroll(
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

    /// Synchronize the pixel offset calculated for the anchor reading back to the actual ListState; only the compatibility offset of the old ScrollHandle is retained.
    pub(in super::super) fn set_reading_scroll_y(&mut self, target_y: f32) {
        let current = self.rendered_virtual.scroll_offset_y();
        self.rendered_virtual.scroll_by_px(current - target_y);
        self.rendered_virtual.note_internal_scroll(target_y);
        self.rendered_scroll_handle
            .set_offset(gpui::point(px(0.0), px(target_y)));
    }
}
