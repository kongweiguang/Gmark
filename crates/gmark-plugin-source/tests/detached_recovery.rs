// @author kongweiguang

//! Isolated integration test binary for process-wide detached recovery exit-barrier checks.

mod common;

use std::sync::{Mutex, MutexGuard};

static EXIT_BARRIER_LOCK: Mutex<()> = Mutex::new(());

/// Serializes tests that exercise the process-wide `flush_recovery_workers` exit barrier
/// so concurrent threads never observe each other's intentionally blocked recovery directories.
pub(crate) fn lock_exit_barrier() -> MutexGuard<'static, ()> {
    EXIT_BARRIER_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[path = "suites/detached_discard_cleanup_retry.rs"]
mod detached_discard_cleanup_retry;
#[path = "suites/detached_recovery_exit_barrier.rs"]
mod detached_recovery_exit_barrier;
#[path = "suites/detached_recovery_retry_recovery.rs"]
mod detached_recovery_retry_recovery;
