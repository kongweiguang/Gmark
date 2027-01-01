// @author kongweiguang

use super::*;

impl MarkdownView {
    /// Materialize viewport and bounded buffer entities by visible logical root range, and release unpinned roots outside the window.
    ///
    /// Called by the main-thread virtual list after the row plan is determined; active roots, IME composition roots, active tables, and pending-recovery
    /// input are all kept alive, while off-screen unloaded regions still treat the immutable projection and authoritative snapshot as the single source of truth.
    pub fn update_virtual_materialization_window(
        &mut self,
        visible_roots: Range<usize>,
        cx: &mut Context<Self>,
    ) -> usize {
        if !self.projection_runtime.virtual_materialization || !self.tree.is_virtual() {
            return 0;
        }
        if self.pending_live_recovery.is_some() {
            return self.tree.virtual_materialized_entries().len();
        }
        let total = self.tree.virtual_logical_root_count();
        let start = visible_roots.start.min(total);
        let end = visible_roots.end.max(start).min(total);
        let keep_start = start.saturating_sub(VIRTUAL_ROOT_OVERDRAW_ROOTS);
        let keep_end = end.saturating_add(VIRTUAL_ROOT_OVERDRAW_ROOTS).min(total);
        let keep = keep_start..keep_end.max(keep_start);
        let pinned = self.pinned_virtual_root_indices(cx);
        self.projection_runtime.virtual_window_updates = self
            .projection_runtime
            .virtual_window_updates
            .saturating_add(1);
        let mut targets: Vec<usize> = keep.clone().collect();
        for ordinal in &pinned {
            if *ordinal < total && !targets.contains(ordinal) {
                targets.push(*ordinal);
            }
        }
        targets.sort_unstable();
        targets.dedup();
        let mut new_entries = Vec::new();
        for ordinal in targets {
            if self.tree.virtual_materialized_root(ordinal).is_some() {
                continue;
            }
            if let Some(entity) = self.create_virtual_root_entity(ordinal, cx) {
                new_entries.push((ordinal, entity));
            }
        }
        if !new_entries.is_empty() {
            let created: Vec<Entity<Block>> = new_entries
                .iter()
                .map(|(_, entity)| entity.clone())
                .collect();
            self.tree
                .install_virtual_materialized_entities_batch(new_entries, cx);
            self.configure_virtual_roots_after_materialize(&created, cx);
        }
        let removed = self
            .tree
            .remove_virtual_materialized_roots(keep.clone(), &pinned, cx);
        if !removed.is_empty() {
            let removed_set: HashSet<EntityId> = removed.iter().copied().collect();
            self.table_cells.retain(|cell_id, binding| {
                !removed_set.contains(&binding.table_block.entity_id())
                    && !removed_set.contains(cell_id)
            });
            self.live_observed_table_cell_count = self.table_cells.len();
            // Off-screen window release only prunes subscriptions without dirtying the logical row plan/fold cache, avoiding per-root full index rebuilds during scrolling.
            let keep_ids: HashSet<EntityId> = self
                .tree
                .visible_blocks()
                .iter()
                .map(|visible| visible.entity.entity_id())
                .chain(
                    self.table_cells
                        .values()
                        .map(|binding| binding.cell.entity_id()),
                )
                .collect();
            self.block_subscriptions
                .retain(|entity_id, _| keep_ids.contains(entity_id));
            self.projection_runtime.virtual_entity_releases = self
                .projection_runtime
                .virtual_entity_releases
                .saturating_add(removed.len() as u64);
        }
        self.projection_runtime.virtual_window = Some(keep);
        self.tree.virtual_materialized_entries().len()
    }

