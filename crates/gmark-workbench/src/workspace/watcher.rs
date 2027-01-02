// @author kongweiguang

//! Workspace filesystem watching and debounced auto-refresh controller based on `notify-debouncer-full`.
//!
//! Key constraints:
//! - Uses `NoCache` instead of `RecommendedCache` (`FileIdMap` on Windows/macOS) because `FileIdMap::add_path`
//!   synchronously runs an unbounded, symlink-following `WalkDir` + per-file `get_file_id()` on every watch,
//!   create, and rescan event — completely freezing the UI thread on real repositories.
//! - Starts and drops the OS watcher exclusively on background threads so neither Windows `watch()` ack,
//!   Linux recursive `inotify` registration, nor macOS `FsEventWatcher::drop()` can block the GPUI UI thread.
//! - A 250ms debounce merges batch writes, renames, and external build output, avoiding high-frequency rescans;
//! - `.git` / `.worktrees` metadata directories, paths outside the workspace, and entries inside collapsed
//!   `.gitignore`-matched directories are ignored; hidden entries are ignored when `show_hidden_files` is off;
//! - OS watch overflow / error results trigger a debounced rescan rather than silently leaving the tree stale.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::task::{Context as TaskContext, Poll, Waker};
use std::time::Duration;

use gpui::{AppContext as _, BackgroundExecutor, Context, Task};
use notify_debouncer_full::notify::{
    Config, EventKind, RecommendedWatcher, RecursiveMode, event::ModifyKind,
};
use notify_debouncer_full::{
    DebounceEventResult, DebouncedEvent, Debouncer, NoCache, new_debouncer_opt,
};

use super::gitignore::GitIgnoreStack;
use super::paths::{
    path_identity_eq, path_identity_is_within, path_identity_key,
    workspace_path_has_dot_hidden_component, workspace_path_is_excluded_metadata_dir,
    workspace_path_is_hidden,
};
use super::view::WorkspaceSidebarView;

/// Debounce window for workspace filesystem watching.
pub(super) const WORKSPACE_WATCH_DEBOUNCE: Duration = Duration::from_millis(250);

/// Shared `.gitignore` and expansion state used to suppress rescan storms inside collapsed build directories.
#[derive(Default)]
pub(super) struct WatcherFilterState {
    pub(super) root_gitignore: Option<Arc<GitIgnoreStack>>,
    pub(super) expanded_ignored_dir_keys: HashSet<String>,
}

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

/// Debounced file-watch handle bound to a single workspace root; initialized and torn down off the UI thread.
pub(super) struct WorkspaceFsWatcher {
    root: PathBuf,
    show_hidden_files: Arc<AtomicBool>,
    filter_state: Arc<RwLock<WatcherFilterState>>,
    signal: Arc<WatcherSignal>,
    cancelled: Arc<AtomicBool>,
    debouncer: Arc<Mutex<Option<Debouncer<RecommendedWatcher, NoCache>>>>,
    is_test: bool,
    background_executor: BackgroundExecutor,
    _task: Option<Task<()>>,
}

impl Drop for WorkspaceFsWatcher {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.signal.close();
        let debouncer = self
            .debouncer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(debouncer) = debouncer {
            if self.is_test {
                // Tests drop synchronously so root switches detach the old OS watcher before writing to the old directory.
                drop(debouncer);
            } else {
                // Offload teardown so macOS `FsEventWatcher::drop()` (CFRunLoopStop + join) never stalls the UI thread.
                self.background_executor
                    .spawn(async move {
                        drop(debouncer);
                    })
                    .detach();
            }
        }
    }
}

