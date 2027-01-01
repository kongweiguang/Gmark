// @author kongweiguang

//! Background worker loop for ordered crash-recovery writes, checkpoints, and discards.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use gmark_document::{SourceDocument, SourceFormatSnapshot};
use gmark_document_core::{
    DocumentRevision, RecoveryAction, RecoveryRecord, SourceAffinity, SourceSelection,
};
use gmark_document_runtime::{DocumentSaveSnapshot, ResidentRecoveryJournal};
use gmark_paged_document::PagedDocumentError;

use super::worker::{
    RecoveryJob, RecoveryMailbox, SharedRecoveryState, record_payload_bytes, snapshot_weight,
};
use super::{RetiredRecoveryJournal, SourceRecoveryJournal, remove_file_if_present};

/// Internal writer operation kept in strict order across failures and retries.
enum PendingKind {
    Record {
        revision: DocumentRevision,
        snapshot: DocumentSaveSnapshot,
        record: RecoveryRecord,
    },
    RebindFormat {
        revision: DocumentRevision,
        format_id: String,
        source_language: Option<String>,
        snapshot: DocumentSaveSnapshot,
        selection: SourceSelection,
        anchor_affinity: Option<SourceAffinity>,
        head_affinity: Option<SourceAffinity>,
        view_mode: String,
        dirty: bool,
    },
    Checkpoint {
        revision: DocumentRevision,
        snapshot: DocumentSaveSnapshot,
        replacement: Option<SourceRecoveryJournal>,
        is_clean_undo: bool,
    },
    /// Final states are discarded for cleanup purposes. If there are any failures, the command itself will be retained, allowing for re-disposal or retrying after corrections have been made.
    Discard,
}

struct PendingJob {
    kind: PendingKind,
}

impl PendingJob {
    /// Constructs a record command; Paged retries recompute target history from durable state.
    fn record(
        revision: DocumentRevision,
        snapshot: DocumentSaveSnapshot,
        record: RecoveryRecord,
    ) -> Self {
        Self {
            kind: PendingKind::Record {
                revision,
                snapshot,
                record,
            },
        }
    }

    /// The task of re-binding the construction format/language is executed in strict order, alongside any retry mechanisms and queue barriers that may be involved.
    // Reason: corresponds one-to-one with RecoveryJob::RebindFormat fields; remove when the recovery layer converges onto a RebindFormatPayload parameter object.
    #[allow(clippy::too_many_arguments)]
    fn rebind_format(
        format_id: String,
        source_language: Option<String>,
        snapshot: DocumentSaveSnapshot,
        selection: SourceSelection,
        anchor_affinity: Option<SourceAffinity>,
        head_affinity: Option<SourceAffinity>,
        view_mode: String,
        dirty: bool,
    ) -> Self {
        let revision = snapshot.revision;
        Self {
            kind: PendingKind::RebindFormat {
                revision,
                format_id,
                source_language,
                snapshot,
                selection,
                anchor_affinity,
                head_affinity,
                view_mode,
                dirty,
            },
        }
    }

    /// Constructs a checkpoint command; replacement journals move ownership into the job.
    fn checkpoint(
        revision: DocumentRevision,
        snapshot: DocumentSaveSnapshot,
        replacement: Option<SourceRecoveryJournal>,
        is_clean_undo: bool,
    ) -> Self {
        Self {
            kind: PendingKind::Checkpoint {
                revision,
                snapshot,
                replacement,
                is_clean_undo,
            },
        }
    }

    fn discard() -> Self {
        Self {
            kind: PendingKind::Discard,
        }
    }

    /// Estimates retained snapshot/record bytes so queued and failed jobs share one memory bound.
    fn weight(&self) -> usize {
        match &self.kind {
            PendingKind::Record {
                snapshot, record, ..
            } => snapshot_weight(snapshot).saturating_add(record_payload_bytes(record)),
            PendingKind::RebindFormat { snapshot, .. }
            | PendingKind::Checkpoint { snapshot, .. } => snapshot_weight(snapshot),
            PendingKind::Discard => 0,
        }
    }
}

pub(super) struct WorkerContext {
    journal: Option<SourceRecoveryJournal>,
    recovery_dir: Option<PathBuf>,
    source_path: Option<PathBuf>,
    format_id: Option<String>,
    source_language: Option<String>,
    initial_snapshot: Option<DocumentSaveSnapshot>,
    initial_source_path: Option<PathBuf>,
    last_record_revision: Option<DocumentRevision>,
    barrier_revision: Option<DocumentRevision>,
    highest_record_revision: Option<DocumentRevision>,
    failed_jobs: VecDeque<PendingJob>,
    retired_queue: Vec<RetiredRecoveryJournal>,
    last_checkpoint_error: Option<String>,
    last_clean_resident: Option<(String, SourceFormatSnapshot)>,
    paged_applied: Vec<Vec<RecoveryRecord>>,
    paged_undone: Vec<Vec<RecoveryRecord>>,
    journal_redo_depth: usize,
}

