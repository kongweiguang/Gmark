// @author kongweiguang

use super::*;

impl MarkdownView {
    /// Refresh the projection from the current authoritative snapshot; small changes/small documents install synchronously, large changes or budget overflows schedule background tasks.
    pub(in super::super) fn refresh_projection_from_shared(
        &mut self,
        force_full: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.pending_live_recovery.is_some() {
            return false;
        }
        let Some(document_id) = self.document.document_id() else {
            return false;
        };
        let Some(snapshot) = self.document.resident_snapshot() else {
            return false;
        };
        let target_revision = snapshot.revision().get();
        let previous = self.prepared_projection.clone();
        if !force_full
            && previous
                .as_ref()
                .is_some_and(|projection| projection.revision().get() == target_revision)
        {
            return false;
        }
        if let Some(outcome) = self
            .document
            .projection_coordinator
            .cached_for_revision(document_id, target_revision)
        {
            if self.install_cached_projection_outcome(outcome, true, cx) {
                return true;
            }
            return false;
        }
        let base_revision = previous
            .as_ref()
            .map(|projection| projection.revision().get())
            .unwrap_or(target_revision);
        let mutation = if !force_full
            && previous.is_some()
            && target_revision == base_revision.saturating_add(1)
        {
            self.document.mutation_for_revision(target_revision)
        } else {
            None
        };

        let mutation_span = mutation.as_ref().map_or(0, mutation_span_bytes);
        let incremental_denied = !force_full
            && previous.is_some()
            && mutation.is_some()
            && !self
                .projection_runtime
                .can_run_sync_incremental(mutation_span);
        if !force_full
            && !incremental_denied
            && let (Some(prev), Some(mutation)) = (previous.as_ref(), mutation.as_ref())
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
            match result {
                Ok(ProjectionUpdate::Applied {
                    projection,
                    stats,
                    dependencies,
                }) => {
                    self.projection_runtime.sync_updates += 1;
                    if self.publish_and_install_projection(
                        *projection,
                        Some(stats),
                        Some(dependencies),
                        false,
                        true,
                        cx,
                    ) {
                        return true;
                    }
                    return false;
                }
                Ok(ProjectionUpdate::Fallback(_)) | Err(_) => {
                    self.projection_runtime.fallback_full_parses += 1;
                }
            }
        }

        // Partial updates rejected by the budget skip the UI full-document fallback and are uniformly handled in the background against the latest snapshot.
        if !incremental_denied && snapshot.len() <= SYNC_FULL_PARSE_MAX_BYTES {
            let started = Instant::now();
            let projection = PreparedProjection::from_snapshot(document_id, snapshot.clone());
            self.projection_runtime.last_parse_duration_us =
                started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
            self.projection_runtime.fallback_full_parses += 1;
            if self.publish_and_install_projection(projection, None, None, true, true, cx) {
                return true;
            }
            return false;
        }

