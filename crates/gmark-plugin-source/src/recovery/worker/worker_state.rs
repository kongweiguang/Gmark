// @author kongweiguang

use super::*;

/// Result of attempting to flush one detached failed recovery context.
///
/// Keeping `AlreadyInProgress` distinct from `Failed` ensures a concurrent exit
/// check never overwrites or replaces a real sticky disk error with a transient
/// lock-contention message.
enum DetachedRetryOutcome {
    Done,
    AlreadyInProgress,
    Failed(String),
}

/// Persist to disk for each task that has been detached from the closed context; use the internal state of the poisoned lock to avoid missing any payloads that haven't been persisted to disk.
fn try_run_detached_retry(entry: &Mutex<Option<WorkerContext>>) -> DetachedRetryOutcome {
    let mut guard = match entry.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => {
            return DetachedRetryOutcome::AlreadyInProgress;
        }
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
    };
    let Some(context) = guard.as_mut() else {
        return DetachedRetryOutcome::Done;
    };
    if let Err(error) = context.retry_detached_failed() {
        return DetachedRetryOutcome::Failed(error);
    }
    *guard = None;
    DetachedRetryOutcome::Done
}

/// Returns the recorded sticky detached retry error, falling back to the transient contention message only when none exists.
fn existing_or_in_progress_error() -> String {
    let (state, _) = detached_shutdown_state();
    lock_unpoisoned(state)
        .error
        .clone()
        .unwrap_or_else(|| "detached recovery retry is already in progress".to_owned())
}

/// Perform bounded retries for failed recovery tasks retained for already closed documents. The
/// actual writing to the disk is executed by background threads, with timeouts to prevent blocking
/// of the UI thread or infinite retention. Only when all retention tasks are successfully written
/// can the sticky errors be cleared.
pub(in super::super) fn retry_detached_recovery_shutdowns(timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let entries = {
        let (state, _) = detached_shutdown_state();
        lock_unpoisoned(state).retries.clone()
    };
    if entries.is_empty() {
        let (state, _) = detached_shutdown_state();
        return match lock_unpoisoned(state).error.as_ref() {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        };
    }
    for entry in &entries {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let error = "timed out before detached recovery retry".to_owned();
            mark_detached_retry_error(error.clone());
            return Err(error);
        }
        let already_done = match entry.try_lock() {
            Ok(guard) => guard.is_none(),
            Err(std::sync::TryLockError::WouldBlock) => {
                return Err(existing_or_in_progress_error());
            }
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner().is_none(),
        };
        if already_done {
            continue;
        }
        let (ack_tx, ack_rx) = mpsc::sync_channel::<DetachedRetryOutcome>(1);
        let worker_entry = Arc::clone(entry);
        thread::Builder::new()
            .name("gmark-detached-recovery-retry".to_owned())
            .spawn(move || {
                let _ = ack_tx.send(try_run_detached_retry(&worker_entry));
            })
            .map_err(|error| format!("failed to spawn detached recovery retry: {error}"))?;
        let result = match ack_rx.recv_timeout(remaining) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => {
                let error = "timed out waiting for detached recovery retry".to_owned();
                mark_detached_retry_error(error.clone());
                return Err(error);
            }
            Err(RecvTimeoutError::Disconnected) => {
                let error = "detached recovery retry thread exited without result".to_owned();
                mark_detached_retry_error(error.clone());
                return Err(error);
            }
        };
        match result {
            DetachedRetryOutcome::Done => {}
            DetachedRetryOutcome::AlreadyInProgress => {
                return Err(existing_or_in_progress_error());
            }
            DetachedRetryOutcome::Failed(error) => {
                mark_detached_retry_error(error.clone());
                return Err(error);
            }
        }
    }
    let (state, _) = detached_shutdown_state();
    let mut state = lock_unpoisoned(state);
    state.retries.retain(|entry| match entry.try_lock() {
        Ok(guard) => guard.is_some(),
        Err(std::sync::TryLockError::WouldBlock) => true,
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner().is_some(),
    });
    if !state.retries.is_empty() {
        return match state.error.as_ref() {
            Some(error) => Err(error.clone()),
            None => Err("detached recovery retry did not clear all failed payloads".to_owned()),
        };
    }
    state.error = None;
    Ok(())
}

