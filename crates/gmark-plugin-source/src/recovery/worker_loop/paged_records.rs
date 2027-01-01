// @author kongweiguang

use super::*;

impl WorkerContext {
    /// Perform Paged recovery records in an incremental manner, which requires O(1) time. This completely eliminates the need for cloning the entire edit history using the old implementation.
    ///
    /// During the writing process, only read-only borrow operations are performed for
    /// `paged_applied` / `paged_undone`; the incremental data is only committed to the original
    /// location after all writes are successful. Any failure at any step will cause the current log
    /// to be discarded, while the memory history remains unchanged, facilitating subsequent safe
    /// reconstruction and retrying.
    pub(super) fn execute_paged_record(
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
        let is_undo = matches!(&record.action, RecoveryAction::Undo);
        let is_redo = matches!(&record.action, RecoveryAction::Redo);
        if (is_undo && self.paged_applied.is_empty()) || (is_redo && self.paged_undone.is_empty()) {
            return Ok(());
        }

        let append_to_current = self.journal.is_some();
        if !append_to_current && !self.ensure_journal(snapshot, revision, shared)? {
            return Ok(());
        }

        let write_result = self.write_paged_plan(
            revision,
            snapshot,
            record,
            append_to_current,
            is_undo,
            is_redo,
            shared,
        );
        if let Err(error) = write_result {
            return match self.retire_paged_journal(shared) {
                Ok(()) => Err(error),
                Err(retire_error) => Err(format!("{error}; {retire_error}")),
            };
        }

        self.journal_redo_depth = self.commit_paged_history_delta(record, append_to_current);
        self.last_record_revision = Some(
            self.last_record_revision
                .map_or(revision, |previous| previous.max(revision)),
        );
        Ok(())
    }

    /// Write incremental records based on the current log state, or reconstruct the entire historical data. During this process, the zero-value history Vec is cloned.
    fn write_paged_plan(
        &mut self,
        revision: DocumentRevision,
        snapshot: &DocumentSaveSnapshot,
        record: &RecoveryRecord,
        append_to_current: bool,
        is_undo: bool,
        is_redo: bool,
        shared: &Weak<SharedRecoveryState>,
    ) -> Result<(), String> {
        if append_to_current {
            if is_redo && self.journal_redo_depth == 0 {
                let group_len = self.paged_undone.last().map_or(0, Vec::len);
                for idx in 0..group_len {
                    let Some(next) = self.paged_undone.last().and_then(|g| g.get(idx)).cloned()
                    else {
                        break;
                    };
                    self.write_paged_record(revision, snapshot, &next, shared)?;
                }
                return Ok(());
            }
            return self.write_paged_record(revision, snapshot, record, shared);
        }

        let replay_groups = if is_undo {
            self.paged_applied.len().saturating_sub(1)
        } else {
            self.paged_applied.len()
        };
        for group_idx in 0..replay_groups {
            let group_len = self.paged_applied[group_idx].len();
            for item_idx in 0..group_len {
                let next = self.paged_applied[group_idx][item_idx].clone();
                self.write_paged_record(revision, snapshot, &next, shared)?;
            }
        }
        if is_redo {
            let group_len = self.paged_undone.last().map_or(0, Vec::len);
            for idx in 0..group_len {
                let Some(next) = self.paged_undone.last().and_then(|g| g.get(idx)).cloned() else {
                    break;
                };
                self.write_paged_record(revision, snapshot, &next, shared)?;
            }
        } else if !is_undo {
            self.write_paged_record(revision, snapshot, record, shared)?;
        }
        Ok(())
    }