impl WorkspaceFsWatcher {
    /// Schedules recursive debounced watching of `root` on a background thread and returns immediately without blocking the UI thread.
    ///
    /// When system watch resources are exhausted or permissions are limited, watching degrades cleanly to manual refresh without interrupting the open workspace.
    pub(super) fn start(
        root: PathBuf,
        show_hidden_files: bool,
        cx: &mut Context<WorkspaceSidebarView>,
    ) -> Self {
        let show_hidden_flag = Arc::new(AtomicBool::new(show_hidden_files));
        let filter_state = Arc::new(RwLock::new(WatcherFilterState::default()));
        let signal = Arc::new(WatcherSignal::new());
        let cancelled = Arc::new(AtomicBool::new(false));
        let debouncer_slot = Arc::new(Mutex::new(None));
        let is_test = cx.is_test();
        let background_executor = cx.background_executor().clone();

        let watch_root = root.clone();
        let callback_root = root.clone();
        let callback_hidden = Arc::clone(&show_hidden_flag);
        let callback_filter = Arc::clone(&filter_state);
        let callback_signal = Arc::clone(&signal);
        let setup_cancelled = Arc::clone(&cancelled);
        let setup_slot = Arc::clone(&debouncer_slot);
        let signal_for_task = Arc::clone(&signal);
        let task_root = root.clone();

        let task = cx.spawn(async move |this, cx| {
            let started = cx
                .background_spawn(async move {
                    if setup_cancelled.load(Ordering::Acquire) {
                        return false;
                    }
                    let mut debouncer = match new_debouncer_opt(
                        WORKSPACE_WATCH_DEBOUNCE,
                        None,
                        move |result: DebounceEventResult| {
                            let events = match result {
                                Ok(events) => events,
                                Err(_) => {
                                    // OS watch errors / buffer overflows must trigger a rescan instead of silently leaving the tree stale.
                                    callback_signal.notify();
                                    return;
                                }
                            };
                            let include_hidden = callback_hidden.load(Ordering::Acquire);
                            let filter = callback_filter
                                .read()
                                .unwrap_or_else(PoisonError::into_inner);
                            if events.iter().any(|event| {
                                should_refresh_for_event_with_filter(
                                    &callback_root,
                                    event,
                                    include_hidden,
                                    &filter,
                                )
                            }) {
                                callback_signal.notify();
                            }
                        },
                        NoCache,
                        Config::default(),
                    ) {
                        Ok(debouncer) => debouncer,
                        Err(_) => return false,
                    };
                    if setup_cancelled.load(Ordering::Acquire) {
                        return false;
                    }
                    if debouncer
                        .watch(&watch_root, RecursiveMode::Recursive)
                        .is_err()
                    {
                        return false;
                    }
                    if setup_cancelled.load(Ordering::Acquire) {
                        return false;
                    }
                    let mut slot = setup_slot.lock().unwrap_or_else(PoisonError::into_inner);
                    if setup_cancelled.load(Ordering::Acquire) {
                        drop(slot);
                        drop(debouncer);
                        return false;
                    }
                    *slot = Some(debouncer);
                    true
                })
                .await;

            // Use `cx.is_test()` rather than `cfg(test)` so integration tests running under GPUI's
            // `TestScheduler` never register a `LocalExecutor` waker that the external notify OS
            // thread would fire cross-thread; production remains 100% event-driven (0 Hz idle).
            if !started || is_test {
                return;
            }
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
        });

        Self {
            root,
            show_hidden_files: show_hidden_flag,
            filter_state,
            signal,
            cancelled,
            debouncer: debouncer_slot,
            is_test,
            background_executor,
            _task: Some(task),
        }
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

    /// Updates the root-level `.gitignore` matcher used to suppress churn inside collapsed ignored build directories.
    pub(super) fn update_gitignore(&self, gitignore: Option<Arc<GitIgnoreStack>>) {
        let mut filter = self
            .filter_state
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        filter.root_gitignore = gitignore;
    }

    /// Updates the normalized keys of currently expanded ignored directories so external changes inside them still auto-refresh.
    pub(super) fn set_expanded_ignored_dirs(&self, keys: HashSet<String>) {
        let mut filter = self
            .filter_state
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        filter.expanded_ignored_dir_keys = keys;
    }
}

impl WorkspaceSidebarView {
    /// Binds or updates the debounced file watch for the current root without blocking the UI thread.
    pub(super) fn ensure_fs_watcher(&mut self, root: &Path, cx: &mut Context<Self>) {
        if let Some(watcher) = self.fs_watcher.as_ref()
            && watcher.is_watching(root)
        {
            watcher.set_show_hidden_files(self.show_hidden_files);
            return;
        }
        // Drop old watcher before starting a new one so OS handles and tasks stop promptly.
        self.fs_watcher = None;
        self.fs_watcher = Some(WorkspaceFsWatcher::start(
            root.to_path_buf(),
            self.show_hidden_files,
            cx,
        ));
    }

