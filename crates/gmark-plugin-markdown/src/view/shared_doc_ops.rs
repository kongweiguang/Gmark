// @author kongweiguang

//! Write transactions, undo/redo, save queue, reload, and session-construction helpers for `SharedMarkdownDocument`.

use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use gmark_document::LineEnding;
use gmark_document_core::{
    DocumentBackendKind, DocumentFormat, DocumentRevision, FormatId, LoadingPolicy,
    OpenPolicyResolver, SourceAffinity, SourceEdit, SourceSelection, TextEncoding, Transaction,
    TypingGroupId,
};
use gmark_document_runtime::{
    ControllerError, DocumentCommand as RuntimeCommand, DocumentEvent, DocumentId,
    DocumentSaveSnapshot, DocumentSession, DocumentStore, ExternalConflictReason,
    ExternalSyncResolution, FileIdentity, ResidentDocument, SaveFailureCode, TransactionId,
};
use gmark_paged_document::{
    ExternalChange, FileSource, OpenProbe, PagedDocumentError, prepare_utf8_source,
};

use crate::blocks::UndoCaptureKind;

use super::shared_doc::SharedMarkdownDocument;

pub(super) const TYPING_COALESCE_WINDOW: Duration = Duration::from_millis(600);

#[derive(Clone, Copy, Debug)]
pub(super) struct TypingGroupState {
    pub(super) group_id: TypingGroupId,
    pub(super) last_edit_at: Instant,
    pub(super) last_caret: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct TypingCoalesceState {
    pub(super) active: Option<TypingGroupState>,
    pub(super) pending_capture_kind: Option<UndoCaptureKind>,
}

pub(super) fn is_single_char_typing_insertion(range: &Range<u64>, replacement: &str) -> bool {
    range.is_empty()
        && !replacement.is_empty()
        && !replacement.contains('\n')
        && !replacement.contains('\r')
        && replacement.chars().count() == 1
}

impl SharedMarkdownDocument {
    /// Record the undo boundary type of the block-level edit about to be committed (for `BlockEvent::PrepareUndo` wiring);
    /// `NonCoalescible` and `ImeCompositionCommit` immediately break the current typing coalescing group.
    pub fn record_undo_capture_kind(&self, kind: UndoCaptureKind) {
        if let Ok(mut state) = self.typing_state.lock() {
            state.pending_capture_kind = Some(kind);
            if matches!(
                kind,
                UndoCaptureKind::NonCoalescible | UndoCaptureKind::ImeCompositionCommit
            ) {
                state.active = None;
            }
        }
    }

    /// Explicitly clear this view instance's continuous-typing coalescing state and pending boundary markers.
    pub fn clear_typing_group(&self) {
        if let Ok(mut state) = self.typing_state.lock() {
            state.active = None;
            state.pending_capture_kind = None;
        }
    }

    /// Return this view instance's independently maintained selection.
    #[must_use]
    pub fn selection(&self) -> SourceSelection {
        self.handle
            .lock()
            .ok()
            .and_then(|ctrl| ctrl.view_selection(self.view_id))
            .unwrap_or_default()
    }

    /// Update this view instance's selection, never affecting sibling views.
    pub fn set_selection(&self, selection: SourceSelection) -> Result<()> {
        if !self.registered.load(Ordering::Acquire) {
            return Ok(());
        }
        if let Ok(mut state) = self.typing_state.lock()
            && let Some(active) = state.active
            && selection != SourceSelection::collapsed(active.last_caret, SourceAffinity::After)
        {
            state.active = None;
        }
        let mut controller = self
            .handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        controller.set_view_selection(self.view_id, selection);
        Ok(())
    }

    /// Atomically replace the given UTF-8 byte range and advance the document revision.
    pub fn replace_range(
        &self,
        range: Range<u64>,
        replacement: impl Into<Arc<str>>,
    ) -> Result<(DocumentRevision, SourceSelection)> {
        self.replace_range_inner(range, replacement, false)
    }

    /// Continuous single-character text input within a 600ms window reuses the same `TypingGroupId` via `ApplyTypingTransaction` for merged undo granularity;
    /// multi-character pastes, IME commits, auto-pairing, `NonCoalescible`, non-contiguous input, newlines, or deletions break the group and take normal transactions.
    pub fn replace_range_coalesced(
        &self,
        range: Range<u64>,
        replacement: impl Into<Arc<str>>,
    ) -> Result<(DocumentRevision, SourceSelection)> {
        self.replace_range_inner(range, replacement, true)
    }

