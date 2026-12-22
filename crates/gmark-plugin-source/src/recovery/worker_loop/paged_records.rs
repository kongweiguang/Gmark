// @author kongweiguang

use super::*;

impl WorkerContext {
    /// Executes a Paged command against a precomputed target history. Journal and history
    /// advance together: any failed append retires the journal and a retry rebuilds from the
    /// last durable applied groups, preventing half-frame tails or duplicate undo/redo records.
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

        let mut target_applied = self.paged_applied.clone();
        let mut target_undone = self.paged_undone.clone();
        let mut redo_forward = None;
        let target_redo_depth = match &record.action {
            RecoveryAction::Transaction(_) => {
                target_applied.push(vec![record.clone()]);
                target_undone.clear();
                0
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
                0
            }
            RecoveryAction::Undo => {
                let Some(group) = target_applied.pop() else {
                    return Ok(());
                };
                target_undone.push(group);
                if self.journal.is_some() {
                    self.journal_redo_depth.saturating_add(1)
                } else {
                    0
                }
            }
            RecoveryAction::Redo => {
                let Some(group) = target_undone.pop() else {
                    return Ok(());
                };
                if self.journal_redo_depth == 0 {
                    // A clean-undo checkpoint removed the old Undo frames. Reapply the
                    // original forward records to the existing journal instead.
                    redo_forward = Some(group.clone());
                }
                target_applied.push(group);
                self.journal_redo_depth.saturating_sub(1)
            }
        };

        let append_to_current = self.journal.is_some();
        let mut records = Vec::new();
        if append_to_current {
            if let Some(group) = redo_forward.as_ref() {
                records.extend(group.iter());
            } else {
                records.push(record);
            }
        } else {
            if !self.ensure_journal(snapshot, revision, shared)? {
                return Ok(());
            }
            records.extend(target_applied.iter().flatten());
        }
        for next_record in records {
            if let Err(error) = self.write_paged_record(revision, snapshot, next_record, shared) {
                return match self.retire_paged_journal(shared) {
                    Ok(()) => Err(error),
                    Err(retire_error) => Err(format!("{error}; {retire_error}")),
                };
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

    /// 在 Resident 恢复日志上原子重写压缩 Base 帧并提交格式与语言元数据；
    /// 干净未建档时仅更新内存字段避免产生空文件，写入失败时不修改已有格式/语言以便重试。
    // 原因: 与 RecoveryJob::RebindFormat 及 ResidentRecoveryJournal::rebind_format_snapshot 字段一一对应；删除条件: 恢复层统一收敛为 RebindFormatPayload 参数对象。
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

        if self.journal.is_none() {
            let Some(dir) = self.recovery_dir.clone() else {
                self.format_id = format_id_owned;
                self.source_language = source_language_owned;
                return Ok(());
            };
            let source_path = self.effective_source_path(snapshot);
            let mut created = SourceRecoveryJournal::create_from_snapshot_with_metadata(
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
            let SourceRecoveryJournal::Resident(journal) = &mut created else {
                let message =
                    "format rebind is not supported for paged recovery journals".to_owned();
                Self::report_error(shared, message.clone());
                return Err(message);
            };
            journal
                .rebind_format_snapshot(
                    format_id_owned.clone(),
                    source_language_owned.clone(),
                    &source,
                    source_format,
                    selection,
                    anchor_affinity,
                    head_affinity,
                    view_mode,
                    true,
                )
                .map_err(|error| {
                    let message = format!("failed to write rebound recovery base: {error}");
                    Self::report_error(shared, message.clone());
                    message
                })?;
            self.initial_snapshot = None;
            self.format_id = format_id_owned;
            self.source_language = source_language_owned;
            self.last_record_revision = Some(
                self.last_record_revision
                    .map_or(snapshot.revision, |previous| {
                        previous.max(snapshot.revision)
                    }),
            );
            if let Some(state) = shared.upgrade() {
                state.set_journal_path(Some(created.path().to_path_buf()));
            }
            self.journal = Some(created);
            self.journal_redo_depth = 0;
            return Ok(());
        }

        let Some(active) = self.journal.as_mut() else {
            return Ok(());
        };
        let SourceRecoveryJournal::Resident(journal) = active else {
            let message = "format rebind is not supported for paged recovery journals".to_owned();
            Self::report_error(shared, message.clone());
            return Err(message);
        };
        journal
            .rebind_format_snapshot(
                format_id_owned.clone(),
                source_language_owned.clone(),
                &source,
                source_format,
                selection,
                anchor_affinity,
                head_affinity,
                view_mode,
                dirty,
            )
            .map_err(|error| {
                let message = format!("failed to write rebound recovery base: {error}");
                Self::report_error(shared, message.clone());
                message
            })?;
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

    /// 保留失败任务时 Resident 仅留最新快照，Paged 按序追加；总条数与字节数已由入队准入限制，
    /// 因此失败重试不会随键入无限堆积。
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

    /// Attempts one bounded retry pass over retained jobs in order; stops after first failure.
    /// 返回首个真实写入错误，供脱离 owner 的关闭任务在退出重试时给出可审计原因。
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
            let stale = match &job.kind {
                PendingKind::Record { revision, .. } => {
                    discarded || barrier.is_some_and(|barrier| *revision <= barrier)
                }
                PendingKind::RebindFormat { revision, .. } => {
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

    /// Runs checkpoint cleanup only after stale/fresh revision barriers accepted it.
    /// Checkpoint 清理失败时保留原日志与传入命令，且不推进 barrier/历史状态，保证同修订
    /// 可重试且不会把旧日志放回启动扫描范围。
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
                // 仅在尚未确定 format_id 时补齐（如兼容旧版无格式头日志），绝不用迟到上下文覆盖已重绑格式。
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
                ctx.highest_record_revision = Some(
                    ctx.highest_record_revision
                        .map_or(revision, |previous| previous.max(revision)),
                );
                let mut pending = PendingJob::rebind_format(
                    format_id,
                    source_language,
                    snapshot,
                    selection,
                    anchor_affinity,
                    head_affinity,
                    view_mode,
                    dirty,
                );
                if !ctx.failed_jobs.is_empty() {
                    ctx.retain_failed_job(pending);
                    ctx.sync_failed_count(&shared);
                    continue;
                }
                if let Err(error) = ctx.execute_pending_job(&mut pending, &shared) {
                    ctx.fail_pending_job(pending, error, &shared);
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
