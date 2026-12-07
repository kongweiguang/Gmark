// @author kongweiguang

//! Dedicated background OS thread worker for ordered crash-recovery writes, checkpoints, and discards.
//!
//! Anchored to `DocumentHandle` via `shared_extension` so split views of the same document
//! share one ordered recovery mailbox without blocking GPUI or racing journal cleanup.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use gmark_document_core::{DocumentRevision, RecoveryRecord};
use gmark_document_runtime::DocumentSaveSnapshot;
use gmark_paged_document::PagedDocumentError;

use super::worker_loop::run_recovery_thread;
use super::{RetiredRecoveryJournal, SourceRecoveryJournal};

const RECOVERY_QUEUE_CAPACITY: usize = 256;

/// Ordered recovery commands processed sequentially on the dedicated worker thread.
pub enum RecoveryJob {
    Record {
        revision: DocumentRevision,
        snapshot: DocumentSaveSnapshot,
        record: RecoveryRecord,
    },
    Checkpoint {
        revision: DocumentRevision,
        snapshot: DocumentSaveSnapshot,
        replacement: Option<SourceRecoveryJournal>,
        /// `true` when checkpointing because Undo returned the document to the unchanged disk baseline.
        is_clean_undo: bool,
    },
    Discard {
        ack: SyncSender<Result<(), String>>,
    },
    Flush {
        ack: SyncSender<Result<(), String>>,
    },
}

/// Controller-lifetime shared recovery mailbox state with terminal `Discarded` guard.
pub struct SharedRecoveryState {
    inner: Mutex<SharedRecoveryInner>,
    recovered_from_crash: Arc<AtomicBool>,
    discarded: AtomicBool,
}

struct SharedRecoveryInner {
    sender: Option<SyncSender<RecoveryJob>>,
    worker_handle: Option<JoinHandle<()>>,
    journal_path: Option<PathBuf>,
    last_error: Option<String>,
    retired: Vec<RetiredRecoveryJournal>,
    checkpoint_count: usize,
}

impl Default for SharedRecoveryState {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for SharedRecoveryState {
    fn drop(&mut self) {
        let (sender, handle) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (inner.sender.take(), inner.worker_handle.take())
        };
        drop(sender);
        if let Some(handle) = handle
            && handle.thread().id() != thread::current().id()
        {
            let _ = handle.join();
        }
    }
}