    fn replace_range_inner(
        &self,
        range: Range<u64>,
        replacement: impl Into<Arc<str>>,
        coalesce_typing: bool,
    ) -> Result<(DocumentRevision, SourceSelection)> {
        let replacement = replacement.into();
        let caret = range.start.saturating_add(replacement.len() as u64);
        let after = SourceSelection::collapsed(caret, SourceAffinity::After);
        let transaction_id = self.next_transaction_id()?;
        let base_revision = DocumentRevision(self.revision());
        let pending_kind = self
            .typing_state
            .lock()
            .ok()
            .and_then(|mut state| state.pending_capture_kind.take());
        let allow_by_kind = !matches!(
            pending_kind,
            Some(UndoCaptureKind::NonCoalescible | UndoCaptureKind::ImeCompositionCommit)
        );
        let single_char_insert = coalesce_typing
            && allow_by_kind
            && is_single_char_typing_insertion(&range, replacement.as_ref());
        let expected_before = if range.is_empty() {
            SourceSelection::collapsed(range.start, SourceAffinity::After)
        } else {
            SourceSelection::from_range(range.clone(), false)
        };
        let current_selection = self.selection();

        if single_char_insert {
            let now = Instant::now();
            let (group_id, reusing_group) = self
                .typing_state
                .lock()
                .ok()
                .and_then(|state| {
                    state.active.and_then(|active| {
                        (active.last_caret == range.start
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
            let transaction =
                Transaction::new(base_revision, vec![SourceEdit::new(range, replacement)]);
            let mut controller = self
                .handle
                .lock()
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            controller
                .dispatch(RuntimeCommand::ApplyTypingTransaction {
                    view_id: self.view_id,
                    transaction_id,
                    transaction,
                    selection_before: before,
                    selection_after: after,
                    group_id,
                })
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            drop(controller);
            if let Ok(mut state) = self.typing_state.lock() {
                state.active = Some(TypingGroupState {
                    group_id,
                    last_edit_at: now,
                    last_caret: caret,
                });
            }
            return Ok((DocumentRevision(self.revision()), after));
        }

        self.clear_typing_group();
        let before = if current_selection.range() == range {
            current_selection
        } else {
            expected_before
        };
        let transaction =
            Transaction::new(base_revision, vec![SourceEdit::new(range, replacement)]);
        let mut controller = self
            .handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        controller
            .dispatch(RuntimeCommand::ApplyTransaction {
                view_id: self.view_id,
                transaction_id,
                transaction,
                selection_before: before,
                selection_after: after,
            })
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        drop(controller);
        Ok((DocumentRevision(self.revision()), after))
    }

    /// Commit the full normalized text to the shared controller using minimal diff edits, avoiding full-text replacement that would break sibling views' selections,
    /// with automatic 600ms-window undo coalescing for continuous single-line text input.
    ///
    /// The implementation reads the snapshot and dispatches within the same controller lock, preventing concurrent edits inserted midway from being overwritten wholesale;
    /// whole-tree writes are rejected while pending-recovery input exists, with errors surfaced to the user by the caller.
    pub fn commit_minimal_text_change(
        &self,
        updated: &str,
    ) -> Result<Option<(DocumentRevision, SourceSelection)>> {
        self.commit_minimal_text_change_internal(None, updated)
    }

    /// Commit a full-text replacement with an explicit base revision, rejecting the write on revision mismatch instead of re-applying stale text onto the new body.
    pub fn commit_minimal_text_change_at(
        &self,
        expected_revision: u64,
        updated: &str,
    ) -> Result<Option<(DocumentRevision, SourceSelection)>> {
        self.commit_minimal_text_change_internal(Some(expected_revision), updated)
    }

    /// Perform shared-controller Undo, returning whether the document revision actually changed.
    pub fn undo(&self) -> Result<bool> {
        if self.live_recovery.has_pending() {
            return Ok(false);
        }
        self.clear_typing_group();
        let before = self.revision();
        let transaction_id = self.next_transaction_id()?;
        let mut controller = self
            .handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        controller
            .dispatch(RuntimeCommand::Undo {
                view_id: self.view_id,
                transaction_id,
            })
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        drop(controller);
        Ok(self.revision() != before)
    }

    /// Perform shared-controller Redo, returning whether the document revision actually changed.
    pub fn redo(&self) -> Result<bool> {
        if self.live_recovery.has_pending() {
            return Ok(false);
        }
        self.clear_typing_group();
        let before = self.revision();
        let transaction_id = self.next_transaction_id()?;
        let mut controller = self
            .handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        controller
            .dispatch(RuntimeCommand::Redo {
                view_id: self.view_id,
                transaction_id,
            })
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        drop(controller);
        Ok(self.revision() != before)
    }

    /// Normalize the resident document's line endings; broadcast as a shared coordinate-free transaction so sibling views and the recovery journal stay in sync.
    pub fn normalize_line_endings(&self, ending: LineEnding) -> Result<bool> {
        self.ensure_no_pending_live_recovery()?;
        self.clear_typing_group();
        let before = self.revision();
        let selection = self.selection();
        let transaction_id = self.next_transaction_id()?;
        let mut controller = self
            .handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        controller
            .dispatch(RuntimeCommand::NormalizeLineEndings {
                view_id: self.view_id,
                transaction_id,
                ending,
                selection_before: selection,
                selection_after: selection,
            })
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        drop(controller);
        Ok(self.revision() != before)
    }

    /// Explicitly switch the document encoding (e.g. converting non-UTF-8 to UTF-8 to unlock editing).
    pub fn set_encoding(&self, encoding: TextEncoding) -> Result<DocumentRevision> {
        self.ensure_no_pending_live_recovery()?;
        let transaction_id = self.next_transaction_id()?;
        self.handle
            .set_encoding(self.view_id, transaction_id, encoding)
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }

    /// Enqueue and obtain the immutable save snapshot; saving is forbidden while pending-recovery Live input has not entered the authoritative body.
    pub fn request_save_snapshot(&self) -> Result<Option<DocumentSaveSnapshot>> {
        self.ensure_no_pending_live_recovery()?;
        self.handle
            .request_save_snapshot()
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }

    /// Mark the save as successful and update the baseline identity.
    pub fn complete_save(&self, revision: DocumentRevision, identity: FileIdentity) -> Result<()> {
        self.handle
            .complete_save(revision, identity)
            .map(|_| ())
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }

    /// Mark the save as failed, keeping the dirty state intact.
    pub fn fail_save(&self, revision: DocumentRevision, code: SaveFailureCode) -> Result<()> {
        self.handle
            .fail_save(revision, code)
            .map(|_| ())
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }

    /// Discard current unsaved changes after verifying the expected held lease count; pending-recovery input blocks discarding to prevent silent data loss.
    pub fn discard_for_owned_leases(
        &self,
        expected_owned_leases: usize,
    ) -> Result<bool, Box<ControllerError>> {
        if self.live_recovery.has_pending() {
            return Err(Box::new(ControllerError::Mutation(
                "pending live recovery input blocks discarding changes".to_owned(),
            )));
        }
        self.handle
            .discard_current_changes_for_owned_leases(expected_owned_leases)
            .map_err(Box::new)
    }

    /// Install a `DocumentSession` freshly re-prepared from disk.
    pub fn reload_prepared_after_confirmation(
        &self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        prepared: DocumentSession,
    ) -> Result<()> {
        self.ensure_no_pending_live_recovery()?;
        let mut controller = self
            .handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        controller
            .reload_prepared_document_after_confirmation(
                expected_revision,
                expected_identity,
                prepared,
            )
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }

    /// Check whether the on-disk file changed externally relative to the open baseline.
    pub fn external_change(&self) -> Result<ExternalChange, PagedDocumentError> {
        self.with_session(DocumentSession::external_change)
            .map_err(|error| PagedDocumentError::InvalidTransaction(error.to_string()))?
    }

    fn next_transaction_id(&self) -> Result<TransactionId> {
        self.handle
            .next_transaction_id()
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }
}

/// Build a resident `DocumentSession` for the given Markdown disk path (shared by open and reload).
pub fn build_markdown_session_for_path(
    path: &Path,
    probe: &OpenProbe,
    policy: LoadingPolicy,
) -> Result<DocumentSession> {
    let original = FileSource::open(path)?;
    let prepared = prepare_utf8_source(original.clone(), probe.encoding.clone())?;
    let source_identity = original.identity()?;
    let mut profile = probe.profile();
    profile.format = DocumentFormat::Markdown;
    let plan = OpenPolicyResolver.resolve(policy, &profile);
    if plan.backend != DocumentBackendKind::Resident {
        bail!("markdown file '{}' requires Paged backend", path.display());
    }
    let runtime_identity = FileIdentity::from(&source_identity);
    let utf8_source = prepared.source();
    let len = utf8_source.logical_len();
    let bytes = utf8_source.read_range(0, len)?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| anyhow::anyhow!("prepared markdown source is not valid UTF-8"))?;
    let store = DocumentStore::Resident(Box::new(ResidentDocument::new(
        text,
        probe.encoding.clone(),
        source_identity,
    )));
    DocumentSession::new(profile, store, plan, runtime_identity)
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}

/// Filter controller events to determine whether the target shared document's body changed.
#[must_use]
pub fn events_include_body_change(events: &[DocumentEvent], document_id: DocumentId) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            DocumentEvent::RevisionChanged {
                document_id: id,
                ..
            } if *id == document_id
        )
    })
}

/// Filter controller events to determine whether the target shared document received an external disk-conflict notification.
#[must_use]
pub fn events_include_external_conflict(events: &[DocumentEvent], document_id: DocumentId) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            DocumentEvent::ExternalConflict {
                document_id: id,
                ..
            } if *id == document_id
        )
    })
}

