// @author kongweiguang

use super::*;

impl MarkdownView {
    /// Atomically replace root blocks while preserving table runtime state, source bindings, subscriptions, folding, selection, IME, and find state.
    // Reason: render or edit callbacks borrow inputs and context separately; parameters are removed once folded into the shared request type.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn install_roots_into_tree(
        &mut self,
        roots: Vec<Entity<Block>>,
        projection: &PreparedProjection,
        refs: &[PreparedRootRef],
        preserve_cache_ids: &HashSet<EntityId>,
        changed_roots: &[Entity<Block>],
        removed_entities: &[EntityId],
        footnote_dirty: bool,
        presentation_full: bool,
        heading_presentation_dirty: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let revision = Revision::from_u64(self.document.revision());
        let image_defs = Arc::new(projection.image_reference_definitions().clone());
        let link_defs = Arc::new(projection.link_reference_definitions().clone());
        let defs_changed = self.prepared_projection.as_ref().is_none_or(|old| {
            old.image_reference_definitions() != image_defs.as_ref()
                || old.link_reference_definitions() != link_defs.as_ref()
        });
        let previous_read_only = self
            .tree
            .root_blocks()
            .first()
            .map(|block| block.read(cx).is_read_only());
        let previous_footnote_registry = Arc::clone(&self.footnote_registry);
        self.tree
            .replace_roots_preserving_cache(roots, preserve_cache_ids, cx);

        let active_table_ids: HashSet<EntityId> = self
            .tree
            .visible_blocks()
            .iter()
            .filter_map(|visible| {
                let block = visible.entity.read(cx);
                (block.kind() == BlockKind::Table).then_some(visible.entity.entity_id())
            })
            .collect();
        let mut removed_subscriptions = removed_entities.to_vec();
        self.table_cells.retain(|cell_id, binding| {
            let keep = active_table_ids.contains(&binding.table_block.entity_id());
            if !keep {
                removed_subscriptions.push(*cell_id);
            }
            keep
        });
        self.live_observed_table_cell_count = self.table_cells.len();

        let spans: Option<Vec<DerivedRootSpan>> = refs
            .iter()
            .map(|root| root.span.clone())
            .collect::<Option<Vec<_>>>();
        if let Some(spans) = spans
            && spans.len() == self.tree.root_count()
        {
            self.tree
                .install_live_root_bindings(revision.get(), &spans, cx);
        } else {
            self.tree.clear_live_root_bindings();
        }