impl SharedRecoveryState {
    /// Creates an idle shared recovery state attached to a `DocumentHandle`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(SharedRecoveryInner {
                sender: None,
                worker_handle: None,
                journal_path: None,
                last_error: None,
                retired: Vec::new(),
                checkpoint_count: 0,
            }),
            recovered_from_crash: Arc::new(AtomicBool::new(false)),
            discarded: AtomicBool::new(false),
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

    /// Returns `true` if a live journal path or active worker is currently bound.
    #[must_use]
    pub fn has_active_journal(&self) -> bool {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.journal_path.is_some() || inner.sender.is_some()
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
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.is_discarded() || inner.sender.is_some() {
            return Ok(());
        }
        let journal = SourceRecoveryJournal::create_from_snapshot_with_format(
            recovery_dir,
            source_path,
            initial_snapshot,
            format_id,
        )?;
        self.spawn_worker_locked(
            &mut inner,
            journal,
            Some(recovery_dir.to_path_buf()),
            source_path.map(Path::to_path_buf),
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
        let (old_sender, old_handle) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (inner.sender.take(), inner.worker_handle.take())
        };
        drop(old_sender);
        if let Some(handle) = old_handle
            && handle.thread().id() != thread::current().id()
        {
            let _ = handle.join();
        }
        self.discarded.store(false, Ordering::Release);
        self.recovered_from_crash.store(true, Ordering::Release);
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.spawn_worker_locked(&mut inner, journal, recovery_dir, source_path)
    }

    fn spawn_worker_locked(
        self: &Arc<Self>,
        inner: &mut SharedRecoveryInner,
        journal: SourceRecoveryJournal,
        recovery_dir: Option<PathBuf>,
        source_path: Option<PathBuf>,
    ) -> Result<(), PagedDocumentError> {
        let journal_path = journal.path().to_path_buf();
        let (sender, receiver) = mpsc::sync_channel::<RecoveryJob>(RECOVERY_QUEUE_CAPACITY);
        let shared_weak = Arc::downgrade(self);
        let handle = thread::Builder::new()
            .name("gmark-source-recovery".to_owned())
            .spawn(move || {
                run_recovery_thread(
                    Some(journal),
                    recovery_dir,
                    source_path,
                    receiver,
                    shared_weak,
                )
            })
            .map_err(|source| PagedDocumentError::Io {
                path: journal_path.clone(),
                source,
            })?;
        inner.sender = Some(sender);
        inner.worker_handle = Some(handle);
        inner.journal_path = Some(journal_path);
        Ok(())
    }

    /// Enqueues a recovery job onto the dedicated background thread without blocking UI.
    pub fn enqueue(&self, job: RecoveryJob) -> Result<(), String> {
        if self.is_discarded() && matches!(job, RecoveryJob::Record { .. }) {
            return Ok(());
        }
        let sender = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            inner.sender.clone()
        };
        let Some(sender) = sender else {
            return Ok(());
        };
        match sender.try_send(job) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                let message = "source recovery queue full".to_owned();
                self.set_error(message.clone());
                Err(message)
            }
            Err(TrySendError::Disconnected(_)) => {
                let message = "source recovery thread disconnected".to_owned();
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

    fn checkpoint_and_flush_with_reason(
        &self,
        revision: DocumentRevision,
        snapshot: DocumentSaveSnapshot,
        replacement: Option<SourceRecoveryJournal>,
        is_clean_undo: bool,
        timeout: Option<Duration>,
    ) -> Result<(), String> {
        let sender = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            inner.sender.clone()
        };
        let Some(sender) = sender else {
            return Ok(());
        };
        sender
            .send(RecoveryJob::Checkpoint {
                revision,
                snapshot,
                replacement,
                is_clean_undo,
            })
            .map_err(|_| {
                let msg = "source recovery thread disconnected during checkpoint".to_owned();
                self.set_error(msg.clone());
                msg
            })?;
        let (ack_tx, ack_rx) = mpsc::sync_channel::<Result<(), String>>(1);
        sender
            .send(RecoveryJob::Flush { ack: ack_tx })
            .map_err(|_| {
                let msg = "source recovery thread disconnected during flush".to_owned();
                self.set_error(msg.clone());
                msg
            })?;
        let Some(limit) = timeout else {
            return Ok(());
        };
        match ack_rx.recv_timeout(limit) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => {
                let msg = format!(
                    "timed out after {}ms waiting for source recovery checkpoint confirmation",
                    limit.as_millis()
                );
                self.set_error(msg.clone());
                Err(msg)
            }
            Err(RecvTimeoutError::Disconnected) => {
                let msg = "source recovery thread exited before confirming checkpoint".to_owned();
                self.set_error(msg.clone());
                Err(msg)
            }
        }
    }

    /// Permanently seals this session into `Discarded`, blocks all subsequent writes, deletes
    /// the on-disk journal synchronously on the worker thread, and joins the worker thread.
    pub fn discard_and_flush(&self, timeout: Duration) -> Result<(), String> {
        self.discarded.store(true, Ordering::Release);
        self.recovered_from_crash.store(false, Ordering::Release);
        let (sender, handle) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (inner.sender.take(), inner.worker_handle.take())
        };
        let Some(sender) = sender else {
            self.record_checkpoint_completed();
            if let Some(handle) = handle {
                let _ = handle.join();
            }
            return Ok(());
        };
        let (ack_tx, ack_rx) = mpsc::sync_channel::<Result<(), String>>(1);
        let send_res = sender.send(RecoveryJob::Discard { ack: ack_tx });
        drop(sender);
        if send_res.is_err() {
            if let Some(handle) = handle
                && handle.thread().id() != thread::current().id()
            {
                let _ = handle.join();
            }
            let msg = "source recovery thread disconnected before discard".to_owned();
            self.set_error(msg.clone());
            return Err(msg);
        }
        match ack_rx.recv_timeout(timeout) {
            Ok(result) => {
                if let Some(handle) = handle
                    && handle.thread().id() != thread::current().id()
                {
                    let _ = handle.join();
                }
                result
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Some(handle) = handle {
                    let mut inner = self
                        .inner
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    inner.worker_handle = Some(handle);
                }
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

    pub(super) fn set_error(&self, message: String) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.last_error = Some(message);
    }

    pub(super) fn record_checkpoint_completed(&self) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.checkpoint_count = inner.checkpoint_count.saturating_add(1);
    }

    pub(super) fn push_retired(&self, retired: RetiredRecoveryJournal) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.retired.push(retired);
    }

    pub(super) fn set_journal_path(&self, path: Option<PathBuf>) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.journal_path = path;
    }
}