/// Take the revision, file identity, and event sequence number carried by the target document's most recent save completion.
///
/// Only match `Saved`, not standalone `IdentityChanged`: the latter is also produced by reload/external acceptance.
/// Post-save cleanup must also obtain the `revision`, otherwise late events would wrongly clear, by the newer current revision,
/// new recovery journal records produced by continued typing during the save.
#[must_use]
pub fn events_saved_identity(
    events: &[DocumentEvent],
    document_id: DocumentId,
) -> Option<(u64, DocumentRevision, FileIdentity)> {
    events.iter().rev().find_map(|event| match event {
        DocumentEvent::Saved {
            sequence,
            document_id: id,
            revision,
            identity,
            ..
        } if *id == document_id => Some((*sequence, *revision, identity.clone())),
        _ => None,
    })
}

/// Take the sequence number of the target document's most recent external conflict event, letting the poller compare ordering with the same batch's `Saved`.
#[must_use]
pub fn events_latest_external_conflict_sequence(
    events: &[DocumentEvent],
    document_id: DocumentId,
) -> Option<u64> {
    events
        .iter()
        .filter_map(|event| match event {
            DocumentEvent::ExternalConflict {
                sequence,
                document_id: id,
                ..
            } if *id == document_id => Some(*sequence),
            _ => None,
        })
        .max()
}