    /// Collect active roots, IME roots, and navigation target roots that must stay alive, preventing off-screen release from interrupting input or focus.
    pub(super) fn pinned_virtual_root_indices(&self, cx: &App) -> HashSet<usize> {
        let mut pinned = HashSet::new();
        let push_entity = |pinned: &mut HashSet<usize>, entity_id: EntityId| {
            if let Some(root_index) = self.tree.root_index_for_entity(entity_id) {
                pinned.insert(root_index);
            }
        };
        if let Some(active) = self.active_block_id {
            push_entity(&mut pinned, active);
            if let Some(binding) = self.table_cells.get(&active) {
                push_entity(&mut pinned, binding.table_block.entity_id());
            }
        }
        if let Some(focus) = self.pending_focus_block {
            push_entity(&mut pinned, focus);
        }
        if let Some(target) = self.pending_rendered_scroll_target {
            push_entity(&mut pinned, target);
        }
        if let Some(selection) = self.cross_block_selection.as_ref() {
            let anchor_entity = self
                .stable_cross_block_selection
                .as_ref()
                .and_then(|s| self.tree.block_entity_by_record_id(s.anchor_record_id))
                .map(|e| e.entity_id())
                .unwrap_or(selection.anchor_block);
            let head_entity = self
                .stable_cross_block_selection
                .as_ref()
                .and_then(|s| self.tree.block_entity_by_record_id(s.head_record_id))
                .map(|e| e.entity_id())
                .unwrap_or(selection.head_block);
            push_entity(&mut pinned, anchor_entity);
            push_entity(&mut pinned, head_entity);
            push_entity(&mut pinned, self.active_block_id.unwrap_or(head_entity));
        }
        if let Some(offset) = self.pending_reading_anchor_source_offset()
            && let Some(line) = self.document.line_for_offset(offset)
            && let Some(root_index) = self.virtual_root_index_for_line(line as usize)
        {
            pinned.insert(root_index);
        }
        for binding in self.table_cells.values() {
            if binding.cell.read(cx).has_ime_composition() {
                push_entity(&mut pinned, binding.table_block.entity_id());
            }
        }
        for (ordinal, entity) in self.tree.virtual_materialized_entries() {
            if entity.read(cx).has_ime_composition() {
                pinned.insert(ordinal);
            }
        }
        pinned
    }

