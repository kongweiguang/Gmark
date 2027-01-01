// @author kongweiguang

use super::*;

impl MarkdownView {
    /// Virtual-mode projection installation: only rebuild the logical root baseline and reuse/create entities within a bounded window.
    ///
    /// Non-window roots create no `Entity<Block>`, table cells, or subscriptions, but can still be materialized on demand via projection ranges;
    /// old window entities keep subscriptions, focus, selection, and IME state when they are the same logical root with matching record identity.
    pub(super) fn install_virtual_projection_outcome(
        &mut self,
        outcome: Arc<CachedProjectionOutcome>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.outcome_is_current(&outcome) {
            self.projection_runtime.results_rejected += 1;
            return false;
        }
        let old_entries: HashMap<usize, Entity<Block>> = self
            .tree
            .virtual_materialized_entries()
            .into_iter()
            .collect();
        let had_old_materialized = !old_entries.is_empty();
        let old_pinned = self.pinned_virtual_root_indices(cx);
        let old_window = self.projection_runtime.virtual_window.clone();
        let old_total = self.tree.virtual_logical_root_count();
        let old_ranges: Vec<Option<Range<u64>>> = (0..old_total)
            .map(|ordinal| self.tree.live_root_range_at(ordinal))
            .collect();
        // The table index also covers off-screen roots; save old binding identities and root types first, avoiding loss when the new projection clears bindings.
        let old_virtual_table_roots = self
            .projection_runtime
            .virtual_table_index
            .as_ref()
            .map(|index| {
                let bindings = self.tree.live_root_bindings();
                let mut seen = HashSet::new();
                index
                    .entries
                    .iter()
                    .filter_map(|entry| {
                        if !seen.insert(entry.root_ordinal) {
                            return None;
                        }
                        let binding = bindings.get(entry.root_ordinal)?;
                        Some((
                            entry.root_ordinal,
                            binding.block_id,
                            entry.root_kind.clone(),
                        ))
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let alignment_mutations =
            self.alignment_mutations_for_revision(outcome.projection.revision().get());
        let new_root_ranges = if !old_entries.is_empty() || !old_pinned.is_empty() {
            outcome.projection.root_ranges().unwrap_or_default()
        } else {
            Vec::new()
        };
        let map_old_ordinal = |old_ordinal: usize| -> Option<usize> {
            if new_root_ranges.is_empty() {
                return (old_ordinal < outcome.projection.root_count()).then_some(old_ordinal);
            }
            let old_range = old_ranges.get(old_ordinal)?.clone()?;
            let mapped = map_old_root_range(&old_range, alignment_mutations.as_deref())?;
            let candidate = new_root_ranges
                .partition_point(|range| range.end < mapped.start)
                .min(new_root_ranges.len().saturating_sub(1));
            let range = new_root_ranges.get(candidate)?;
            if range.start <= mapped.start && mapped.start <= range.end {
                return Some(candidate);
            }
            (old_ordinal < new_root_ranges.len()).then_some(old_ordinal)
        };
        let composing_old_index = self.active_ime_composing_root_index(cx);
        if let Some(old_index) = composing_old_index {
            let Some(old_root) = old_entries.get(&old_index) else {
                self.projection_runtime.results_rejected += 1;
                return false;
            };
            let Some(new_index) = map_old_ordinal(old_index) else {
                return false;
            };
            let Some(new_node) = outcome.projection.root_node(new_index) else {
                return false;
            };
            // If the composing root is modified/moved by the remote end into a new node that cannot be equivalence-verified, the entire installation must be rejected first,
            // keeping old entities, IME preedit, focus, and uncommitted selection, resyncing after composition ends.
            if !entity_equivalent_to_node(old_root, &new_node, cx) {
                return false;
            }
        }
        let revision = outcome.projection.revision().get();
        let total = if outcome.projection.root_count() == 0 {
            1
        } else {
            outcome.projection.root_count()
        };
        let window = match old_window.as_ref() {
            Some(old) => {
                let start = old.start.min(total);
                let end = old.end.max(start).min(total);
                start..end
            }
            None => 0..total.min(VIRTUAL_INITIAL_ROOTS),
        };
        // The first virtual installation drops the old entity tree reference; equivalent roots within the window are reused below, and reuse-subscription rebuilding only covers the bounded window.
        let old_table_cells = std::mem::take(&mut self.table_cells);
        self.block_subscriptions.clear();
        self.live_observed_table_cell_count = 0;
        self.tree
            .begin_virtual_projection(Arc::clone(&outcome.projection));
        if !self
            .tree
            .install_virtual_live_root_bindings(outcome.projection.as_ref(), revision)
        {
            self.tree.clear_live_root_bindings();
        }
        // Publish metadata first, ensuring newly materialized roots resolve image/link reference definitions using this projection rather than the old revision.
        self.finish_outcome_metadata(Arc::clone(&outcome));
        self.projection_runtime.entry_root_starts =
            projection_entry_root_starts(outcome.projection.as_ref());
        self.virtual_record_root_index.clear();
        self.rendered_plan_dirty = true;
        self.visible_render_cache_dirty = true;
        // Rebuild the footnote registry from the projection semantic index, keeping virtual mode free of off-screen root entities;
        // it must be published before configure, ensuring newly materialized blocks get complete numbering/jump-back metadata in their first frame.
        self.footnote_registry = self.build_virtual_footnote_registry(cx);
        let mut old_targets: Vec<usize> = old_entries.keys().copied().collect();
        old_targets.extend(old_pinned.iter().copied());
        old_targets.retain(|ordinal| *ordinal < old_total);
        old_targets.sort_unstable();
        old_targets.dedup();
        let mut old_to_new: HashMap<usize, usize> = HashMap::new();
        let mut used_new: HashSet<usize> = HashSet::new();
        let mut targets: Vec<usize> = Vec::new();
        for old_ordinal in &old_targets {
            let Some(new_ordinal) = map_old_ordinal(*old_ordinal) else {
                continue;
            };
            if new_ordinal >= total || !used_new.insert(new_ordinal) {
                continue;
            }
            old_to_new.insert(new_ordinal, *old_ordinal);
            targets.push(new_ordinal);
        }
        if !had_old_materialized {
            // First switching from the complete old tree into virtual mode or opening an empty document: always preheat a bounded head window, never shrinking the first frame to a single root
            // merely because there is only one pinned root, nor falling back to full materialization; old remote active roots still join via pinned single points.
            for ordinal in 0..total.min(VIRTUAL_INITIAL_ROOTS) {
                if used_new.insert(ordinal) {
                    targets.push(ordinal);
                }
            }
        }
        if targets.is_empty() {
            targets.extend(0..total.min(VIRTUAL_INITIAL_ROOTS));
        }
        targets.sort_unstable();
        targets.dedup();
        // Old table roots outside the materialization targets also inherit identity, keeping derived record IDs of nested tables stable.
        for (old_root_ordinal, old_root_block_id, old_root_kind) in old_virtual_table_roots {
            let Some(new_ordinal) = map_old_ordinal(old_root_ordinal) else {
                continue;
            };
            if new_ordinal >= total || !used_new.insert(new_ordinal) {
                continue;
            }
            let Some(new_root_ref) = outcome.projection.root_ref(new_ordinal) else {
                continue;
            };
            let projection = &outcome.projection;
            let root_kind_matches = new_root_ref.node.map_or_else(
                || {
                    projection
                        .root_node(new_ordinal)
                        .is_some_and(|root| root.record.kind == old_root_kind)
                },
                |root| root.record.kind == old_root_kind,
            );
            if !root_kind_matches {
                continue;
            }
            self.tree
                .adopt_virtual_root_identity(new_ordinal, old_root_block_id);
        }
        let mut created = Vec::new();
        let mut reused_existing = Vec::new();
        let mut remapped_entities: HashMap<EntityId, EntityId> = HashMap::new();
        for ordinal in targets {
            let node = if outcome.projection.root_count() == 0 {
                Some(PreparedBlockNode::leaf(BlockRecord::paragraph("")))
            } else {
                outcome.projection.root_node(ordinal)
            };
            let Some(mut node) = node else {
                continue;
            };
            let old_ordinal = old_to_new.get(&ordinal).copied();
            let old_entity: Option<Entity<Block>> =
                old_ordinal.and_then(|old| old_entries.get(&old)).cloned();
            let stabilized_root_id = if let Some(old) = old_entity.as_ref() {
                Some(old.read(cx).record.id)
            } else {
                self.tree
                    .live_root_bindings()
                    .get(ordinal)
                    .map(|binding| uuid::Uuid::from_u128(binding.block_id))
            };
            if let Some(root_id) = stabilized_root_id {
                self.tree
                    .adopt_virtual_root_identity(ordinal, root_id.as_u128());
                crate::tree::assign_virtual_node_ids(&mut node, root_id);
            }
            if let Some(old) = old_entity {
                if entity_equivalent_to_node(&old, &node, cx) {
                    // Equivalent roots keep their original GPUI entity/selection/focus/IME/subscriptions; old record identity is not rewritten.
                    self.tree
                        .install_virtual_materialized_entity(ordinal, old.clone(), cx);
                    self.tree
                        .refresh_virtual_live_binding_from_entity(ordinal, &old, cx);
                    reused_existing.push(old);
                } else {
                    let replacement = self.create_shadow_replacement(&old, &node, cx);
                    let old_id = old.entity_id();
                    let new_id = replacement.entity_id();
                    remapped_entities.insert(old_id, new_id);
                    self.tree
                        .install_virtual_materialized_entity(ordinal, replacement.clone(), cx);
                    self.tree
                        .refresh_virtual_live_binding_from_entity(ordinal, &replacement, cx);
                    self.projection_runtime.virtual_entity_creations = self
                        .projection_runtime
                        .virtual_entity_creations
                        .saturating_add(1);
                    reused_existing.push(replacement);
                }
            } else {
                let entity = self.create_block_from_prepared(&node, cx);
                self.tree
                    .install_virtual_materialized_entity(ordinal, entity.clone(), cx);
                self.tree
                    .refresh_virtual_live_binding_from_entity(ordinal, &entity, cx);
                self.projection_runtime.virtual_entity_creations = self
                    .projection_runtime
                    .virtual_entity_creations
                    .saturating_add(1);
                created.push(entity);
            }
        }
        if !remapped_entities.is_empty() {
            let remap = |id: EntityId| remapped_entities.get(&id).copied().unwrap_or(id);
            let old_active = self.active_block_id;
            if let Some(active) = self.active_block_id.as_mut() {
                *active = remap(*active);
            }
            if let Some(focus) = self.pending_focus_block.as_mut() {
                *focus = remap(*focus);
            }
            if let Some(target) = self.pending_rendered_scroll_target.as_mut() {
                *target = remap(*target);
            }
            if let Some((target, _, _)) = self.pending_rendered_scroll_line_settle.as_mut() {
                *target = remap(*target);
            }
            if let Some(selection) = self.cross_block_selection.as_mut() {
                selection.anchor_block = remap(selection.anchor_block);
                selection.head_block = remap(selection.head_block);
            }
            self.rebind_cross_block_selection_from_stable(cx);
            if old_active.is_some_and(|id| remapped_entities.contains_key(&id))
                && self.pending_focus_block.is_none()
            {
                self.pending_focus_block = self.active_block_id;
            }
        }
        if !reused_existing.is_empty() {
            let reused_ids: HashSet<EntityId> =
                reused_existing.iter().map(Entity::entity_id).collect();
            for (cell_id, binding) in old_table_cells {
                if reused_ids.contains(&binding.table_block.entity_id()) {
                    self.table_cells.insert(cell_id, binding);
                }
            }
        }
        if let Some(old_index) = self.projection_runtime.virtual_table_index.take() {
            self.projection_runtime.previous_virtual_table_keys = Some(old_index.resolved_keys);
        }
        if !reused_existing.is_empty() || !created.is_empty() {
            let mut all = reused_existing;
            all.extend(created.iter().cloned());
            self.configure_virtual_roots_after_materialize(&all, cx);
        }
        self.live_observed_table_cell_count = self.table_cells.len();
        if !self.active_block_identity_is_live() {
            self.active_block_id = self
                .tree
                .visible_blocks()
                .first()
                .map(|visible| visible.entity.entity_id());
        }
        self.projection_runtime.virtual_window = Some(window);
        true
    }

    /// Compatibility entry for synchronous rebuild/centralized projection: publish the shared result first, then validate installation against the current revision.
    pub(in super::super) fn install_projection_result(
        &mut self,
        projection: PreparedProjection,
        stats: Option<ProjectionUpdateStats>,
        dependencies: Option<ProjectionDependencyImpact>,
        apply_tree: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let outcome = Arc::new(CachedProjectionOutcome {
            document_id: projection.document_id(),
            projection: Arc::new(projection),
            stats,
            dependencies,
            full_parse: false,
        });
        if self.outcome_is_current(&outcome) {
            self.document
                .projection_coordinator
                .publish_result(Arc::clone(&outcome));
        }
        self.install_cached_projection_outcome(outcome, apply_tree, cx)
    }

    /// Determine whether to split installation into bounded frame batches: enabled only when an old tree exists and the result is large; first opening stays synchronous and usable.
    pub(super) fn should_stage_projection_install(&self, projection: &PreparedProjection) -> bool {
        !self.tree.root_blocks().is_empty()
            && (projection.region_count() > STAGED_INSTALL_REGION_THRESHOLD
                || projection.snapshot().len() > STAGED_INSTALL_BYTES_THRESHOLD)
    }

    /// Start frame-batch installation of a large background result: process one batch immediately, advance the rest via defer on following frames, keeping the old tree usable in the meantime.
    pub(super) fn start_staged_projection_install(
        &mut self,
        outcome: Arc<CachedProjectionOutcome>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.outcome_is_current(&outcome) {
            return false;
        }
        self.projection_runtime.pending_install = None;
        let projection = outcome.projection.as_ref();
        let (mut refs, mut entry_root_starts) = collect_projection_root_refs(projection);
        if refs.is_empty() {
            let fallback = PreparedBlockNode::leaf(BlockRecord::paragraph(""));
            refs.push(PreparedRootRef {
                nodes: Arc::from(vec![fallback].into_boxed_slice()),
                index: 0,
                span: None,
                entry_index: None,
                produced: 0,
                root_ordinal: 0,
            });
            if let Some(last) = entry_root_starts.last_mut() {
                *last = refs.len();
            }
        }
        // Frame-batch installation only derives lightweight source ranges and does not copy root block text; changed blocks are built in shadow entities,
        // unchanged blocks are aligned by source range and offset chain, forbidding reuse of old entities across insertion gaps.
        let old_roots = self.tree.root_blocks().to_vec();
        let old_ranges = self.tree.live_root_ranges_at_current();
        let target_revision_for_alignment = outcome.projection.revision().get();
        let alignment_mutations =
            self.alignment_mutations_for_revision(target_revision_for_alignment);
        let new_ranges: Vec<Option<Range<u64>>> = refs
            .iter()
            .map(|root| {
                derive_projection_root_range_at(
                    outcome.projection.as_ref(),
                    root.entry_index,
                    root.produced,
                    root.root_ordinal,
                )
            })
            .collect();
        let mapping = align_entity_roots_without_spans(
            &old_roots,
            &refs,
            &old_ranges,
            &new_ranges,
            cx,
            alignment_mutations.as_deref(),
        );
        let anchor = self
            .active_block_id
            .and_then(|active_id| self.tree.root_index_for_entity(active_id))
            .and_then(|old_index| mapping.iter().position(|mapped| *mapped == Some(old_index)))
            .unwrap_or(0);
        let mut order: Vec<usize> = (0..refs.len()).collect();
        if refs.len() > 1 {
            order.sort_by_key(|index| index.abs_diff(anchor));
        }
        let mapped_old: HashSet<usize> = mapping.iter().filter_map(|idx| *idx).collect();
        let mut removed_entities = Vec::new();
        let mut footnote_dirty = false;
        let mut presentation_full = false;
        for (old_index, old_root) in old_roots.iter().enumerate() {
            if mapped_old.contains(&old_index) {
                continue;
            }
            removed_entities.push(old_root.entity_id());
            let block = old_root.read(cx);
            footnote_dirty |= block_touches_footnote(block);
            presentation_full |= matches!(
                block.kind(),
                BlockKind::Heading { .. }
                    | BlockKind::HeadingListItem { .. }
                    | BlockKind::Callout(_)
                    | BlockKind::Table
            ) || block_touches_presentation_descendants(block, cx);
        }
        let slot_count = refs.len();
        let target_revision = outcome.projection.revision().get();
        self.projection_runtime.pending_install = Some(PendingProjectionInstall {
            document_id: outcome.document_id,
            target_revision,
            view_generation: self.projection_runtime.view_generation,
            outcome,
            refs,
            old_roots,
            mapping,
            order,
            next_order: 0,
            slots: vec![None; slot_count],
            entry_root_starts,
            preserve_cache_ids: HashSet::new(),
            replaced_entities: HashMap::new(),
            changed_roots: Vec::new(),
            removed_entities,
            footnote_dirty,
            presentation_full,
            heading_presentation_dirty: false,
        });
        let _ = self.advance_staged_projection_install(cx);
        if self.projection_runtime.pending_install.is_some() {
            self.schedule_next_staged_projection_batch(cx);
        }
        true
    }

    /// Advance the next batch via `defer` on the next frame/effect round, avoiding building the whole tree at once and keeping main-thread usage bounded.
    pub(super) fn schedule_next_staged_projection_batch(&mut self, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = weak.update(cx, |this, cx| {
                if this.projection_runtime.pending_install.is_none() {
                    return;
                }
                this.advance_staged_projection_install(cx);
                let current = this.document.revision();
                if this.projection_runtime.pending_install.is_some() {
                    let blocked = this
                        .projection_runtime
                        .pending_install
                        .as_ref()
                        .is_some_and(|pending| {
                            this.composing_root_conflict(
                                &pending.old_roots,
                                &pending.refs,
                                &pending.mapping,
                                cx,
                            )
                        });
                    if !blocked {
                        this.schedule_next_staged_projection_batch(cx);
                    }
                } else if this.prepared_projection_revision() == Some(current) {
                    this.finish_projection_sync_ui(cx);
                } else if this.pending_live_recovery.is_none() {
                    this.continue_projection_scheduling(cx);
                }
            });
        });
    }

    /// Advance one frame-batch within the 4ms/maximum-32-root-block budget; on completion atomically replace the tree and write projection metadata.
    pub(super) fn advance_staged_projection_install(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(mut pending) = self.projection_runtime.pending_install.take() else {
            return false;
        };
        let still_current = self.document.document_id() == Some(pending.document_id)
            && self.document.revision() == pending.target_revision
            && self.projection_runtime.view_generation == pending.view_generation
            && self.pending_live_recovery.is_none()
            && self.outcome_is_current(&pending.outcome);
        if !still_current {
            self.projection_runtime.results_rejected += 1;
            return false;
        }
        if self.composing_root_conflict(&pending.old_roots, &pending.refs, &pending.mapping, cx) {
            self.projection_runtime.pending_install = Some(pending);
            return true;
        }
        let started = Instant::now();
        let batch_start = pending.next_order;
        while pending.next_order < pending.order.len() {
            if pending.next_order.saturating_sub(batch_start) >= STAGED_INSTALL_ROOTS_PER_BATCH
                || (pending.next_order > batch_start
                    && started.elapsed().as_micros() >= u128::from(PROJECTION_SYNC_BUDGET_US))
            {
                break;
            }
            let new_index = pending.order[pending.next_order];
            if pending.refs[new_index].span.is_none() {
                let derived = match pending.refs[new_index].entry_index {
                    Some(entry_index) => derive_projection_root_span_at(
                        pending.outcome.projection.as_ref(),
                        entry_index,
                        pending.refs[new_index].produced,
                        pending.refs[new_index].root_ordinal,
                    ),
                    None => Some(DerivedRootSpan {
                        range: 0..0,
                        source_hash: crate::tree::live_range::hash_source_text(""),
                    }),
                };
                pending.refs[new_index].span = derived;
            }
            let node = pending.refs[new_index].node().clone();
            let entity = if let Some(old_index) = pending.mapping[new_index] {
                let old_entity = pending.old_roots[old_index].clone();
                if entity_equivalent_to_node(&old_entity, &node, cx) {
                    pending.preserve_cache_ids.insert(old_entity.entity_id());
                    old_entity
                } else {
                    // The frame-batch phase never modifies old tree entities: shadow entities are built first and the tree is atomically swapped on the final batch.
                    let shadow = self.create_shadow_replacement(&old_entity, &node, cx);
                    pending
                        .replaced_entities
                        .insert(old_entity.entity_id(), shadow.entity_id());
                    pending.changed_roots.push(shadow.clone());
                    pending.removed_entities.push(old_entity.entity_id());
                    let old_kind = old_entity.read(cx).kind();
                    pending.footnote_dirty |=
                        node_touches_footnote(&node) || block_touches_footnote(old_entity.read(cx));
                    let old_heading_level = heading_level(&old_kind);
                    let new_heading_level = heading_level(&node.record.kind);
                    let heading_same_level =
                        old_heading_level.is_some() && old_heading_level == new_heading_level;
                    pending.presentation_full |=
                        matches!(&node.record.kind, BlockKind::Callout(_) | BlockKind::Table)
                            || matches!(&old_kind, BlockKind::Callout(_) | BlockKind::Table)
                            || (old_heading_level.is_some() || new_heading_level.is_some())
                                && !heading_same_level
                            || node_touches_presentation_descendants(&node)
                            || block_touches_presentation_descendants(old_entity.read(cx), cx);
                    if heading_same_level {
                        pending.heading_presentation_dirty = true;
                    }
                    shadow
                }
            } else {
                let created = self.create_block_from_prepared(&node, cx);
                pending.changed_roots.push(created.clone());
                pending.footnote_dirty |= node_touches_footnote(&node);
                pending.presentation_full |= matches!(
                    &node.record.kind,
                    BlockKind::Heading { .. }
                        | BlockKind::HeadingListItem { .. }
                        | BlockKind::Callout(_)
                        | BlockKind::Table
                ) || node_touches_presentation_descendants(&node);
                created
            };
            pending.slots[new_index] = Some(entity);
            pending.next_order += 1;
        }
        self.projection_runtime.staged_install_batches += 1;
        if pending.next_order < pending.order.len() {
            self.projection_runtime.pending_install = Some(pending);
            return true;
        }
        let roots = pending.slots.into_iter().collect::<Option<Vec<_>>>();
        let Some(roots) = roots else {
            self.projection_runtime.results_rejected += 1;
            return false;
        };
        for (old_id, new_id) in &pending.replaced_entities {
            if self.active_block_id == Some(*old_id) {
                self.active_block_id = Some(*new_id);
            }
            if self.pending_focus_block == Some(*old_id) {
                self.pending_focus_block = Some(*new_id);
            }
            if self.pending_rendered_scroll_target == Some(*old_id) {
                self.pending_rendered_scroll_target = Some(*new_id);
            }
            // Frame-batch shadow replacement changes entity IDs; if the settle marker still points at an old entity, the next row-level correction
            // would fail to find the target and silently fall back to plain row positioning, so it is remapped here in sync with the jump target.
            if let Some((settle_id, _, _)) = self.pending_rendered_scroll_line_settle.as_mut()
                && *settle_id == *old_id
            {
                *settle_id = *new_id;
            }
        }
        let projection = pending.outcome.projection.as_ref().clone();
        if !self.install_roots_into_tree(
            roots,
            &projection,
            &pending.refs,
            &pending.preserve_cache_ids,
            &pending.changed_roots,
            &pending.removed_entities,
            pending.footnote_dirty,
            pending.presentation_full,
            pending.heading_presentation_dirty,
            cx,
        ) {
            return false;
        }
        self.projection_runtime.entry_root_starts = pending.entry_root_starts;
        self.finish_outcome_metadata(pending.outcome);
        false
    }

    /// Install the PreparedProjection into the block tree: align and reuse old entities, incrementally maintain table runtime state, and preserve view state.
    pub(super) fn install_prepared_projection_into_tree(
        &mut self,
        projection: &PreparedProjection,
        cx: &mut Context<Self>,
    ) -> bool {
        let (mut refs, mut entry_root_starts) = collect_projection_root_refs(projection);
        let mut synthetic_empty = false;
        if refs.is_empty() {
            let fallback = PreparedBlockNode::leaf(BlockRecord::paragraph(""));
            refs.push(PreparedRootRef {
                nodes: Arc::from(vec![fallback].into_boxed_slice()),
                index: 0,
                span: None,
                entry_index: None,
                produced: 0,
                root_ordinal: 0,
            });
            synthetic_empty = true;
            if let Some(last) = entry_root_starts.last_mut() {
                *last = refs.len();
            }
        }
        apply_projection_root_spans(projection, &mut refs, synthetic_empty);
        let old_roots = self.tree.root_blocks().to_vec();
        let old_ranges = self.tree.live_root_ranges_at_current();
        let target_revision = projection.revision().get();
        let alignment_mutations = self.alignment_mutations_for_revision(target_revision);
        let mapping = align_entity_roots(
            &old_roots,
            &refs,
            &old_ranges,
            cx,
            alignment_mutations.as_deref(),
        );
        if self.composing_root_conflict(&old_roots, &refs, &mapping, cx) {
            return false;
        }
        let anchor = self
            .active_block_id
            .and_then(|active_id| self.tree.root_index_for_entity(active_id))
            .and_then(|old_index| mapping.iter().position(|mapped| *mapped == Some(old_index)))
            .unwrap_or(0);
        let mut order: Vec<usize> = (0..refs.len()).collect();
        if refs.len() > 1 {
            // Viewport/active root blocks are aligned and installed first, roots far from the viewport complete afterwards, reducing first-frame visible latency.
            order.sort_by_key(|index| index.abs_diff(anchor));
        }
        let mut slots: Vec<Option<Entity<Block>>> = vec![None; refs.len()];
        let mut preserve_cache_ids = HashSet::new();
        let mut changed_roots = Vec::new();
        let mut footnote_dirty = false;
        let mut presentation_full = false;
        let mut heading_presentation_dirty = false;
        for new_index in order {
            let node = refs[new_index].node().clone();
            let entity = if let Some(old_index) = mapping[new_index] {
                let old_entity = old_roots[old_index].clone();
                if entity_equivalent_to_node(&old_entity, &node, cx) {
                    preserve_cache_ids.insert(old_entity.entity_id());
                    old_entity
                } else {
                    let old_touches_footnote = block_touches_footnote(old_entity.read(cx));
                    let old_kind = old_entity.read(cx).kind();
                    let old_heading_level = heading_level(&old_kind);
                    let new_heading_level = heading_level(&node.record.kind);
                    let heading_same_level =
                        old_heading_level.is_some() && old_heading_level == new_heading_level;
                    self.reconcile_existing_block(&old_entity, &node, cx);
                    changed_roots.push(old_entity.clone());
                    footnote_dirty |= node_touches_footnote(&node) || old_touches_footnote;
                    presentation_full |=
                        matches!(&node.record.kind, BlockKind::Callout(_) | BlockKind::Table)
                            || matches!(&old_kind, BlockKind::Callout(_) | BlockKind::Table)
                            || (old_heading_level.is_some() || new_heading_level.is_some())
                                && !heading_same_level
                            || node_touches_presentation_descendants(&node)
                            || block_touches_presentation_descendants(old_entity.read(cx), cx);
                    if heading_same_level {
                        heading_presentation_dirty = true;
                    }
                    old_entity
                }
            } else {
                let created = self.create_block_from_prepared(&node, cx);
                changed_roots.push(created.clone());
                footnote_dirty |= node_touches_footnote(&node);
                presentation_full |= matches!(
                    &node.record.kind,
                    BlockKind::Heading { .. }
                        | BlockKind::HeadingListItem { .. }
                        | BlockKind::Callout(_)
                        | BlockKind::Table
                ) || node_touches_presentation_descendants(&node);
                created
            };
            slots[new_index] = Some(entity);
        }
        let mapped_old: HashSet<usize> = mapping.iter().filter_map(|idx| *idx).collect();
        let mut removed_entities = Vec::new();
        for (old_index, old_root) in old_roots.iter().enumerate() {
            if mapped_old.contains(&old_index) {
                continue;
            }
            removed_entities.push(old_root.entity_id());
            let block = old_root.read(cx);
            footnote_dirty |= block_touches_footnote(block);
            presentation_full |= matches!(
                block.kind(),
                BlockKind::Heading { .. }
                    | BlockKind::HeadingListItem { .. }
                    | BlockKind::Callout(_)
                    | BlockKind::Table
            ) || block_touches_presentation_descendants(block, cx);
        }
        let Some(roots) = slots.into_iter().collect::<Option<Vec<_>>>() else {
            return false;
        };
        if !self.install_roots_into_tree(
            roots,
            projection,
            &refs,
            &preserve_cache_ids,
            &changed_roots,
            &removed_entities,
            footnote_dirty,
            presentation_full,
            heading_presentation_dirty,
            cx,
        ) {
            return false;
        }
        self.projection_runtime.entry_root_starts = entry_root_starts;
        true
    }
}
