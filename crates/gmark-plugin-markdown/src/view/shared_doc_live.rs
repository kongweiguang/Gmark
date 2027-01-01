// @author kongweiguang

//! Live document-level transaction validation, `DocumentMutationMap` continuous-chain relocation, and pending-recovery input gating.
//!
//! The shared document remains the single authoritative body and history: ranged transactions validate, inside the controller lock, the snapshot they were produced against;
//! when the current revision has advanced, relocation is only allowed along a `DocumentMutationMap` chain of contiguous revisions
//! with no overlap against the protected root block, followed by re-verification of root-block identity/original bytes and line boundaries.
//! A missing chain or any overlapping edit rejects the write: the view keeps the pending-recovery input while the document layer pauses save, discard, reload, encoding/line-ending changes, and undo.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Result as AnyResult, bail};
use gmark_document::DocumentSnapshot as ResidentDocumentSnapshot;
use gmark_document_core::{
    DocumentMutationMap, DocumentRevision, SourceAffinity, SourceAnchor, SourceEdit,
    SourceSelection, Transaction, TypingGroupId,
};
use gmark_document_runtime::{
    DocumentCommand as RuntimeCommand, DocumentController, DocumentEvent,
    DocumentEventSubscription, DocumentHandle, DocumentViewInstanceId, WeakDocumentHandle,
};

use crate::tree::live_range::LiveEditPlan;

use super::shared_doc::SharedMarkdownDocument;
use super::shared_doc_ops::{
    TYPING_COALESCE_WINDOW, TypingGroupState, is_single_char_typing_insertion,
};

/// Cap on the retained recent mutation chain, preventing unbounded history growth in long-running sessions; a base revision beyond it rejects relocation.
const MAX_MUTATION_CHAIN_REVISIONS: usize = 512;

/// Pending-recovery view registry hanging off the shared `DocumentHandle`; shared save must reject while any view has unbacked-up input.
pub(super) struct LiveRecoveryRegistry {
    /// Weakly holds the shared handle: this registry hangs on handle.shared_extensions, so a strong reference would form a release cycle.
    handle: WeakDocumentHandle,
    pending: Mutex<HashMap<DocumentViewInstanceId, String>>,
}

impl LiveRecoveryRegistry {
    /// Bind the shared handle weak reference so registry changes also write into the controller save gate, covering bypass entries like embedded Source.
    pub(super) fn new(handle: WeakDocumentHandle) -> Self {
        Self {
            handle,
            pending: Mutex::new(HashMap::new()),
        }
    }

    /// Sync the first pending-recovery reason into the controller; on lock poisoning, keep a conservative blocking reason.
    fn sync_controller_gate(&self) {
        let reason = match self.pending.lock() {
            Ok(pending) => pending.values().next().cloned(),
            Err(_) => Some("pending live recovery input (registry poisoned)".to_owned()),
        };
        let Some(handle) = self.handle.upgrade() else {
            return;
        };
        if let Ok(mut controller) = handle.lock() {
            controller.set_save_blocked_reason(reason);
        }
    }

    /// Register a view entering the pending-recovery state with its reason, unifying gating across other views and save entries.
    pub(super) fn mark(&self, view_id: DocumentViewInstanceId, reason: String) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.insert(view_id, reason);
            drop(pending);
            self.sync_controller_gate();
        } else {
            self.sync_controller_gate();
        }
    }

    /// Remove the view's pending-recovery registration after backup copy or retry success; only the last view lifts the gate.
    pub(super) fn clear(&self, view_id: DocumentViewInstanceId) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&view_id);
            drop(pending);
        }
        self.sync_controller_gate();
    }

    /// On lock poisoning, treat it as "pending-recovery input still exists", preventing the save gate from silently opening on internal errors.
    #[must_use]
    pub(super) fn has_pending(&self) -> bool {
        self.pending
            .lock()
            .map(|pending| !pending.is_empty())
            .unwrap_or(true)
    }

    #[must_use]
    pub(super) fn pending_count(&self) -> usize {
        self.pending
            .lock()
            .map(|pending| pending.len())
            .unwrap_or(1)
    }

    #[must_use]
    pub(super) fn any_reason(&self) -> Option<String> {
        self.pending
            .lock()
            .ok()
            .and_then(|pending| pending.values().next().cloned())
    }

    #[must_use]
    pub(super) fn view_reason(&self, view_id: DocumentViewInstanceId) -> Option<String> {
        self.pending
            .lock()
            .ok()
            .and_then(|pending| pending.get(&view_id).cloned())
    }

    pub(super) fn view_is_pending(&self, view_id: DocumentViewInstanceId) -> bool {
        self.pending
            .lock()
            .map(|pending| pending.contains_key(&view_id))
            .unwrap_or(true)
    }
}

