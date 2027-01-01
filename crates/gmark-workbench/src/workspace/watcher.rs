// @author kongweiguang

//! Workspace filesystem watching and debounced auto-refresh controller based on `notify-debouncer-full` (BUG-045).
//!
//! Key constraints:
//! - A 250ms debounce merges batch writes, renames, and external build output, avoiding high-frequency rescans;
//! - `.git` / `.worktrees` metadata directories and paths outside the workspace are always ignored; hidden entries are ignored when `show_hidden_files` is off;
//! - Pure file content/metadata changes are ignored (except `.gitignore` content changes); refresh triggers only on create, delete, rename, or rescan-needed flags;
//! - When the holder switches roots or drops the view, the signal is closed and the task woken first, then the underlying watcher thread stops — zero leaks.

use std::ffi::OsStr;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context as TaskContext, Poll, Waker};
use std::time::Duration;

use gpui::{Context, Task};
use notify_debouncer_full::notify::{
    EventKind, RecommendedWatcher, RecursiveMode, event::ModifyKind,
};
use notify_debouncer_full::{
    DebounceEventResult, DebouncedEvent, Debouncer, RecommendedCache, new_debouncer,
};

use super::paths::{
    path_identity_eq, path_identity_is_within, workspace_path_has_dot_hidden_component,
    workspace_path_is_excluded_metadata_dir, workspace_path_is_hidden,
};
use super::view::WorkspaceSidebarView;

/// Debounce window for workspace filesystem watching.
pub(super) const WORKSPACE_WATCH_DEBOUNCE: Duration = Duration::from_millis(250);

/// Lightweight zero-dependency wakeup signal that safely bridges `notify` background thread events to the GPUI foreground `Task`.
///
/// Avoids the extra dependency of `futures::channel::mpsc`; coalesces bursts of events into a single pending flag,
/// and immediately wakes any pending Future on `close()` so it exits cleanly.
struct WatcherSignal {
    state: Mutex<SignalState>,
}

#[derive(Default)]
struct SignalState {
    pending: bool,
    closed: bool,
    waker: Option<Waker>,
}

impl WatcherSignal {
    fn new() -> Self {
        Self {
            state: Mutex::new(SignalState::default()),
        }
    }

    fn notify(&self) {
        let waker = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.closed {
                return;
            }
            state.pending = true;
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn close(&self) {
        let waker = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.closed = true;
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn next(&self) -> WatcherNext<'_> {
        WatcherNext { signal: self }
    }

    #[cfg(test)]
    fn take_pending(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.pending {
            state.pending = false;
            true
        } else {
            false
        }
    }
}

struct WatcherNext<'a> {
    signal: &'a WatcherSignal,
}