    /// After all writing operations are completed successfully, submit the individual Paged historical changes immediately. The updated `journal_redo_depth` will be returned as a result.
    fn commit_paged_history_delta(
        &mut self,
        record: &RecoveryRecord,
        append_to_current: bool,
    ) -> usize {
        match &record.action {
            RecoveryAction::Transaction(_) => {
                self.paged_applied.push(vec![record.clone()]);
                self.paged_undone.clear();
                0
            }
            RecoveryAction::TypingTransaction { group_id, .. } => {
                let coalesced = self.paged_applied.last_mut().is_some_and(|last| {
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
                    self.paged_applied.push(vec![record.clone()]);
                }
                self.paged_undone.clear();
                0
            }
            RecoveryAction::Undo => {
                if let Some(group) = self.paged_applied.pop() {
                    self.paged_undone.push(group);
                }
                if append_to_current {
                    self.journal_redo_depth.saturating_add(1)
                } else {
                    0
                }
            }
            RecoveryAction::Redo => {
                if let Some(group) = self.paged_undone.pop() {
                    self.paged_applied.push(group);
                }
                if append_to_current {
                    self.journal_redo_depth.saturating_sub(1)
                } else {
                    0
                }
            }
        }
    }

    /// Removes a potentially partially written Paged journal so retry can rebuild from
    /// `paged_applied`; reports suppression failures instead of silently leaving a bad tail.
    pub(super) fn retire_paged_journal(
        &mut self,
        shared: &Weak<SharedRecoveryState>,
    ) -> Result<(), String> {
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
    pub(super) fn write_paged_record(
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

    /// Perform atomic rewriting on the compressed base frame, and submit format and language
    /// metadata. When the file is clean and uncompressed, only the memory fields need to be updated
    /// to prevent creating empty files. If the write operation fails, the existing format/language
    /// settings should remain unchanged so that the operation can be retried.
    // Reason: corresponds one-to-one with RecoveryJob::RebindFormat and ResidentRecoveryJournal::rebind_format_snapshot fields; remove when the recovery layer converges onto a RebindFormatPayload parameter object.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn execute_rebind_format(
        &mut self,
        format_id: &str,
        source_language: Option<&str>,
        snapshot: &DocumentSaveSnapshot,
        selection: SourceSelection,
        anchor_affinity: Option<SourceAffinity>,
        head_affinity: Option<SourceAffinity>,
        view_mode: &str,
        dirty: bool,
        shared: &Weak<SharedRecoveryState>,
    ) -> Result<(), String> {
        let format_id_owned = Some(format_id.to_owned());
        let source_language_owned = source_language.map(str::to_owned);
        if self.journal.is_none() && !dirty {
            self.format_id = format_id_owned;
            self.source_language = source_language_owned;
            return Ok(());
        }
        let Some(source_format) = snapshot.source_format.clone() else {
            let message = "format rebind requires a resident recovery snapshot".to_owned();
            Self::report_error(shared, message.clone());
            return Err(message);
        };
        let bytes = snapshot.read_all().map_err(|error| {
            let message = format!("failed to read rebind recovery snapshot: {error}");
            Self::report_error(shared, message.clone());
            message
        })?;
        let source = String::from_utf8(bytes).map_err(|error| {
            let message = format!("rebind recovery snapshot is not valid utf-8: {error}");
            Self::report_error(shared, message.clone());
            message
        })?;

        let created_now = self.journal.is_none();
        if created_now {
            let Some(dir) = self.recovery_dir.clone() else {
                self.format_id = format_id_owned;
                self.source_language = source_language_owned;
                return Ok(());
            };
            let source_path = self.effective_source_path(snapshot);
            let created = SourceRecoveryJournal::create_from_snapshot_with_metadata(
                &dir,
                source_path,
                snapshot,
                Some(format_id),
                source_language,
            )
            .map_err(|error| {
                let message = format!("failed to initialize recovery journal for rebind: {error}");
                Self::report_error(shared, message.clone());
                message
            })?;
            self.journal = Some(created);
        }

        let Some(active) = self.journal.as_mut() else {
            return Ok(());
        };
        let SourceRecoveryJournal::Resident(journal) = active else {
            if created_now {
                self.journal = None;
            }
            let message = "format rebind is not supported for paged recovery journals".to_owned();
            Self::report_error(shared, message.clone());
            return Err(message);
        };
        if let Err(error) = journal.rebind_format_snapshot(
            format_id_owned.clone(),
            source_language_owned.clone(),
            &source,
            source_format,
            selection,
            anchor_affinity,
            head_affinity,
            view_mode,
            dirty || created_now,
        ) {
            if created_now {
                self.journal = None;
            }
            let message = format!("failed to write rebound recovery base: {error}");
            Self::report_error(shared, message.clone());
            return Err(message);
        }
        if created_now {
            self.initial_snapshot = None;
            self.last_record_revision = Some(
                self.last_record_revision
                    .map_or(snapshot.revision, |previous| {
                        previous.max(snapshot.revision)
                    }),
            );
            if let Some(state) = shared.upgrade()
                && let Some(active) = self.journal.as_ref()
            {
                state.set_journal_path(Some(active.path().to_path_buf()));
            }
            self.journal_redo_depth = 0;
        }
        self.format_id = format_id_owned;
        self.source_language = source_language_owned;
        Ok(())
    }

    /// Retains one failed writer job and keeps the shared failure accounting accurate.
    pub(super) fn fail_pending_job(
        &mut self,
        job: PendingJob,
        error: String,
        shared: &Weak<SharedRecoveryState>,
    ) {
        Self::report_error(shared, error);
        self.retain_failed_job(job);
        self.sync_failed_count(shared);
    }

    /// When retaining failed tasks, Resident only retains the latest snapshot, while Paged appends
    /// them in order. The total number of tasks and the total size are limited by the admission
    /// requirements. Therefore, failed retries will not be accumulated indefinitely.
    pub(super) fn retain_failed_job(&mut self, job: PendingJob) {
        let Some(new_revision) = (match &job.kind {
            PendingKind::Record {
                revision, snapshot, ..
            } if snapshot.source_format.is_some() => Some(*revision),
            _ => None,
        }) else {
            self.failed_jobs.push_back(job);
            return;
        };
        let position = self
            .failed_jobs
            .iter()
            .enumerate()
            .rev()
            .take_while(|(_, queued)| {
                !matches!(
                    &queued.kind,
                    PendingKind::RebindFormat { .. } | PendingKind::Checkpoint { .. }
                )
            })
            .find_map(|(idx, queued)| {
                matches!(
                    &queued.kind,
                    PendingKind::Record { snapshot, .. } if snapshot.source_format.is_some()
                )
                .then_some(idx)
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

    /// Attempts to perform bounded retries on the retained jobs, one at a time. Retries are stopped
    /// after the first failure. The first occurrence of a real write error is returned, allowing
    /// tasks that have failed to retry to provide an auditable reason for their failure.
    pub(super) fn retry_failed_once(
        &mut self,
        shared: &Weak<SharedRecoveryState>,
    ) -> Option<String> {
        let state = shared.upgrade();
        let mut remaining = VecDeque::new();
        let mut blocked = false;
        let mut first_error = None;
        while let Some(mut job) = self.failed_jobs.pop_front() {
            let discarded = state.as_ref().is_some_and(|state| state.is_discarded())
                || Self::is_discarded(shared);
            let barrier = self.barrier_revision;
            let stale = Self::is_pending_job_stale(
                &job.kind,
                discarded,
                barrier,
                self.highest_record_revision,
            );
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

    /// Perform a limited number of retries on failed tasks that have been detached from their
    /// owners. Use the complete recovery context and failure queue retained during the process. Do
    /// not rely on the destroyed SharedRecoveryState mechanism. Only return an "Ok" response after
    /// all failed payloads have been successfully written.
    pub(in super::super) fn retry_detached_failed(&mut self) -> Result<(), String> {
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

    /// Only proceeds with checkpoint cleanup after the stale/fresh revision barriers are accepted.
    /// If the checkpoint cleanup fails, the original logs and executed commands will be retained,
    /// and neither the barrier nor the historical state will be updated. This ensures that the
    /// process can be retried with the same revision, while avoiding returning old logs back into
    /// the scanning range.
    pub(super) fn handle_checkpoint(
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
    pub(super) fn handle_discard_cleanup(
        &mut self,
        shared: &Weak<SharedRecoveryState>,
    ) -> Result<(), String> {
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
pub(in super::super) fn run_recovery_thread(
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
                // Only used to fill in when the format_id has not been determined yet (such as for compatibility with older unformatted header logs). Under no circumstances should late context overwrite the re-bound format.
                if ctx.format_id.is_none() && format_id.is_some() {
                    ctx.format_id = format_id;
                }
            }
            RecoveryJob::RebindFormat {
                format_id,
                source_language,
                snapshot,
                selection,
                anchor_affinity,
                head_affinity,
                view_mode,
                dirty,
            } => {
                if WorkerContext::is_discarded(&shared) {
                    continue;
                }
                let revision = snapshot.revision;
                let pending = PendingJob::rebind_format(
                    format_id,
                    source_language,
                    snapshot,
                    selection,
                    anchor_affinity,
                    head_affinity,
                    view_mode,
                    dirty,
                );
                ctx.submit_ordered_job(revision, pending, &shared);
            }
            RecoveryJob::Record {
                revision,
                snapshot,
                record,
            } => {
                if ctx.is_record_stale(revision, &shared) {
                    continue;
                }
                let pending = PendingJob::record(revision, snapshot, record);
                ctx.submit_ordered_job(revision, pending, &shared);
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
