// @author kongweiguang

use super::*;

/// Use the source code lines of the C4 root block to collect headings, without materializing the
/// entire text array. Virtual documents only access the subtrees and nodes in the persistent area
/// tree that may produce headings. Pure paragraph/blank documents can be directly determined as
/// empty at the root summary point, without traversing tens of thousands of roots.
pub(super) fn collect_outline_entries(view: &MarkdownView, cx: &App) -> Vec<CachedOutlineEntry> {
    use crate::view_state::{heading_key_from_normalized, normalized_heading_title};
    if view.tree.is_virtual() {
        let Some(projection) = view.tree.virtual_projection_arc() else {
            return Vec::new();
        };
        let mut heading_counts: HashMap<(u8, String), usize> = HashMap::new();
        let mut entries = Vec::new();
        projection.visit_outline_candidates(&mut |candidate, first_root_ordinal| {
            let Some(nodes) = candidate.node else {
                return;
            };
            for (local_index, root_node) in nodes.iter().enumerate() {
                let ordinal = first_root_ordinal.saturating_add(local_index);
                let root_line = candidate.region.lines.start;
                let root_id = view
                    .tree
                    .live_root_bindings()
                    .get(ordinal)
                    .map(|binding| uuid::Uuid::from_u128(binding.block_id))
                    .unwrap_or(root_node.record.id);
                let mut root_byte_start: Option<usize> = None;
                let mut stack: Vec<(&PreparedBlockNode, uuid::Uuid)> = vec![(root_node, root_id)];
                while let Some((node, node_id)) = stack.pop() {
                    if let Some(level) = node.record.kind.heading_level() {
                        let absolute_lines = projection.node_absolute_source_lines(ordinal, node);
                        let zero_based_line = if let Some(lines) = absolute_lines.as_ref() {
                            lines.start
                        } else {
                            let root_byte_start = *root_byte_start.get_or_insert_with(|| {
                                if nodes.len() <= 1 {
                                    candidate.region.bytes.start
                                } else {
                                    projection
                                        .root_range(ordinal)
                                        .map(|range| range.start as usize)
                                        .unwrap_or(candidate.region.bytes.start)
                                }
                            });
                            view.document
                                .line_for_offset(root_byte_start as u64)
                                .map(|line| line as usize)
                                .unwrap_or(root_line)
                        };
                        let fallback_byte = if absolute_lines.is_some() {
                            if nodes.len() <= 1 {
                                candidate.region.bytes.start
                            } else {
                                projection
                                    .root_range(ordinal)
                                    .map(|range| range.start as usize)
                                    .unwrap_or(candidate.region.bytes.start)
                            }
                        } else {
                            candidate.region.bytes.start
                        };
                        let title = node.record.title.visible_text();
                        let normalized_title = normalized_heading_title(&title);
                        let count = heading_counts
                            .entry((level, normalized_title.clone()))
                            .or_insert(0);
                        let occurrence = *count;
                        *count += 1;
                        let entry_id =
                            heading_key_from_normalized(level, &normalized_title, occurrence);
                        let (source_byte_start, source_byte_end) = view
                            .document
                            .line_range(zero_based_line as u64)
                            .map(|range| (range.start as usize, range.end as usize))
                            .unwrap_or((fallback_byte, fallback_byte));
                        let entity_id = view
                            .tree
                            .block_entity_by_record_id(node_id)
                            .map(|entity| entity.entity_id())
                            .unwrap_or_else(|| EntityId::from(0));
                        entries.push(CachedOutlineEntry {
                            entity_id,
                            record_id: node_id.as_u128(),
                            id: entry_id,
                            title: title.trim().to_owned(),
                            normalized_title,
                            level,
                            source_byte_start,
                            source_byte_end,
                            source_line: zero_based_line.saturating_add(1),
                        });
                    }
                    for (child_index, child) in node.children.iter().enumerate().rev() {
                        let child_id = crate::tree::derived_child_block_id(node_id, child_index);
                        stack.push((child, child_id));
                    }
                }
            }
        });
        return entries;
    }
    let mut entries = Vec::new();
    let mut heading_counts: HashMap<(u8, String), usize> = HashMap::new();
    for visible in view.tree.visible_blocks() {
        let block = visible.entity.read(cx);
        let Some(level) = block.kind().heading_level() else {
            continue;
        };
        let text = block.display_text().to_owned();
        let normalized_title = normalized_heading_title(&text);
        let count = heading_counts
            .entry((level, normalized_title.clone()))
            .or_insert(0);
        let occurrence = *count;
        *count += 1;
        let entry_id = heading_key_from_normalized(level, &normalized_title, occurrence);
        let title = text.trim().to_owned();
        let zero_based_line = view.block_start_line_zero_based(visible.entity.entity_id(), cx);
        let (source_byte_start, source_byte_end) = view
            .document
            .line_range(zero_based_line as u64)
            .map(|range| (range.start as usize, range.end as usize))
            .unwrap_or((0, 0));
        entries.push(CachedOutlineEntry {
            entity_id: visible.entity.entity_id(),
            record_id: block.record.id.as_u128(),
            id: entry_id,
            title,
            normalized_title,
            level,
            source_byte_start,
            source_byte_end,
            source_line: zero_based_line.saturating_add(1),
        });
    }
    entries
}

