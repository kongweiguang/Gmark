// @author kongweiguang

//! Live block tree commit orchestration: normal input goes through root-block range transactions, structural changes go through grouped replacement, failures enter pending-recovery input.
//!
//! Views only serialize affected top-level root blocks; root block source ranges and revision numbers come from the baseline of the complete projection installation.
//! Stale revisions or unprovable ownership never rewrite the authoritative body; the visible tree and pending payload are preserved until retry succeeds or
//! the copy-backup readback verifies consistent, after which the authoritative projection is restored.

use std::ops::Range;

use gpui::{ClipboardItem, Context, Entity, SharedString};

use crate::blocks::Block;
use crate::projection::{
    PreparedProjection, ProjectionBudget, ProjectionUpdate, ProjectionUpdateRequest,
};
use gmark_document::DocumentSnapshot as ResidentDocumentSnapshot;
use gmark_document_core::DocumentMutationMap;

use crate::tree::DocumentTree;
use crate::tree::live_range::{
    LiveEditPlan, LiveRootBaseline, LiveRootUpdate, LiveSourceText, map_live_range_through_chain,
    plan_root_edits, plan_structural_edits, root_update_unchanged,
};

use super::context_menu::clipboard_paste::PastedImageFile;
use super::{MarkdownView, MarkdownViewEvent};

/// When committing content on a stale revision, map the baseline range along the continuous mutation chain to the current snapshot to read the original text.
struct RelocatedLiveSource<'a> {
    snapshot: &'a ResidentDocumentSnapshot,
    chain: &'a [DocumentMutationMap],
}

impl LiveSourceText for RelocatedLiveSource<'_> {
    fn source_range(&self, range: Range<u64>) -> Option<String> {
        let mapped = map_live_range_through_chain(&range, self.chain)?;
        let start = usize::try_from(mapped.start).ok()?;
        let end = usize::try_from(mapped.end).ok()?;
        self.snapshot.text_for_range(start..end).ok()
    }
}

/// Pending-recovery input of a single view that has not yet entered the authoritative body.
pub(crate) struct PendingLiveRecovery {
    pub base_revision: u64,
    pub reason: String,
    pub edits: Vec<LiveEditPlan>,
    pub visible_markdown: String,
    /// Guard for newly created files held by the pending-recovery state after this image paste commit fails; successful retry keeps references,
    /// cancellation or copy recovery cleans up safely within the boundaries of actual references or fingerprints in the authoritative body/backup text.
    pub owned_images: Vec<PastedImageFile>,
}

impl PendingLiveRecovery {
    /// After a successful commit the visible tree has become the authoritative body, so asset references must be kept: disarm all image cleanup guards.
    fn release_owned_images(&mut self) {
        for file in &mut self.owned_images {
            file.disarm();
        }
    }

    /// Only disarm image guards still referenced by the given text; unreferenced ones stay armed and are deleted by Drop after confirming
    /// "created by this task with unchanged bytes", avoiding deleting backup links or user-modified files.
    fn retain_referenced_images(&mut self, text: &str) {
        for file in &mut self.owned_images {
            file.retain_if_referenced_by(text);
        }
    }

    /// Stash image guards before the whole-tree fallback retry, avoiding premature cleanup of files that may still be committed when clearing pending-recovery fields.
    fn take_owned_images(&mut self) -> Vec<PastedImageFile> {
        std::mem::take(&mut self.owned_images)
    }

    /// When the whole-tree fallback retry fails again, reattach the original image guards to the new pending-recovery input.
    fn restore_owned_images(&mut self, images: Vec<PastedImageFile>) {
        self.owned_images = images;
    }
}

impl MarkdownView {
    /// Return whether the current view has Live pending-recovery input not yet committed or backed up.
    #[must_use]
    pub fn has_pending_recovery_input(&self) -> bool {
        self.pending_live_recovery.is_some()
            || self
                .document
                .live_recovery
                .view_is_pending(self.document.view_id())
    }

    /// Return the pending-recovery reason (also visible when any view within the shared document scope has pending recovery).
    #[must_use]
    pub fn pending_recovery_error(&self) -> Option<String> {
        self.pending_live_recovery
            .as_ref()
            .map(|pending| pending.reason.clone())
            .or_else(|| {
                self.document
                    .live_recovery
                    .view_reason(self.document.view_id())
            })
            .or_else(|| self.document.live_recovery.any_reason())
    }

