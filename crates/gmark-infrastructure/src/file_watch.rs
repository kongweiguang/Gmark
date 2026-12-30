// @author kongweiguang

//! Debounced external-file monitoring that survives atomic replacement.
//!
//! Watching the parent directory non-recursively and filtering by canonicalized
//! file path ensures rename-over-target atomic saves continue emitting signals
//! without pulling UI dependencies into the watcher layer.

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use notify_debouncer_full::notify::{RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};

use crate::recovery::FileFingerprint;

/// Default debounce window applied to OS filesystem notifications.
pub const FILE_WATCH_DEBOUNCE: Duration = Duration::from_millis(250);

/// Signal emitted by [`start_file_watch`] when the watched file changes or errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileWatchSignal {
    Changed,
    Error(String),
}

/// Drop 时只发停止信号，不在调用方主线程等待 debouncer thread 的 tick。
pub struct FileWatchGuard {
    debouncer: Option<Debouncer<RecommendedWatcher, RecommendedCache>>,
}

impl Drop for FileWatchGuard {
    fn drop(&mut self) {
        if let Some(debouncer) = self.debouncer.take() {
            debouncer.stop_nonblocking();
        }
    }
}

/// Starts a debounced non-recursive parent-directory watch filtered to `path`.
pub fn start_file_watch(
    path: PathBuf,
) -> anyhow::Result<(FileWatchGuard, UnboundedReceiver<FileWatchSignal>)> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let watched_path = path;
    let (sender, receiver) = unbounded();
    let mut debouncer = new_debouncer(
        FILE_WATCH_DEBOUNCE,
        None,
        move |result: DebounceEventResult| match result {
            Ok(events)
                if events.iter().any(|event| {
                    event
                        .event
                        .paths
                        .iter()
                        .any(|event_path| same_watch_path(&watched_path, event_path))
                }) =>
            {
                let _ = sender.unbounded_send(FileWatchSignal::Changed);
            }
            Ok(_) => {}
            Err(errors) => {
                let mut detail = format!("{errors:?}");
                detail.truncate(512);
                let _ = sender.unbounded_send(FileWatchSignal::Error(detail));
            }
        },
    )?;
    debouncer.watch(directory, RecursiveMode::NonRecursive)?;
    Ok((
        FileWatchGuard {
            debouncer: Some(debouncer),
        },
        receiver,
    ))
}

/// Compares a watched target path against a watcher event path, accounting for
/// canonicalization and Windows case-insensitive path spelling.
pub fn same_watch_path(expected: &Path, event_path: &Path) -> bool {
    if expected == event_path {
        return true;
    }
    let canonical_match = matches!(
        (expected.canonicalize(), event_path.canonicalize()),
        (Ok(expected), Ok(event)) if expected == event
    );
    #[cfg(target_os = "windows")]
    {
        canonical_match
            || expected
                .to_string_lossy()
                .eq_ignore_ascii_case(&event_path.to_string_lossy())
    }
    #[cfg(not(target_os = "windows"))]
    {
        canonical_match
    }
}

/// Determines whether a background fingerprint check still applies to the active
/// document baseline and whether it signals an external conflict.
///
/// Returns `None` when a save, Save As, or file switch already superseded the
/// watched baseline so stale fingerprint probes never overwrite newer state.
pub fn external_conflict_for_snapshot(
    active_path: Option<&Path>,
    active_expected: Option<&FileFingerprint>,
    watched_path: &Path,
    watched_expected: &FileFingerprint,
    current: Result<&FileFingerprint, ()>,
) -> Option<bool> {
    if active_path != Some(watched_path) || active_expected != Some(watched_expected) {
        return None;
    }
    Some(match current {
        Ok(value) => value != watched_expected,
        Err(()) => true,
    })
}
