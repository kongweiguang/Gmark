// @author kongweiguang

//! Background worker loop for ordered crash-recovery writes, checkpoints, and discards.

use std::path::{Path, PathBuf};
use std::sync::Weak;
use std::sync::mpsc;

use gmark_document::{SourceDocument, SourceFormatSnapshot};
use gmark_document_core::{DocumentRevision, RecoveryAction, RecoveryRecord};
use gmark_document_runtime::{DocumentSaveSnapshot, ResidentRecoveryJournal};
use gmark_paged_document::PagedDocumentError;

use super::worker::{RecoveryJob, SharedRecoveryState};
use super::{RetiredRecoveryJournal, SourceRecoveryJournal, remove_file_if_present};

struct WorkerContext {
    journal: Option<SourceRecoveryJournal>,
    recovery_dir: Option<PathBuf>,
    source_path: Option<PathBuf>,
    format_id: Option<String>,
    last_record_revision: Option<DocumentRevision>,
    retired_queue: Vec<RetiredRecoveryJournal>,
    last_checkpoint_error: Option<String>,
    last_clean_resident: Option<(String, SourceFormatSnapshot)>,
    paged_applied: Vec<Vec<RecoveryRecord>>,
    paged_undone: Vec<Vec<RecoveryRecord>>,
    journal_redo_depth: usize,
}

impl WorkerContext {
    fn new(
        journal: Option<SourceRecoveryJournal>,
        recovery_dir: Option<PathBuf>,
        source_path: Option<PathBuf>,
    ) -> Self {
        let format_id = journal
            .as_ref()
            .and_then(SourceRecoveryJournal::format_id)
            .map(str::to_owned);
        Self {
            journal,
            recovery_dir,
            source_path,
            format_id,
            last_record_revision: None,
            retired_queue: Vec::new(),
            last_checkpoint_error: None,
            last_clean_resident: None,
            paged_applied: Vec::new(),
            paged_undone: Vec::new(),
            journal_redo_depth: 0,
        }
    }

    fn effective_source_path<'a>(&'a self, snapshot: &'a DocumentSaveSnapshot) -> Option<&'a Path> {
        let canonical = snapshot.identity.canonical_path.as_path();
        if !canonical.as_os_str().is_empty() {
            Some(canonical)
        } else {
            self.source_path.as_deref()
        }
    }

    fn ensure_journal(
        &mut self,
        snapshot: &DocumentSaveSnapshot,
        revision: DocumentRevision,
        shared: &Weak<SharedRecoveryState>,
    ) -> bool {
        if self.journal.is_some() {
            return true;
        }
        let Some(dir) = self.recovery_dir.as_deref() else {
            return false;
        };
        let created = if snapshot.source_format.is_some() {
            self.create_fresh_resident_journal(dir, snapshot)
        } else {
            let source_path = self.effective_source_path(snapshot);
            SourceRecoveryJournal::create_from_snapshot(dir, source_path, snapshot)
        };
        match created {
            Ok(journal) => {
                if let Some(state) = shared.upgrade() {
                    state.set_journal_path(Some(journal.path().to_path_buf()));
                }
                self.journal = Some(journal);
                self.journal_redo_depth = 0;
                true
            }
            Err(error) => {
                if let Some(state) = shared.upgrade() {
                    state.set_error(format!(
                        "failed to reinitialize recovery journal at revision {}: {error}",
                        revision.0
                    ));
                }
                false
            }
        }
    }

    fn create_fresh_resident_journal(
        &self,
        recovery_dir: &Path,
        snapshot: &DocumentSaveSnapshot,
    ) -> Result<SourceRecoveryJournal, PagedDocumentError> {
        let path = self
            .effective_source_path(snapshot)
            .map(Path::to_path_buf)
            .filter(|p| !p.as_os_str().is_empty());
        let (base_text, base_format) = self.last_clean_resident.clone().unwrap_or_else(|| {
            let empty = SourceDocument::new("");
            (empty.text(), empty.source_format())
        });
        ResidentRecoveryJournal::create_formatted(recovery_dir, path, base_text, base_format)
            .map(|journal| {
                let journal = match self.format_id.as_deref() {
                    Some(id) => journal.with_format_id(id),
                    None => journal,
                };
                SourceRecoveryJournal::Resident(Box::new(journal))
            })
            .map_err(|error| PagedDocumentError::Recovery(error.to_string()))
    }