/// Authoritative mutation map of a single revision.
#[derive(Clone)]
struct MutationRevision {
    revision: u64,
    mutation: DocumentMutationMap,
}

/// The single event subscription on the shared document plus bounded mutation-map history.
///
/// The subscription only consumes `RevisionChanged.mutation` without copying the body; poll enters outside the controller lock,
/// so the chain can be refreshed before commit without re-entering the same lock.
pub(super) struct SharedMutationLog {
    subscription: Mutex<Option<DocumentEventSubscription>>,
    history: Mutex<VecDeque<MutationRevision>>,
    resync_epoch: AtomicU64,
}

impl SharedMutationLog {
    fn new(subscription: DocumentEventSubscription) -> Self {
        Self {
            subscription: Mutex::new(Some(subscription)),
            history: Mutex::new(VecDeque::new()),
            resync_epoch: AtomicU64::new(0),
        }
    }

    /// Read the controller's unconsumed revision events into bounded history; when the subscription lags, atomically resubscribe within the same controller lock,
    /// clear the stale chain, and advance the epoch so views resynchronize instead of losing contact permanently.
    fn poll_new_events(&self) -> bool {
        let events = {
            let Ok(mut guard) = self.subscription.lock() else {
                return false;
            };
            let Some(subscription) = guard.as_mut() else {
                return false;
            };
            match subscription.poll() {
                Ok(events) => events,
                Err(_) => match subscription.resubscribe() {
                    Ok(_snapshot) => {
                        if let Ok(mut history) = self.history.lock() {
                            history.clear();
                        }
                        self.resync_epoch.fetch_add(1, Ordering::AcqRel);
                        Vec::new()
                    }
                    Err(_) => return false,
                },
            }
        };
        let Ok(mut history) = self.history.lock() else {
            return false;
        };
        for event in events {
            let DocumentEvent::RevisionChanged {
                revision, mutation, ..
            } = event
            else {
                continue;
            };
            record_mutation_locked(&mut history, revision.0, mutation);
        }
        true
    }

    /// Record new revision mappings produced by this crate's transaction dispatch, avoiding extra controller locks for ordinary input just to maintain chain cursors.
    fn record_local_mutation(&self, revision: u64, mutation: DocumentMutationMap) {
        if let Ok(mut history) = self.history.lock() {
            record_mutation_locked(&mut history, revision, mutation);
        }
    }

    #[must_use]
    fn resync_epoch(&self) -> u64 {
        self.resync_epoch.load(Ordering::Acquire)
    }

    /// Take the contiguous per-revision mutation-map chain from `base_revision` to `actual_revision`.
    fn chain_from(
        &self,
        base_revision: u64,
        actual_revision: u64,
    ) -> Result<Vec<DocumentMutationMap>, LiveCommitError> {
        if actual_revision < base_revision {
            return Err(LiveCommitError::StaleRevision {
                expected: base_revision,
                actual: actual_revision,
            });
        }
        if actual_revision == base_revision {
            return Ok(Vec::new());
        }
        let Some(mut expected) = base_revision.checked_add(1) else {
            return Err(LiveCommitError::MutationChainUnavailable {
                base: base_revision,
                actual: actual_revision,
            });
        };
        let Ok(history) = self.history.lock() else {
            return Err(LiveCommitError::MutationChainUnavailable {
                base: base_revision,
                actual: actual_revision,
            });
        };
        let mut chain = Vec::new();
        for entry in history.iter() {
            if entry.revision < expected {
                continue;
            }
            if entry.revision > expected {
                return Err(LiveCommitError::MutationChainUnavailable {
                    base: base_revision,
                    actual: actual_revision,
                });
            }
            chain.push(entry.mutation.clone());
            if expected == actual_revision {
                expected = actual_revision.saturating_add(1);
                break;
            }
            expected = entry.revision.saturating_add(1);
        }
        if expected <= actual_revision || chain.len() as u64 != actual_revision - base_revision {
            return Err(LiveCommitError::MutationChainUnavailable {
                base: base_revision,
                actual: actual_revision,
            });
        }
        Ok(chain)
    }
}