impl Future for WatcherNext<'_> {
    type Output = bool;

    fn poll(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Self::Output> {
        let mut state = self
            .signal
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if state.pending {
            state.pending = false;
            return Poll::Ready(true);
        }
        if state.closed {
            return Poll::Ready(false);
        }
        state.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

/// Debounced file-watch handle bound to a single workspace root; released automatically on root switch or view destruction.
pub(super) struct WorkspaceFsWatcher {
    root: PathBuf,
    show_hidden_files: Arc<AtomicBool>,
    signal: Arc<WatcherSignal>,
    _debouncer: Debouncer<RecommendedWatcher, RecommendedCache>,
    _task: Option<Task<()>>,
}

impl Drop for WorkspaceFsWatcher {
    fn drop(&mut self) {
        self.signal.close();
    }
}

impl WorkspaceFsWatcher {
    /// Starts recursive debounced watching of `root` and posts relevant events back to `WorkspaceSidebarView` to refresh the tree.
    ///
    /// Returns an error when system watch resources are exhausted or permissions are limited; callers should degrade to manual refresh only without interrupting the open workspace.
    pub(super) fn start(
        root: PathBuf,
        show_hidden_files: bool,
        cx: &mut Context<WorkspaceSidebarView>,
    ) -> Result<Self, notify_debouncer_full::notify::Error> {
        let show_hidden_flag = Arc::new(AtomicBool::new(show_hidden_files));
        let signal = Arc::new(WatcherSignal::new());
        let callback_root = root.clone();
        let callback_hidden = Arc::clone(&show_hidden_flag);
        let callback_signal = Arc::clone(&signal);

        let mut debouncer = new_debouncer(
            WORKSPACE_WATCH_DEBOUNCE,
            None,
            move |result: DebounceEventResult| {
                let Ok(events) = result else {
                    return;
                };
                let include_hidden = callback_hidden.load(Ordering::Acquire);
                if events
                    .iter()
                    .any(|event| should_refresh_for_event(&callback_root, event, include_hidden))
                {
                    callback_signal.notify();
                }
            },
        )?;
        debouncer.watch(&root, RecursiveMode::Recursive)?;

        // Use `cx.is_test()` rather than `cfg(test)` so integration tests running under GPUI's
        // `TestScheduler` never register a `LocalExecutor` waker that the external notify OS
        // thread would fire cross-thread; production remains 100% event-driven (0 Hz idle).
        let task = if cx.is_test() {
            None
        } else {
            let signal_for_task = Arc::clone(&signal);
            let task_root = root.clone();
            Some(cx.spawn(async move |this, cx| {
                while signal_for_task.next().await {
                    let alive = this.update(cx, |view, cx| {
                        if view
                            .workspace_root()
                            .as_deref()
                            .is_some_and(|current| path_identity_eq(current, &task_root))
                        {
                            view.trigger_refresh_tree(cx);
                        }
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            }))
        };

        Ok(Self {
            root,
            show_hidden_files: show_hidden_flag,
            signal,
            _debouncer: debouncer,
            _task: task,
        })
    }

    /// Test helper: consumes the debounced pending-refresh flag on the current thread, avoiding background threads waking the `TestScheduler` directly.
    #[cfg(test)]
    pub(super) fn take_pending(&self) -> bool {
        self.signal.take_pending()
    }

    /// Returns whether this watcher is already watching the given root directory.
    pub(super) fn is_watching(&self, root: &Path) -> bool {
        path_identity_eq(&self.root, root)
    }

    /// Syncs the hidden-file filter switch in place, without rebuilding the underlying OS watcher.
    pub(super) fn set_show_hidden_files(&self, show: bool) {
        self.show_hidden_files.store(show, Ordering::Release);
    }
}

impl WorkspaceSidebarView {
    /// Binds or updates the debounced file watch for the current root; safely replaces or degrades on root switch or when the system refuses watching.
    pub(super) fn ensure_fs_watcher(&mut self, root: &Path, cx: &mut Context<Self>) {
        if let Some(watcher) = self.fs_watcher.as_ref()
            && watcher.is_watching(root)
        {
            watcher.set_show_hidden_files(self.show_hidden_files);
            return;
        }
        // Drop old watcher before starting a new one so OS handles and tasks stop promptly.
        self.fs_watcher = None;
        if let Ok(watcher) =
            WorkspaceFsWatcher::start(root.to_path_buf(), self.show_hidden_files, cx)
        {
            self.fs_watcher = Some(watcher);
        }
    }

    /// Test helper: drives already-arrived debounced FS watch signals to refresh the file tree on the test thread.
    #[cfg(test)]
    pub(super) fn drain_fs_watcher_for_test(&mut self, cx: &mut Context<Self>) {
        if self
            .fs_watcher
            .as_ref()
            .is_some_and(WorkspaceFsWatcher::take_pending)
        {
            self.trigger_refresh_tree(cx);
        }
    }
}

/// Determines whether a single debounced FS event should trigger a workspace file-tree refresh.
///
/// Responds only to directory structure changes (create, delete, rename), `.gitignore` content updates, or OS overflow rescan hints;
/// always excludes paths outside the workspace and `.git` / `.worktrees` metadata directories.
pub(super) fn should_refresh_for_event(
    root: &Path,
    event: &DebouncedEvent,
    show_hidden_files: bool,
) -> bool {
    if event.need_rescan() {
        return true;
    }
    let is_structural = matches!(
        event.kind,
        EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
    );
    let is_gitignore_edit = matches!(
        event.kind,
        EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Any)
    ) && event.paths.iter().any(|path| {
        path_identity_is_within(path, root)
            && !workspace_path_is_excluded_metadata_dir(root, path)
            && path.file_name() == Some(OsStr::new(".gitignore"))
    });
    if is_gitignore_edit {
        return true;
    }
    if !is_structural {
        return false;
    }
    event.paths.iter().any(|path| {
        if !path_identity_is_within(path, root) {
            return false;
        }
        if workspace_path_is_excluded_metadata_dir(root, path) {
            return false;
        }
        if !show_hidden_files
            && (workspace_path_has_dot_hidden_component(root, path)
                || workspace_path_is_hidden(root, path))
        {
            return false;
        }
        true
    })
}

#[cfg(test)]
#[path = "../../tests/unit/workspace_watcher.rs"]
mod tests;