impl MarkdownView {
    /// Return the count of work done by the derived cache (for regression verification to ensure
    /// that the incremental path indeed skips full-text/tree processing); the number of outline
    /// construction times combines with the delayed construction that occurs during reading,
    /// thereby avoiding hiding the actual amount of work.
    #[must_use]
    pub fn derived_info_metrics(&self) -> DerivedInfoMetrics {
        let mut metrics = self.derived.metrics;
        metrics.outline_rebuilds = metrics
            .outline_rebuilds
            .saturating_add(self.derived.lazy_outline_rebuilds.get());
        metrics
    }

    /// Read the number in the status bar: Directly return when caching is hit; When there are
    /// cross-revisions, if the current snapshot can be proven to be consistent with the consecutive
    /// mutation chain, only the affected rows will be fold and count updated incrementally (without
    /// materializing the entire text), so that the status bar can reflect the revisions in a timely
    /// manner. If there are missing chains or context overflows, the cache will still be retained
    /// and wait for backend validation to avoid returning the entire text during the UI thread
    /// fallback.
    #[must_use]
    pub(in super::super) fn derived_character_count(&self) -> usize {
        let revision = self.document.revision();
        let cached_revision = self.cached_char_count_revision.load(Ordering::Acquire);
        if cached_revision == revision {
            return self.cached_char_count_value.load(Ordering::Relaxed);
        }
        if revision > cached_revision
            && let Some(count) =
                self.try_incremental_cached_character_count(cached_revision, revision)
        {
            self.cached_char_count_value.store(count, Ordering::Relaxed);
            self.cached_char_count_revision
                .store(revision, Ordering::Release);
            self.cached_char_count_recomputes
                .fetch_add(1, Ordering::Relaxed);
            return count;
        }
        self.cached_char_count_value.load(Ordering::Relaxed)
    }

    /// Use the cached old snapshot to perform bounded incremental fold operations on the
    /// continuously changing chain. Only read the affected segments. If the old snapshot does not
    /// match the cached revision, or if the chain is missing or the budget fails, return None and
    /// let the backend handle the validation process.
    pub(super) fn try_incremental_cached_character_count(
        &self,
        cached_revision: u64,
        current_revision: u64,
    ) -> Option<usize> {
        let old_snapshot = self
            .derived
            .last_snapshot
            .as_ref()
            .filter(|snapshot| snapshot.revision().get() == cached_revision)?;
        let current_snapshot = self.document.resident_snapshot()?;
        if current_snapshot.revision().get() != current_revision {
            return None;
        }
        let old_count = self.cached_char_count_value.load(Ordering::Relaxed);
        if cached_revision.checked_add(1) == Some(current_revision) {
            let mutation = self.document.mutation_for_revision(current_revision)?;
            return incremental_grapheme_count(
                old_snapshot,
                &current_snapshot,
                old_count,
                &mutation,
            )
            .ok();
        }
        let chain = self
            .document
            .mutation_chain_for_revisions(cached_revision, current_revision)?;
        incremental_chain_update(old_snapshot, &current_snapshot, old_count, &chain)
            .ok()
            .map(|update| update.count)
    }

