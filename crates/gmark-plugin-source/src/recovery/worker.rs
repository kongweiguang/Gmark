// @author kongweiguang

//! Dedicated background OS thread worker for ordered crash-recovery writes, checkpoints, and discards.
//!
//! Anchored to `DocumentHandle` via `shared_extension` so split views of the same document
//! share one ordered recovery mailbox without blocking GPUI or racing journal cleanup.

use std::collections::VecDeque;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gmark_document_core::{
    DocumentRevision, RecoveryAction, RecoveryRecord, SourceAffinity, SourceSelection,
};
use gmark_document_runtime::DocumentSaveSnapshot;
use gmark_paged_document::PagedDocumentError;

use super::worker_loop::{WorkerContext, run_recovery_thread};
use super::{RetiredRecoveryJournal, SourceRecoveryJournal};

/// Hard bounds for the per-document ordered recovery mailbox. Both the retained job
/// count (queued + failed) and the retained snapshot bytes are bounded so a slow or
/// failing disk cannot turn typing into unbounded memory growth.
pub const RECOVERY_QUEUE_CAPACITY: usize = 64;
pub const RECOVERY_QUEUE_BYTE_LIMIT: usize = 64 * 1024 * 1024;
const RECOVERY_CONTROL_CAPACITY: usize = 16;
const RECOVERY_JOB_OVERHEAD: usize = 512;