        let base_dir = self
            .file_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(std::path::Path::to_path_buf);
        let read_only = self.is_rendered_read_only();
        let footnote_registry = if footnote_dirty {
            super::super::footnote_sync::build_footnote_registry(&self.tree, cx)
        } else {
            Arc::clone(&previous_footnote_registry)
        };
        self.footnote_registry = Arc::clone(&footnote_registry);
        let context_changed = defs_changed
            || footnote_dirty
            || previous_read_only.is_some_and(|previous| previous != read_only);
        if context_changed {
            for visible in self.tree.visible_blocks() {
                Self::update_block_runtime_context(
                    &visible.entity,
                    base_dir.clone(),
                    &image_defs,
                    &link_defs,
                    &footnote_registry,
                    read_only,
                    revision,
                    cx,
                );
            }
            self.sync_table_cell_runtime_contexts(
                TableCellRuntimeContext {
                    base_dir: base_dir.as_ref(),
                    image_defs: &image_defs,
                    link_defs: &link_defs,
                    footnote_registry: &footnote_registry,
                    read_only,
                    revision,
                },
                cx,
            );
        } else {
            let mut changed_table_ids = HashSet::new();
            for root in changed_roots {
                // Recursively refresh newly added/replaced subtrees; unchanged blocks keep their existing runtime context and entity subscriptions.
                changed_table_ids.insert(root.entity_id());
                Self::update_block_runtime_context(
                    root,
                    base_dir.clone(),
                    &image_defs,
                    &link_defs,
                    &footnote_registry,
                    read_only,
                    revision,
                    cx,
                );
            }
            for binding in self.table_cells.values() {
                if changed_table_ids.contains(&binding.table_block.entity_id()) {
                    binding.cell.update(cx, |block, cx| {
                        block.set_read_only(read_only);
                        block.set_document_revision(revision);
                        block.set_runtime_context_with_probe(
                            base_dir.clone(),
                            Arc::clone(&image_defs),
                            Arc::clone(&link_defs),
                            Arc::clone(&footnote_registry),
                            cx,
                        );
                    });
                }
            }
            if let Some(active_id) = self.active_block_id
                && let Some(active) = self.tree.block_entity_by_id(active_id)
                && !changed_roots
                    .iter()
                    .any(|root| root.entity_id() == active_id)
            {
                active.update(cx, |block, _| block.set_document_revision(revision));
            }
        }
        if !self.active_block_identity_is_live() {
            self.active_block_id = self
                .tree
                .visible_blocks()
                .first()
                .map(|visible| visible.entity.entity_id());
        }
        if presentation_full {
            self.apply_presentation_state_to_blocks(cx);
        } else if heading_presentation_dirty {
            let visibility_changed = self.refresh_visible_heading_presentation(cx);
            if visibility_changed {
                self.rendered_plan_dirty = true;
                self.visible_render_cache_dirty = true;
            }
        }
        self.resubscribe_blocks_incremental(&removed_subscriptions, changed_roots, cx);
        self.sync_live_cursor_and_selection(cx);
        self.sync_spellcheck_after_roots_change(changed_roots, &removed_subscriptions, cx);
        true
    }

    /// Recursively refresh the runtime context of a root and its child blocks; only affects changed subtrees, avoiding full-tree traversal in trailing frames.
    // Reason: render or edit callbacks borrow inputs and context separately; parameters are removed once folded into the shared request type.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn update_block_runtime_context(
        entity: &Entity<Block>,
        base_dir: Option<std::path::PathBuf>,
        image_defs: &Arc<ImageReferenceDefinitions>,
        link_defs: &Arc<LinkReferenceDefinitions>,
        footnote_registry: &Arc<FootnoteRegistry>,
        read_only: bool,
        revision: Revision,
        cx: &mut Context<Self>,
    ) {
        let children = entity.read(cx).children.clone();
        entity.update(cx, |block, cx| {
            block.set_read_only(read_only);
            block.set_document_revision(revision);
            block.set_runtime_context_with_probe(
                base_dir.clone(),
                Arc::clone(image_defs),
                Arc::clone(link_defs),
                Arc::clone(footnote_registry),
                cx,
            );
        });
        for child in &children {
            Self::update_block_runtime_context(
                child,
                base_dir.clone(),
                image_defs,
                link_defs,
                footnote_registry,
                read_only,
                revision,
                cx,
            );
        }
    }

    /// The polling entry advances one time-budget batch; returns whether installation happened to complete this round, so the caller can uniformly refresh the UI.
    pub(in super::super) fn poll_staged_projection_install(
        &mut self,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.projection_runtime.pending_install.is_none() {
            return false;
        }
        let pending_after = self.advance_staged_projection_install(cx);
        if pending_after {
            let blocked = self
                .projection_runtime
                .pending_install
                .as_ref()
                .is_some_and(|pending| {
                    self.composing_root_conflict(
                        &pending.old_roots,
                        &pending.refs,
                        &pending.mapping,
                        cx,
                    )
                });
            if !blocked {
                self.schedule_next_staged_projection_batch(cx);
            }
            return false;
        }
        let current = self.document.revision();
        self.prepared_projection_revision() == Some(current)
    }

    /// Take the continuous mutation chain from the old tree baseline to the target revision for source-range pairing; when the chain is missing, return None to conservatively forbid reuse.
    pub(super) fn alignment_mutations_for_revision(
        &self,
        target_revision: u64,
    ) -> Option<Vec<DocumentMutationMap>> {
        let base = self.tree.live_baseline_revision()?;
        self.document
            .mutation_chain_for_revisions(base, target_revision)
    }

    /// When a shared result arrives but this view has not installed it yet, reuse it directly from the cache and try to start/resume the document-level task.
    pub(in super::super) fn poll_shared_projection_result(&mut self, cx: &mut Context<Self>) {
        if self.pending_live_recovery.is_some() {
            return;
        }
        let Some(document_id) = self.document.document_id() else {
            return;
        };
        let current_revision = self.document.revision();
        if let Some(outcome) = self
            .document
            .projection_coordinator
            .cached_for_revision(document_id, current_revision)
            && self.prepared_projection_revision() != Some(current_revision)
            && self.projection_runtime.pending_install.is_none()
            && self.install_cached_projection_outcome(outcome, true, cx)
        {
            return;
        }
        self.continue_projection_scheduling(cx);
    }

    /// Reuse the old block entity and recursively align child blocks, updating the record only when this block semantics changed; preserves selection/IME/folding and runtime state.
    pub(super) fn reconcile_existing_block(
        &mut self,
        entity: &Entity<Block>,
        node: &PreparedBlockNode,
        cx: &mut Context<Self>,
    ) {
        let old_children = entity.read(cx).children.clone();
        let child_mapping = align_entity_children(&old_children, &node.children, cx);
        let mut new_children = Vec::with_capacity(node.children.len());
        for (child_index, child_node) in node.children.iter().enumerate() {
            let child_entity = if let Some(old_index) = child_mapping[child_index] {
                let old_child = old_children[old_index].clone();
                self.reconcile_existing_block(&old_child, child_node, cx);
                old_child
            } else {
                self.create_block_from_prepared(child_node, cx)
            };
            new_children.push(child_entity);
        }
        let old_record = entity.read(cx).record.clone();
        let old_children_ids: Vec<EntityId> = old_children.iter().map(Entity::entity_id).collect();
        let new_children_ids: Vec<EntityId> = new_children.iter().map(Entity::entity_id).collect();
        let children_changed = old_children_ids != new_children_ids;
        let record_changed = !block_record_equiv(&old_record, &node.record);
        if record_changed || children_changed {
            let read_only = self.is_rendered_read_only();
            let revision = Revision::from_u64(self.document.revision());
            let new_record = node.record.clone();
            let new_children_for_update = new_children.clone();
            entity.update(cx, move |block, cx| {
                if record_changed {
                    let id = block.record.id;
                    let old_selection = block.selected_range.clone();
                    let reversed = block.selection_reversed;
                    let mut record = new_record;
                    record.id = id;
                    block.record = record;
                    block.sync_edit_mode_from_kind();
                    block.clear_inline_projection();
                    block.sync_render_cache();
                    let display = block.display_text().to_owned();
                    let start = clamp_utf8_offset(&display, old_selection.start);
                    let end = clamp_utf8_offset(&display, old_selection.end).max(start);
                    block.selected_range = start..end;
                    block.selection_reversed = reversed;
                    block.sync_collapsed_caret_affinity();
                    block.set_read_only(read_only);
                    block.set_document_revision(revision);
                }
                if children_changed {
                    block.children = new_children_for_update;
                }
                cx.notify();
            });
        }
        if old_record.kind == BlockKind::Table || node.record.kind == BlockKind::Table {
            let new_table = node.record.table.as_ref();
            self.reconcile_table_runtime(entity, old_record.table.as_ref(), new_table, cx);
        }
    }

    /// Create the shadow replacement entity and inherit the stable UUID/selection; tables with unchanged column count and identical identity also reuse the old column-width keys and layout.
    pub(super) fn create_shadow_replacement(
        &mut self,
        old_entity: &Entity<Block>,
        node: &PreparedBlockNode,
        cx: &mut Context<Self>,
    ) -> Entity<Block> {
        let (
            record_id,
            selection,
            reversed,
            old_table,
            old_kind,
            presentation_state,
            table_presentation_state,
        ) = {
            let block = old_entity.read(cx);
            (
                block.record.id,
                block.selected_range.clone(),
                block.selection_reversed,
                block.record.table.clone(),
                block.kind(),
                (
                    block.presentation_fold_key.clone(),
                    block.presentation_fold_heading,
                    block.presentation_collapsed,
                ),
                (
                    block.table_view_key.clone(),
                    block.table_column_layout.clone(),
                    block.user_table_column_layout.clone(),
                ),
            )
        };
        let preserve_heading_presentation = old_kind.heading_level().is_some()
            && old_kind.heading_level() == node.record.kind.heading_level();
        let preserve_table_presentation = old_kind == BlockKind::Table
            && node.record.kind == BlockKind::Table
            && old_table
                .as_ref()
                .zip(node.record.table.as_ref())
                .is_some_and(|(old, new)| old.header.len() == new.header.len());
        let children = node
            .children
            .iter()
            .map(|child| self.create_block_from_prepared(child, cx))
            .collect::<Vec<_>>();
        let read_only = self.is_rendered_read_only();
        let revision = Revision::from_u64(self.document.revision());
        let mut record = node.record.clone();
        record.id = record_id;
        let entity = cx.new(|cx| {
            let mut block = Block::with_record(cx, record);
            block.children = children;
            if preserve_heading_presentation {
                block.presentation_fold_key = presentation_state.0;
                block.presentation_fold_heading = presentation_state.1;
                block.presentation_collapsed = presentation_state.2;
            }
            if preserve_table_presentation {
                block.table_view_key = table_presentation_state.0;
                block.table_column_layout = table_presentation_state.1;
                block.user_table_column_layout = table_presentation_state.2;
            }
            block.set_read_only(read_only);
            block.set_document_revision(revision);
            let display = block.display_text().to_owned();
            let start = clamp_utf8_offset(&display, selection.start);
            let end = clamp_utf8_offset(&display, selection.end).max(start);
            block.selected_range = start..end;
            block.selection_reversed = reversed;
            block.sync_collapsed_caret_affinity();
            block
        });
        if old_kind == BlockKind::Table || node.record.kind == BlockKind::Table {
            if self.tree.is_virtual() {
                self.initialize_virtual_table_runtime(&entity, node.record.table.as_ref(), cx);
            } else {
                self.reconcile_table_runtime(
                    &entity,
                    old_table.as_ref(),
                    node.record.table.as_ref(),
                    cx,
                );
            }
        }
        entity
    }

    /// Create new block entities and assemble child blocks and table runtime state following the stable recursive structure.
    pub(super) fn create_block_from_prepared(
        &mut self,
        node: &PreparedBlockNode,
        cx: &mut Context<Self>,
    ) -> Entity<Block> {
        let children = node
            .children
            .iter()
            .map(|child| self.create_block_from_prepared(child, cx))
            .collect::<Vec<_>>();
        let read_only = self.is_rendered_read_only();
        let revision = Revision::from_u64(self.document.revision());
        let record = node.record.clone();
        let entity = cx.new(|cx| {
            let mut block = Block::with_record(cx, record);
            block.children = children;
            block.set_read_only(read_only);
            block.set_document_revision(revision);
            block
        });
        if node.record.kind == BlockKind::Table {
            let new_table = node.record.table.as_ref();
            if self.tree.is_virtual() {
                self.initialize_virtual_table_runtime(&entity, new_table, cx);
            } else {
                self.reconcile_table_runtime(&entity, None, new_table, cx);
            }
        }
        entity
    }

    /// Virtual tables only create header cells and empty row placeholders: body cells are created on demand by actual render slices,
    /// avoiding materializing all `Entity<Block>`/subscriptions/footnote bindings at once in the first frame for giant tables.
    pub(super) fn initialize_virtual_table_runtime(
        &mut self,
        table_block: &Entity<Block>,
        table: Option<&TableData>,
        cx: &mut Context<Self>,
    ) {
        let Some(table) = table else {
            table_block.update(cx, |block, _cx| block.clear_table_runtime());
            return;
        };
        let columns = table
            .header
            .len()
            .max(table.alignments.len())
            .max(table.rows.iter().map(Vec::len).max().unwrap_or(0))
            .max(1);
        let header = (0..columns)
            .map(|column| {
                let title = table.header.get(column).cloned().unwrap_or_default();
                let alignment = table
                    .alignments
                    .get(column)
                    .copied()
                    .unwrap_or(TableColumnAlignment::Default);
                self.create_virtual_table_cell(
                    table_block,
                    title,
                    TableCellPosition { row: 0, column },
                    alignment,
                    cx,
                )
            })
            .collect();
        let rows = vec![Vec::new(); table.rows.len()];
        table_block.update(cx, |block, _cx| {
            block.set_table_runtime(TableRuntime { header, rows });
        });
    }

    /// Create a single virtual table cell using stable record identity, in one-to-one correspondence with the projection footnote index.
    pub(super) fn create_virtual_table_cell(
        &mut self,
        table_block: &Entity<Block>,
        title: crate::markdown::inline::InlineTextTree,
        position: TableCellPosition,
        alignment: TableColumnAlignment,
        cx: &mut Context<Self>,
    ) -> Entity<Block> {
        let table_record_id = table_block.read(cx).record.id;
        let cell_record_id = crate::tree::virtual_table_cell_id(table_record_id, position);
        let read_only = self.is_rendered_read_only();
        let revision = Revision::from_u64(self.document.revision());
        let cell = cx.new(|cx| {
            let mut block = Block::with_record(cx, BlockRecord::new(BlockKind::Paragraph, title));
            block.record.id = cell_record_id;
            block.set_table_cell_mode(position, alignment);
            block.set_read_only(read_only);
            block.set_document_revision(revision);
            block
        });
        self.table_cells.insert(
            cell.entity_id(),
            TableCellBinding {
                table_block: table_block.clone(),
                cell: cell.clone(),
                position,
            },
        );
        cell
    }
}