    /// Incremental advancement of derived states: For single-step/transitional revisions,
    /// continuous mutation chains are preferentially folded; when the chain is missing or budget
    /// falls back, the system will perform a full count and validate the revision in the
    /// background, avoiding the need to call snapshot.text() for full text reading in the UI
    /// thread.
    pub(in super::super) fn sync_derived_state(&mut self, cx: &mut Context<Self>) {
        let Some(current_snapshot) = self.document.resident_snapshot() else {
            let revision = self.document.revision();
            return self.full_sync_derived(cx, revision, None);
        };
        let current_revision = current_snapshot.revision().get();
        if current_revision < self.derived.revision {
            return self.schedule_derived_background_refresh(current_snapshot, cx);
        }
        if current_revision == self.derived.revision {
            // The outline cache is maintained on an as-needed basis: opening/syncing/spelling the first frame does not require a full rebuild in advance to clear the count.
            return;
        }

        let base_revision = self.derived.revision;
        let Some(old_snapshot) = self
            .derived
            .last_snapshot
            .as_ref()
            .filter(|snapshot| snapshot.revision().get() == base_revision)
            .cloned()
        else {
            return self.schedule_derived_background_refresh(current_snapshot, cx);
        };
        let single_mutation = if base_revision.checked_add(1) == Some(current_revision) {
            self.document.mutation_for_revision(current_revision)
        } else {
            None
        };
        if let Some(mutation) = single_mutation {
            if mutation.edits().is_empty() {
                return self.schedule_derived_background_refresh(current_snapshot, cx);
            }
            let Ok(analysis) = analyze_mutation(&old_snapshot, &current_snapshot, &mutation) else {
                return self.schedule_derived_background_refresh(current_snapshot, cx);
            };
            let Ok(count) = incremental_grapheme_count(
                &old_snapshot,
                &current_snapshot,
                self.derived.char_count,
                &mutation,
            ) else {
                return self.schedule_derived_background_refresh(current_snapshot, cx);
            };
            self.derived.metrics.mutation_batches += 1;
            if analysis.references {
                self.derived.metrics.reference_dependency_changes += 1;
            }
            self.apply_incremental_derived_update(
                current_revision,
                current_snapshot,
                count,
                analysis,
                cx,
            );
            return;
        }

        // When submitting in a double-pane mode, the revision jumps by at least 2. Fold the incremental changes according to the shared continuous mutation chain. Validate in the background when there are missing links.
        if let Some(chain) = self
            .document
            .mutation_chain_for_revisions(base_revision, current_revision)
            && let Ok(update) = incremental_chain_update(
                &old_snapshot,
                &current_snapshot,
                self.derived.char_count,
                &chain,
            )
        {
            self.derived.metrics.mutation_batches += 1;
            if update.analysis.references {
                self.derived.metrics.reference_dependency_changes += 1;
            }
            self.apply_incremental_derived_update(
                current_revision,
                current_snapshot,
                update.count,
                update.analysis,
                cx,
            );
            return;
        }
        self.schedule_derived_background_refresh(current_snapshot, cx);
    }