    /// Generate the recovery copy payload: authoritative full text first, uncommitted visible Live content and pending edits after.
    ///
    /// Preserve the authoritative body in full first, avoiding users receiving only partial fragments they cannot manually reconcile; the payload is only used for clipboard backup,
    /// is never written back to shared history, and never serves as input for derived projections.
    #[must_use]
    pub fn pending_recovery_backup_text(&self) -> Option<String> {
        let pending = self.pending_live_recovery.as_ref()?;
        let authoritative = self.document.text();
        let edits = if pending.edits.is_empty() {
            String::from("<!-- no verified range edits: structural mapping could not be proven -->")
        } else {
            pending
                .edits
                .iter()
                .map(|edit| {
                    format!(
                        "<!-- edit {}..{} -->\n{}",
                        edit.edit_range.start, edit.edit_range.end, edit.replacement
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        Some(format!(
            "<!-- GMark Live recovery backup -->\n<!-- authoritative document -->\n{authoritative}\n<!-- uncommitted visible content -->\n{}\n<!-- pending edits -->\n{edits}\n",
            pending.visible_markdown
        ))
    }

    /// Copy the backup to clipboard and verify by readback in the same action; only a consistent readback clears pending-recovery state and restores the authoritative projection.
    ///
    /// On readback failure keep the pending-recovery state, avoiding users losing text not yet in shared history; after successful cleanup, reschedule recovery log writes
    /// against the current authoritative body, avoiding missing log entries for existing dirty edits whose debounce was cancelled during pending recovery.
    pub fn backup_pending_recovery_to_clipboard(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(backup) = self.pending_recovery_backup_text() else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(backup.clone()));
        let readback = cx.read_from_clipboard().and_then(|item| item.text());
        if readback.as_deref() != Some(backup.as_str()) {
            let reason = "clipboard backup readback mismatch; pending live input kept".to_owned();
            if let Some(pending) = self.pending_live_recovery.as_mut() {
                pending.reason = reason.clone();
            }
            self.document.mark_live_recovery_pending(reason.clone());
            self.error = Some(SharedString::from(reason));
            cx.notify();
            return false;
        }
        self.clear_pending_live_recovery_after_backup(&backup);
        self.last_observed_revision = self.document.revision();
        self.sync_source_surface_from_shared(cx);
        self.rebuild_projection_from_document(cx);
        self.refresh_footnote_registry(cx);
        self.sync_derived_after_tree_ready(cx);
        // Backup restores the authoritative projection rather than the pending visible content; scheduling decides by current dirty/discarded state
        // whether to rewrite logs, clean up stale logs, or ignore already-discarded documents, never resurrecting cleaned content.
        self.schedule_recovery_persist(cx);
        self.bump_accessibility_revision();
        cx.notify();
        true
    }

    /// Compatibility entry: same copy-backup semantics as [`Self::backup_pending_recovery_to_clipboard`].
    pub fn copy_pending_recovery_backup(&mut self, cx: &mut Context<Self>) -> bool {
        self.backup_pending_recovery_to_clipboard(cx)
    }

    /// Retry the uncommitted Live payload; writes to the authoritative body and history only when the current snapshot is verifiable or uniquely relocatable.
    /// After successfully clearing pending-recovery state, if the whole-tree commit produced no new revision yet the authoritative body is still dirty, recovery logging must also be rescheduled.
    pub fn retry_pending_recovery_commit(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(pending) = self.pending_live_recovery.as_ref() else {
            return false;
        };
        let base_revision = pending.base_revision;
        let edits = pending.edits.clone();
        if edits.is_empty() {
            if self.document.revision() != base_revision {
                return false;
            }
            let revision_before_commit = self.document.revision();
            let owned_images = self
                .pending_live_recovery
                .as_mut()
                .map(PendingLiveRecovery::take_owned_images)
                .unwrap_or_default();
            // Clear pending-recovery fields first so the whole-tree fallback can rebuild and commit; image guards are stashed locally and reattached on failure.
            self.reset_pending_live_recovery_state();
            self.commit_live_tree_change(cx);
            if let Some(pending) = self.pending_live_recovery.as_mut() {
                pending.restore_owned_images(owned_images);
                return false;
            }
            for mut file in owned_images {
                file.disarm();
            }
            if self.document.revision() == revision_before_commit {
                // A whole-tree commit producing no actual diff does not go through commit finalization; if the authoritative body is still dirty,
                // recovery logging must be rescheduled here, avoiding missing log entries for existing authoritative edits when clearing pending-recovery state.
                self.schedule_recovery_persist(cx);
            }
            return true;
        }
        match self.document.commit_live_edits(base_revision, &edits, true) {
            Ok(Some((revision, _))) => {
                self.clear_pending_live_recovery_fields();
                self.finish_live_commit_rebuilt(revision.0, cx);
                true
            }
            Ok(None) => false,
            Err(error) => {
                self.refresh_pending_failure_reason(error.to_string(), cx);
                false
            }
        }
    }

    /// Commit current block tree changes to the shared document; normal content edits only handle the affected root block range.
    pub(super) fn commit_live_tree_change(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        let Some(base_revision) = self.tree.live_baseline_revision() else {
            self.commit_live_tree_full_fallback(cx);
            return;
        };
        let root_count = self.tree.root_count();
        let baseline_len = self.tree.live_root_bindings().len();
        if baseline_len == 0 {
            self.commit_live_tree_full_fallback(cx);
            return;
        }
        let metadata_dirty = self.tree.metadata_rebuilt_since_binding();
        if self.tree.is_virtual() && metadata_dirty {
            // Structural commands changed the virtual window root sequence; freeze commits until the integrating side reconstructs the full root order from the latest projection,
            // entering the pending-recovery gate with authoritative full text + current window recoverable content, never overwriting the body with a partial window.
            let reason = "virtual structural live edit requires rematerialized root window";
            self.cancel_projection_tasks();
            let visible_markdown =
                DocumentTree::markdown_text_for_roots(self.tree.root_blocks(), cx);
            let owned_images = self
                .pending_live_recovery
                .as_mut()
                .map(PendingLiveRecovery::take_owned_images)
                .unwrap_or_default();
            self.pending_live_recovery = Some(PendingLiveRecovery {
                base_revision,
                reason: reason.to_owned(),
                edits: Vec::new(),
                visible_markdown,
                owned_images,
            });
            self.document.mark_live_recovery_pending(reason.to_owned());
            self.error = Some(SharedString::from(reason));
            cx.notify();
            return;
        }
        let identities_match = if self.tree.is_virtual() {
            // Virtual mode only materializes window entities, and logical root identity is maintained by lightweight bindings; normal edits go directly through the active root range transaction.
            !metadata_dirty && baseline_len == root_count
        } else if !metadata_dirty && baseline_len == root_count {
            true
        } else {
            baseline_len == root_count
                && self
                    .tree
                    .root_blocks()
                    .iter()
                    .zip(self.tree.live_root_bindings().iter())
                    .all(|(root, binding)| root.read(cx).record.id.as_u128() == binding.block_id)
        };
        if identities_match {
            self.commit_selected_root_changes(base_revision, cx);
        } else {
            self.commit_structural_root_changes(base_revision, cx);
        }
    }

    /// Virtual-mode partial structural transaction: only replace the target logical root range in the authoritative snapshot with the serialized result of local entities,
    /// then rebuild the bounded window with incremental projection, avoiding upgrading the whole entity tree for Enter/merge/multi-line paste.
    pub(super) fn commit_virtual_local_root_replacement(
        &mut self,
        old_ordinals: Range<usize>,
        new_roots: &[Entity<Block>],
        focus_source_byte: Option<u64>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.pending_live_recovery.is_some() || old_ordinals.is_empty() {
            return false;
        }
        let Some(base_revision) = self.tree.live_baseline_revision() else {
            return false;
        };
        let Some(snapshot) = self.document.resident_snapshot() else {
            return false;
        };
        if snapshot.revision().get() != base_revision {
            return false;
        }
        let first = old_ordinals.start;
        let last = old_ordinals.end.saturating_sub(1);
        let Some(start_range) = self.tree.live_root_range_at(first) else {
            return false;
        };
        let Some(end_range) = self.tree.live_root_range_at(last) else {
            return false;
        };
        let Some(root_block_id) = self
            .tree
            .live_root_bindings()
            .get(first)
            .map(|binding| binding.block_id)
        else {
            return false;
        };
        let (Ok(start), Ok(end)) = (
            usize::try_from(start_range.start),
            usize::try_from(end_range.end),
        ) else {
            return false;
        };
        if end < start || end > snapshot.len() {
            return false;
        }
        let Ok(old_slice) = snapshot.text_for_range(start..end) else {
            return false;
        };
        let replacement = DocumentTree::markdown_text_for_roots(new_roots, cx);
        if replacement == old_slice {
            return true;
        }
        let edit = LiveEditPlan {
            root_block_id,
            root_range: start as u64..end as u64,
            root_expected_source: old_slice.clone(),
            edit_range: start as u64..end as u64,
            expected_source: old_slice,
            replacement,
        };
        match self
            .document
            .commit_live_edits(base_revision, std::slice::from_ref(&edit), false)
        {
            Ok(Some((revision, _))) => {
                self.clear_pending_live_recovery_fields();
                self.last_observed_revision = revision.0;
                let refreshed = self.refresh_projection_from_shared(false, cx);
                if !refreshed || self.prepared_projection_revision() != Some(revision.0) {
                    self.cancel_projection_tasks();
                    let installed = if let (Some(document_id), Some(previous), Some(snapshot)) = (
                        self.document.document_id(),
                        self.prepared_projection.clone(),
                        self.document.resident_snapshot(),
                    ) && let Some(mutation) =
                        self.document.mutation_for_revision(revision.0)
                    {
                        let result = PreparedProjection::try_update_incremental(
                            &previous,
                            ProjectionUpdateRequest {
                                document_id,
                                base_revision: previous.revision(),
                                snapshot: &snapshot,
                                mutation: &mutation,
                                budget: ProjectionBudget::default(),
                            },
                        );
                        if let Ok(ProjectionUpdate::Applied {
                            projection,
                            stats,
                            dependencies,
                        }) = result
                        {
                            self.publish_and_install_projection(
                                *projection,
                                Some(stats),
                                Some(dependencies),
                                false,
                                true,
                                cx,
                            )
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if !installed && self.prepared_projection_revision() != Some(revision.0) {
                        self.rebuild_projection_from_document_synchronously(cx);
                    }
                }
                if let Some(offset) = focus_source_byte {
                    let clamped = offset.min(self.document.len());
                    let line = self.document.line_for_offset(clamped).unwrap_or(0) as usize;
                    self.jump_to_source_line(line, None, cx);
                    if let Some(entity_id) = self.block_entity_for_source_line(line, cx) {
                        self.pending_focus_block = Some(entity_id);
                        self.pending_rendered_scroll_target = Some(entity_id);
                        self.pending_rendered_scroll_source_line = Some(line);
                        self.sync_live_cursor_and_selection(cx);
                    }
                }
                self.finish_live_commit_success(revision.0, cx);
                true
            }
            Ok(None) => false,
            Err(error) => {
                self.enter_pending_live_recovery(base_revision, error.to_string(), vec![edit], cx);
                false
            }
        }
    }
}

impl MarkdownView {
    /// When the root identity sequence is unchanged, only refresh and serialize the active root block; neither clones the baseline list nor scans all root text.
    /// During pending recovery, if the plan is empty the payload is abandoned, but recovery log scheduling is still preserved for existing authoritative dirty edits.
    fn commit_selected_root_changes(&mut self, base_revision: u64, cx: &mut Context<Self>) {
        let pending = self.pending_live_recovery.is_some();
        let mut indices = Vec::new();
        if pending {
            // When already in pending-recovery state, refresh the confirmed payload against the complete visible tree; recovery paths may scan all roots.
            indices.extend(0..self.tree.root_count());
        } else if let Some(index) = self.active_root_index(cx) {
            indices.push(index);
        }
        if indices.is_empty() {
            indices.extend(0..self.tree.root_count());
        }
        indices.sort_unstable();
        indices.dedup();

        let Some(snapshot) = self.document.resident_snapshot() else {
            self.enter_pending_live_recovery(
                base_revision,
                "live range transaction requires a resident snapshot".to_owned(),
                Vec::new(),
                cx,
            );
            return;
        };
        let chain = if snapshot.revision().get() == base_revision {
            Vec::new()
        } else {
            match self
                .document
                .mutation_chain_for_revisions(base_revision, snapshot.revision().get())
            {
                Some(chain) => chain,
                None => {
                    self.enter_pending_live_recovery(
                        base_revision,
                        "stale revision mutation chain is unavailable".to_owned(),
                        Vec::new(),
                        cx,
                    );
                    return;
                }
            }
        };
        let source = RelocatedLiveSource {
            snapshot: &snapshot,
            chain: &chain,
        };
        let mut baselines = Vec::with_capacity(indices.len());
        let mut updates = Vec::with_capacity(indices.len());
        for &index in &indices {
            let Some(baseline) = self.tree.live_root_baseline_at_current(index) else {
                self.enter_pending_live_recovery(
                    base_revision,
                    "live root mapping could not be verified".to_owned(),
                    Vec::new(),
                    cx,
                );
                return;
            };
            let Some(update) = self.tree.refresh_root_update_at(index, cx) else {
                self.enter_pending_live_recovery(
                    base_revision,
                    "live root update could not be refreshed".to_owned(),
                    Vec::new(),
                    cx,
                );
                return;
            };
            baselines.push(baseline);
            updates.push(update);
        }
        let mut edits = match plan_root_edits(&source, &baselines, &updates) {
            Ok(edits) => edits,
            Err(()) => {
                self.enter_pending_live_recovery(
                    base_revision,
                    "live root mapping could not be verified".to_owned(),
                    Vec::new(),
                    cx,
                );
                return;
            }
        };
        // Structural commands may not update active_block_id; candidate root blocks are filtered with an O(1) metadata fingerprint
        // only when metadata is rebuilt or table cell counts change; normal input never scans all root text.
        if edits.is_empty() && self.pending_live_recovery.is_none() {
            let metadata_probe = self.tree.metadata_rebuilt_since_binding()
                || self.table_cells.len() != self.live_observed_table_cell_count;
            if metadata_probe {
                let mut probe_indices = Vec::new();
                for index in 0..self.tree.root_count() {
                    let Some(baseline_tag) = self.tree.live_root_meta_tag_at(index) else {
                        continue;
                    };
                    let Some(current_tag) = self.tree.root_meta_tag_at(index, cx) else {
                        continue;
                    };
                    if baseline_tag != current_tag {
                        probe_indices.push(index);
                    }
                }
                if !probe_indices.is_empty() {
                    indices = probe_indices;
                    baselines.clear();
                    updates.clear();
                    for &index in &indices {
                        let Some(baseline) = self.tree.live_root_baseline_at_current(index) else {
                            self.enter_pending_live_recovery(
                                base_revision,
                                "live root mapping could not be verified".to_owned(),
                                Vec::new(),
                                cx,
                            );
                            return;
                        };
                        let Some(update) = self.tree.refresh_root_update_at(index, cx) else {
                            continue;
                        };
                        baselines.push(baseline);
                        updates.push(update);
                    }
                    match plan_root_edits(&source, &baselines, &updates) {
                        Ok(found) => edits = found,
                        Err(()) => {
                            self.enter_pending_live_recovery(
                                base_revision,
                                "live root mapping could not be verified".to_owned(),
                                Vec::new(),
                                cx,
                            );
                            return;
                        }
                    }
                }
            }
            self.tree.clear_live_metadata_rebuilt();
            self.live_observed_table_cell_count = self.table_cells.len();
        }
        if edits.is_empty() {
            if pending {
                self.clear_pending_live_recovery_after_abandon();
                // After a diffless payload is abandoned, existing authoritative dirty edits must still return to recovery log scheduling,
                // otherwise clearing the pending-recovery gate also cancels the debounce task and misses log writes.
                self.schedule_recovery_persist(cx);
                cx.notify();
            }
            return;
        }
        match self.document.commit_live_edits(base_revision, &edits, true) {
            Ok(Some((revision, _))) => {
                let relocated = revision.0 != base_revision.saturating_add(1);
                self.clear_pending_live_recovery_fields();
                if relocated {
                    // After successful stale-revision relocation, the authoritative body may contain other edits from sibling views, so the projection must be rebuilt to correct
                    // ownership of all root blocks; the shifted ranges of the old baseline must not be reused.
                    self.finish_live_commit_rebuilt(revision.0, cx);
                } else {
                    if !self
                        .tree
                        .apply_live_root_edits_incremental(&indices, &updates, &edits, revision.0)
                    {
                        self.tree.clear_live_root_bindings();
                    }
                    self.finish_live_commit_success(revision.0, cx);
                }
            }
            Ok(None) => {}
            Err(error) => {
                self.enter_pending_live_recovery(base_revision, error.to_string(), edits, cx);
            }
        }
    }

    /// When the root identity sequence changed, only build a synthetic snapshot plan edit for the local range; unchanged root blocks are neither cloned nor serialized,
    /// and after successful commit bindings are replaced in place while subsequent ranges are shifted by the total byte offset.
    fn commit_structural_root_changes(&mut self, base_revision: u64, cx: &mut Context<Self>) {
        let Some(snapshot) = self.document.resident_snapshot() else {
            self.enter_pending_live_recovery(
                base_revision,
                "structural live edit requires a resident snapshot".to_owned(),
                Vec::new(),
                cx,
            );
            return;
        };
        if snapshot.revision().get() != base_revision {
            self.enter_pending_live_recovery(
                base_revision,
                "stale revision while applying structural live edit".to_owned(),
                Vec::new(),
                cx,
            );
            return;
        }
        if !self.tree.metadata_rebuilt_since_binding() {
            self.tree.rebuild_metadata_and_snapshot(cx);
        }
        let old_len = self.tree.live_root_bindings().len();
        if old_len == 0 || self.tree.live_baseline_revision() != Some(base_revision) {
            self.commit_live_tree_full_fallback(cx);
            return;
        }
        let new_roots = self.tree.root_blocks().to_vec();
        let new_len = new_roots.len();
        let old_ids: Vec<u128> = self
            .tree
            .live_root_bindings()
            .iter()
            .map(|binding| binding.block_id)
            .collect();
        let new_ids: Vec<u128> = new_roots
            .iter()
            .map(|root| root.read(cx).record.id.as_u128())
            .collect();
        let mut prefix = 0usize;
        while prefix < old_len && prefix < new_len && old_ids[prefix] == new_ids[prefix] {
            prefix += 1;
        }
        let mut suffix = 0usize;
        while suffix < old_len.saturating_sub(prefix)
            && suffix < new_len.saturating_sub(prefix)
            && old_ids[old_len - 1 - suffix] == new_ids[new_len - 1 - suffix]
        {
            suffix += 1;
        }
        let mut old_start = prefix;
        let mut old_end = old_len - suffix;
        let mut new_start = prefix;
        let mut new_end = new_len - suffix;
        let mut left_update: Option<LiveRootUpdate> = None;
        let mut right_update: Option<LiveRootUpdate> = None;
        // Adjacent roots may change content with structural operations (e.g., Enter splitting/Backspace merging); include them in the local range,
        // keeping genuinely unchanged anchors on both sides so separator edits only land within the minimal range.
        while old_start > 0 && new_start > 0 {
            let update = DocumentTree::live_root_update_for_entity(&new_roots[new_start - 1], cx);
            let old = self.tree.live_root_bindings().get(old_start - 1);
            if old.is_some_and(|old| {
                old.block_id == update.block_id && root_update_unchanged(old, &update)
            }) {
                left_update = Some(update);
                break;
            }
            old_start -= 1;
            new_start -= 1;
        }
        while old_end < old_len && new_end < new_len {
            let update = DocumentTree::live_root_update_for_entity(&new_roots[new_end], cx);
            let old = self.tree.live_root_bindings().get(old_end);
            if old.is_some_and(|old| {
                old.block_id == update.block_id && root_update_unchanged(old, &update)
            }) {
                right_update = Some(update);
                break;
            }
            old_end += 1;
            new_end += 1;
        }
        let left_anchor = if old_start > 0 && new_start > 0 { 1 } else { 0 };
        let right_anchor = if old_end < old_len && new_end < new_len {
            1
        } else {
            0
        };
        let syn_old_start = old_start.saturating_sub(left_anchor);
        let syn_old_end = old_end.saturating_add(right_anchor).min(old_len);
        let syn_new_start = new_start.saturating_sub(left_anchor);
        let syn_new_end = new_end.saturating_add(right_anchor).min(new_len);
        let mut old_baselines = Vec::new();
        for index in syn_old_start..syn_old_end {
            let Some(baseline) = self.tree.live_root_baseline_at_current(index) else {
                self.commit_live_tree_full_fallback(cx);
                return;
            };
            old_baselines.push(baseline);
        }
        let (Some(first), Some(last)) = (old_baselines.first(), old_baselines.last()) else {
            self.commit_live_tree_full_fallback(cx);
            return;
        };
        let origin = first.range.start;
        let end_byte = last.range.end;
        if end_byte < origin {
            self.commit_live_tree_full_fallback(cx);
            return;
        }
        let Ok(start_usize) = usize::try_from(origin) else {
            self.commit_live_tree_full_fallback(cx);
            return;
        };
        let Ok(end_usize) = usize::try_from(end_byte) else {
            self.commit_live_tree_full_fallback(cx);
            return;
        };
        if end_usize.saturating_sub(start_usize) > 256 * 1024 {
            self.commit_live_tree_full_fallback(cx);
            return;
        }
        let Ok(old_slice) = snapshot.text_for_range(start_usize..end_usize) else {
            self.commit_live_tree_full_fallback(cx);
            return;
        };
        let synthetic_baseline: Vec<LiveRootBaseline> = old_baselines
            .into_iter()
            .map(|mut baseline| {
                baseline.range = baseline.range.start.saturating_sub(origin)
                    ..baseline.range.end.saturating_sub(origin);
                baseline
            })
            .collect();
        let mut synthetic_updates = Vec::with_capacity(syn_new_end - syn_new_start);
        for (offset, root) in new_roots[syn_new_start..syn_new_end].iter().enumerate() {
            let index = syn_new_start + offset;
            let update = if left_anchor == 1 && index + 1 == new_start {
                left_update
                    .clone()
                    .unwrap_or_else(|| DocumentTree::live_root_update_for_entity(root, cx))
            } else if right_anchor == 1 && index == new_end {
                right_update
                    .clone()
                    .unwrap_or_else(|| DocumentTree::live_root_update_for_entity(root, cx))
            } else {
                DocumentTree::live_root_update_for_entity(root, cx)
            };
            synthetic_updates.push(update);
        }
        // Only generate the plan for the local range; if root blocks outside the anchor range changed, conservatively fall back to a full plan.
        let Some(mut plan) =
            plan_structural_edits(&old_slice, &synthetic_baseline, &synthetic_updates)
        else {
            self.commit_live_tree_full_fallback(cx);
            return;
        };
        if plan.new_bindings.len() != syn_new_end - syn_new_start {
            self.commit_live_tree_full_fallback(cx);
            return;
        }
        let middle_len = new_end - new_start;
        let available = plan.new_bindings.len().saturating_sub(left_anchor);
        let Some(drain_end) = left_anchor.checked_add(middle_len) else {
            self.commit_live_tree_full_fallback(cx);
            return;
        };
        if drain_end > plan.new_bindings.len() || middle_len > available {
            self.commit_live_tree_full_fallback(cx);
            return;
        }
        let mut middle_bindings: Vec<LiveRootBaseline> =
            plan.new_bindings.drain(left_anchor..drain_end).collect();
        if middle_bindings.len() != middle_len {
            self.commit_live_tree_full_fallback(cx);
            return;
        }
        for binding in &mut middle_bindings {
            binding.range = binding.range.start.saturating_add(origin)
                ..binding.range.end.saturating_add(origin);
        }
        for edit in &mut plan.edits {
            edit.root_range = edit.root_range.start.saturating_add(origin)
                ..edit.root_range.end.saturating_add(origin);
            edit.edit_range = edit.edit_range.start.saturating_add(origin)
                ..edit.edit_range.end.saturating_add(origin);
        }
        let total_delta: i128 = plan.edits.iter().fold(0i128, |total, edit| {
            total + edit.replacement.len() as i128
                - (edit.edit_range.end - edit.edit_range.start) as i128
        });
        let Ok(suffix_delta) = i64::try_from(total_delta) else {
            self.commit_live_tree_full_fallback(cx);
            return;
        };
        if plan.edits.is_empty() {
            let _ = self.tree.apply_local_structural_root_plan(
                old_start,
                old_end,
                middle_bindings,
                suffix_delta,
                base_revision,
            );
            self.refresh_footnote_registry(cx);
            return;
        }
        match self
            .document
            .commit_live_edits(base_revision, &plan.edits, false)
        {
            Ok(Some((revision, _))) => {
                self.clear_pending_live_recovery_fields();
                let applied = self.tree.apply_local_structural_root_plan(
                    old_start,
                    old_end,
                    middle_bindings,
                    suffix_delta,
                    revision.0,
                );
                if !applied || revision.0 != base_revision.saturating_add(1) {
                    self.tree.clear_live_root_bindings();
                    self.finish_live_commit_rebuilt(revision.0, cx);
                } else {
                    self.finish_live_commit_success(revision.0, cx);
                }
            }
            Ok(None) => {}
            Err(error) => {
                self.enter_pending_live_recovery(base_revision, error.to_string(), plan.edits, cx);
            }
        }
    }

    /// When source ownership is missing or the structure cannot be planned, fall back to whole-tree minimal diff; failures likewise enter the pending-recovery gate, never losing characters.
    fn commit_live_tree_full_fallback(&mut self, cx: &mut Context<Self>) {
        if self.pending_live_recovery.is_some() {
            let visible_markdown = self.tree.markdown_text(cx);
            if let Some(pending) = self.pending_live_recovery.as_mut() {
                pending.visible_markdown = visible_markdown;
            }
            return;
        }
        let base_revision = self.document.revision();
        self.tree.rebuild_metadata_and_snapshot(cx);
        self.refresh_footnote_registry(cx);
        let serialized = self.tree.markdown_text(cx);
        match self.document.commit_minimal_text_change(&serialized) {
            Ok(Some((revision, _))) => {
                self.clear_pending_live_recovery_fields();
                // After a full fallback, synchronously install the new projection and source bindings, avoiding the next normal input falling into whole-tree fallback again;
                // the old baseline is kept for alignment-based entity reuse, and is only conservatively cleared when the new binding installation fails.
                self.rebuild_projection_from_document_synchronously(cx);
                if self.tree.live_baseline_revision() != Some(revision.0) {
                    self.tree.clear_live_root_bindings();
                }
                self.finish_live_commit_success(revision.0, cx);
            }
            Ok(None) => {}
            Err(error) => {
                self.enter_pending_live_recovery(base_revision, error.to_string(), Vec::new(), cx);
            }
        }
    }

    /// When the authoritative body may contain other-view edits, synchronously rebuild the projection and root block ownership, avoiding leaving a new frame-batch pending task
    /// that keeps continuous input landing on the old tree baseline and entering pending recovery; unified commit finalization still follows.
    fn finish_live_commit_rebuilt(&mut self, revision: u64, cx: &mut Context<Self>) {
        self.last_observed_revision = revision;
        self.live_observed_table_cell_count = self.table_cells.len();
        self.sync_source_surface_from_shared(cx);
        self.rebuild_projection_from_document_synchronously(cx);
        self.refresh_footnote_registry(cx);
        self.sync_derived_after_tree_ready(cx);
        self.schedule_recovery_persist(cx);
        self.bump_accessibility_revision();
        cx.emit(MarkdownViewEvent::ContentChanged {
            revision,
            dirty: self.document.is_dirty(),
        });
        cx.notify();
    }

    /// Unified finalization after successful commits: selection/find/recovery/events and accessibility revision keep existing contracts.
    fn finish_live_commit_success(&mut self, revision: u64, cx: &mut Context<Self>) {
        self.last_observed_revision = revision;
        self.live_observed_table_cell_count = self.table_cells.len();
        self.error = None;
        self.update_prepared_projection_after_local_commit(cx);
        self.refresh_footnote_registry(cx);
        self.sync_derived_state(cx);
        self.sync_source_surface_from_shared(cx);
        self.refresh_find_after_document_change(cx);
        self.schedule_recovery_persist(cx);
        self.bump_accessibility_revision();
        cx.emit(MarkdownViewEvent::ContentChanged {
            revision,
            dirty: self.document.is_dirty(),
        });
        cx.notify();
    }

    /// Record pending-recovery input and register it in the shared document gate; the latest visible tree is preserved for copying and retry.
    fn enter_pending_live_recovery(
        &mut self,
        base_revision: u64,
        reason: String,
        edits: Vec<LiveEditPlan>,
        cx: &mut Context<Self>,
    ) {
        self.cancel_projection_tasks();
        let visible_markdown = self.tree.markdown_text(cx);
        let mut previous = self.pending_live_recovery.take();
        let owned_images = previous
            .as_mut()
            .map(PendingLiveRecovery::take_owned_images)
            .unwrap_or_default();
        let edits = if edits.is_empty() {
            previous.map(|pending| pending.edits).unwrap_or_default()
        } else {
            edits
        };
        self.pending_live_recovery = Some(PendingLiveRecovery {
            base_revision,
            reason: reason.clone(),
            edits,
            visible_markdown,
            owned_images,
        });
        self.document.mark_live_recovery_pending(reason.clone());
        self.error = Some(SharedString::from(reason));
        cx.notify();
    }

    fn refresh_pending_failure_reason(&mut self, reason: String, cx: &mut Context<Self>) {
        let visible_markdown = self.tree.markdown_text(cx);
        if let Some(pending) = self.pending_live_recovery.as_mut() {
            pending.reason = reason.clone();
            pending.visible_markdown = visible_markdown;
        }
        self.document.mark_live_recovery_pending(reason.clone());
        self.error = Some(SharedString::from(reason));
        cx.notify();
    }

    /// After a pending-recovery image commit fails, hand the guard over to the current pending-recovery state; if pending recovery is not entered, conservatively keep the
    /// file, avoiding breaking image references still present in the visible tree.
    pub(super) fn retain_pending_recovery_image(&mut self, mut file: PastedImageFile) {
        if let Some(pending) = self.pending_live_recovery.as_mut() {
            pending.owned_images.push(file);
        } else {
            file.disarm();
        }
    }

    /// When the copy backup readback verifies consistent, clear pending-recovery state: newly created images still referenced by the backup text (including authoritative full text,
    /// visible full text, and pending edits) are kept, ensuring image links remain valid when the user pastes the backup later;
    /// unreferenced ones stay armed and are cleaned up on state release within the fingerprint boundary of task-created, byte-unchanged files.
    fn clear_pending_live_recovery_after_backup(&mut self, backup: &str) {
        if let Some(pending) = self.pending_live_recovery.as_mut() {
            pending.retain_referenced_images(backup);
        }
        self.reset_pending_live_recovery_state();
    }

    /// Cleanup when the view closes or the pending-recovery payload is abandoned: only keep newly created images still referenced by the authoritative body,
    /// handing the rest to guards for automatic deletion within the task-created, byte-unchanged boundary, never touching user files or valid references.
    pub(super) fn clear_pending_live_recovery_after_abandon(&mut self) {
        let has_owned_images = self
            .pending_live_recovery
            .as_ref()
            .is_some_and(|pending| !pending.owned_images.is_empty());
        if has_owned_images {
            let authority = self.document.text();
            if let Some(pending) = self.pending_live_recovery.as_mut() {
                pending.retain_referenced_images(&authority);
            }
        }
        self.reset_pending_live_recovery_state();
    }

    fn clear_pending_live_recovery_fields(&mut self) {
        if let Some(pending) = self.pending_live_recovery.as_mut() {
            pending.release_owned_images();
        }
        self.reset_pending_live_recovery_state();
    }

    fn reset_pending_live_recovery_state(&mut self) {
        self.pending_live_recovery = None;
        self.document.clear_live_recovery_pending();
        self.error = None;
    }

    /// Atomically capture the current resident body snapshot text and revision, used to validate the base revision before whole-tree command commits.
    pub(super) fn text_snapshot_with_revision(&self) -> Option<(String, u64)> {
        let snapshot = self.document.resident_snapshot()?;
        let revision = snapshot.revision().get();
        Some((snapshot.text(), revision))
    }

    fn active_root_index(&self, _cx: &gpui::App) -> Option<usize> {
        let active_id = self.active_block_id?;
        if let Some(index) = self.tree.root_index_for_entity(active_id) {
            return Some(index);
        }
        let binding = self.table_cells.get(&active_id)?;
        self.tree
            .root_index_for_entity(binding.table_block.entity_id())
    }
}
