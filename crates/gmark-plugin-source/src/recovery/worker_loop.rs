// @author kongweiguang

//! Background worker loop for ordered crash-recovery writes, checkpoints, and discards.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use gmark_document::{SourceDocument, SourceFormatSnapshot};
use gmark_document_core::{DocumentRevision, RecoveryAction, RecoveryRecord};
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
    Checkpoint {
        revision: DocumentRevision,
        snapshot: DocumentSaveSnapshot,
        replacement: Option<SourceRecoveryJournal>,
        is_clean_undo: bool,
    },
    /// 终态丢弃清理；失败时保留命令本身，供修复目录后的再次丢弃或退出重试执行。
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
            PendingKind::Checkpoint { snapshot, .. } => snapshot_weight(snapshot),
            PendingKind::Discard => 0,
        }
    }
}

pub(super) struct WorkerContext {
    journal: Option<SourceRecoveryJournal>,
    recovery_dir: Option<PathBuf>,
    source_path: Option<PathBuf>,
    format_id: Option<String>,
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
        let initial_source_path = source_path.clone();
        Self {
            journal,
            recovery_dir,
            source_path,
            format_id,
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
            SourceRecoveryJournal::create_from_snapshot_with_format(
                &dir,
                initial_path.as_deref(),
                &initial_snapshot,
                self.format_id.as_deref(),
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
                SourceRecoveryJournal::Resident(Box::new(journal))
            })
            .map_err(|error| PagedDocumentError::Recovery(error.to_string()))
    }

    /// 判断共享状态是否已进入丢弃终态，用于阻止失败命令越过终态重试。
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

    /// Drops failed record/checkpoint commands superseded by a newer cleanup barrier or discard.
    fn prune_stale_failures(&mut self, shared: &Weak<SharedRecoveryState>) {
        let state = shared.upgrade();
        let discarded = state.as_ref().is_some_and(|state| state.is_discarded());
        let barrier = self.barrier_revision;
        let mut kept = VecDeque::new();
        while let Some(job) = self.failed_jobs.pop_front() {
            let stale = match &job.kind {
                PendingKind::Record { revision, .. } => {
                    discarded || barrier.is_some_and(|barrier| *revision <= barrier)
                }
                PendingKind::Checkpoint { revision, .. } => {
                    discarded
                        || barrier.is_some_and(|barrier| *revision <= barrier)
                        || self
                            .highest_record_revision
                            .is_some_and(|highest| *revision < highest)
                }
                PendingKind::Discard => discarded,
            };
            if !stale {
                kept.push_back(job);
            }
        }
        self.failed_jobs = kept;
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

    /// Executes a Paged command against a precomputed target history. Journal and history
    /// advance together: any failed append retires the journal and a retry rebuilds from the
    /// last durable applied groups, preventing half-frame tails or duplicate undo/redo records.
    fn execute_paged_record(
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

        let mut target_applied = self.paged_applied.clone();
        let mut target_undone = self.paged_undone.clone();
        let target_redo_depth: usize;
        let mut rebuild_journal = false;
        match &record.action {
            RecoveryAction::Transaction(_) => {
                target_applied.push(vec![record.clone()]);
                target_undone.clear();
                target_redo_depth = 0;
            }
            RecoveryAction::TypingTransaction { group_id, .. } => {
                let coalesced = target_applied.last_mut().is_some_and(|last| {
                    let same_group = last.last().is_some_and(|previous| {
                        matches!(
                            previous.action,
                            RecoveryAction::TypingTransaction { group_id: previous_id, .. }
                                if previous_id == *group_id
                        )
                    });
                    if same_group {
                        last.push(record.clone());
                    }
                    same_group
                });
                if !coalesced {
                    target_applied.push(vec![record.clone()]);
                }
                target_undone.clear();
                target_redo_depth = 0;
            }
            RecoveryAction::Undo => {
                let Some(group) = target_applied.pop() else {
                    return Ok(());
                };
                target_undone.push(group);
                target_redo_depth = if self.journal.is_some() {
                    self.journal_redo_depth.saturating_add(1)
                } else {
                    0
                };
            }
            RecoveryAction::Redo => {
                let Some(group) = target_undone.pop() else {
                    return Ok(());
                };
                target_applied.push(group);
                target_redo_depth = 0;
                // Redo always rebuilds forward records; appending a Redo command is ambiguous
                // once a clean-undo checkpoint removed the matching Undo frames.
                rebuild_journal = true;
            }
        }

        let append_to_current = !rebuild_journal && self.journal.is_some();
        if append_to_current {
            if let Err(error) = self.write_paged_record(revision, snapshot, record, shared) {
                return match self.retire_paged_journal(shared) {
                    Ok(()) => Err(error),
                    Err(retire_error) => Err(format!("{error}; {retire_error}")),
                };
            }
        } else {
            if self.journal.is_some()
                && let Err(error) = self.retire_paged_journal(shared)
            {
                return Err(error);
            }
            if !self.ensure_journal(snapshot, revision, shared)? {
                return Ok(());
            }
            for group in &target_applied {
                for forward in group {
                    if let Err(error) = self.write_paged_record(revision, snapshot, forward, shared)
                    {
                        return match self.retire_paged_journal(shared) {
                            Ok(()) => Err(error),
                            Err(retire_error) => Err(format!("{error}; {retire_error}")),
                        };
                    }
                }
            }
        }

        self.paged_applied = target_applied;
        self.paged_undone = target_undone;
        self.journal_redo_depth = if append_to_current {
            target_redo_depth
        } else {
            0
        };
        self.last_record_revision = Some(
            self.last_record_revision
                .map_or(revision, |previous| previous.max(revision)),
        );
        Ok(())
    }

    /// Removes a potentially partially written Paged journal so retry can rebuild from
    /// `paged_applied`; reports suppression failures instead of silently leaving a bad tail.
    fn retire_paged_journal(&mut self, shared: &Weak<SharedRecoveryState>) -> Result<(), String> {
        let Some(active) = self.journal.take() else {
            self.journal_redo_depth = 0;
            return Ok(());
        };
        let (retired, marker_err) = active.retire_for_cleanup();
        self.retired_queue.push(retired.clone());
        self.journal_redo_depth = 0;
        let retire_error =
            marker_err.map(|error| format!("failed to retire paged recovery journal: {error}"));
        if let Some(state) = shared.upgrade() {
            state.push_retired(retired);
            state.set_journal_path(None);
            if let Some(error) = &retire_error {
                state.set_error(error.clone());
            }
        }
        retire_error.map_or(Ok(()), Err)
    }

    /// Appends one Paged record and propagates write errors so the caller can retain the job.
    fn write_paged_record(
        &mut self,
        revision: DocumentRevision,
        snapshot: &DocumentSaveSnapshot,
        record: &RecoveryRecord,
        shared: &Weak<SharedRecoveryState>,
    ) -> Result<(), String> {
        let Some(active) = self.journal.as_mut() else {
            return Ok(());
        };
        if let Err(error) = active.record_snapshot(snapshot, record) {
            let message = format!("recovery revision {} failed: {error}", revision.0);
            Self::report_error(shared, message.clone());
            return Err(message);
        }
        Ok(())
    }

    /// Retains one failed writer job and keeps the shared failure accounting accurate.
    fn fail_pending_job(
        &mut self,
        job: PendingJob,
        error: String,
        shared: &Weak<SharedRecoveryState>,
    ) {
        Self::report_error(shared, error);
        self.retain_failed_job(job);
        self.sync_failed_count(shared);
    }

    /// 保留失败任务时 Resident 仅留最新快照，Paged 按序追加；总条数与字节数已由入队准入限制，
    /// 因此失败重试不会随键入无限堆积。
    fn retain_failed_job(&mut self, job: PendingJob) {
        let Some(new_revision) = (match &job.kind {
            PendingKind::Record {
                revision, snapshot, ..
            } if snapshot.source_format.is_some() => Some(*revision),
            _ => None,
        }) else {
            self.failed_jobs.push_back(job);
            return;
        };
        let position = self.failed_jobs.iter().rposition(|queued| {
            matches!(
                &queued.kind,
                PendingKind::Record { snapshot, .. } if snapshot.source_format.is_some()
            )
        });
        if let Some(position) = position {
            let replace = matches!(
                self.failed_jobs.get(position).map(|queued| &queued.kind),
                Some(PendingKind::Record { revision, .. }) if new_revision >= *revision
            );
            if replace && let Some(slot) = self.failed_jobs.get_mut(position) {
                *slot = job;
            }
            return;
        }
        self.failed_jobs.push_back(job);
    }

    /// Attempts one bounded retry pass over retained jobs in order; stops after first failure.
    /// 返回首个真实写入错误，供脱离 owner 的关闭任务在退出重试时给出可审计原因。
    fn retry_failed_once(&mut self, shared: &Weak<SharedRecoveryState>) -> Option<String> {
        let state = shared.upgrade();
        let mut remaining = VecDeque::new();
        let mut blocked = false;
        let mut first_error = None;
        while let Some(mut job) = self.failed_jobs.pop_front() {
            let discarded = state.as_ref().is_some_and(|state| state.is_discarded())
                || Self::is_discarded(shared);
            let barrier = self.barrier_revision;
            let stale = match &job.kind {
                PendingKind::Record { revision, .. } => {
                    discarded || barrier.is_some_and(|barrier| *revision <= barrier)
                }
                PendingKind::Checkpoint { revision, .. } => {
                    discarded
                        || barrier.is_some_and(|barrier| *revision <= barrier)
                        || self
                            .highest_record_revision
                            .is_some_and(|highest| *revision < highest)
                }
                PendingKind::Discard => discarded,
            };
            if stale {
                continue;
            }
            if blocked {
                remaining.push_back(job);
                continue;
            }
            if let Err(error) = self.execute_pending_job(&mut job, shared) {
                Self::report_error(shared, error.clone());
                if first_error.is_none() {
                    first_error = Some(error);
                }
                remaining.push_back(job);
                blocked = true;
            }
        }
        self.failed_jobs = remaining;
        if let Some(state) = state {
            state.set_failed_commands(self.failed_jobs.len(), self.failed_job_bytes());
        }
        first_error
    }

    /// 对已脱离 owner 的失败关闭任务执行一次有界重试：使用保留的完整恢复上下文与
    /// 失败队列，不依赖已销毁 SharedRecoveryState；仅当全部失败载荷写入成功才返回 Ok。
    pub(super) fn retry_detached_failed(&mut self) -> Result<(), String> {
        let first_error = self.retry_failed_once(&Weak::new());
        if !self.failed_jobs.is_empty() {
            return Err(first_error
                .or_else(|| self.last_checkpoint_error.clone())
                .unwrap_or_else(|| "source recovery write failed".to_owned()));
        }
        if let Some(error) = self.last_checkpoint_error.as_ref() {
            return Err(error.clone());
        }
        Ok(())
    }

    /// Runs checkpoint cleanup only after stale/fresh revision barriers accepted it.
    /// Checkpoint 清理失败时保留原日志与传入命令，且不推进 barrier/历史状态，保证同修订
    /// 可重试且不会把旧日志放回启动扫描范围。
    fn handle_checkpoint(
        &mut self,
        revision: DocumentRevision,
        snapshot: &DocumentSaveSnapshot,
        replacement: &mut Option<SourceRecoveryJournal>,
        is_clean_undo: bool,
        shared: &Weak<SharedRecoveryState>,
    ) -> Result<(), String> {
        if self.is_checkpoint_stale(revision, shared) {
            return Ok(());
        }
        let current_ok = self
            .last_record_revision
            .is_none_or(|previous| revision >= previous);
        if current_ok {
            let is_paged = self
                .journal
                .as_ref()
                .is_some_and(SourceRecoveryJournal::is_paged);
            let mut retired_current = false;
            if let Some(active) = self.journal.as_mut() {
                match active.checkpoint_snapshot(snapshot) {
                    Ok(()) => {
                        if let Some(state) = shared.upgrade() {
                            state.record_checkpoint_completed();
                        }
                    }
                    Err(error) => {
                        let (retired, marker_err) = active.retire_for_cleanup();
                        if let Some(marker) = marker_err {
                            let detail = format!("{error}; suppression failed: {marker}");
                            self.last_checkpoint_error = Some(detail.clone());
                            if let Some(state) = shared.upgrade() {
                                state.set_error(detail.clone());
                            }
                            return Err(detail);
                        }
                        retired_current = true;
                        self.retired_queue.push(retired.clone());
                        if let Some(state) = shared.upgrade() {
                            state.push_retired(retired);
                            state.set_error(error.to_string());
                        }
                    }
                }
            }
            if retired_current || (replacement.is_none() && is_paged) {
                self.journal = None;
                if let Some(state) = shared.upgrade() {
                    state.set_journal_path(None);
                }
            }
        }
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
        if let Some(next_journal) = replacement.take() {
            if let Some(state) = shared.upgrade() {
                state.set_journal_path(Some(next_journal.path().to_path_buf()));
            }
            self.journal = Some(next_journal);
        }
        self.barrier_revision = Some(
            self.barrier_revision
                .map_or(revision, |previous| previous.max(revision)),
        );
        self.prune_stale_failures(shared);
        self.last_checkpoint_error = None;
        self.last_record_revision = Some(
            self.last_record_revision
                .map_or(revision, |previous| previous.max(revision)),
        );
        Ok(())
    }

    /// Executes terminal discard cleanup; failure keeps the journal intact and returns Err
    /// so the pending command can be retried instead of marking the session discarded early.
    fn handle_discard_cleanup(&mut self, shared: &Weak<SharedRecoveryState>) -> Result<(), String> {
        if self.journal.is_some() {
            let Some(active) = self.journal.as_ref() else {
                return Ok(());
            };
            if let Err(error) = remove_file_if_present(active.path()) {
                let (retired, marker_err) = active.retire_for_cleanup();
                if let Some(marker) = marker_err {
                    let detail = format!("{error}; suppression failed: {marker}");
                    Self::report_error(shared, detail.clone());
                    return Err(detail);
                }
                self.retired_queue.push(retired.clone());
                if let Some(state) = shared.upgrade() {
                    state.push_retired(retired);
                }
            }
            self.journal = None;
        }
        self.paged_applied.clear();
        self.paged_undone.clear();
        self.journal_redo_depth = 0;
        self.retired_queue
            .retain(|item| item.retry_cleanup().is_err());
        if let Some(state) = shared.upgrade() {
            state.set_journal_path(None);
            state.record_checkpoint_completed();
            state.mark_discarded();
        }
        Ok(())
    }
}