    /// Synchronously install the validated incremental derived results, and uniformly advance the number of characters, outline displacement/reconstruction, and the dependencies of footnote.
    pub(super) fn apply_incremental_derived_update(
        &mut self,
        current_revision: u64,
        current_snapshot: DocumentSnapshot,
        count: usize,
        analysis: MutationAnalysis,
        cx: &mut Context<Self>,
    ) {
        self.cancel_background_char_count();
        self.derived.char_count = count;
        self.cached_char_count_value.store(count, Ordering::Relaxed);
        self.cached_char_count_revision
            .store(current_revision, Ordering::Release);
        self.derived.metrics.incremental_char_updates += 1;
        let outline_initialized = self.derived.outline_is_initialized();
        if analysis.headings {
            let title_edit_handled = if outline_initialized
                && analysis.heading_title.is_some()
                && let Some((changed_keys, shifted)) = self.derived.apply_outline_title_edit(
                    &analysis,
                    current_revision,
                    current_snapshot.len(),
                ) {
                if shifted {
                    self.derived.metrics.outline_shift_updates += 1;
                }
                let visibility_changed = self.apply_heading_key_updates(&changed_keys, cx);
                if visibility_changed {
                    self.rendered_plan_dirty = true;
                    self.visible_render_cache_dirty = true;
                }
                true
            } else {
                false
            };
            if !title_edit_handled {
                let mut key_updates = Vec::new();
                if outline_initialized {
                    let entries = collect_outline_entries(self, cx);
                    key_updates = self
                        .derived
                        .replace_outline_with_key_migration(entries, current_revision);
                    self.derived.metrics.outline_rebuilds += 1;
                }
                if analysis.heading_title.is_some() {
                    let visibility_changed = self.refresh_visible_heading_presentation(cx);
                    if visibility_changed {
                        self.rendered_plan_dirty = true;
                        self.visible_render_cache_dirty = true;
                    }
                } else {
                    if !key_updates.is_empty() {
                        let _ = self.apply_heading_key_updates(&key_updates, cx);
                    } else if !outline_initialized {
                        // When the outline is not initialized, the fold key still applies to migrating the fold selection before changes in the hierarchy/heading structure.
                        let _ = self.refresh_visible_heading_presentation(cx);
                    }
                    self.apply_presentation_state_to_blocks(cx);
                }
            }
        } else if outline_initialized {
            let shift_failed =
                !analysis.edits.is_empty() && !self.derived.apply_outline_shift(&analysis);
            if shift_failed {
                let outline = collect_outline_entries(self, cx);
                self.derived.store_outline(outline, current_revision);
                self.derived.metrics.outline_rebuilds += 1;
            } else if self.derived.outline_revision() != Some(current_revision) {
                self.derived.set_outline_revision(current_revision);
            }
        }
        if analysis.footnotes {
            self.rebuild_footnote_registry_now(cx);
            self.derived.metrics.footnote_dependency_refreshes += 1;
        } else {
            self.derived.metrics.footnote_skipped_updates += 1;
        }
        self.derived.footnote_due = false;
        self.derived.last_snapshot = Some(current_snapshot);
        self.derived.revision = current_revision;
        if self.find_state.visible {
            self.schedule_pending_find_background(cx);
        }
    }

    /// Cancel the in-transit backend word count validation generation, to prevent late results from overwriting new synchronization/backend derived states.
    pub(super) fn cancel_background_char_count(&mut self) {
        self.derived.char_count_generation = self.derived.char_count_generation.wrapping_add(1);
        self.derived._char_count_task = None;
    }

    /// When there is a chain break/budget rollback, the full-text count should be stored in the
    /// backend and validated according to the document revisions. Keep the old derived cache before
    /// completion to avoid full-text reading by the UI thread, overwriting of expired results by
    /// newly edited content, or repeated triggering of the full-text count.
    pub(super) fn schedule_derived_background_refresh(
        &mut self,
        snapshot: DocumentSnapshot,
        cx: &mut Context<Self>,
    ) {
        let revision = snapshot.revision().get();
        self.derived.char_count_generation = self.derived.char_count_generation.wrapping_add(1);
        let generation = self.derived.char_count_generation;
        let count_snapshot = snapshot.clone();
        let task = cx.spawn(async move |weak, cx| {
            let count = cx
                .background_executor()
                .spawn(async move { count_characters(&count_snapshot.text()) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.derived.char_count_generation != generation
                    || this.document.revision() != revision
                {
                    return;
                }
                this.derived._char_count_task = None;
                this.derived.char_count = count;
                this.cached_char_count_value.store(count, Ordering::Relaxed);
                this.cached_char_count_revision
                    .store(revision, Ordering::Release);
                this.cached_char_count_recomputes
                    .fetch_add(1, Ordering::Relaxed);
                this.derived.metrics.background_char_recomputes += 1;
                this.derived.metrics.mutation_fallbacks += 1;
                if this.derived.outline_is_initialized() {
                    let outline = collect_outline_entries(this, cx);
                    this.derived.store_outline(outline, revision);
                    this.derived.metrics.outline_rebuilds += 1;
                }
                this.rebuild_footnote_registry_now(cx);
                this.derived.footnote_due = false;
                this.derived.revision = revision;
                this.derived.last_snapshot = Some(snapshot);
                if this.find_state.visible {
                    this.schedule_pending_find_background(cx);
                }
                cx.notify();
            });
        });
        self.derived._char_count_task = Some(task);
    }