impl SharedRecoveryState {
    /// Creates an idle shared recovery state attached to a `DocumentHandle`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(SharedRecoveryInner {
                mailbox: None,
                worker_handle: None,
                journal_path: None,
                last_error: None,
                retired: Vec::new(),
                checkpoint_count: 0,
                failed_commands: 0,
                pending_flushes: 0,
                completed_flushes: 0,
            }),
            recovered_from_crash: Arc::new(AtomicBool::new(false)),
            discarded: AtomicBool::new(false),
            close_barrier_queued: AtomicBool::new(false),
        }
    }

    /// Returns `true` when this document was opened from crash recovery and has not yet been saved.
    #[must_use]
    pub fn is_recovered_from_crash(&self) -> bool {
        self.recovered_from_crash.load(Ordering::Acquire)
    }

    /// Returns the shared crash-recovery guard flag for `DocumentId`-based shell lookup.
    #[must_use]
    pub fn recovered_flag(&self) -> &Arc<AtomicBool> {
        &self.recovered_from_crash
    }

    /// Clears the crash-recovered guard once the user explicitly saves, reloads, or discards.
    pub fn clear_recovered_from_crash(&self) {
        self.recovered_from_crash.store(false, Ordering::Release);
    }

    /// Returns `true` once this recovery session has entered the terminal `Discarded` state.
    #[must_use]
    pub fn is_discarded(&self) -> bool {
        self.discarded.load(Ordering::Acquire)
    }

    /// Seals this session into the terminal `Discarded` state before asynchronous cleanup.
    pub fn mark_discarded(&self) {
        self.discarded.store(true, Ordering::Release);
        self.recovered_from_crash.store(false, Ordering::Release);
    }

    /// Allows exactly one last-holder Drop path to schedule the asynchronous close Flush barrier.
    pub fn begin_close_barrier(&self) -> bool {
        if self.is_discarded() {
            return false;
        }
        !self.close_barrier_queued.swap(true, Ordering::AcqRel)
    }

    /// Unified access to the shared recovery lock mechanism (continues to use the internal state during poisoning situations). This eliminates duplicate locks for this file.
    fn lock_inner(&self) -> MutexGuard<'_, SharedRecoveryInner> {
        lock_unpoisoned(&self.inner)
    }

    /// Returns `true` if a live journal path or active worker is currently bound.
    #[must_use]
    pub fn has_active_journal(&self) -> bool {
        let inner = self.lock_inner();
        inner.journal_path.is_some() || inner.mailbox.is_some()
    }

    /// Starts the dedicated background recovery thread once per shared document.
    pub fn ensure_started(
        self: &Arc<Self>,
        recovery_dir: &Path,
        source_path: Option<&Path>,
        initial_snapshot: &DocumentSaveSnapshot,
    ) -> Result<(), PagedDocumentError> {
        self.ensure_started_with_format(recovery_dir, source_path, initial_snapshot, None)
    }

    /// Starts the dedicated background recovery thread with an explicit canonical `format_id`.
    /// Journal creation is deferred to the worker thread so UI/init paths perform no disk IO.
    pub fn ensure_started_with_format(
        self: &Arc<Self>,
        recovery_dir: &Path,
        source_path: Option<&Path>,
        initial_snapshot: &DocumentSaveSnapshot,
        format_id: Option<&str>,
    ) -> Result<(), PagedDocumentError> {
        if self.is_discarded() {
            return Ok(());
        }
        let mut inner = self.lock_inner();
        if self.is_discarded() || inner.mailbox.is_some() {
            return Ok(());
        }
        self.spawn_worker_locked(
            &mut inner,
            None,
            Some(recovery_dir.to_path_buf()),
            source_path.map(Path::to_path_buf),
            Some(initial_snapshot.clone()),
            format_id.map(str::to_owned),
        )
    }

    /// Rebinds a crash-recovered journal (such as a replayed `.large-journal`) to this document
    /// without creating a duplicate journal file, and marks `recovered_from_crash = true`.
    pub fn attach_resumed_journal(
        self: &Arc<Self>,
        recovery_dir: Option<PathBuf>,
        source_path: Option<PathBuf>,
        journal: SourceRecoveryJournal,
    ) -> Result<(), PagedDocumentError> {
        let (old_mailbox, old_handle) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (inner.mailbox.take(), inner.worker_handle.take())
        };
        if let Some(mailbox) = old_mailbox {
            mailbox.close();
        }
        if let Some(handle) = old_handle
            && handle.thread().id() != thread::current().id()
        {
            let _ = handle.join();
        }
        self.discarded.store(false, Ordering::Release);
        self.recovered_from_crash.store(true, Ordering::Release);
        self.close_barrier_queued.store(false, Ordering::Release);
        let mut inner = self.lock_inner();
        self.spawn_worker_locked(
            &mut inner,
            Some(journal),
            recovery_dir,
            source_path,
            None,
            None,
        )
    }

    /// Starting a unique background recovery thread; journals are created lazily within the worker process. During the UI/opening phase, no disk operations are performed.
    pub(super) fn spawn_worker_locked(
        self: &Arc<Self>,
        inner: &mut SharedRecoveryInner,
        journal: Option<SourceRecoveryJournal>,
        recovery_dir: Option<PathBuf>,
        source_path: Option<PathBuf>,
        initial_snapshot: Option<DocumentSaveSnapshot>,
        format_id: Option<String>,
    ) -> Result<(), PagedDocumentError> {
        let journal_path = journal.as_ref().map(|journal| journal.path().to_path_buf());
        // Bounded ordered mailbox: Resident snapshots coalesce to the latest revision and
        // Paged records stay strictly ordered; admission rejects with explicit errors once
        // count/byte limits (including retained failures) are reached.
        let mailbox = Arc::new(RecoveryMailbox::new());
        let worker_mailbox = Arc::clone(&mailbox);
        let shared_weak = Arc::downgrade(self);
        let handle = thread::Builder::new()
            .name("gmark-source-recovery".to_owned())
            .spawn(move || {
                run_recovery_thread(
                    journal,
                    recovery_dir,
                    source_path,
                    initial_snapshot,
                    format_id,
                    worker_mailbox,
                    shared_weak,
                )
            })
            .map_err(|source| PagedDocumentError::Io {
                path: journal_path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from("source recovery worker")),
                source,
            })?;
        inner.mailbox = Some(mailbox);
        inner.worker_handle = Some(handle);
        inner.journal_path = journal_path;
        super::super::register_recovery_state(self);
        Ok(())
    }

    /// Enqueues a recovery job onto the dedicated background thread without blocking UI.
    pub fn enqueue(&self, job: RecoveryJob) -> Result<(), String> {
        if self.is_discarded() && matches!(job, RecoveryJob::Record { .. }) {
            return Ok(());
        }
        self.send_job(job)
    }

    /// Updates the worker's directory/path/format context after a resumed journal is rebound.
    pub fn configure_recovery_context(
        &self,
        recovery_dir: Option<PathBuf>,
        source_path: Option<PathBuf>,
        format_id: Option<&str>,
    ) -> Result<(), String> {
        let has_sender = self.lock_inner().mailbox.is_some();
        if !has_sender {
            return Ok(());
        }
        self.send_job(RecoveryJob::Configure {
            recovery_dir,
            source_path,
            format_id: format_id.map(str::to_owned),
        })
    }

    /// Sends one lifecycle job without blocking UI; admission rejects with a visible error.
    pub(super) fn send_job(&self, job: RecoveryJob) -> Result<(), String> {
        let is_flush = matches!(&job, RecoveryJob::Flush { .. });
        let mailbox = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(mailbox) = inner.mailbox.as_ref().map(Arc::clone) else {
                drop(inner);
                let message = "source recovery worker is not running".to_owned();
                self.set_error(message.clone());
                return Err(message);
            };
            if is_flush {
                inner.pending_flushes = inner.pending_flushes.saturating_add(1);
            }
            mailbox
        };
        match mailbox.push(job) {
            Ok(()) => Ok(()),
            Err(error) => {
                if is_flush {
                    self.decrement_pending_flush();
                }
                let message = error.to_string();
                self.set_error(message.clone());
                Err(message)
            }
        }
    }

    /// Requests a checkpoint and synchronously waits up to `timeout` for disk confirmation.
    ///
    /// Returns `Err` if the worker disconnects, reports an unrecoverable cleanup error, or times out.
    pub fn checkpoint_and_flush(
        &self,
        revision: DocumentRevision,
        snapshot: DocumentSaveSnapshot,
        replacement: Option<SourceRecoveryJournal>,
        timeout: Option<Duration>,
    ) -> Result<(), String> {
        self.checkpoint_and_flush_with_reason(revision, snapshot, replacement, false, timeout)
    }

    /// Requests a clean-undo checkpoint that removes the journal while retaining redo history
    /// so a subsequent `Redo` can faithfully rebuild a valid forward `.large-journal`.
    pub fn checkpoint_clean_undo_and_flush(
        &self,
        revision: DocumentRevision,
        snapshot: DocumentSaveSnapshot,
        timeout: Option<Duration>,
    ) -> Result<(), String> {
        self.clear_recovered_from_crash();
        self.checkpoint_and_flush_with_reason(revision, snapshot, None, true, timeout)
    }

    /// Non-blockively enqueue the checkpoint and flush barriers in sequence, and confirm the results within the timeout given by the caller.
    pub(super) fn checkpoint_and_flush_with_reason(
        &self,
        revision: DocumentRevision,
        snapshot: DocumentSaveSnapshot,
        replacement: Option<SourceRecoveryJournal>,
        is_clean_undo: bool,
        timeout: Option<Duration>,
    ) -> Result<(), String> {
        self.send_job(RecoveryJob::Checkpoint {
            revision,
            snapshot,
            replacement,
            is_clean_undo,
        })?;
        self.request_flush(timeout, "checkpoint")
    }

    /// Schedules a non-blocking Flush acknowledgement for last-holder close/exit gating.
    pub fn request_flush_async(&self) -> Result<(), String> {
        self.request_flush(None, "flush")
    }

    /// Schedules an asynchronous clean checkpoint followed by its Flush acknowledgement.
    pub fn checkpoint_and_flush_async(
        &self,
        revision: DocumentRevision,
        snapshot: DocumentSaveSnapshot,
        is_clean_undo: bool,
    ) -> Result<(), String> {
        self.checkpoint_and_flush_with_reason(revision, snapshot, None, is_clean_undo, None)
    }

    /// Requests a flush barrier; worker retries failed commands once and reports unresolved errors.
    pub fn flush_and_confirm(&self, timeout: Duration) -> Result<(), String> {
        self.request_flush(Some(timeout), "flush")
    }

    /// Explicitly retries retained failed commands through the same ordered Flush barrier.
    pub fn retry_failed(&self, timeout: Duration) -> Result<(), String> {
        self.request_flush(Some(timeout), "retry")
    }

    pub(super) fn request_flush(
        &self,
        timeout: Option<Duration>,
        operation: &str,
    ) -> Result<(), String> {
        {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if inner.mailbox.is_none() {
                let message = "source recovery worker is not running".to_owned();
                drop(inner);
                self.set_error(message.clone());
                return Err(message);
            }
        }
        let (ack_tx, ack_rx) = mpsc::sync_channel::<Result<(), String>>(1);
        self.send_job(RecoveryJob::Flush { ack: ack_tx })?;
        let Some(limit) = timeout else {
            return Ok(());
        };
        match ack_rx.recv_timeout(limit) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => {
                let msg = format!(
                    "timed out after {}ms waiting for source recovery {operation} confirmation",
                    limit.as_millis()
                );
                self.set_error(msg.clone());
                Err(msg)
            }
            Err(RecvTimeoutError::Disconnected) => {
                let msg =
                    "source recovery thread exited before confirming recovery flush".to_owned();
                self.set_error(msg.clone());
                Err(msg)
            }
        }
    }

    /// Permanently seals this session into `Discarded`, blocks all subsequent writes, deletes
    /// the on-disk journal synchronously on the worker thread, and joins the worker thread.
    pub fn discard_and_flush(&self, timeout: Duration) -> Result<(), String> {
        // Multiple views of the same shared document will call the discard cleanup for each view
        // individually. Once a view is marked as "Discarded", subsequent calls must be idempotent;
        // no more requests can be made to the already taken worker mailbox.
        if self.is_discarded() {
            return Ok(());
        }
        let (mailbox, handle) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (inner.mailbox.take(), inner.worker_handle.take())
        };
        let Some(mailbox) = mailbox else {
            let msg = "source recovery worker is not running during discard".to_owned();
            self.set_error(msg.clone());
            return Err(msg);
        };
        let (ack_tx, ack_rx) = mpsc::sync_channel::<Result<(), String>>(1);
        if let Err(error) = mailbox.push(RecoveryJob::Discard { ack: ack_tx }) {
            // A rejected Discard is not terminal: restore the live mailbox so the caller can
            // retry while the journal remains intact. Only a closed worker stays detached.
            if !matches!(error, RecoveryAdmissionError::Closed) {
                let mut inner = self
                    .inner
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                inner.mailbox = Some(mailbox);
                inner.worker_handle = handle;
            }
            let msg = format!("failed to enqueue source recovery discard: {error}");
            self.set_error(msg.clone());
            return Err(msg);
        }
        match ack_rx.recv_timeout(timeout) {
            Ok(Ok(())) => {
                self.mark_discarded();
                if let Some(handle) = handle
                    && handle.thread().id() != thread::current().id()
                {
                    let _ = handle.join();
                }
                Ok(())
            }
            Ok(Err(error)) => {
                // Cleanup failure is not an irreversible state: It's possible to restore the worker
                // mailbox/handle and the context of the failed commands. This allows for retrying
                // the process by performing Discard or Flush operations again after fixing any
                // issues in the directory structure. However, it's not recommended to mark a
                // command as "Discarded" in advance.
                let mut inner = self
                    .inner
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                inner.mailbox = Some(mailbox);
                inner.worker_handle = handle;
                drop(inner);
                self.set_error(error.clone());
                Err(error)
            }
            Err(RecvTimeoutError::Timeout) => {
                // After the timeout, the mailbox/join handle cannot be discarded: Close the mailbox
                // so that the failed cleanup process can be terminated along with the worker. The
                // reaper will retain this information. The root exit gate can still wait and try
                // again to achieve the same cleanup result.
                mailbox.close();
                spawn_detached_recovery_shutdown(mailbox, handle, ack_rx);
                let msg = format!(
                    "timed out after {}ms waiting for source recovery discard cleanup",
                    timeout.as_millis()
                );
                self.set_error(msg.clone());
                Err(msg)
            }
            Err(RecvTimeoutError::Disconnected) => {
                if let Some(handle) = handle
                    && handle.thread().id() != thread::current().id()
                {
                    let _ = handle.join();
                }
                let msg = "source recovery thread exited before confirming discard".to_owned();
                self.set_error(msg.clone());
                Err(msg)
            }
        }
    }

    /// Seals the bounded mailbox and joins the worker for the root exit gate.
    pub fn shutdown_and_join(&self) -> Result<(), String> {
        let (mailbox, handle) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (inner.mailbox.take(), inner.worker_handle.take())
        };
        if let Some(mailbox) = mailbox {
            mailbox.close();
        }
        if let Some(handle) = handle
            && handle.thread().id() != thread::current().id()
        {
            let _ = handle
                .join()
                .map_err(|_| "source recovery worker panicked during shutdown".to_owned())?;
        }
        Ok(())
    }

    /// Returns whether a recovery worker is currently accepting ordered jobs.
    #[must_use]
    pub fn has_active_worker(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .mailbox
            .is_some()
    }

    /// Returns the active recovery journal path if a worker has been started.
    #[must_use]
    pub fn journal_path(&self) -> Option<PathBuf> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .journal_path
            .clone()
    }

    /// Returns the number of completed checkpoints on the worker thread.
    #[must_use]
    pub fn checkpoint_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .checkpoint_count
    }

    /// Returns the last recorded recovery error, if any.
    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last_error
            .clone()
    }

    /// Returns whether failed writer commands remain retained for ordered retry.
    #[must_use]
    pub fn has_failed_commands(&self) -> bool {
        self.failed_command_count() > 0
    }

    /// Returns retained failed writer command count, bounded by the worker queue capacity.
    #[must_use]
    pub fn failed_command_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .failed_commands
    }

    /// Returns pending asynchronous Flush confirmations for exit gates and tests.
    #[must_use]
    pub fn pending_flushes(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pending_flushes
    }

    /// Returns completed asynchronous Flush confirmations.
    #[must_use]
    pub fn completed_flushes(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .completed_flushes
    }

    /// Returns the number of data jobs currently waiting in the bounded mailbox.
    #[must_use]
    pub fn queued_jobs(&self) -> usize {
        self.mailbox_stats().0
    }

    /// Returns approximate snapshot/record bytes retained by queued data jobs.
    #[must_use]
    pub fn queued_bytes(&self) -> usize {
        self.mailbox_stats().1
    }

    /// Returns the total number of rejected enqueues since the worker started.
    #[must_use]
    pub fn rejected_jobs(&self) -> u64 {
        self.mailbox_stats().2
    }

    /// Returns `true` while a rejected Paged record requires a checkpoint to reset the base.
    #[must_use]
    pub fn has_paged_history_gap(&self) -> bool {
        self.mailbox_stats().3
    }

    /// Hard upper bound for queued plus retained failed recovery jobs.
    #[must_use]
    pub const fn queue_capacity(&self) -> usize {
        RECOVERY_QUEUE_CAPACITY
    }

    /// Hard upper bound for retained snapshot bytes across queued and failed jobs.
    #[must_use]
    pub const fn queue_byte_limit(&self) -> usize {
        RECOVERY_QUEUE_BYTE_LIMIT
    }

    pub(super) fn mailbox_stats(&self) -> (usize, usize, u64, bool) {
        let mailbox = self.lock_inner().mailbox.as_ref().map(Arc::clone);
        mailbox.map_or((0, 0, 0, false), |mailbox| mailbox.stats())
    }

    pub(in super::super) fn set_error(&self, message: String) {
        let mut inner = self.lock_inner();
        inner.last_error = Some(message);
    }

    pub(in super::super) fn record_checkpoint_completed(&self) {
        let mut inner = self.lock_inner();
        inner.checkpoint_count = inner.checkpoint_count.saturating_add(1);
    }

    pub(in super::super) fn push_retired(&self, retired: RetiredRecoveryJournal) {
        let mut inner = self.lock_inner();
        inner.retired.push(retired);
    }

    pub(in super::super) fn set_journal_path(&self, path: Option<PathBuf>) {
        let mut inner = self.lock_inner();
        inner.journal_path = path;
    }

    /// Worker updates retained failure count/bytes for bounded admission and visibility.
    pub(in super::super) fn set_failed_commands(&self, count: usize, bytes: usize) {
        let mailbox = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            inner.failed_commands = count;
            inner.mailbox.as_ref().map(Arc::clone)
        };
        if let Some(mailbox) = mailbox {
            mailbox.publish_failed(count, bytes);
        }
    }

    /// Worker records Flush completion once the ordered barrier and retry pass finish.
    pub(in super::super) fn complete_flush(&self, success: bool) {
        let mut inner = self.lock_inner();
        inner.pending_flushes = inner.pending_flushes.saturating_sub(1);
        if success {
            inner.completed_flushes = inner.completed_flushes.saturating_add(1);
        }
    }

    /// Rollback the already counted async Flush counts to prevent pending state leakage after enqueue fails.
    pub(super) fn decrement_pending_flush(&self) {
        let mut inner = self.lock_inner();
        inner.pending_flushes = inner.pending_flushes.saturating_sub(1);
    }
}