    fn handle_record(
        &mut self,
        revision: DocumentRevision,
        snapshot: &DocumentSaveSnapshot,
        record: &RecoveryRecord,
        shared: &Weak<SharedRecoveryState>,
    ) {
        if shared.upgrade().is_some_and(|state| state.is_discarded()) {
            return;
        }
        if snapshot.source_format.is_none() {
            self.handle_paged_record(revision, snapshot, record, shared);
        } else {
            self.handle_resident_record(revision, snapshot, record, shared);
        }
    }

    fn handle_resident_record(
        &mut self,
        revision: DocumentRevision,
        snapshot: &DocumentSaveSnapshot,
        record: &RecoveryRecord,
        shared: &Weak<SharedRecoveryState>,
    ) {
        if !self.ensure_journal(snapshot, revision, shared) {
            return;
        }
        if let Some(active) = self.journal.as_mut()
            && self.last_record_revision.is_none_or(|prev| revision > prev)
        {
            if let Err(error) = active.record_snapshot(snapshot, record) {
                if let Some(state) = shared.upgrade() {
                    state.set_error(format!("recovery revision {} failed: {error}", revision.0));
                }
            } else {
                self.last_record_revision = Some(revision);
            }
        }
    }

    fn handle_paged_record(
        &mut self,
        revision: DocumentRevision,
        snapshot: &DocumentSaveSnapshot,
        record: &RecoveryRecord,
        shared: &Weak<SharedRecoveryState>,
    ) {
        match &record.action {
            RecoveryAction::Transaction(_) => {
                self.paged_applied.push(vec![record.clone()]);
                self.paged_undone.clear();
                self.journal_redo_depth = 0;
                if self.ensure_journal(snapshot, revision, shared) {
                    self.write_paged_record(revision, snapshot, record, shared);
                }
            }
            RecoveryAction::TypingTransaction { group_id, .. } => {
                let coalesced = self.paged_applied.last_mut().is_some_and(|last| {
                    let same_group = last.last().is_some_and(|prev| {
                        matches!(
                            prev.action,
                            RecoveryAction::TypingTransaction { group_id: prev_id, .. }
                                if prev_id == *group_id
                        )
                    });
                    if same_group {
                        last.push(record.clone());
                    }
                    same_group
                });
                if !coalesced {
                    self.paged_applied.push(vec![record.clone()]);
                }
                self.paged_undone.clear();
                self.journal_redo_depth = 0;
                if self.ensure_journal(snapshot, revision, shared) {
                    self.write_paged_record(revision, snapshot, record, shared);
                }
            }
            RecoveryAction::Undo => {
                if let Some(group) = self.paged_applied.pop() {
                    self.paged_undone.push(group);
                }
                if self.journal.is_some()
                    && self.write_paged_record(revision, snapshot, record, shared)
                {
                    self.journal_redo_depth = self.journal_redo_depth.saturating_add(1);
                }
            }
            RecoveryAction::Redo => {
                let redone_group = self.paged_undone.pop();
                if let Some(group) = &redone_group {
                    self.paged_applied.push(group.clone());
                }
                if self.journal.is_some() && self.journal_redo_depth > 0 {
                    if self.write_paged_record(revision, snapshot, record, shared) {
                        self.journal_redo_depth = self.journal_redo_depth.saturating_sub(1);
                    }
                } else if let Some(group) = redone_group
                    && self.ensure_journal(snapshot, revision, shared)
                {
                    for forward in &group {
                        let _ = self.write_paged_record(revision, snapshot, forward, shared);
                    }
                    self.journal_redo_depth = 0;
                }
            }
        }
    }

    fn write_paged_record(
        &mut self,
        revision: DocumentRevision,
        snapshot: &DocumentSaveSnapshot,
        record: &RecoveryRecord,
        shared: &Weak<SharedRecoveryState>,
    ) -> bool {
        let Some(active) = self.journal.as_mut() else {
            return false;
        };
        if let Err(error) = active.record_snapshot(snapshot, record) {
            if let Some(state) = shared.upgrade() {
                state.set_error(format!("recovery revision {} failed: {error}", revision.0));
            }
            false
        } else {
            self.last_record_revision = Some(revision);
            true
        }
    }