/// Runs the single ordered recovery worker thread; errors remain visible and retryable.
pub(super) fn run_recovery_thread(
    journal: Option<SourceRecoveryJournal>,
    recovery_dir: Option<PathBuf>,
    source_path: Option<PathBuf>,
    initial_snapshot: Option<DocumentSaveSnapshot>,
    format_id: Option<String>,
    mailbox: Arc<RecoveryMailbox>,
    shared: Weak<SharedRecoveryState>,
) -> Option<WorkerContext> {
    let mut ctx = WorkerContext::new(
        journal,
        recovery_dir,
        source_path,
        initial_snapshot,
        format_id,
    );
    while let Some(job) = mailbox.pop() {
        ctx.retired_queue
            .retain(|item| item.retry_cleanup().is_err());
        match job {
            RecoveryJob::Configure {
                recovery_dir,
                source_path,
                format_id,
            } => {
                if recovery_dir.is_some() {
                    ctx.recovery_dir = recovery_dir;
                }
                if source_path.is_some() {
                    ctx.source_path = source_path;
                }
                if format_id.is_some() {
                    ctx.format_id = format_id;
                }
            }
            RecoveryJob::Record {
                revision,
                snapshot,
                record,
            } => {
                if ctx.is_record_stale(revision, &shared) {
                    continue;
                }
                ctx.highest_record_revision = Some(
                    ctx.highest_record_revision
                        .map_or(revision, |previous| previous.max(revision)),
                );
                let mut pending = PendingJob::record(revision, snapshot, record);
                // Failed writes are retried by explicit Flush/retry checkpoints instead of every
                // keystroke, so a broken disk does not amplify IO; new records queue in order.
                if !ctx.failed_jobs.is_empty() {
                    ctx.retain_failed_job(pending);
                    ctx.sync_failed_count(&shared);
                    continue;
                }
                if let Err(error) = ctx.execute_pending_job(&mut pending, &shared) {
                    ctx.fail_pending_job(pending, error, &shared);
                }
            }
            RecoveryJob::Checkpoint {
                revision,
                snapshot,
                replacement,
                is_clean_undo,
            } => {
                if ctx.is_checkpoint_stale(revision, &shared) {
                    continue;
                }
                let _ = ctx.retry_failed_once(&shared);
                let mut pending =
                    PendingJob::checkpoint(revision, snapshot, replacement, is_clean_undo);
                let checkpoint_ok = match ctx.execute_pending_job(&mut pending, &shared) {
                    Ok(()) => true,
                    Err(error) => {
                        ctx.fail_pending_job(pending, error, &shared);
                        false
                    }
                };
                // A checkpoint that retired/replaced the Paged journal establishes a new base;
                // only successful cleanup may clear a previously latched Paged gap.
                if checkpoint_ok
                    && ctx
                        .journal
                        .as_ref()
                        .is_none_or(|journal| !journal.is_paged())
                {
                    mailbox.clear_paged_gap();
                }
            }
            RecoveryJob::Discard { ack } => {
                ctx.clear_failed_jobs(&shared);
                let mut pending = PendingJob::discard();
                match ctx.execute_pending_job(&mut pending, &shared) {
                    Ok(()) => {
                        let _ = ack.send(Ok(()));
                        mailbox.clear_paged_gap();
                        break;
                    }
                    Err(error) => {
                        ctx.fail_pending_job(pending, error.clone(), &shared);
                        let _ = ack.send(Err(error));
                    }
                }
            }
            RecoveryJob::Flush { ack } => {
                let retry_error = ctx.retry_failed_once(&shared);
                let result = if !ctx.failed_jobs.is_empty() {
                    Err(retry_error
                        .or_else(|| ctx.last_checkpoint_error.clone())
                        .or_else(|| shared.upgrade().and_then(|state| state.last_error()))
                        .unwrap_or_else(|| "source recovery write failed".to_owned()))
                } else if let Some(error) = ctx.last_checkpoint_error.as_ref() {
                    Err(error.clone())
                } else {
                    Ok(())
                };
                if let Some(state) = shared.upgrade() {
                    state.complete_flush(result.is_ok());
                }
                let _ = ack.send(result);
            }
        }
    }
    if let Some(state) = shared.upgrade() {
        state.set_journal_path(
            ctx.journal
                .as_ref()
                .map(|journal| journal.path().to_path_buf()),
        );
    }
    for retired in ctx.retired_queue.drain(..) {
        let _ = retired.retry_cleanup();
    }
    if ctx.failed_jobs.is_empty() {
        None
    } else {
        Some(ctx)
    }
}