        let force_full = force_full || previous.is_none() || mutation.is_none();
        self.wake_shared_sync();
        self.schedule_projection_background(
            document_id,
            target_revision,
            base_revision,
            previous,
            mutation,
            snapshot,
            force_full,
            true,
            cx,
        );
        true
    }

    /// After the shared mutation log lags and resubscribes, notify views to atomically resynchronize; each view consumes the epoch independently.
    pub(in super::super) fn poll_live_mutation_resync(&mut self, cx: &mut Context<Self>) -> bool {
        let epoch = self.document.mutation_resync_epoch();
        if epoch == self.live_mutation_resync_epoch {
            return false;
        }
        self.live_mutation_resync_epoch = epoch;
        self.resync_after_subscription_lag(self.document.revision(), cx);
        true
    }

    /// After a subscription lag, atomically resynchronize from the new snapshot: cancel old tasks and pending work, forcing the projection to be rebuilt from the authoritative snapshot.
    pub(in super::super) fn resync_after_subscription_lag(
        &mut self,
        snapshot_revision: u64,
        cx: &mut Context<Self>,
    ) {
        self.cancel_projection_tasks();
        let current = self.document.revision();
        if snapshot_revision > current {
            return;
        }
        self.last_observed_revision = current;
        self.encoding_read_only_locked =
            gmark_application::workflows::EncodingConversionGate::requires_confirmation(
                &self.document.encoding(),
            );
        let accepted = self.refresh_projection_from_shared(true, cx);
        // Projection alignment refreshes the shared mutation log; consume the epoch already observed this round,
        // avoiding the same resubscription round triggering another whole-document resync on the next polling frame.
        self.live_mutation_resync_epoch = self.document.mutation_resync_epoch();
        if accepted
            && self
                .prepared_projection
                .as_ref()
                .is_some_and(|projection| projection.revision().get() == current)
        {
            self.finish_projection_sync_ui(cx);
        } else {
            // For large documents or unfinished frame-batch installations, log scheduling must also resume immediately;
            // the post-lag save/recovery barrier cannot be delayed until projection installation succeeds.
            self.schedule_recovery_persist(cx);
            cx.notify();
        }
    }

    /// Schedule or reuse the document-level background projection; the coordinator guarantees global single execution and single latest pending task for the same document.
    // Reason: render or edit callbacks borrow inputs and context separately; parameters are removed once folded into the shared request type.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn schedule_projection_background(
        &mut self,
        document_id: DocumentId,
        target_revision: u64,
        base_revision: u64,
        previous: Option<PreparedProjection>,
        mutation: Option<DocumentMutationMap>,
        snapshot: DocumentSnapshot,
        force_full: bool,
        apply_tree: bool,
        cx: &mut Context<Self>,
    ) {
        if self.pending_live_recovery.is_some() {
            return;
        }
        if let Some(outcome) = self
            .document
            .projection_coordinator
            .cached_for_revision(document_id, target_revision)
        {
            let _ = self.install_cached_projection_outcome(outcome, apply_tree, cx);
            return;
        }
        let request = self.document.projection_coordinator.request_job(
            document_id,
            target_revision,
            force_full,
        );
        let task_generation = match request {
            super::super::projection_coordinator::CoordinatorRequest::Cached(outcome) => {
                let _ = self.install_cached_projection_outcome(outcome, apply_tree, cx);
                return;
            }
            super::super::projection_coordinator::CoordinatorRequest::Waiting => return,
            super::super::projection_coordinator::CoordinatorRequest::Start(generation) => {
                generation
            }
        };
        let meta = ProjectionJobMeta {
            document_id,
            view_generation: self.projection_runtime.view_generation,
            task_generation,
            target_revision,
            apply_tree,
        };
        self.projection_runtime.owned_job_generation = Some(task_generation);
        let request = ProjectionJobRequest {
            document_id,
            base_revision,
            snapshot,
            mutation,
            previous,
            force_full,
        };
        let finish_meta = meta;
        let coordinator = Arc::clone(&self.document.projection_coordinator);
        let task = cx.spawn(async move |weak, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { compute_projection_job(request) })
                .await;
            let outcome = Arc::new(outcome);
            let coordinator_accepted =
                coordinator.complete_job(task_generation, Arc::clone(&outcome));
            let _ = weak.update(cx, |this, cx| {
                this.finish_projection_job(finish_meta, coordinator_accepted, outcome, cx);
            });
        });
        self.projection_runtime.task = Some(task);
    }

    /// Background task completion callback: each view independently validates document identity/view generation/current revision before installing the shared result.
    pub(super) fn finish_projection_job(
        &mut self,
        meta: ProjectionJobMeta,
        coordinator_accepted: bool,
        outcome: Arc<CachedProjectionOutcome>,
        cx: &mut Context<Self>,
    ) {
        if self.projection_runtime.owned_job_generation == Some(meta.task_generation) {
            self.projection_runtime.owned_job_generation = None;
            self.projection_runtime.task = None;
        }
        let current_doc_id = self.document.document_id();
        let current_revision = self.document.revision();
        let accepted = coordinator_accepted
            && current_doc_id == Some(meta.document_id)
            && outcome.document_id == meta.document_id
            && outcome.projection.document_id() == meta.document_id
            && outcome.projection.revision().get() == meta.target_revision
            && self.projection_runtime.view_generation == meta.view_generation
            && current_revision == meta.target_revision
            && self.pending_live_recovery.is_none();
        if !accepted {
            self.projection_runtime.results_rejected += 1;
            self.continue_projection_scheduling(cx);
            return;
        }
        if outcome.full_parse {
            self.projection_runtime.fallback_full_parses += 1;
        }
        let installed = self.install_cached_projection_outcome(outcome, meta.apply_tree, cx);
        if installed {
            // After the background result completes, restore one span-limited incremental probe, avoiding a single slow sample permanently locking out the single-character fast path.
            self.projection_runtime.sync_incremental_probe_ready = true;
        }
        if !installed {
            self.projection_runtime.results_rejected += 1;
        } else if meta.apply_tree
            && self.projection_runtime.pending_install.is_none()
            && current_revision == self.document.revision()
            && self.prepared_projection_revision() == Some(current_revision)
        {
            self.finish_projection_sync_ui(cx);
        }
        self.continue_projection_scheduling(cx);
    }

    /// After the current task ends, install the shared result or start the document-level latest pending task; if another view is executing, keep waiting for the shared result.
    pub(super) fn continue_projection_scheduling(&mut self, cx: &mut Context<Self>) {
        if self.pending_live_recovery.is_some() {
            return;
        }
        let Some(document_id) = self.document.document_id() else {
            return;
        };
        let current_revision = self.document.revision();
        if self.prepared_projection_revision() != Some(current_revision)
            && self.projection_runtime.pending_install.is_none()
            && let Some(outcome) = self
                .document
                .projection_coordinator
                .cached_for_revision(document_id, current_revision)
            && self.install_cached_projection_outcome(outcome, true, cx)
        {
            if self.projection_runtime.pending_install.is_none()
                && self.prepared_projection_revision() == Some(current_revision)
            {
                self.finish_projection_sync_ui(cx);
            }
            return;
        }
        if self.projection_runtime.pending_install.is_none()
            && self.prepared_projection_revision() != Some(current_revision)
            && self
                .document
                .projection_coordinator
                .cached_for_revision(document_id, current_revision)
                .is_some()
        {
            // The result for the current revision is cached but cannot be installed yet (e.g., during IME composition); wait for the user to finish input and retry without restarting the task.
            return;
        }
        if self.projection_runtime.owned_job_generation.is_some()
            || self.projection_runtime.task.is_some()
            || self.document.projection_coordinator.active_job_count() > 0
        {
            return;
        }
        let pending = self
            .document
            .projection_coordinator
            .pending_for(document_id);
        let behind = self.prepared_projection_revision() != Some(current_revision);
        if pending.is_none() && !behind {
            return;
        }
        let force_full = pending
            .map(|pending| pending.force_full || pending.target_revision != current_revision)
            .unwrap_or(false);
        self.force_start_projection_background(force_full, true, cx);
    }

    pub(super) fn force_start_projection_background(
        &mut self,
        force_full: bool,
        apply_tree: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(document_id) = self.document.document_id() else {
            return;
        };
        let Some(snapshot) = self.document.resident_snapshot() else {
            return;
        };
        let target_revision = snapshot.revision().get();
        let previous = self.prepared_projection.clone();
        let base_revision = previous
            .as_ref()
            .map(|projection| projection.revision().get())
            .unwrap_or(target_revision);
        let mutation = if !force_full
            && previous.is_some()
            && target_revision == base_revision.saturating_add(1)
        {
            self.document.mutation_for_revision(target_revision)
        } else {
            None
        };
        let force_full = force_full || mutation.is_none();
        self.schedule_projection_background(
            document_id,
            target_revision,
            base_revision,
            previous,
            mutation,
            snapshot,
            force_full,
            apply_tree,
            cx,
        );
    }

    /// Publish the synchronous result and install from the shared cache; only effective for the current document/current revision/with no pending recovery.
    pub(in super::super) fn publish_and_install_projection(
        &mut self,
        projection: PreparedProjection,
        stats: Option<ProjectionUpdateStats>,
        dependencies: Option<ProjectionDependencyImpact>,
        full_parse: bool,
        apply_tree: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let outcome = Arc::new(CachedProjectionOutcome {
            document_id: projection.document_id(),
            projection: Arc::new(projection),
            stats,
            dependencies,
            full_parse,
        });
        if self.outcome_is_current(&outcome) {
            self.document
                .projection_coordinator
                .publish_result(Arc::clone(&outcome));
        }
        self.install_cached_projection_outcome(outcome, apply_tree, cx)
    }

    /// Validate the shared immutable result and install: virtual mode builds only finite-window entities, normal mode continues frame-batch/synchronous alignment.
    pub(in super::super) fn install_cached_projection_outcome(
        &mut self,
        outcome: Arc<CachedProjectionOutcome>,
        apply_tree: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.outcome_is_current(&outcome) {
            self.projection_runtime.results_rejected += 1;
            return false;
        }
        if apply_tree {
            self.cancel_pending_sticky_header_jump();
            self.cancel_pending_table_navigation_verify();
            self.active_sticky_table
                .set(super::super::sticky_table_header::ActiveStickyTableState::default());
            self.table_frame_state.borrow_mut().clear();
        }
        if apply_tree && self.should_virtualize_projection(&outcome.projection) {
            self.projection_runtime.pending_install = None;
            return self.install_virtual_projection_outcome(outcome, cx);
        }
        if let Some(pending) = self.projection_runtime.pending_install.as_ref() {
            let same_target = pending.document_id == outcome.document_id
                && pending.target_revision == outcome.projection.revision().get()
                && pending.view_generation == self.projection_runtime.view_generation;
            if same_target {
                return true;
            }
            self.projection_runtime.pending_install = None;
        }
        if apply_tree
            && self.should_stage_projection_install(&outcome.projection)
            && self.start_staged_projection_install(outcome.clone(), cx)
        {
            return true;
        }
        self.finish_cached_outcome_install(outcome, apply_tree, cx)
    }

    /// Minimal validation before installing a shared result: identity, current authoritative revision, and the pending-recovery gate must all match.
    pub(super) fn outcome_is_current(&self, outcome: &CachedProjectionOutcome) -> bool {
        let Some(current_doc_id) = self.document.document_id() else {
            return false;
        };
        outcome.document_id == current_doc_id
            && outcome.projection.document_id() == current_doc_id
            && outcome.projection.revision().get() == self.document.revision()
            && self.pending_live_recovery.is_none()
    }

    /// Complete synchronous installation of a small result; large results are already taken over by the frame-batch path, and here projection metadata is only written when the tree can be safely replaced.
    pub(super) fn finish_cached_outcome_install(
        &mut self,
        outcome: Arc<CachedProjectionOutcome>,
        apply_tree: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.outcome_is_current(&outcome) {
            self.projection_runtime.results_rejected += 1;
            return false;
        }
        if apply_tree && self.should_virtualize_projection(&outcome.projection) {
            return self.install_virtual_projection_outcome(outcome, cx);
        }
        if apply_tree && !self.install_prepared_projection_into_tree(&outcome.projection, cx) {
            return false;
        }
        self.finish_outcome_metadata(outcome);
        true
    }

    /// Locate the root block containing the block currently in IME composition input; unchanged root blocks may still be installed, and installation is deferred only when that root block semantics changed.
    pub(super) fn active_ime_composing_root_index(&self, cx: &App) -> Option<usize> {
        let active_id = self.active_block_id?;
        let (composing, anchor_entity_id) =
            if let Some(entity) = self.tree.block_entity_by_id(active_id) {
                (entity.read(cx).has_ime_composition(), entity.entity_id())
            } else {
                let binding = self.table_cells.get(&active_id)?;
                (
                    binding.cell.read(cx).has_ime_composition(),
                    binding.table_block.entity_id(),
                )
            };
        if !composing {
            return None;
        }
        self.tree
            .root_index_for_entity(anchor_entity_id)
            .or_else(|| self.tree.root_index_for_entity(active_id))
    }

    /// If the root block containing the composition input block changed/disappeared in the new projection, defer the entire installation to avoid overwriting uncommitted composition text.
    pub(super) fn composing_root_conflict(
        &self,
        old_roots: &[Entity<Block>],
        refs: &[PreparedRootRef],
        mapping: &[Option<usize>],
        cx: &App,
    ) -> bool {
        let Some(old_index) = self.active_ime_composing_root_index(cx) else {
            return false;
        };
        let Some(old_root) = old_roots.get(old_index) else {
            return false;
        };
        let Some(new_index) = mapping.iter().position(|mapped| *mapped == Some(old_index)) else {
            return true;
        };
        let Some(new_root) = refs.get(new_index) else {
            return true;
        };
        !entity_equivalent_to_node(old_root, new_root.node(), cx)
    }

    /// After a local commit relocates to a new revision containing sibling-view edits, immediately install the latest projection synchronously:
    /// avoids leaving a new frame-batch pending task that would make the next continuous input still build on the old tree baseline and enter pending recovery.
    pub(in super::super) fn rebuild_projection_from_document_synchronously(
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
        self.cancel_projection_tasks();
        let target_revision = snapshot.revision().get();
        let outcome = if let Some(outcome) = self
            .document
            .projection_coordinator
            .cached_for_revision(document_id, target_revision)
        {
            outcome
        } else {
            let started = Instant::now();
            let projection = PreparedProjection::from_snapshot(document_id, snapshot);
            self.projection_runtime.last_parse_duration_us =
                started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
            self.projection_runtime.fallback_full_parses += 1;
            let outcome = Arc::new(CachedProjectionOutcome {
                document_id,
                projection: Arc::new(projection),
                stats: None,
                dependencies: None,
                full_parse: true,
            });
            if self.outcome_is_current(&outcome) {
                self.document
                    .projection_coordinator
                    .publish_result(Arc::clone(&outcome));
            }
            outcome
        };
        let _ = self.finish_cached_outcome_install(outcome, true, cx);
    }

    /// Projection metadata is separated from tree replacement so frame batches can commit all at once after completion, avoiding exposing half a tree mid-way.
    pub(super) fn finish_outcome_metadata(&mut self, outcome: Arc<CachedProjectionOutcome>) {
        self.projection_runtime.installs += 1;
        self.projection_runtime.last_stats = outcome.stats;
        if let Some(dependencies) = outcome.dependencies {
            self.projection_runtime.last_dependencies = dependencies;
        }
        if self.tree.is_virtual() {
            self.tree
                .set_virtual_projection(Arc::clone(&outcome.projection));
        }
        self.prepared_projection = Some(outcome.projection.as_ref().clone());
    }
}