    /// Create a single logical root entity from the immutable projection without immediately attaching it to the tree; the caller mounts in batch to avoid O(N^2) snapshot rebuilds.
    pub(super) fn create_virtual_root_entity(
        &mut self,
        ordinal: usize,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Block>> {
        if let Some(existing) = self.tree.virtual_materialized_root(ordinal) {
            return Some(existing);
        }
        let projection = self.tree.virtual_projection_arc()?;
        let mut node = if projection.root_count() == 0 {
            PreparedBlockNode::leaf(BlockRecord::paragraph(""))
        } else {
            projection.root_node(ordinal)?
        };
        if let Some(binding) = self.tree.live_root_bindings().get(ordinal) {
            let root_id = uuid::Uuid::from_u128(binding.block_id);
            crate::tree::assign_virtual_node_ids(&mut node, root_id);
        }
        self.create_virtual_root_entity_from_node(node, ordinal, cx)
    }

    /// Create an entity from an existing lightweight node and refresh the logical baseline without changing the window snapshot.
    pub(super) fn create_virtual_root_entity_from_node(
        &mut self,
        node: PreparedBlockNode,
        ordinal: usize,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Block>> {
        let entity = self.create_block_from_prepared(&node, cx);
        self.tree
            .refresh_virtual_live_binding_from_entity(ordinal, &entity, cx);
        self.projection_runtime.virtual_entity_creations = self
            .projection_runtime
            .virtual_entity_creations
            .saturating_add(1);
        Some(entity)
    }

    /// Materialize a single logical root on demand and immediately refresh the window snapshot and subscriptions, for jump or targeted-access entry points.
    pub(in super::super) fn materialize_virtual_root_now(
        &mut self,
        ordinal: usize,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Block>> {
        if let Some(existing) = self.tree.virtual_materialized_root(ordinal) {
            return Some(existing);
        }
        let entity = self.create_virtual_root_entity(ordinal, cx)?;
        self.tree
            .install_virtual_materialized_entities_batch(vec![(ordinal, entity.clone())], cx);
        self.configure_virtual_roots_after_materialize(std::slice::from_ref(&entity), cx);
        Some(entity)
    }

    /// Resolve a source line to its logical root ordinal; read-only over projection prefix index and root ranges, creating no entities.
    pub(super) fn virtual_root_index_for_line(&self, zero_based_line: usize) -> Option<usize> {
        if !self.tree.is_virtual() {
            return None;
        }
        let projection = self.prepared_projection.as_ref()?;
        if projection.revision().get() != self.document.revision() {
            return None;
        }
        let entry = projection.entry_for_line(zero_based_line)?;
        let start = *self.projection_runtime.entry_root_starts.get(entry.index)?;
        let end = *self
            .projection_runtime
            .entry_root_starts
            .get(entry.index.saturating_add(1))?;
        if start >= end {
            return None;
        }
        let ordinal = if end - start <= 1 {
            start
        } else {
            let line_byte = self
                .document
                .line_range(zero_based_line as u64)
                .map(|range| range.start)
                .unwrap_or(0);
            projection
                .root_ranges()
                .and_then(|ranges| {
                    ranges.get(start..end).and_then(|slice| {
                        slice
                            .iter()
                            .position(|range| line_byte >= range.start && line_byte <= range.end)
                            .map(|offset| start + offset)
                    })
                })
                .unwrap_or(start)
        };
        (ordinal < self.tree.virtual_logical_root_count()).then_some(ordinal)
    }

    /// Materialize on demand the logical root containing a single source line; shared by GoToLine, find jumps, and outline/preview jumps.
    pub(in super::super) fn ensure_virtual_root_for_source_line(
        &mut self,
        zero_based_line: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.tree.is_virtual() {
            return true;
        }
        let Some(ordinal) = self.virtual_root_index_for_line(zero_based_line) else {
            return false;
        };
        self.materialize_virtual_root_now(ordinal, cx).is_some()
    }

    /// Resolve the virtual row of a programmatic scroll target not yet applied; lets the materialization window and table slices cover the target ahead of time in the same frame.
    pub(super) fn pending_virtual_scroll_row(
        &self,
        plan: &super::super::virtual_rows::VirtualRowPlan,
        plan_len: usize,
        cx: &App,
    ) -> Option<usize> {
        let target_entity = self.pending_rendered_scroll_target?;
        self.pending_rendered_scroll_source_line
            .and_then(|line| self.rendered_slice_row_for_source_line(target_entity, line, cx))
            .or_else(|| {
                self.tree
                    .block_entity_by_id(target_entity)
                    .map(|block| self.row_block_id_for_entity(&block, cx).entity_id)
                    .and_then(|key| plan.row_index_for_entity(key))
            })
            .or_else(|| {
                self.focused_virtual_row(plan, Some(target_entity), cx)
                    .map(|(row, _)| row)
            })
            .filter(|row| *row < plan_len)
    }

    /// Before a render frame, locate the required root range from ListState viewport/rendered rows and the current plan, materializing only the viewport plus a bounded buffer.
    pub(in super::super) fn sync_virtual_materialization_for_render(
        &mut self,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.tree.is_virtual() || self.pending_live_recovery.is_some() {
            return false;
        }
        let plan = self.rendered_virtual.plan();
        let plan_len = plan.len();
        if plan_len == 0 {
            return false;
        }
        let mut viewport = self.rendered_virtual.viewport_row_range(cx);
        // Programmatic jump targets are written into ListState only late in rendering; expand the materialization window by target rows ahead of time,
        // avoiding ListState backfill crossing unloaded rows after first-frame materialization against the old viewport and pulling the scroll anchor back to the top.
        if let Some(row) = self.pending_virtual_scroll_row(plan, plan_len, cx) {
            viewport = row..row.saturating_add(1);
        }
        let mut row_indices: Vec<usize> = Vec::new();
        // Extend the visible rows up/down by a fixed-row buffer, ensuring nearby rows already have entities when ListState
        // fills the viewport upward/downward, so unloaded placeholder rows never pull the scroll anchor back to the document start.
        const VIEWPORT_ROW_BUFFER: usize = 32;
        if viewport.start < viewport.end {
            let start = viewport
                .start
                .saturating_sub(VIEWPORT_ROW_BUFFER)
                .min(plan_len);
            let end = viewport
                .end
                .saturating_add(VIEWPORT_ROW_BUFFER)
                .min(plan_len);
            row_indices.extend(start..end);
        } else {
            // ListState layout has not completed on the first frame: only preheat bounded head rows.
            row_indices.extend(0..plan_len.min(VIEWPORT_ROW_BUFFER));
        }
        // Compute the continuous window strictly from real viewport rows; remote roots for focus/jump/IME/selection only stay alive via pinned single points,
        // and off-screen rendered rows must not be included in min/max, otherwise scrolling to the end after editing the first section degenerates into full 0..N materialization.
        row_indices.retain(|row| *row < plan_len);
        row_indices.sort_unstable();
        row_indices.dedup();
        if row_indices.is_empty() {
            row_indices.extend(0..plan_len.min(32));
        }
        let mut min_root = usize::MAX;
        let mut max_root = 0usize;
        let mut found_root = false;
        let plan = self.rendered_virtual.plan();
        for row_index in row_indices {
            let Some(row) = plan.rows().get(row_index) else {
                continue;
            };
            for id in row.body.block_ids() {
                if let Some(&root_index) = self.virtual_record_root_index.get(&id.record_id) {
                    min_root = min_root.min(root_index);
                    max_root = max_root.max(root_index);
                    found_root = true;
                }
            }
        }
        let total = self.tree.virtual_logical_root_count();
        let visible = if found_root {
            min_root..max_root.saturating_add(1).min(total)
        } else {
            0..total.min(VIRTUAL_INITIAL_ROOTS)
        };
        self.update_virtual_materialization_window(visible, cx);
        true
    }

    /// When a structural command fires, explicitly materialize all logical roots on demand and switch back to the complete existing tree, then hand off to the original structural transaction.
    pub(in super::super) fn ensure_full_tree_for_structural_command(
        &mut self,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.tree.is_virtual() {
            return true;
        }
        if self.pending_live_recovery.is_some() {
            return false;
        }
        let projection = match self.tree.virtual_projection_arc() {
            Some(projection) => projection,
            None => return false,
        };
        let total = self.tree.virtual_logical_root_count();
        let mut new_entries = Vec::new();
        for ordinal in 0..total {
            if self.tree.virtual_materialized_root(ordinal).is_some() {
                continue;
            }
            let mut node = if projection.root_count() == 0 {
                PreparedBlockNode::leaf(BlockRecord::paragraph(""))
            } else {
                match projection.root_node(ordinal) {
                    Some(node) => node,
                    None => continue,
                }
            };
            if let Some(binding) = self.tree.live_root_bindings().get(ordinal) {
                let root_id = uuid::Uuid::from_u128(binding.block_id);
                crate::tree::assign_virtual_node_ids(&mut node, root_id);
            }
            if let Some(entity) = self.create_virtual_root_entity_from_node(node, ordinal, cx) {
                new_entries.push((ordinal, entity));
            }
        }
        if !new_entries.is_empty() {
            let created: Vec<Entity<Block>> = new_entries
                .iter()
                .map(|(_, entity)| entity.clone())
                .collect();
            self.tree
                .install_virtual_materialized_entities_batch(new_entries, cx);
            self.configure_virtual_roots_after_materialize(&created, cx);
        }
        self.expand_all_virtual_table_runtimes(cx);
        if !self.tree.exit_virtual_to_legacy_full(cx) {
            return false;
        }
        self.projection_runtime.virtual_materialization = false;
        self.projection_runtime.force_virtual = false;
        self.projection_runtime.virtual_window = None;
        self.virtual_record_root_index.clear();
        self.rendered_plan_dirty = true;
        self.visible_render_cache_dirty = true;
        self.apply_presentation_state_to_blocks(cx);
        self.resubscribe_blocks(cx);
        true
    }

    /// Refresh runtime context and bounded-window subscriptions for newly materialized roots, keeping read-only/revision/table cells consistent.
    pub(super) fn configure_virtual_roots_after_materialize(
        &mut self,
        created: &[Entity<Block>],
        cx: &mut Context<Self>,
    ) {
        let saved_plan_dirty = self.rendered_plan_dirty;
        let saved_cache_dirty = self.visible_render_cache_dirty;
        let (image_defs, link_defs) = self
            .prepared_projection
            .as_ref()
            .map(|projection| {
                (
                    Arc::new(projection.image_reference_definitions().clone()),
                    Arc::new(projection.link_reference_definitions().clone()),
                )
            })
            .unwrap_or_else(|| {
                (
                    Arc::new(ImageReferenceDefinitions::default()),
                    Arc::new(LinkReferenceDefinitions::default()),
                )
            });
        let base_dir = self
            .file_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(std::path::Path::to_path_buf);
        let read_only = self.is_rendered_read_only();
        let revision = Revision::from_u64(self.document.revision());
        let footnote_registry = Arc::clone(&self.footnote_registry);
        for root in created {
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
        self.resubscribe_blocks_incremental(&[], created, cx);
        if !self.active_block_identity_is_live() {
            self.active_block_id = self
                .tree
                .visible_blocks()
                .first()
                .map(|visible| visible.entity.entity_id());
        }
        // Migrate fold state by old keys first, then run the full display sync; prevents newly materialized/replaced heading blocks
        // from hitting the default unfolded state under new keys during the full sync and losing their original fold selection.
        let _ = self.refresh_visible_heading_presentation(cx);
        self.apply_presentation_state_to_blocks(cx);
        // Entity-window hydration alone does not change logical structure/folding; restore the frame-ahead dirty flag to avoid scrolling triggering full row cache rebuilds.
        if self.tree.is_virtual() {
            self.rendered_plan_dirty = saved_plan_dirty;
            self.visible_render_cache_dirty = saved_cache_dirty;
        }
    }

    /// Determine whether the active block identity still corresponds to an interactive entity: table cells are held by the `table_cells` reverse index and are
    /// not in the root/child block tree; querying only `tree.block_entity_by_id` would misjudge cells still valid after virtual installation
    /// as invalid and revert to the first visible root, breaking subsequent caret/selection and shortcut ownership. It also requires the owning table
    /// to still be in the current tree, avoiding dangling cell identities left behind by replaced tables.
    pub(super) fn active_block_identity_is_live(&self) -> bool {
        let Some(active_id) = self.active_block_id else {
            return false;
        };
        self.tree.block_entity_by_id(active_id).is_some()
            || self.table_cells.get(&active_id).is_some_and(|binding| {
                self.tree
                    .block_entity_by_id(binding.table_block.entity_id())
                    .is_some()
            })
    }

    /// Increment the view generation and cancel this view tasks/frame-batch installation, releasing the document-level execution slot it holds.
    pub(in super::super) fn cancel_projection_tasks(&mut self) {
        let had_task = self.projection_runtime.task.take().is_some()
            || self.projection_runtime.owned_job_generation.is_some()
            || self.projection_runtime.pending_install.is_some();
        if let Some(generation) = self.projection_runtime.owned_job_generation.take() {
            self.document.projection_coordinator.abandon_job(generation);
        }
        self.projection_runtime.pending_install = None;
        self.projection_runtime.view_generation = self
            .projection_runtime
            .view_generation
            .wrapping_add(1)
            .max(1);
        if had_task {
            self.projection_runtime.tasks_cancelled += 1;
        }
    }

    /// After a local transaction commits, synchronously advance the PreparedProjection; only updates projection metadata without rebuilding the already-updated block tree.
    pub(in super::super) fn update_prepared_projection_after_local_commit(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        if self.pending_live_recovery.is_some() {
            return;
        }
        let Some(document_id) = self.document.document_id() else {
            return;
        };
        let Some(snapshot) = self.document.resident_snapshot() else {
            return;
        };
        let target_revision = snapshot.revision().get();
        // When a local edit occurs while frame-batch installation is unfinished: the old tree does not yet contain external changes, so the old pending task must be dropped and
        // reinstalled with apply_tree=true after this commit, avoiding prepared metadata and tree being half-new half-old.
        let had_pending_install = self.projection_runtime.pending_install.take().is_some();
        let previous = self.prepared_projection.clone();
        if previous
            .as_ref()
            .is_some_and(|projection| projection.revision().get() == target_revision)
        {
            return;
        }
        if let Some(outcome) = self
            .document
            .projection_coordinator
            .cached_for_revision(document_id, target_revision)
            && self.install_cached_projection_outcome(outcome, had_pending_install, cx)
        {
            return;
        }
        let base_revision = previous
            .as_ref()
            .map(|projection| projection.revision().get())
            .unwrap_or(target_revision);
        let mutation = if previous.is_some() && target_revision == base_revision.saturating_add(1) {
            self.document.mutation_for_revision(target_revision)
        } else {
            None
        };

        let mutation_span = mutation.as_ref().map_or(0, mutation_span_bytes);
        let incremental_denied = previous.is_some()
            && mutation.is_some()
            && !self
                .projection_runtime
                .can_run_sync_incremental(mutation_span);
        if let (Some(prev), Some(mutation)) = (previous.as_ref(), mutation.as_ref())
            && !incremental_denied
        {
            let started = Instant::now();
            let result = PreparedProjection::try_update_incremental(
                prev,
                ProjectionUpdateRequest {
                    document_id,
                    base_revision: Revision::from_u64(base_revision),
                    snapshot: &snapshot,
                    mutation,
                    budget: sync_incremental_budget(),
                },
            );
            let elapsed_us = started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
            self.projection_runtime
                .record_sync_incremental(elapsed_us, mutation_span);
            if let Ok(ProjectionUpdate::Applied {
                projection,
                stats,
                dependencies,
            }) = result
            {
                self.projection_runtime.sync_updates += 1;
                self.publish_and_install_projection(
                    *projection,
                    Some(stats),
                    Some(dependencies),
                    false,
                    had_pending_install,
                    cx,
                );
                return;
            }
            self.projection_runtime.fallback_full_parses += 1;
        }

        // High-cost partial updates exceeding the actual estimated 4ms budget do not retry whole-document parsing on the UI thread; they are handed directly to the background.
        if !incremental_denied && snapshot.len() <= SYNC_FULL_PARSE_MAX_BYTES {
            let started = Instant::now();
            let projection = PreparedProjection::from_snapshot(document_id, snapshot);
            self.projection_runtime.last_parse_duration_us =
                started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
            self.projection_runtime.fallback_full_parses += 1;
            self.publish_and_install_projection(
                projection,
                None,
                None,
                true,
                had_pending_install,
                cx,
            );
            return;
        }

        let force_full = previous.is_none() || mutation.is_none();
        self.schedule_projection_background(
            document_id,
            target_revision,
            base_revision,
            previous,
            mutation,
            snapshot,
            force_full,
            had_pending_install,
            cx,
        );
    }
}