    fn handle_checkpoint(
        &mut self,
        revision: DocumentRevision,
        snapshot: &DocumentSaveSnapshot,
        replacement: Option<SourceRecoveryJournal>,
        is_clean_undo: bool,
        shared: &Weak<SharedRecoveryState>,
    ) {
        self.last_checkpoint_error = None;
        if !snapshot.identity.canonical_path.as_os_str().is_empty() {
            self.source_path = Some(snapshot.identity.canonical_path.clone());
        }
        if let Some(format) = snapshot.source_format.clone()
            && let Ok(bytes) = snapshot.read_all()
            && let Ok(text) = String::from_utf8(bytes)
        {
            self.last_clean_resident = Some((text, format));
        }
        if is_clean_undo {
            if self.paged_applied.len() == 1 {
                if let Some(group) = self.paged_applied.pop() {
                    self.paged_undone.push(group);
                }
            } else if !self.paged_applied.is_empty() {
                let merged = self.paged_applied.drain(..).flatten().collect::<Vec<_>>();
                self.paged_undone.push(merged);
            }
        } else {
            self.paged_applied.clear();
            self.paged_undone.clear();
        }
        self.journal_redo_depth = 0;

        let current_ok = self
            .last_record_revision
            .is_none_or(|prev| revision >= prev);
        if current_ok && let Some(active) = self.journal.as_mut() {
            let is_paged = active.is_paged();
            let mut retired_current = false;
            if let Err(error) = active.checkpoint_snapshot(snapshot) {
                retired_current = true;
                let (retired, marker_err) = active.retire_for_cleanup();
                self.retired_queue.push(retired.clone());
                if let Some(state) = shared.upgrade() {
                    state.push_retired(retired);
                    let detail = marker_err
                        .as_ref()
                        .map(|err| format!("{error}; suppression failed: {err}"))
                        .unwrap_or_else(|| error.to_string());
                    state.set_error(detail.clone());
                    if marker_err.is_some() {
                        self.last_checkpoint_error = Some(detail);
                    }
                } else if let Some(err) = marker_err {
                    self.last_checkpoint_error =
                        Some(format!("{error}; suppression failed: {err}"));
                }
            } else if let Some(state) = shared.upgrade() {
                state.record_checkpoint_completed();
            }
            if retired_current || (replacement.is_none() && is_paged) {
                self.journal = None;
                if let Some(state) = shared.upgrade() {
                    state.set_journal_path(None);
                }
            }
        }
        if let Some(next_journal) = replacement {
            if let Some(state) = shared.upgrade() {
                state.set_journal_path(Some(next_journal.path().to_path_buf()));
            }
            self.journal = Some(next_journal);
        }
        self.last_record_revision = Some(revision);
    }

    fn handle_discard(
        &mut self,
        ack: mpsc::SyncSender<Result<(), String>>,
        shared: &Weak<SharedRecoveryState>,
    ) {
        let mut discard_error: Option<String> = None;
        if let Some(active) = self.journal.take()
            && let Err(error) = remove_file_if_present(active.path())
        {
            let (retired, marker_err) = active.retire_for_cleanup();
            self.retired_queue.push(retired.clone());
            if let Some(state) = shared.upgrade() {
                state.push_retired(retired);
            }
            if let Some(err) = marker_err {
                discard_error = Some(format!("{error}; suppression failed: {err}"));
            }
        }
        self.paged_applied.clear();
        self.paged_undone.clear();
        self.journal_redo_depth = 0;
        self.retired_queue
            .retain(|item| item.retry_cleanup().is_err());
        if let Some(state) = shared.upgrade() {
            state.set_journal_path(None);
            state.record_checkpoint_completed();
            if let Some(err) = &discard_error {
                state.set_error(err.clone());
            }
        }
        let _ = ack.send(match discard_error {
            None => Ok(()),
            Some(err) => Err(err),
        });
    }
}

pub(super) fn run_recovery_thread(
    journal: Option<SourceRecoveryJournal>,
    recovery_dir: Option<PathBuf>,
    source_path: Option<PathBuf>,
    receiver: mpsc::Receiver<RecoveryJob>,
    shared: Weak<SharedRecoveryState>,
) {
    let mut ctx = WorkerContext::new(journal, recovery_dir, source_path);
    while let Ok(job) = receiver.recv() {
        ctx.retired_queue
            .retain(|item| item.retry_cleanup().is_err());
        match job {
            RecoveryJob::Record {
                revision,
                snapshot,
                record,
            } => ctx.handle_record(revision, &snapshot, &record, &shared),
            RecoveryJob::Checkpoint {
                revision,
                snapshot,
                replacement,
                is_clean_undo,
            } => ctx.handle_checkpoint(revision, &snapshot, replacement, is_clean_undo, &shared),
            RecoveryJob::Discard { ack } => {
                ctx.handle_discard(ack, &shared);
                break;
            }
            RecoveryJob::Flush { ack } => {
                let _ = ack.send(match ctx.last_checkpoint_error.take() {
                    None => Ok(()),
                    Some(err) => Err(err),
                });
            }
        }
    }
    for retired in ctx.retired_queue {
        let _ = retired.retry_cleanup();
    }
}