fn record_mutation_locked(
    history: &mut VecDeque<MutationRevision>,
    revision: u64,
    mutation: DocumentMutationMap,
) {
    if history
        .back()
        .is_some_and(|entry| entry.revision >= revision)
    {
        return;
    }
    history.push_back(MutationRevision { revision, mutation });
    while history.len() > MAX_MUTATION_CHAIN_REVISIONS {
        history.pop_front();
    }
}

/// Install the mutation-chain log on the shared document; multiple views share one subscription so later views never miss history.
pub(super) fn shared_mutation_log(handle: &DocumentHandle) -> AnyResult<Arc<SharedMutationLog>> {
    if let Some(existing) = handle
        .shared_extension::<SharedMutationLog>()
        .map_err(|error| anyhow::anyhow!(error.to_string()))?
    {
        return Ok(existing);
    }
    let (_snapshot, subscription) = handle
        .subscribe_with_snapshot()
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    let candidate = Arc::new(SharedMutationLog::new(subscription));
    handle
        .install_shared_extension(candidate)
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}

/// Reason a Live ranged transaction was rejected; the caller keeps pending-recovery input and blocks subsequent saves accordingly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LiveCommitError {
    StaleRevision { expected: u64, actual: u64 },
    MutationChainUnavailable { base: u64, actual: u64 },
    MutationOverlap { base: u64, actual: u64 },
    UnverifiableRange { start: u64, end: u64 },
    MissingResidentSnapshot,
    Dispatch(String),
}

impl fmt::Display for LiveCommitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleRevision { expected, actual } => {
                write!(
                    formatter,
                    "stale document revision: expected {expected}, got {actual}"
                )
            }
            Self::MutationChainUnavailable { base, actual } => {
                write!(
                    formatter,
                    "no proven DocumentMutationMap chain from revision {base} to {actual}"
                )
            }
            Self::MutationOverlap { base, actual } => {
                write!(
                    formatter,
                    "interleaved edit overlaps protected source range between revision {base} and {actual}"
                )
            }
            Self::UnverifiableRange { start, end } => {
                write!(
                    formatter,
                    "source range {start}..{end} cannot be verified against the authoritative snapshot"
                )
            }
            Self::MissingResidentSnapshot => {
                write!(
                    formatter,
                    "live range transaction requires a resident snapshot"
                )
            }
            Self::Dispatch(message) => {
                write!(formatter, "live transaction dispatch failed: {message}")
            }
        }
    }
}

impl SharedMarkdownDocument {
    /// Whether the shared document currently has unbacked-up Live pending-recovery input.
    #[must_use]
    pub fn has_pending_recovery_input(&self) -> bool {
        self.live_recovery.has_pending()
    }

    /// Return the number of views with registered pending-recovery input.
    #[must_use]
    pub fn pending_recovery_view_count(&self) -> usize {
        self.live_recovery.pending_count()
    }

    pub(super) fn mark_live_recovery_pending(&self, reason: String) {
        self.live_recovery.mark(self.view_id, reason);
    }

    pub(super) fn clear_live_recovery_pending(&self) {
        self.live_recovery.clear(self.view_id);
    }

    /// Test helper: consume the current event cursor then clear mutation history, simulating an unavailable contiguous mutation chain.
    #[cfg(test)]
    pub(super) fn forget_live_mutation_chain_for_test(&self) {
        let _ = self.live_mutations.poll_new_events();
        if let Ok(mut history) = self.live_mutations.history.lock() {
            history.clear();
        }
    }

    pub(super) fn ensure_no_pending_live_recovery(&self) -> AnyResult<()> {
        if self.live_recovery.has_pending() {
            let reason = self
                .live_recovery
                .any_reason()
                .unwrap_or_else(|| "uncommitted live input".to_owned());
            bail!(
                "pending live recovery input must be retried or backed up before continuing: {reason}"
            );
        }
        Ok(())
    }