    /// A one-time complete refresh of the derived version when the revision chain is missing or across multiple revisions; the authoritative text is not modified.
    pub(super) fn full_sync_derived(
        &mut self,
        cx: &mut Context<Self>,
        revision: u64,
        snapshot: Option<&DocumentSnapshot>,
    ) {
        let text = snapshot
            .map(DocumentSnapshot::text)
            .unwrap_or_else(|| self.document.text());
        let count = count_characters(&text);
        self.derived.char_count = count;
        self.cached_char_count_value.store(count, Ordering::Relaxed);
        self.cached_char_count_revision
            .store(revision, Ordering::Release);
        self.cached_char_count_recomputes
            .fetch_add(1, Ordering::Relaxed);
        self.derived.metrics.full_char_recomputes += 1;
        self.derived.metrics.mutation_fallbacks += 1;
        if self.derived.outline_is_initialized() {
            let outline = collect_outline_entries(self, cx);
            self.derived.store_outline(outline, revision);
            self.derived.metrics.outline_rebuilds += 1;
        }
        if self.derived.footnote_due {
            self.rebuild_footnote_registry_now(cx);
            self.derived.metrics.footnote_dependency_refreshes += 1;
        }
        self.derived.footnote_due = false;
        self.derived.revision = revision;
        self.derived.last_snapshot = snapshot.cloned();
        if self.find_state.visible {
            self.schedule_pending_find_background(cx);
        }
    }

    /// The derived cache is updated only when the tree matches the current revision. Wait for the frame installation to complete before proceeding, to avoid overwriting the new revision with the old tree outline.
    pub(in super::super) fn sync_derived_after_tree_ready(&mut self, cx: &mut Context<Self>) {
        if self.prepared_projection_revision() == Some(self.document.revision()) {
            self.sync_derived_state(cx);
            self.refresh_find_after_document_change(cx);
        }
    }

    /// Generate the current outline as needed: Scan only once when actually reading the
    /// contribution, and cache it according to the current version. For any changes or subsequent
    /// reads that have already been loaded, the cache can be reused directly, without re-scans of
    /// the entire tree/logical root.
    pub(in super::super) fn derived_outline_contribution(
        &self,
        cx: &App,
    ) -> gmark_plugin_sdk::OutlineContribution {
        let revision = self.document.revision();
        let needs_build = {
            let cache = self.derived.outline.borrow();
            !cache.initialized || cache.revision != revision
        };
        if needs_build {
            let entries = collect_outline_entries(self, cx);
            self.derived.store_outline(entries, revision);
            self.derived
                .lazy_outline_rebuilds
                .set(self.derived.lazy_outline_rebuilds.get().saturating_add(1));
        }
        let cache = self.derived.outline.borrow();
        contribution_from_entries(&cache.entries, self.active_block_id)
    }

    pub(in super::super) fn clear_spellcheck_derived_cache(&mut self) {
        self.derived.clear_spellcheck_cache();
    }

    pub(in super::super) fn spellcheck_text_already_checked(
        &self,
        entity_id: EntityId,
    ) -> Option<&str> {
        self.derived.spellcheck_checked_text(entity_id)
    }

    pub(in super::super) fn record_spellcheck_checked_text(
        &mut self,
        entity_id: EntityId,
        text: String,
    ) {
        self.derived.record_spellcheck_text(entity_id, text);
    }

    pub(in super::super) fn forget_spellcheck_checked_text(&mut self, entity_id: EntityId) {
        self.derived.forget_spellcheck_text(entity_id);
    }

    pub(in super::super) fn retain_spellcheck_entities(&mut self, visible: &[EntityId]) {
        self.derived.retain_spellcheck_entities(visible);
    }
}

pub(super) fn contribution_from_entries(
    entries: &[CachedOutlineEntry],
    active_block_id: Option<EntityId>,
) -> gmark_plugin_sdk::OutlineContribution {
    let mut contribution_entries = Vec::with_capacity(entries.len());
    let mut active_entry_id = None;
    for entry in entries {
        if active_block_id == Some(entry.entity_id) {
            active_entry_id = Some(SharedString::from(entry.id.clone()));
        }
        contribution_entries.push(gmark_plugin_sdk::OutlineEntryContribution {
            id: SharedString::from(entry.id.clone()),
            title: SharedString::from(entry.title.clone()),
            level: entry.level,
            source_line: entry.source_line,
        });
    }
    gmark_plugin_sdk::OutlineContribution {
        entries: contribution_entries,
        active_entry_id,
    }
}