/// Ordered recovery commands processed sequentially on the dedicated worker thread.
pub enum RecoveryJob {
    /// Updates journal paths/format after a recovered journal is rebound before later edits.
    Configure {
        recovery_dir: Option<PathBuf>,
        source_path: Option<PathBuf>,
        format_id: Option<String>,
    },
    Record {
        revision: DocumentRevision,
        snapshot: DocumentSaveSnapshot,
        record: RecoveryRecord,
    },
    /// Update the recovery metadata and compress the Base frames when re-binding in terms of format or language; bypass the deduplication process for the same revision as a merge barrier.
    RebindFormat {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecoveryJobClass {
    ResidentRecord,
    PagedRecord,
    RebindFormat,
    Checkpoint,
    Control,
}

#[derive(Clone, Copy, Debug, Default)]
struct QueuePressure {
    data_jobs: usize,
    data_bytes: usize,
    failed_jobs: usize,
    failed_bytes: usize,
    controls: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AdmissionDecision {
    Accept,
    ReplaceResident,
    RejectFull,
    RejectPagedGap,
    RejectControl,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RecoveryAdmissionError {
    Full,
    PagedGap,
    ControlsFull,
    Closed,
}

impl fmt::Display for RecoveryAdmissionError {
    /// It is necessary to clearly distinguish between "queue full", "Paged historical issues", and "worker shutdown" when reporting errors to the caller. This helps prevent errors from being reported as successful results.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Full => "source recovery queue is full; edit not journaled",
            Self::PagedGap => {
                "source recovery history has a gap; save to reset the recovery journal"
            }
            Self::ControlsFull => "source recovery queue control slots are full",
            Self::Closed => "source recovery worker is shutting down",
        })
    }
}

/// Determine whether to accept a recovery task; it can be treated as a separate function, making it easier to apply boundedness, merging, and rejection strategies using metadata.
fn decide_admission(
    pressure: QueuePressure,
    class: RecoveryJobClass,
    job_bytes: usize,
    has_resident_record: bool,
    paged_gap: bool,
) -> AdmissionDecision {
    match class {
        RecoveryJobClass::Control => {
            if pressure.controls < RECOVERY_CONTROL_CAPACITY {
                AdmissionDecision::Accept
            } else {
                AdmissionDecision::RejectControl
            }
        }
        RecoveryJobClass::ResidentRecord if has_resident_record => {
            AdmissionDecision::ReplaceResident
        }
        // Checkpoint is the only channel for cleaning up recovery logs and rebuilding consistent
        // baselines. Even if the failed queue is full or there is no explicit Paged gap, it must be
        // accepted without condition to avoid saving/undoing/closing skipped cleanups.
        RecoveryJobClass::Checkpoint => AdmissionDecision::Accept,
        RecoveryJobClass::PagedRecord if paged_gap => AdmissionDecision::RejectPagedGap,
        _ => {
            let retained_jobs = pressure.data_jobs.saturating_add(pressure.failed_jobs);
            let retained_bytes = pressure
                .data_bytes
                .saturating_add(pressure.failed_bytes)
                .saturating_add(job_bytes);
            if retained_jobs >= RECOVERY_QUEUE_CAPACITY
                || (retained_jobs > 0 && retained_bytes > RECOVERY_QUEUE_BYTE_LIMIT)
            {
                AdmissionDecision::RejectFull
            } else {
                AdmissionDecision::Accept
            }
        }
    }
}

fn classify_recovery_job(job: &RecoveryJob) -> RecoveryJobClass {
    match job {
        RecoveryJob::Record { snapshot, .. } => {
            if snapshot.source_format.is_some() {
                RecoveryJobClass::ResidentRecord
            } else {
                RecoveryJobClass::PagedRecord
            }
        }
        RecoveryJob::RebindFormat { .. } => RecoveryJobClass::RebindFormat,
        RecoveryJob::Checkpoint { .. } => RecoveryJobClass::Checkpoint,
        RecoveryJob::Configure { .. } | RecoveryJob::Discard { .. } | RecoveryJob::Flush { .. } => {
            RecoveryJobClass::Control
        }
    }
}

pub(super) fn snapshot_weight(snapshot: &DocumentSaveSnapshot) -> usize {
    usize::try_from(snapshot.len())
        .unwrap_or(usize::MAX)
        .saturating_add(RECOVERY_JOB_OVERHEAD)
}

pub(super) fn record_payload_bytes(record: &RecoveryRecord) -> usize {
    let edits = match &record.action {
        RecoveryAction::Transaction(transaction) => transaction.edits.as_slice(),
        RecoveryAction::TypingTransaction { transaction, .. } => transaction.edits.as_slice(),
        RecoveryAction::Undo | RecoveryAction::Redo => &[],
    };
    edits.iter().fold(0usize, |total, edit| {
        total
            .saturating_add(edit.replacement.len())
            .saturating_add(std::mem::size_of_val(edit))
    })
}

fn recovery_job_weight(job: &RecoveryJob) -> usize {
    match job {
        RecoveryJob::Record {
            snapshot, record, ..
        } => snapshot_weight(snapshot).saturating_add(record_payload_bytes(record)),
        RecoveryJob::RebindFormat { snapshot, .. } | RecoveryJob::Checkpoint { snapshot, .. } => {
            snapshot_weight(snapshot)
        }
        _ => 0,
    }
}

/// Shared document-level ordered mailboxes: Data tasks are constrained by both capacity/byte
/// limits, while control tasks are processed in a separate, smaller capacity. Resident snapshots
/// are merged at their original locations to form the latest entry. Paged records are never merged
/// or disrupted in their order.
pub(super) struct RecoveryMailbox {
    inner: Mutex<MailboxInner>,
    ready: Condvar,
}

struct MailboxInner {
    queue: VecDeque<RecoveryJob>,
    pressure: QueuePressure,
    paged_gap: bool,
    rejected: u64,
    closed: bool,
}

/// Acquire the mutual exclusion lock, maintain the internal state after poisoning, and eliminate the duplicate `unwrap_or_else` templates found in the recovery layer.
pub(super) fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl RecoveryMailbox {
    fn new() -> Self {
        Self {
            inner: Mutex::new(MailboxInner {
                queue: VecDeque::new(),
                pressure: QueuePressure::default(),
                paged_gap: false,
                rejected: 0,
                closed: false,
            }),
            ready: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, MailboxInner> {
        lock_unpoisoned(&self.inner)
    }

    pub(super) fn publish_failed(&self, jobs: usize, bytes: usize) {
        let mut inner = self.lock();
        inner.pressure.failed_jobs = jobs;
        inner.pressure.failed_bytes = bytes;
    }

    /// Non-blocking task acceptance; immediate return of clear errors upon timeout (Paged will also
    /// latch on the gap until the checkpoint is reset), thereby avoiding both blocking the UI
    /// thread and allowing silent discarding of accepted records.
    fn push(&self, job: RecoveryJob) -> Result<(), RecoveryAdmissionError> {
        let mut inner = self.lock();
        if inner.closed {
            return Err(RecoveryAdmissionError::Closed);
        }
        let class = classify_recovery_job(&job);
        let weight = recovery_job_weight(&job);
        let resident_position = if class == RecoveryJobClass::ResidentRecord {
            // RebindFormat and Checkpoint act as merge barriers: This prevents new records from
            // overwriting old records when merging, and ensures that the barriers themselves will
            // never be overwritten or discarded by subsequent records.
            inner
                .queue
                .iter()
                .enumerate()
                .rev()
                .take_while(|(_, queued)| {
                    !matches!(
                        queued,
                        RecoveryJob::RebindFormat { .. } | RecoveryJob::Checkpoint { .. }
                    )
                })
                .find_map(|(idx, queued)| {
                    matches!(queued, RecoveryJob::Record { snapshot, .. } if snapshot.source_format.is_some())
                        .then_some(idx)
                })
        } else {
            None
        };
        let decision = decide_admission(
            inner.pressure,
            class,
            weight,
            resident_position.is_some(),
            inner.paged_gap,
        );
        match decision {
            AdmissionDecision::Accept => {
                if class == RecoveryJobClass::Control {
                    inner.pressure.controls = inner.pressure.controls.saturating_add(1);
                } else {
                    inner.pressure.data_jobs = inner.pressure.data_jobs.saturating_add(1);
                    inner.pressure.data_bytes = inner.pressure.data_bytes.saturating_add(weight);
                }
                inner.queue.push_back(job);
                self.ready.notify_one();
                Ok(())
            }
            AdmissionDecision::ReplaceResident => {
                let Some(position) = resident_position else {
                    return Err(RecoveryAdmissionError::Full);
                };
                let incoming_revision = match &job {
                    RecoveryJob::Record { revision, .. } => *revision,
                    _ => return Err(RecoveryAdmissionError::Full),
                };
                let existing_revision = match inner.queue.get(position) {
                    Some(RecoveryJob::Record { revision, .. }) => *revision,
                    _ => return Err(RecoveryAdmissionError::Full),
                };
                // Old Resident snapshots that arrive out of order are ignored, to prevent the content that needs to be written from being returned to the old text.
                if incoming_revision < existing_revision {
                    return Ok(());
                }
                let previous_weight = inner.queue.get(position).map_or(0, recovery_job_weight);
                if let Some(slot) = inner.queue.get_mut(position) {
                    *slot = job;
                }
                inner.pressure.data_bytes = inner
                    .pressure
                    .data_bytes
                    .saturating_sub(previous_weight)
                    .saturating_add(weight);
                Ok(())
            }
            AdmissionDecision::RejectFull => {
                inner.rejected = inner.rejected.saturating_add(1);
                if class == RecoveryJobClass::PagedRecord {
                    inner.paged_gap = true;
                }
                Err(RecoveryAdmissionError::Full)
            }
            AdmissionDecision::RejectPagedGap => {
                inner.rejected = inner.rejected.saturating_add(1);
                Err(RecoveryAdmissionError::PagedGap)
            }
            AdmissionDecision::RejectControl => {
                inner.rejected = inner.rejected.saturating_add(1);
                Err(RecoveryAdmissionError::ControlsFull)
            }
        }
    }

    pub(super) fn pop(&self) -> Option<RecoveryJob> {
        let mut inner = self.lock();
        loop {
            if let Some(job) = inner.queue.pop_front() {
                let class = classify_recovery_job(&job);
                if class == RecoveryJobClass::Control {
                    inner.pressure.controls = inner.pressure.controls.saturating_sub(1);
                } else {
                    let weight = recovery_job_weight(&job);
                    inner.pressure.data_jobs = inner.pressure.data_jobs.saturating_sub(1);
                    inner.pressure.data_bytes = inner.pressure.data_bytes.saturating_sub(weight);
                }
                return Some(job);
            }
            if inner.closed {
                return None;
            }
            inner = self
                .ready
                .wait(inner)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    fn close(&self) {
        let mut inner = self.lock();
        inner.closed = true;
        self.ready.notify_all();
    }

    pub(super) fn clear_paged_gap(&self) {
        self.lock().paged_gap = false;
    }

    fn stats(&self) -> (usize, usize, u64, bool) {
        let inner = self.lock();
        (
            inner.pressure.data_jobs,
            inner.pressure.data_bytes,
            inner.rejected,
            inner.paged_gap,
        )
    }
}

/// Controller-lifetime shared recovery mailbox state with terminal `Discarded` guard.
pub struct SharedRecoveryState {
    inner: Mutex<SharedRecoveryInner>,
    recovered_from_crash: Arc<AtomicBool>,
    discarded: AtomicBool,
    close_barrier_queued: AtomicBool,
}

struct SharedRecoveryInner {
    mailbox: Option<Arc<RecoveryMailbox>>,
    worker_handle: Option<JoinHandle<Option<WorkerContext>>>,
    journal_path: Option<PathBuf>,
    last_error: Option<String>,
    retired: Vec<RetiredRecoveryJournal>,
    checkpoint_count: usize,
    failed_commands: usize,
    pending_flushes: usize,
    completed_flushes: u64,
}

impl Default for SharedRecoveryState {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for SharedRecoveryState {
    /// Last-owner Drop is still non-blocking: it enqueues the final Flush, seals the bounded
    /// mailbox, and hands the join handle to a background reaper so View Drop never waits on disk.
    fn drop(&mut self) {
        let (mailbox, handle) = {
            let mut inner = lock_unpoisoned(&self.inner);
            (inner.mailbox.take(), inner.worker_handle.take())
        };
        let Some(mailbox) = mailbox else {
            drop(handle);
            return;
        };
        let (ack_tx, ack_rx) = mpsc::sync_channel::<Result<(), String>>(1);
        let _ = mailbox.push(RecoveryJob::Flush { ack: ack_tx });
        mailbox.close();
        spawn_detached_recovery_shutdown(mailbox, handle, ack_rx);
    }
}

struct DetachedShutdownState {
    pending: usize,
    error: Option<String>,
    /// The failed recovery context returned by the worker has been disabled. It will only be
    /// removed after the actual retry is successful. This ensures that the last snapshot/Paged
    /// history can still be accurately written and replayed after the disk is repaired.
    retries: Vec<Arc<Mutex<Option<WorkerContext>>>>,
}

static DETACHED_RECOVERY_SHUTDOWNS: OnceLock<(Mutex<DetachedShutdownState>, Condvar)> =
    OnceLock::new();

/// Lazily creates the process-wide detached-reaper completion barrier.
fn detached_shutdown_state() -> &'static (Mutex<DetachedShutdownState>, Condvar) {
    DETACHED_RECOVERY_SHUTDOWNS.get_or_init(|| {
        (
            Mutex::new(DetachedShutdownState {
                pending: 0,
                error: None,
                retries: Vec::new(),
            }),
            Condvar::new(),
        )
    })
}

/// Reaps a dropped owner off the UI thread while keeping a queryable completion/error
/// state for the root exit gate.
fn spawn_detached_recovery_shutdown(
    mailbox: Arc<RecoveryMailbox>,
    handle: Option<JoinHandle<Option<WorkerContext>>>,
    ack: Receiver<Result<(), String>>,
) {
    let (state, ready) = detached_shutdown_state();
    if let Ok(mut state) = state.lock() {
        state.pending = state.pending.saturating_add(1);
    }
    let spawned = thread::Builder::new()
        .name("gmark-source-recovery-reaper".to_owned())
        .spawn(move || {
            let result = match ack.recv_timeout(Duration::from_secs(5)) {
                Ok(result) => result,
                Err(RecvTimeoutError::Timeout) => {
                    Err("timed out waiting for detached recovery flush".to_owned())
                }
                Err(RecvTimeoutError::Disconnected) => {
                    Err("detached recovery worker disconnected before flush".to_owned())
                }
            };
            drop(mailbox);
            let leftover = match handle {
                Some(handle) if handle.thread().id() != thread::current().id() => {
                    handle.join().ok().flatten()
                }
                _ => None,
            };
            if let Ok(mut state) = state.lock() {
                state.pending = state.pending.saturating_sub(1);
                match result {
                    Ok(()) if leftover.is_none() => {}
                    Ok(()) => {
                        if let Some(context) = leftover {
                            state.retries.push(Arc::new(Mutex::new(Some(context))));
                        }
                        if state.error.is_none() {
                            state.error = Some(
                                "detached recovery exited with unsaved recovery payload".to_owned(),
                            );
                        }
                    }
                    Err(error) => {
                        if let Some(context) = leftover {
                            state.retries.push(Arc::new(Mutex::new(Some(context))));
                        }
                        if state.error.is_none() {
                            state.error = Some(error);
                        }
                    }
                }
                ready.notify_all();
            }
        });
    if spawned.is_err()
        && let Ok(mut state) = state.lock()
    {
        state.pending = state.pending.saturating_sub(1);
        if state.error.is_none() {
            state.error = Some("failed to spawn detached recovery reaper".to_owned());
        }
        ready.notify_all();
    }
}

/// Root-exit / test barrier for workers whose document owner was already dropped.
pub(super) fn wait_for_detached_recovery_shutdowns(timeout: Duration) -> Result<(), String> {
    let (state, ready) = detached_shutdown_state();
    let deadline = Instant::now() + timeout;
    let mut state = lock_unpoisoned(state);
    loop {
        if state.pending == 0 {
            return Ok(());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("timed out waiting for detached recovery workers".to_owned());
        }
        let (next, timeout) = ready
            .wait_timeout(state, remaining)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state = next;
        if timeout.timed_out() && state.pending > 0 {
            return Err("timed out waiting for detached recovery workers".to_owned());
        }
    }
}

/// Record the last failed retry attempt. Any errors that remain stuck cannot be cleared; only successful retries can actually clear these errors.
fn mark_detached_retry_error(error: String) {
    let (state, _) = detached_shutdown_state();
    let mut state = lock_unpoisoned(state);
    if state.error.is_none() {
        state.error = Some(error);
    }
}

impl SharedRecoveryState {
    /// Submit the new format of resident or unnamed documents, optional source code languages, and
    /// view modes as merge barriers to the recovery thread. When there are no active workers, the
    /// thread can be lazily started using `recovery_dir` (without writing to the disk). If the
    /// enqueue operation fails, the error must be returned as is.
    // Reason: corresponds one-to-one with RecoveryJob::RebindFormat and ResidentRecoveryJournal::rebind_format_snapshot fields; remove when the recovery layer converges onto a RebindFormatPayload parameter object.
    #[allow(clippy::too_many_arguments)]
    pub fn rebind_format(
        self: &Arc<Self>,
        recovery_dir: Option<&Path>,
        source_path: Option<&Path>,
        format_id: &str,
        source_language: Option<&str>,
        snapshot: DocumentSaveSnapshot,
        selection: SourceSelection,
        anchor_affinity: Option<SourceAffinity>,
        head_affinity: Option<SourceAffinity>,
        view_mode: &str,
        dirty: bool,
    ) -> Result<(), String> {
        if self.is_discarded() {
            return Err("source recovery session is discarded".to_owned());
        }
        if !self.has_active_worker() {
            let Some(dir) = recovery_dir else {
                return Ok(());
            };
            self.ensure_started_with_format(dir, source_path, &snapshot, Some(format_id))
                .map_err(|error| error.to_string())?;
        }
        self.send_job(RecoveryJob::RebindFormat {
            format_id: format_id.to_owned(),
            source_language: source_language.map(str::to_owned),
            snapshot,
            selection,
            anchor_affinity,
            head_affinity,
            view_mode: view_mode.to_owned(),
            dirty,
        })
    }
}

#[cfg(test)]
#[path = "../../tests/unit/recovery_worker.rs"]
mod tests;

mod worker_state;
pub(super) use worker_state::*;