    /// Take the authoritative `DocumentMutationMap` for the given revision, consumed by PreparedProjection incremental updates.
    ///
    /// Refresh the shared event subscription before reading, merging unrecorded controller events into bounded history; returns `None` when the chain is missing,
    /// letting the projection scheduler conservatively fall back to a full background parse.
    pub(super) fn mutation_for_revision(&self, revision: u64) -> Option<DocumentMutationMap> {
        let _ = self.live_mutations.poll_new_events();
        let history = self.live_mutations.history.lock().ok()?;
        history
            .iter()
            .rev()
            .find(|entry| entry.revision == revision)
            .map(|entry| entry.mutation.clone())
    }

    /// Return the shared mutation log's lag-resync epoch; views use it to trigger one full projection resynchronization.
    pub(super) fn mutation_resync_epoch(&self) -> u64 {
        self.live_mutations.resync_epoch()
    }

    /// Take the contiguous base→target mutation chain; returns None when links are missing, letting entity alignment conservatively reject reuse.
    pub(super) fn mutation_chain_for_revisions(
        &self,
        base: u64,
        target: u64,
    ) -> Option<Vec<DocumentMutationMap>> {
        if target == base {
            return Some(Vec::new());
        }
        if target < base {
            return None;
        }
        let _ = self.live_mutations.poll_new_events();
        let history = self.live_mutations.history.lock().ok()?;
        let mut expected = base.checked_add(1)?;
        let mut chain = Vec::new();
        for entry in history.iter() {
            if entry.revision < expected {
                continue;
            }
            if entry.revision != expected {
                return None;
            }
            chain.push(entry.mutation.clone());
            if expected == target {
                return Some(chain);
            }
            expected = expected.checked_add(1)?;
        }
        None
    }
}