impl WorkerContext {
    /// Initializes worker state; journal creation stays lazy on this thread to avoid UI disk IO.
    fn new(
        journal: Option<SourceRecoveryJournal>,
        recovery_dir: Option<PathBuf>,
        source_path: Option<PathBuf>,
        initial_snapshot: Option<DocumentSaveSnapshot>,
        format_id: Option<String>,
    ) -> Self {
        let format_id = journal
            .as_ref()
            .and_then(SourceRecoveryJournal::format_id)
            .map(str::to_owned)
            .or(format_id);
        let source_language = journal
            .as_ref()
            .and_then(SourceRecoveryJournal::source_language)
            .map(str::to_owned);
        let initial_source_path = source_path.clone();
        Self {
            journal,
            recovery_dir,
            source_path,
            format_id,
            source_language,
            initial_snapshot,
            initial_source_path,
            last_record_revision: None,
            barrier_revision: None,
            highest_record_revision: None,
            failed_jobs: VecDeque::new(),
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

    /// Reports a visible error on the shared state when it is still alive.
    fn report_error(shared: &Weak<SharedRecoveryState>, message: String) {
        if let Some(state) = shared.upgrade() {
            state.set_error(message);
        }
    }

    /// Mirrors retained failure count/bytes into shared state for bounded admission and visibility.
    fn sync_failed_count(&self, shared: &Weak<SharedRecoveryState>) {
        if let Some(state) = shared.upgrade() {
            state.set_failed_commands(self.failed_jobs.len(), self.failed_job_bytes());
        }
    }

    fn failed_job_bytes(&self) -> usize {
        self.failed_jobs
            .iter()
            .fold(0usize, |total, job| total.saturating_add(job.weight()))
    }

    /// Lazily creates the journal on the worker thread from initial snapshot or clean baseline.
    fn ensure_journal(
        &mut self,
        snapshot: &DocumentSaveSnapshot,
        revision: DocumentRevision,
        shared: &Weak<SharedRecoveryState>,
    ) -> Result<bool, String> {
        if self.journal.is_some() {
            return Ok(true);
        }
        let Some(dir) = self.recovery_dir.clone() else {
            return Ok(false);
        };
        let created = if let Some(initial_snapshot) = self.initial_snapshot.clone() {
            let initial_path = self.initial_source_path.clone().or_else(|| {
                let canonical = initial_snapshot.identity.canonical_path.as_path();
                (!canonical.as_os_str().is_empty()).then(|| canonical.to_path_buf())
            });
            SourceRecoveryJournal::create_from_snapshot_with_metadata(
                &dir,
                initial_path.as_deref(),
                &initial_snapshot,
                self.format_id.as_deref(),
                self.source_language.as_deref(),
            )
        } else if snapshot.source_format.is_some() {
            self.create_fresh_resident_journal(&dir, snapshot)
        } else {
            let source_path = self.effective_source_path(snapshot);
            SourceRecoveryJournal::create_from_snapshot(&dir, source_path, snapshot)
        };
        match created {
            Ok(journal) => {
                self.initial_snapshot = None;
                if let Some(state) = shared.upgrade() {
                    state.set_journal_path(Some(journal.path().to_path_buf()));
                }
                self.journal = Some(journal);
                self.journal_redo_depth = 0;
                Ok(true)
            }
            Err(error) => {
                let message = format!(
                    "failed to reinitialize recovery journal at revision {}: {error}",
                    revision.0
                );
                Self::report_error(shared, message.clone());
                Err(message)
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
                let journal = journal.with_source_language(self.source_language.clone());
                SourceRecoveryJournal::Resident(Box::new(journal))
            })
            .map_err(|error| PagedDocumentError::Recovery(error.to_string()))
    }

    /// Determine whether the shared state has reached the discard phase. This is necessary to prevent failed commands from continuing to retry after reaching this phase.
    fn is_discarded(shared: &Weak<SharedRecoveryState>) -> bool {
        shared.upgrade().is_some_and(|state| state.is_discarded())
    }

    /// Stale incoming record rejection uses revision barriers and accepted high-water mark.
    fn is_record_stale(
        &self,
        revision: DocumentRevision,
        shared: &Weak<SharedRecoveryState>,
    ) -> bool {
        Self::is_discarded(shared)
            || self
                .barrier_revision
                .is_some_and(|barrier| revision <= barrier)
            || self
                .highest_record_revision
                .is_some_and(|highest| revision <= highest)
    }

    /// Stale checkpoint checks never delete a journal belonging to a newer accepted record.
    fn is_checkpoint_stale(
        &self,
        revision: DocumentRevision,
        shared: &Weak<SharedRecoveryState>,
    ) -> bool {
        Self::is_discarded(shared)
            || self
                .barrier_revision
                .is_some_and(|barrier| revision <= barrier)
            || self
                .highest_record_revision
                .is_some_and(|highest| revision < highest)
    }

    /// Check whether the tasks in the unified judgment failure queue have been abandoned or overwritten by updated cleanup barriers.
    fn is_pending_job_stale(
        kind: &PendingKind,
        discarded: bool,
        barrier: Option<DocumentRevision>,
        highest_record: Option<DocumentRevision>,
    ) -> bool {
        match kind {
            PendingKind::Record { revision, .. } | PendingKind::RebindFormat { revision, .. } => {
                discarded || barrier.is_some_and(|b| *revision <= b)
            }
            PendingKind::Checkpoint { revision, .. } => {
                discarded
                    || barrier.is_some_and(|b| *revision <= b)
                    || highest_record.is_some_and(|h| *revision < h)
            }
            PendingKind::Discard => discarded,
        }
    }

    /// Proceed with the highest priority revisions and execute them in order. If there are failures, the process will wait in a queue until it can continue. (During failure periods, disk I/O operations will not be processed one by one.)
    fn submit_ordered_job(
        &mut self,
        revision: DocumentRevision,
        mut pending: PendingJob,
        shared: &Weak<SharedRecoveryState>,
    ) {
        self.highest_record_revision = Some(
            self.highest_record_revision
                .map_or(revision, |previous| previous.max(revision)),
        );
        if !self.failed_jobs.is_empty() {
            self.retain_failed_job(pending);
            self.sync_failed_count(shared);
            return;
        }
        if let Err(error) = self.execute_pending_job(&mut pending, shared) {
            self.fail_pending_job(pending, error, shared);
        }
    }

    /// Drops failed record/checkpoint commands superseded by a newer cleanup barrier or discard.
    fn prune_stale_failures(&mut self, shared: &Weak<SharedRecoveryState>) {
        let state = shared.upgrade();
        let discarded = state.as_ref().is_some_and(|state| state.is_discarded());
        let barrier = self.barrier_revision;
        let highest = self.highest_record_revision;
        self.failed_jobs
            .retain(|job| !Self::is_pending_job_stale(&job.kind, discarded, barrier, highest));
        if let Some(state) = state {
            state.set_failed_commands(self.failed_jobs.len(), self.failed_job_bytes());
        }
    }

    fn clear_failed_jobs(&mut self, shared: &Weak<SharedRecoveryState>) {
        self.failed_jobs.clear();
        self.sync_failed_count(shared);
    }

    /// Executes one writer job in order; Paged history application is tracked for safe retry.
    fn execute_pending_job(
        &mut self,
        job: &mut PendingJob,
        shared: &Weak<SharedRecoveryState>,
    ) -> Result<(), String> {
        match &mut job.kind {
            PendingKind::Record {
                revision,
                snapshot,
                record,
            } => {
                let revision = *revision;
                if snapshot.source_format.is_none() {
                    self.execute_paged_record(revision, snapshot, record, shared)
                } else {
                    self.execute_resident_record(revision, snapshot, record, shared)
                }
            }
            PendingKind::RebindFormat {
                format_id,
                source_language,
                snapshot,
                selection,
                anchor_affinity,
                head_affinity,
                view_mode,
                dirty,
                ..
            } => self.execute_rebind_format(
                format_id,
                source_language.as_deref(),
                snapshot,
                *selection,
                *anchor_affinity,
                *head_affinity,
                view_mode,
                *dirty,
                shared,
            ),
            PendingKind::Checkpoint {
                revision,
                snapshot,
                replacement,
                is_clean_undo,
            } => {
                let revision = *revision;
                self.handle_checkpoint(revision, snapshot, replacement, *is_clean_undo, shared)
            }
            PendingKind::Discard => self.handle_discard_cleanup(shared),
        }
    }

    /// Writes a Resident record and keeps failure visible without advancing applied revision.
    fn execute_resident_record(
        &mut self,
        revision: DocumentRevision,
        snapshot: &DocumentSaveSnapshot,
        record: &RecoveryRecord,
        shared: &Weak<SharedRecoveryState>,
    ) -> Result<(), String> {
        if self
            .last_record_revision
            .is_some_and(|previous| revision <= previous)
        {
            return Ok(());
        }
        if !self.ensure_journal(snapshot, revision, shared)? {
            return Ok(());
        }
        let write_error = self
            .journal
            .as_mut()
            .and_then(|active| active.record_snapshot(snapshot, record).err());
        if let Some(error) = write_error {
            let message = format!("recovery revision {} failed: {error}", revision.0);
            Self::report_error(shared, message.clone());
            // A failed append may leave a partial tail; retire it so ordered retry
            // recreates a fresh journal from the latest immutable snapshot.
            if let Some(active) = self.journal.take() {
                let (retired, _) = active.retire_for_cleanup();
                self.retired_queue.push(retired.clone());
                if let Some(state) = shared.upgrade() {
                    state.push_retired(retired);
                    state.set_journal_path(None);
                }
            }
            return Err(message);
        }
        self.last_record_revision = Some(
            self.last_record_revision
                .map_or(revision, |previous| previous.max(revision)),
        );
        Ok(())
    }
}

mod paged_records;
pub(super) use paged_records::*;
