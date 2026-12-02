// @author kongweiguang

//! Dedicated background OS thread worker for ordered crash-recovery writes and checkpoints.
//!
//! Anchored to `DocumentHandle` via `shared_extension` so split views of the same document
//! share one ordered recovery mailbox without blocking GPUI or racing journal cleanup.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::{Duration, Instant};

use gmark_document_core::{DocumentRevision, RecoveryRecord};
use gmark_document_runtime::DocumentSaveSnapshot;
use gmark_paged_document::PagedDocumentError;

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
    },
    Flush {
        ack: Arc<AtomicBool>,
    },
}

/// Controller-lifetime shared recovery mailbox state.
pub struct SharedRecoveryState {
    inner: Mutex<SharedRecoveryInner>,
}

struct SharedRecoveryInner {
    sender: Option<SyncSender<RecoveryJob>>,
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

impl SharedRecoveryState {
    /// Creates an idle shared recovery state attached to a `DocumentHandle`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(SharedRecoveryInner {
                sender: None,
                journal_path: None,
                last_error: None,
                retired: Vec::new(),
                checkpoint_count: 0,
            }),
        }
    }

    /// Starts the dedicated background recovery thread once per shared document.
    pub fn ensure_started(
        self: &Arc<Self>,
        recovery_dir: &Path,
        source_path: Option<&Path>,
        initial_snapshot: &DocumentSaveSnapshot,
    ) -> Result<(), PagedDocumentError> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if inner.sender.is_some() {
            return Ok(());
        }
        let journal = SourceRecoveryJournal::create_from_snapshot(
            recovery_dir,
            source_path,
            initial_snapshot,
        )?;
        let journal_path = journal.path().to_path_buf();
        let (sender, receiver) = mpsc::sync_channel::<RecoveryJob>(RECOVERY_QUEUE_CAPACITY);
        let shared_weak = Arc::downgrade(self);
        thread::Builder::new()
            .name("gmark-source-recovery".to_owned())
            .spawn(move || run_recovery_thread(journal, receiver, shared_weak))
            .map_err(|source| PagedDocumentError::Io {
                path: journal_path.clone(),
                source,
            })?;
        inner.sender = Some(sender);
        inner.journal_path = Some(journal_path);
        Ok(())
    }

    /// Enqueues a recovery job onto the dedicated background thread without blocking UI.
    pub fn enqueue(&self, job: RecoveryJob) -> Result<(), String> {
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

    /// Requests a checkpoint and optionally waits up to `timeout` for durability confirmation.
    pub fn checkpoint_and_flush(
        &self,
        revision: DocumentRevision,
        snapshot: DocumentSaveSnapshot,
        replacement: Option<SourceRecoveryJournal>,
        timeout: Option<Duration>,
    ) -> Result<(), String> {
        self.enqueue(RecoveryJob::Checkpoint {
            revision,
            snapshot,
            replacement,
        })?;
        let ack = Arc::new(AtomicBool::new(false));
        self.enqueue(RecoveryJob::Flush {
            ack: Arc::clone(&ack),
        })?;
        if let Some(limit) = timeout {
            let started = Instant::now();
            while !ack.load(Ordering::Acquire) && started.elapsed() < limit {
                thread::sleep(Duration::from_millis(2));
            }
        }
        Ok(())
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

    fn set_error(&self, message: String) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.last_error = Some(message);
    }

    fn record_checkpoint_completed(&self) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.checkpoint_count = inner.checkpoint_count.saturating_add(1);
    }

    fn push_retired(&self, retired: RetiredRecoveryJournal) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.retired.push(retired);
    }
}

fn run_recovery_thread(
    mut journal: SourceRecoveryJournal,
    receiver: mpsc::Receiver<RecoveryJob>,
    shared: Weak<SharedRecoveryState>,
) {
    let mut last_record_revision: Option<DocumentRevision> = None;
    let mut retired_queue: Vec<RetiredRecoveryJournal> = Vec::new();
    while let Ok(job) = receiver.recv() {
        retired_queue.retain(|item| item.retry_cleanup().is_err());
        match job {
            RecoveryJob::Record {
                revision,
                snapshot,
                record,
            } => {
                if journal.is_paged() || last_record_revision.is_none_or(|prev| revision > prev) {
                    if let Err(error) = journal.record_snapshot(&snapshot, &record) {
                        if let Some(state) = shared.upgrade() {
                            state.set_error(format!(
                                "recovery revision {} failed: {error}",
                                revision.0
                            ));
                        }
                    } else {
                        last_record_revision = Some(revision);
                    }
                }
            }
            RecoveryJob::Checkpoint {
                revision,
                snapshot,
                replacement,
            } => {
                let current_ok = last_record_revision.is_none_or(|prev| revision >= prev);
                if current_ok {
                    if let Err(error) = journal.checkpoint_snapshot(&snapshot) {
                        let (retired, marker_err) = journal.retire_for_cleanup();
                        retired_queue.push(retired.clone());
                        if let Some(state) = shared.upgrade() {
                            state.push_retired(retired);
                            let detail = marker_err
                                .map(|err| format!("{error}; suppression failed: {err}"))
                                .unwrap_or_else(|| error.to_string());
                            state.set_error(detail);
                        }
                    } else if let Some(state) = shared.upgrade() {
                        state.record_checkpoint_completed();
                    }
                }
                if let Some(next_journal) = replacement {
                    journal = next_journal;
                    if let Some(state) = shared.upgrade() {
                        let mut inner = state
                            .inner
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        inner.journal_path = Some(journal.path().to_path_buf());
                    }
                }
                last_record_revision = Some(revision);
            }
            RecoveryJob::Flush { ack } => {
                ack.store(true, Ordering::Release);
            }
        }
    }
    for retired in retired_queue {
        let _ = retired.retry_cleanup();
    }
}