impl SharedMarkdownDocument {
    /// Commit a batch of Live edits produced against an old snapshot/range.
    ///
    /// On the same revision, verify root block and edited source byte-by-byte; when the revision has advanced, a contiguous per-revision
    /// `DocumentMutationMap` chain is required — every edit in the chain must not overlap the protected root block before ranges are remapped,
    /// and identity/original bytes and line boundaries are re-verified; missing chains, overlaps, or failed verification all reject the write.
    pub(super) fn commit_live_edits(
        &self,
        base_revision: u64,
        edits: &[LiveEditPlan],
        coalesce_typing: bool,
    ) -> Result<Option<(DocumentRevision, SourceSelection)>, LiveCommitError> {
        if edits.is_empty() {
            return Ok(None);
        }
        let mut poll_attempts = 0usize;
        let mut polled = false;
        loop {
            if polled {
                let _ = self.live_mutations.poll_new_events();
            }
            let mut controller = self
                .handle
                .lock()
                .map_err(|error| LiveCommitError::Dispatch(error.to_string()))?;
            let snapshot = controller
                .session()
                .resident_snapshot()
                .ok_or(LiveCommitError::MissingResidentSnapshot)?;
            let actual_revision = snapshot.revision().get();
            if actual_revision < base_revision {
                return Err(LiveCommitError::StaleRevision {
                    expected: base_revision,
                    actual: actual_revision,
                });
            }
            if actual_revision != base_revision && !polled {
                drop(controller);
                polled = true;
                continue;
            }
            let chain = if actual_revision == base_revision {
                Vec::new()
            } else {
                match self
                    .live_mutations
                    .chain_from(base_revision, actual_revision)
                {
                    Ok(chain) => chain,
                    Err(LiveCommitError::MutationChainUnavailable { .. }) if poll_attempts < 2 => {
                        drop(controller);
                        poll_attempts += 1;
                        polled = true;
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            };
            let resolved =
                self.resolve_live_edits(&snapshot, &chain, base_revision, actual_revision, edits)?;
            if resolved.is_empty() {
                return Ok(None);
            }
            let (revision, selection) =
                self.dispatch_resolved_edits(&mut controller, &resolved, coalesce_typing)?;
            return Ok(Some((revision, selection)));
        }
    }

    /// Validate and map ranged edits on the already-obtained immutable snapshot, guaranteeing the mapped mutations are ordered and non-overlapping.
    fn resolve_live_edits(
        &self,
        snapshot: &ResidentDocumentSnapshot,
        chain: &[DocumentMutationMap],
        base_revision: u64,
        actual_revision: u64,
        edits: &[LiveEditPlan],
    ) -> Result<Vec<SourceEdit>, LiveCommitError> {
        let mut resolved = Vec::with_capacity(edits.len());
        for plan in edits {
            let mapped_root = if chain.is_empty() {
                let root_text = read_snapshot_text(snapshot, &plan.root_range).ok_or(
                    LiveCommitError::UnverifiableRange {
                        start: plan.root_range.start,
                        end: plan.root_range.end,
                    },
                )?;
                if root_text != plan.root_expected_source {
                    return Err(LiveCommitError::UnverifiableRange {
                        start: plan.root_range.start,
                        end: plan.root_range.end,
                    });
                }
                plan.root_range.clone()
            } else {
                let mapped = map_range_through_chain(
                    &plan.root_range,
                    chain,
                    base_revision,
                    actual_revision,
                )?;
                let root_text = read_snapshot_text(snapshot, &mapped).ok_or(
                    LiveCommitError::UnverifiableRange {
                        start: mapped.start,
                        end: mapped.end,
                    },
                )?;
                if root_text != plan.root_expected_source
                    || !root_has_line_boundaries(snapshot, &mapped)
                {
                    return Err(LiveCommitError::UnverifiableRange {
                        start: mapped.start,
                        end: mapped.end,
                    });
                }
                mapped
            };
            let rel_start = plan
                .edit_range
                .start
                .checked_sub(plan.root_range.start)
                .ok_or(LiveCommitError::UnverifiableRange {
                    start: plan.edit_range.start,
                    end: plan.edit_range.end,
                })?;
            let rel_end = plan
                .edit_range
                .end
                .checked_sub(plan.root_range.start)
                .ok_or(LiveCommitError::UnverifiableRange {
                    start: plan.edit_range.start,
                    end: plan.edit_range.end,
                })?;
            if rel_start > rel_end
                || usize::try_from(rel_end)
                    .map(|rel_end| rel_end > plan.root_expected_source.len())
                    .unwrap_or(true)
            {
                return Err(LiveCommitError::UnverifiableRange {
                    start: plan.edit_range.start,
                    end: plan.edit_range.end,
                });
            }
            let mapped_start = mapped_root.start.checked_add(rel_start).ok_or(
                LiveCommitError::UnverifiableRange {
                    start: plan.edit_range.start,
                    end: plan.edit_range.end,
                },
            )?;
            let mapped_end = mapped_root.start.checked_add(rel_end).ok_or(
                LiveCommitError::UnverifiableRange {
                    start: plan.edit_range.start,
                    end: plan.edit_range.end,
                },
            )?;
            let mapped_range = mapped_start..mapped_end;
            let expected = read_snapshot_text(snapshot, &mapped_range).ok_or(
                LiveCommitError::UnverifiableRange {
                    start: mapped_range.start,
                    end: mapped_range.end,
                },
            )?;
            if expected != plan.expected_source {
                return Err(LiveCommitError::UnverifiableRange {
                    start: mapped_range.start,
                    end: mapped_range.end,
                });
            }
            resolved.push(SourceEdit::new(mapped_range, plan.replacement.clone()));
        }
        for window in resolved.windows(2) {
            if window[1].range.start < window[0].range.end {
                return Err(LiveCommitError::Dispatch(
                    "relocated edits overlap or are out of order".to_owned(),
                ));
            }
        }
        Ok(resolved)
    }

    /// Read the authoritative snapshot and commit the minimal whole-tree diff within the same controller lock, preventing stale text from overwriting concurrent edits.
    pub(super) fn commit_minimal_text_change_internal(
        &self,
        expected_revision: Option<u64>,
        updated: &str,
    ) -> AnyResult<Option<(DocumentRevision, SourceSelection)>> {
        self.ensure_no_pending_live_recovery()?;
        let mut controller = self
            .handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        let snapshot = controller.session().resident_snapshot().ok_or_else(|| {
            anyhow::anyhow!("markdown whole-document commit requires a resident document")
        })?;
        let actual_revision = snapshot.revision().get();
        if let Some(expected) = expected_revision
            && expected != actual_revision
        {
            bail!(
                "stale document revision for whole-tree commit: expected {expected}, got {actual_revision}"
            );
        }
        let current = snapshot.text();
        let Some(edit) = crate::source_mapping::minimal_projection_edit(&current, updated) else {
            return Ok(None);
        };
        let range = (edit.range().start as u64)..(edit.range().end as u64);
        let source_edit = SourceEdit::new(range, edit.replacement().to_owned());
        let (revision, selection) = self
            .dispatch_resolved_edits(&mut controller, &[source_edit], true)
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        Ok(Some((revision, selection)))
    }

    /// Uniformly dispatch already-validated source edits, preserving undo coalescing for continuous single-character input and directional selection semantics.
    fn dispatch_resolved_edits(
        &self,
        controller: &mut DocumentController,
        resolved: &[SourceEdit],
        coalesce_typing: bool,
    ) -> Result<(DocumentRevision, SourceSelection), LiveCommitError> {
        let transaction_id = controller.next_transaction_id();
        let base_revision = DocumentRevision(controller.session().revision());
        let pending_kind = self
            .typing_state
            .lock()
            .ok()
            .and_then(|mut state| state.pending_capture_kind.take());
        let allow_by_kind = !matches!(
            pending_kind,
            Some(
                crate::blocks::UndoCaptureKind::NonCoalescible
                    | crate::blocks::UndoCaptureKind::ImeCompositionCommit
            )
        );
        let first = resolved.first().ok_or_else(|| {
            LiveCommitError::Dispatch("live transaction contains no edits".to_owned())
        })?;
        let single_char_insert = coalesce_typing
            && allow_by_kind
            && resolved.len() == 1
            && is_single_char_typing_insertion(&first.range, first.replacement.as_ref());
        let expected_before = if resolved.len() == 1 {
            if first.range.is_empty() {
                SourceSelection::collapsed(first.range.start, SourceAffinity::After)
            } else {
                SourceSelection::from_range(first.range.clone(), false)
            }
        } else {
            SourceSelection::collapsed(first.range.start, SourceAffinity::Before)
        };
        let current_selection = controller.view_selection(self.view_id).unwrap_or_default();
        let selection_after = selection_after_for_edits(resolved)?;

        if single_char_insert {
            let edit = first;
            let now = Instant::now();
            let (group_id, reusing_group) = self
                .typing_state
                .lock()
                .ok()
                .and_then(|state| {
                    state.active.and_then(|active| {
                        (active.last_caret == edit.range.start
                            && now.saturating_duration_since(active.last_edit_at)
                                <= TYPING_COALESCE_WINDOW
                            && current_selection == expected_before)
                            .then_some((active.group_id, true))
                    })
                })
                .unwrap_or_else(|| (TypingGroupId::new(), false));
            let before = if reusing_group {
                current_selection
            } else {
                expected_before
            };
            let transaction = Transaction::new(base_revision, resolved.to_vec());
            let mutation = DocumentMutationMap::from_transaction(&transaction);
            controller
                .dispatch(RuntimeCommand::ApplyTypingTransaction {
                    view_id: self.view_id,
                    transaction_id,
                    transaction,
                    selection_before: before,
                    selection_after,
                    group_id,
                })
                .map_err(|error| LiveCommitError::Dispatch(error.to_string()))?;
            let revision = DocumentRevision(controller.session().revision());
            self.live_mutations
                .record_local_mutation(revision.0, mutation);
            let caret = edit
                .range
                .start
                .checked_add(edit.replacement.len() as u64)
                .ok_or_else(|| LiveCommitError::Dispatch("caret offset overflow".to_owned()))?;
            if let Ok(mut state) = self.typing_state.lock() {
                state.active = Some(TypingGroupState {
                    group_id,
                    last_edit_at: now,
                    last_caret: caret,
                });
            }
            return Ok((revision, selection_after));
        }

        self.clear_typing_group();
        let before = if resolved.len() == 1 && current_selection.range() == first.range {
            current_selection
        } else {
            expected_before
        };
        let transaction = Transaction::new(base_revision, resolved.to_vec());
        let mutation = DocumentMutationMap::from_transaction(&transaction);
        controller
            .dispatch(RuntimeCommand::ApplyTransaction {
                view_id: self.view_id,
                transaction_id,
                transaction,
                selection_before: before,
                selection_after,
            })
            .map_err(|error| LiveCommitError::Dispatch(error.to_string()))?;
        let revision = DocumentRevision(controller.session().revision());
        self.live_mutations
            .record_local_mutation(revision.0, mutation);
        Ok((revision, selection_after))
    }
}

fn selection_after_for_edits(resolved: &[SourceEdit]) -> Result<SourceSelection, LiveCommitError> {
    let mut delta = 0_i128;
    let mut caret = 0u64;
    for edit in resolved {
        let shifted = i128::from(edit.range.start) + delta;
        let start = u64::try_from(shifted)
            .map_err(|_| LiveCommitError::Dispatch("selection offset overflow".to_owned()))?;
        caret = start
            .checked_add(edit.replacement.len() as u64)
            .ok_or_else(|| LiveCommitError::Dispatch("selection offset overflow".to_owned()))?;
        delta += edit.replacement.len() as i128 - (edit.range.end - edit.range.start) as i128;
    }
    Ok(SourceSelection::collapsed(caret, SourceAffinity::After))
}

/// Map the protected root-block range along the contiguous mutation chain; any chain edit overlapping root content or its boundaries rejects.
fn map_range_through_chain(
    range: &Range<u64>,
    chain: &[DocumentMutationMap],
    base_revision: u64,
    actual_revision: u64,
) -> Result<Range<u64>, LiveCommitError> {
    let mut mapped = range.clone();
    if mapped.start > mapped.end {
        return Err(LiveCommitError::UnverifiableRange {
            start: mapped.start,
            end: mapped.end,
        });
    }
    for mutation in chain {
        let edits = mutation.edits();
        for window in edits.windows(2) {
            if window[1].range.start < window[0].range.end {
                return Err(LiveCommitError::MutationChainUnavailable {
                    base: base_revision,
                    actual: actual_revision,
                });
            }
        }
        for edit in edits {
            if edit.range.start == edit.range.end {
                if edit.range.start >= mapped.start && edit.range.start <= mapped.end {
                    return Err(LiveCommitError::MutationOverlap {
                        base: base_revision,
                        actual: actual_revision,
                    });
                }
            } else if edit.range.start < mapped.end && edit.range.end > mapped.start {
                return Err(LiveCommitError::MutationOverlap {
                    base: base_revision,
                    actual: actual_revision,
                });
            }
        }
        let start = mutation
            .map_anchor(SourceAnchor::new(mapped.start, SourceAffinity::After))
            .byte_offset;
        let end = mutation
            .map_anchor(SourceAnchor::new(mapped.end, SourceAffinity::Before))
            .byte_offset;
        if start > end {
            return Err(LiveCommitError::MutationChainUnavailable {
                base: base_revision,
                actual: actual_revision,
            });
        }
        mapped = start..end;
    }
    Ok(mapped)
}

/// After relocation, require the root block to still land on line boundaries, preventing deletions/insertions from snapping the range into a neighboring root block's line.
fn root_has_line_boundaries(snapshot: &ResidentDocumentSnapshot, range: &Range<u64>) -> bool {
    let len = snapshot.len() as u64;
    if range.start > range.end || range.end > len {
        return false;
    }
    let start_ok = if range.start == 0 {
        true
    } else {
        snapshot
            .text_for_range((range.start - 1) as usize..range.start as usize)
            .ok()
            == Some("\n".to_owned())
    };
    if !start_ok {
        return false;
    }
    if range.end == len {
        return true;
    }
    snapshot
        .text_for_range(range.end as usize..(range.end + 1) as usize)
        .ok()
        == Some("\n".to_owned())
}

fn read_snapshot_text(snapshot: &ResidentDocumentSnapshot, range: &Range<u64>) -> Option<String> {
    let start = usize::try_from(range.start).ok()?;
    let end = usize::try_from(range.end).ok()?;
    if start > end || end > snapshot.len() {
        return None;
    }
    snapshot.text_for_range(start..end).ok()
}

impl std::error::Error for LiveCommitError {}
