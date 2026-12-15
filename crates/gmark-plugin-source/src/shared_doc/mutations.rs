// @author kongweiguang

//! Transaction, Undo/Redo, save-queue, reload, and session-builder helpers for `SharedSourceDocument`.

use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use anyhow::{Result, bail};
use gmark_document::LineEnding;
use gmark_document_core::{
    DocumentBackendKind, DocumentRevision, DocumentSnapshot, LoadingPolicy, OpenPolicyResolver,
    SourceAffinity, SourceEdit, SourceSelection, TextEncoding, Transaction, TypingGroupId,
};
use gmark_document_runtime::{
    ControllerError, DocumentCommand as RuntimeCommand, DocumentEvent, DocumentId,
    DocumentSaveSnapshot, DocumentSession, DocumentStore, ExternalConflictReason,
    ExternalSyncResolution, FileIdentity, ResidentDocument, SaveFailureCode, TransactionId,
};
use gmark_paged_document::{
    FileSource, LineIndex, OpenProbe, OpenStrategy, PagedDocument, prepare_utf8_source,
};

use super::SharedSourceDocument;

impl SharedSourceDocument {
    /// 返回文档级保存门禁原因；所有 Source Save 入口在准备/落盘前共享同一判定。
    #[must_use]
    pub fn save_blocked_reason(&self) -> Option<String> {
        self.handle.save_blocked_reason().ok().flatten()
    }

    /// 共享保存门禁也应冻结与保存/恢复语义耦合的写入口，避免绕过 Markdown 待恢复状态。
    fn ensure_not_save_blocked(&self) -> Result<()> {
        if let Some(reason) = self.save_blocked_reason() {
            bail!("pending live recovery input blocks this operation until resolved: {reason}");
        }
        Ok(())
    }

    /// Returns this view's independent selection tracked on the shared controller.
    #[must_use]
    pub fn selection(&self) -> SourceSelection {
        self.handle
            .lock()
            .ok()
            .and_then(|ctrl| ctrl.view_selection(self.view_id))
            .unwrap_or_default()
    }

    /// Updates this view's independent selection without affecting sibling views.
    pub fn set_selection(&self, selection: SourceSelection) -> Result<()> {
        if !self.registered.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut controller = self
            .handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        controller.set_view_selection(self.view_id, selection);
        Ok(())
    }

    /// Replaces `range` with `replacement` as one atomic controller transaction.
    pub fn replace_range(
        &self,
        range: Range<u64>,
        replacement: impl Into<Arc<str>>,
    ) -> Result<(DocumentRevision, SourceSelection)> {
        let replacement = replacement.into();
        let before = self.selection();
        let caret = range.start.saturating_add(replacement.len() as u64);
        let after = SourceSelection::collapsed(caret, SourceAffinity::After);
        let transaction_id = self.next_transaction_id()?;
        let base_revision = DocumentRevision(self.revision());
        let transaction =
            Transaction::new(base_revision, vec![SourceEdit::new(range, replacement)]);
        self.apply_transaction(transaction_id, transaction, before, after)?;
        Ok((DocumentRevision(self.revision()), after))
    }

    /// Applies an explicit transaction with before/after selections.
    pub fn apply_transaction(
        &self,
        transaction_id: TransactionId,
        transaction: Transaction,
        selection_before: SourceSelection,
        selection_after: SourceSelection,
    ) -> Result<()> {
        let mut controller = self
            .handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        controller
            .dispatch(RuntimeCommand::ApplyTransaction {
                view_id: self.view_id,
                transaction_id,
                transaction,
                selection_before,
                selection_after,
            })
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }

    /// Applies a coalesced typing transaction under `group_id`.
    pub fn apply_typing_transaction(
        &self,
        transaction_id: TransactionId,
        transaction: Transaction,
        selection_before: SourceSelection,
        selection_after: SourceSelection,
        group_id: TypingGroupId,
    ) -> Result<()> {
        let mut controller = self
            .handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        controller
            .dispatch(RuntimeCommand::ApplyTypingTransaction {
                view_id: self.view_id,
                transaction_id,
                transaction,
                selection_before,
                selection_after,
                group_id,
            })
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }

    /// Executes controller Undo and returns `true` if document revision changed.
    pub fn undo(&self) -> Result<bool> {
        if self.save_blocked_reason().is_some() {
            return Ok(false);
        }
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

    /// Executes controller Redo and returns `true` if document revision changed.
    pub fn redo(&self) -> Result<bool> {
        if self.save_blocked_reason().is_some() {
            return Ok(false);
        }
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

    /// Normalizes line endings on Resident documents as a shared revision event.
    pub fn normalize_line_endings(&self, ending: LineEnding) -> Result<bool> {
        if self.save_blocked_reason().is_some() {
            return Ok(false);
        }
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

    /// Updates document encoding metadata (e.g., explicit conversion to UTF-8).
    pub fn set_encoding(&self, encoding: TextEncoding) -> Result<DocumentRevision> {
        self.ensure_not_save_blocked()?;
        let transaction_id = self.next_transaction_id()?;
        self.handle
            .set_encoding(self.view_id, transaction_id, encoding)
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }

    /// Captures an immutable save snapshot for recovery or persistence.
    pub fn save_snapshot(&self) -> Result<DocumentSaveSnapshot> {
        let controller = self
            .handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        Ok(controller.save_snapshot())
    }

    /// Enqueues a save snapshot in the controller's serialized save queue.
    pub fn request_save_snapshot(&self) -> Result<Option<DocumentSaveSnapshot>> {
        self.handle
            .request_save_snapshot()
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }

    /// Marks an in-flight save snapshot as completed with the newly written file identity.
    pub fn complete_save(&self, revision: DocumentRevision, identity: FileIdentity) -> Result<()> {
        self.handle
            .complete_save(revision, identity)
            .map(|_| ())
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }

    /// Marks an in-flight save snapshot as failed without mutating baseline dirty state.
    pub fn fail_save(&self, revision: DocumentRevision, code: SaveFailureCode) -> Result<()> {
        self.handle
            .fail_save(revision, code)
            .map(|_| ())
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }

    /// Captures an immutable `DocumentSnapshot` handle for lock-free background reads.
    pub fn snapshot(&self) -> Result<Arc<dyn DocumentSnapshot>> {
        self.with_session(DocumentSession::snapshot)
    }

    /// Discards unsaved changes when `expected_owned_leases` matches total active leases.
    pub fn discard_for_owned_leases(
        &self,
        expected_owned_leases: usize,
    ) -> Result<bool, Box<ControllerError>> {
        if let Some(reason) = self.save_blocked_reason() {
            return Err(Box::new(ControllerError::SaveBlocked(reason)));
        }
        self.handle
            .discard_current_changes_for_owned_leases(expected_owned_leases)
            .map_err(Box::new)
    }

    /// Installs a freshly prepared session from disk, replacing current content cleanly.
    pub fn reload_prepared_after_confirmation(
        &self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        prepared: DocumentSession,
    ) -> Result<()> {
        self.ensure_not_save_blocked()?;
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

    /// Returns the next monotonic `TransactionId` from the shared controller.
    pub fn next_transaction_id(&self) -> Result<TransactionId> {
        self.handle
            .next_transaction_id()
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }
}

/// Builds a `DocumentSession` for `path` matching `probe.strategy` (Resident vs Paged).
pub fn build_session_for_path(
    path: &Path,
    probe: &OpenProbe,
    policy: LoadingPolicy,
) -> Result<DocumentSession> {
    let original = FileSource::open(path)?;
    let prepared = prepare_utf8_source(original.clone(), probe.encoding.clone())?;
    let source_identity = original.identity()?;
    let profile = probe.profile();
    let mut resolved_policy = policy;
    if probe.strategy == OpenStrategy::Paged
        && OpenPolicyResolver
            .resolve(resolved_policy, &profile)
            .backend
            == DocumentBackendKind::Resident
    {
        resolved_policy.force_safe_source = true;
    }
    let plan = OpenPolicyResolver.resolve(resolved_policy, &profile);
    let runtime_identity = FileIdentity::from(&source_identity);
    let store = if probe.strategy == OpenStrategy::Paged {
        let index = LineIndex::build(prepared.source())?;
        let paged = PagedDocument::from_prepared(prepared, index)?;
        DocumentStore::Paged(Box::new(paged))
    } else {
        let utf8_source = prepared.source();
        let len = utf8_source.identity()?.len;
        let bytes = utf8_source.read_range(0, len)?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| anyhow::anyhow!("prepared source is not valid UTF-8"))?;
        DocumentStore::Resident(Box::new(ResidentDocument::new(
            text,
            probe.encoding.clone(),
            source_identity,
        )))
    };
    DocumentSession::new(profile, store, plan, runtime_identity)
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}

/// Filters polled controller events to check whether body content changed on `document_id`.
#[must_use]
pub fn events_include_body_change(events: &[DocumentEvent], document_id: DocumentId) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            DocumentEvent::RevisionChanged {
                document_id: id, ..
            } if *id == document_id
        )
    })
}

/// Filters polled controller events to check whether an external disk conflict arrived on `document_id`.
#[must_use]
pub fn events_include_external_conflict(events: &[DocumentEvent], document_id: DocumentId) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            DocumentEvent::ExternalConflict {
                document_id: id, ..
            } if *id == document_id
        )
    })
}

/// 取目标文档最近一次保存完成携带的修订、文件身份与事件序号。
///
/// 只匹配 `Saved` 而不匹配单独 `IdentityChanged`：后者也会由重载/外部接受产生。
/// 保存后置清理必须同时拿到 `revision`，否则迟到事件会按当前更新的修订误清
/// 保存期间继续输入产生的新恢复日志。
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

/// 取目标文档最近一次外部冲突事件的序号，供轮询器与同批 `Saved` 比较先后。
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

/// 取目标文档最近一次监听层静默冲突的序号与分类。
#[must_use]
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

/// 取目标文档最近一次外部同步解除/刷新/自动合并事件的关键信息。
#[must_use]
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