/// Take the sequence number and classification of the target document's most recent watcher-layer silent conflict.
pub fn events_latest_external_sync_conflict(
    events: &[DocumentEvent],
    document_id: DocumentId,
) -> Option<(u64, ExternalConflictReason)> {
    events
        .iter()
        .filter_map(|event| match event {
            DocumentEvent::ExternalSyncConflict {
                sequence,
                document_id: id,
                reason,
                ..
            } if *id == document_id => Some((*sequence, *reason)),
            _ => None,
        })
        .max_by_key(|(sequence, _)| *sequence)
}

/// Take key information of the target document's most recent external sync-resolution/refresh/auto-merge event.
pub fn events_latest_external_sync_resolution(
    events: &[DocumentEvent],
    document_id: DocumentId,
) -> Option<(u64, DocumentRevision, bool, ExternalSyncResolution)> {
    events
        .iter()
        .filter_map(|event| match event {
            DocumentEvent::ExternalSyncResolved {
                sequence,
                document_id: id,
                revision,
                dirty,
                resolution,
                ..
            } if *id == document_id => Some((*sequence, *revision, *dirty, *resolution)),
            _ => None,
        })
        .max_by_key(|(sequence, _, _, _)| *sequence)
}

/// Return the user-facing encoding name label.
#[must_use]
pub fn markdown_encoding_label(encoding: &TextEncoding) -> String {
    match encoding {
        TextEncoding::Utf8 { bom: false } => "UTF-8".to_owned(),
        TextEncoding::Utf8 { bom: true } => "UTF-8 BOM".to_owned(),
        TextEncoding::Utf16Le => "UTF-16 LE".to_owned(),
        TextEncoding::Utf16Be => "UTF-16 BE".to_owned(),
        TextEncoding::Legacy(label) => label.to_ascii_uppercase(),
    }
}

/// Return the canonical format identifier the Markdown plugin accepts.
#[must_use]
pub const fn markdown_format_id() -> FormatId {
    FormatId::MARKDOWN
}
