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

use gmark_document_core::{DocumentRevision, RecoveryAction, RecoveryRecord};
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
    /// 向调用方明确区分“队列满”“Paged 历史缺口”和“worker 关闭”，避免把拒绝伪装成成功。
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

/// 判定是否接纳一个恢复任务；独立成纯函数，便于用元数据回归有界、合并与拒绝策略。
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
        // Checkpoint 是清理恢复日志、重建一致基线的唯一通道；即使失败队列已满或
        // 没有显式 Paged gap，也必须无条件接纳，避免保存/撤销/关闭跳过清理。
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
        RecoveryJob::Checkpoint { snapshot, .. } => snapshot_weight(snapshot),
        _ => 0,
    }
}

/// 共享文档级有序邮箱：数据任务受容量/字节双上限约束，控制任务走独立小额度；
/// Resident 快照在原位置合并为最新一条，Paged 记录绝不合并或越过顺序。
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
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn publish_failed(&self, jobs: usize, bytes: usize) {
        let mut inner = self.lock();
        inner.pressure.failed_jobs = jobs;
        inner.pressure.failed_bytes = bytes;
    }

    /// 非阻塞接纳任务；满时立即返回明确错误（Paged 还会锁存缺口直到 checkpoint 重置），
    /// 从而既不阻塞 UI 线程，也不允许静默丢弃已接纳记录。
    fn push(&self, job: RecoveryJob) -> Result<(), RecoveryAdmissionError> {
        let mut inner = self.lock();
        if inner.closed {
            return Err(RecoveryAdmissionError::Closed);
        }
        let class = classify_recovery_job(&job);
        let weight = recovery_job_weight(&job);
        let resident_position = if class == RecoveryJobClass::ResidentRecord {
            inner.queue.iter().rposition(|queued| {
                matches!(queued, RecoveryJob::Record { snapshot, .. } if snapshot.source_format.is_some())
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
                // 乱序到达的旧 Resident 快照被忽略，避免把待写内容回退到旧正文。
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
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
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
    /// 已关闭 worker 返回的失败恢复上下文；仅在退出重试实际成功后移除，
    /// 使最后一次快照/Paged 历史在磁盘修复后仍可准确写入并重放。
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
    let mut state = state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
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

/// 记录最新一次失败重试错误；已有粘滞错误保持不被读取清空，仅成功重试可清理。
fn mark_detached_retry_error(error: String) {
    let (state, _) = detached_shutdown_state();
    let mut state = state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if state.error.is_none() {
        state.error = Some(error);
    }
}

/// 对已关闭文档保留的失败恢复载荷做有界重试；后台线程执行实际写盘，等待受 timeout
/// 限制，避免阻塞 UI 线程或无限驻留。只有所有保留任务实际写入成功才清除粘滞错误。
pub(super) fn retry_detached_recovery_shutdowns(timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let entries = {
        let (state, _) = detached_shutdown_state();
        let state = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.retries.clone()
    };
    if entries.is_empty() {
        let (state, _) = detached_shutdown_state();
        let state = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        return match state.error.as_ref() {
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
                return Err("detached recovery retry is already in progress".to_owned());
            }
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner().is_none(),
        };
        if already_done {
            continue;
        }
        let (ack_tx, ack_rx) = mpsc::sync_channel::<Result<(), String>>(1);
        let worker_entry = Arc::clone(entry);
        thread::Builder::new()
            .name("gmark-detached-recovery-retry".to_owned())
            .spawn(move || {
                let result = match worker_entry.try_lock() {
                    Ok(mut guard) => match guard.as_mut() {
                        Some(context) => match context.retry_detached_failed() {
                            Ok(()) => {
                                *guard = None;
                                Ok(())
                            }
                            Err(error) => Err(error),
                        },
                        None => Ok(()),
                    },
                    Err(std::sync::TryLockError::WouldBlock) => {
                        Err("detached recovery retry is already in progress".to_owned())
                    }
                    Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                        let mut guard = poisoned.into_inner();
                        match guard.as_mut() {
                            Some(context) => match context.retry_detached_failed() {
                                Ok(()) => {
                                    *guard = None;
                                    Ok(())
                                }
                                Err(error) => Err(error),
                            },
                            None => Ok(()),
                        }
                    }
                };
                let _ = ack_tx.send(result);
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
        if let Err(error) = result {
            mark_detached_retry_error(error.clone());
            return Err(error);
        }
    }
    let (state, _) = detached_shutdown_state();
    let mut state = state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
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

    /// Returns `true` if a live journal path or active worker is currently bound.
    #[must_use]
    pub fn has_active_journal(&self) -> bool {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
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
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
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
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.spawn_worker_locked(
            &mut inner,
            Some(journal),
            recovery_dir,
            source_path,
            None,
            None,
        )
    }

    /// 启动唯一后台恢复线程；journal 在 worker 内懒创建，UI/打开阶段不触碰磁盘。
    fn spawn_worker_locked(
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
        super::register_recovery_state(self);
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
        let has_sender = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .mailbox
            .is_some();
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
    fn send_job(&self, job: RecoveryJob) -> Result<(), String> {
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

    /// 将 checkpoint 与 Flush 屏障依次非阻塞入队，并在调用方给定超时内确认结果。
    fn checkpoint_and_flush_with_reason(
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

    fn request_flush(&self, timeout: Option<Duration>, operation: &str) -> Result<(), String> {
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
        // 同一共享文档的多个视图会逐视图调用丢弃清理；进入 Discarded 后
        // 后续调用必须幂等成功，不能再要求已取走的 worker mailbox。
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
                // 清理失败不是终态：恢复 worker mailbox/handle 与失败命令上下文，
                // 允许修复目录后再次 Discard 或 Flush 重试，不能提前标记 Discarded。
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
                // 超时后不能丢弃 mailbox/join handle：关闭邮箱让失败清理上下文随
                // worker 退出交给 reaper 保留，根退出门禁仍能等待并重试该清理结果。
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

    fn mailbox_stats(&self) -> (usize, usize, u64, bool) {
        let mailbox = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .mailbox
            .as_ref()
            .map(Arc::clone);
        mailbox.map_or((0, 0, 0, false), |mailbox| mailbox.stats())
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

    /// Worker updates retained failure count/bytes for bounded admission and visibility.
    pub(super) fn set_failed_commands(&self, count: usize, bytes: usize) {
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
    pub(super) fn complete_flush(&self, success: bool) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.pending_flushes = inner.pending_flushes.saturating_sub(1);
        if success {
            inner.completed_flushes = inner.completed_flushes.saturating_add(1);
        }
    }

    /// 回滚已计入的异步 Flush 计数，避免 enqueue 失败后 pending 状态泄漏。
    fn decrement_pending_flush(&self) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.pending_flushes = inner.pending_flushes.saturating_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pressure(data_jobs: usize, failed_jobs: usize, controls: usize) -> QueuePressure {
        QueuePressure {
            data_jobs,
            failed_jobs,
            controls,
            ..QueuePressure::default()
        }
    }

    /// Resident 快照即使队列计数已满也只合并最新正文，不允许把同一文档的旧快照堆成积压。
    #[test]
    fn resident_record_coalesces_at_capacity() {
        assert_eq!(
            decide_admission(
                pressure(RECOVERY_QUEUE_CAPACITY, 0, 0),
                RecoveryJobClass::ResidentRecord,
                1024,
                true,
                false,
            ),
            AdmissionDecision::ReplaceResident
        );
    }

    /// Paged 记录按序且不可合并；队列满时必须明确拒绝并锁存缺口直到 checkpoint 重置。
    #[test]
    fn paged_record_rejects_when_full_and_keeps_gap_until_checkpoint() {
        let full = pressure(RECOVERY_QUEUE_CAPACITY, 0, 0);
        assert_eq!(
            decide_admission(full, RecoveryJobClass::PagedRecord, 64, false, false),
            AdmissionDecision::RejectFull
        );
        assert_eq!(
            decide_admission(
                pressure(0, 0, 0),
                RecoveryJobClass::PagedRecord,
                64,
                false,
                true
            ),
            AdmissionDecision::RejectPagedGap
        );
        assert_eq!(
            decide_admission(full, RecoveryJobClass::Checkpoint, 4096, false, true),
            AdmissionDecision::Accept,
            "checkpoint must stay admissible to reset a gapped Paged base"
        );
        assert_eq!(
            decide_admission(
                pressure(0, RECOVERY_QUEUE_CAPACITY, 0),
                RecoveryJobClass::Checkpoint,
                4096,
                false,
                false
            ),
            AdmissionDecision::Accept,
            "checkpoint must not be blocked by a full failed queue without a recorded gap"
        );
        assert_eq!(
            decide_admission(
                pressure(0, RECOVERY_QUEUE_CAPACITY, RECOVERY_CONTROL_CAPACITY),
                RecoveryJobClass::Checkpoint,
                4096,
                false,
                false
            ),
            AdmissionDecision::Accept,
            "checkpoint cleanup must bypass failed and control admission pressure"
        );
    }

    /// 失败保留也计入容量与字节上限，避免持续写入失败时重试任务和快照堆积。
    #[test]
    fn failed_jobs_count_toward_capacity_and_bytes() {
        assert_eq!(
            decide_admission(
                pressure(0, RECOVERY_QUEUE_CAPACITY, 0),
                RecoveryJobClass::PagedRecord,
                64,
                false,
                false,
            ),
            AdmissionDecision::RejectFull
        );
        let mut bytes = pressure(0, 1, 0);
        bytes.failed_bytes = RECOVERY_QUEUE_BYTE_LIMIT;
        assert_eq!(
            decide_admission(bytes, RecoveryJobClass::PagedRecord, 64, false, false),
            AdmissionDecision::RejectFull
        );
        let empty = QueuePressure::default();
        assert_eq!(
            decide_admission(
                empty,
                RecoveryJobClass::PagedRecord,
                usize::MAX,
                false,
                false
            ),
            AdmissionDecision::Accept,
            "a single required snapshot must always be admissible"
        );
    }

    /// 控制任务（Flush/Discard/Configure）不占数据容量以保证最终可刷盘，但自身也有独立上限。
    #[test]
    fn control_jobs_bypass_data_limit_but_are_bounded() {
        assert_eq!(
            decide_admission(
                pressure(RECOVERY_QUEUE_CAPACITY, 0, 0),
                RecoveryJobClass::Control,
                0,
                false,
                false,
            ),
            AdmissionDecision::Accept
        );
        assert_eq!(
            decide_admission(
                pressure(0, 0, RECOVERY_CONTROL_CAPACITY),
                RecoveryJobClass::Control,
                0,
                false,
                false,
            ),
            AdmissionDecision::RejectControl
        );
    }
}