    /// Replaces the watcher's root `.gitignore` stack after a background preview or full scan completes.
    pub(super) fn update_watcher_gitignore(&self, gitignore: Option<Arc<GitIgnoreStack>>) {
        if let Some(watcher) = self.fs_watcher.as_ref() {
            watcher.update_gitignore(gitignore);
        }
    }

    /// Syncs the set of currently visible expanded ignored directories to the watcher so build output inside collapsed dirs does not trigger full rescans.
    pub(super) fn sync_watcher_filter_state(&self) {
        let Some(watcher) = self.fs_watcher.as_ref() else {
            return;
        };
        let mut keys = HashSet::new();
        for row in self.cached_visible_rows.iter() {
            if !(row.ignored && row.expanded) {
                continue;
            }
            if !matches!(row.kind, super::tree::WorkspaceTreeKind::Directory(_)) {
                continue;
            }
            if row.is_compact() {
                for seg in &row.compact_segments {
                    keys.insert(path_identity_key(&seg.path));
                }
            } else {
                keys.insert(path_identity_key(row.path()));
            }
        }
        watcher.set_expanded_ignored_dirs(keys);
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

/// Returns true when `path` lies strictly beneath a `.gitignore`-matched directory that is currently collapsed.
///
/// Direct events on a root-level ignored directory itself (e.g. creating or deleting `target/`) have no strict
/// ancestor inside `root`, so they still trigger a refresh immediately.
pub(super) fn is_under_collapsed_ignored_dir(
    root: &Path,
    path: &Path,
    filter: &WatcherFilterState,
) -> bool {
    let Some(gitignore) = filter.root_gitignore.as_ref() else {
        return false;
    };
    let mut ancestors = Vec::new();
    let mut current = path.parent();
    while let Some(dir) = current {
        if path_identity_eq(dir, root) || !path_identity_is_within(dir, root) {
            break;
        }
        ancestors.push(dir);
        current = dir.parent();
    }
    ancestors.reverse();
    for ancestor in ancestors {
        if gitignore.is_entry_ignored(ancestor, true) {
            return !filter
                .expanded_ignored_dir_keys
                .contains(&path_identity_key(ancestor));
        }
    }
    false
}

/// Determines whether a single debounced FS event should trigger a workspace file-tree refresh without `.gitignore` suppression.
#[cfg(test)]
pub(super) fn should_refresh_for_event(
    root: &Path,
    event: &DebouncedEvent,
    show_hidden_files: bool,
) -> bool {
    should_refresh_for_event_with_filter(
        root,
        event,
        show_hidden_files,
        &WatcherFilterState::default(),
    )
}

/// Determines whether a single debounced FS event should trigger a workspace file-tree refresh.
///
/// Responds only to directory structure changes (create, delete, rename), `.gitignore` content updates, or OS overflow rescan hints;
/// always excludes paths outside the workspace, `.git` / `.worktrees` metadata directories, and descendants of collapsed `.gitignore`-matched directories.
pub(super) fn should_refresh_for_event_with_filter(
    root: &Path,
    event: &DebouncedEvent,
    show_hidden_files: bool,
    filter: &WatcherFilterState,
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
            && !is_under_collapsed_ignored_dir(root, path, filter)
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
        if is_under_collapsed_ignored_dir(root, path, filter) {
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
