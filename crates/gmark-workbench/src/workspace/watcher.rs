// @author kongweiguang

//! Workspace filesystem watching and debounced auto-refresh controller based on `notify-debouncer-full`.
//!
//! Key constraints:
//! - Uses `NoCache` instead of `RecommendedCache` (`FileIdMap` on Windows/macOS) because `FileIdMap::add_path`
//!   synchronously runs an unbounded, symlink-following `WalkDir` + per-file `get_file_id()` on every watch,
//!   create, and rescan event — completely freezing the UI thread on real repositories.
//! - Starts and drops the OS watcher exclusively on background threads so neither Windows `watch()` ack,
//!   Linux recursive `inotify` registration, nor macOS `FsEventWatcher::drop()` can block the GPUI UI thread.
//! - Filter snapshots are published as immutable `Arc<WatcherFilterState>` behind a nanosecond mutex swap,
//!   so the notify callback never blocks the UI thread while evaluating nested `.gitignore` rules.
//! - OS watch errors are rate-limited with a cooldown and circuit breaker so permanent errors (e.g. `inotify` limits)
//!   never spin-loop rescans every 62.5ms, and failed watchers are retried on the next `set_root`.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context as TaskContext, Poll, Waker};
use std::time::{Duration, Instant};

use gpui::{AppContext as _, BackgroundExecutor, Context, Task};
use notify_debouncer_full::notify::{
    Config, EventKind, RecommendedWatcher, RecursiveMode, event::ModifyKind,
};
use notify_debouncer_full::{
    DebounceEventResult, DebouncedEvent, Debouncer, NoCache, new_debouncer_opt,
};

use super::paths::{
    path_identity_eq, path_identity_is_within, path_identity_key,
    workspace_path_has_dot_hidden_component, workspace_path_is_excluded_metadata_dir,
    workspace_path_is_hidden,
};
use super::tree::{WorkspaceGitIgnoreMap, WorkspaceTreeNode};
use super::view::WorkspaceSidebarView;

/// Debounce window for workspace filesystem watching.
pub(super) const WORKSPACE_WATCH_DEBOUNCE: Duration = Duration::from_millis(250);
/// Minimum interval between error-triggered rescans so persistent watcher errors cannot starve the scan loop.
const WATCH_ERROR_RESCAN_COOLDOWN: Duration = Duration::from_secs(2);
/// Consecutive watcher error batches allowed before tripping the circuit breaker and marking the watcher failed.
const MAX_CONSECUTIVE_WATCH_ERRORS: u32 = 8;

/// Immutable `.gitignore` and expansion snapshot used to suppress rescan storms inside collapsed build directories.
#[derive(Default)]
pub(super) struct WatcherFilterState {
    pub(super) gitignores: WorkspaceGitIgnoreMap,
    pub(super) collapsed_ignored_dir_keys: HashSet<String>,
    pub(super) expanded_dir_keys: HashSet<String>,
}

#[derive(Default)]
struct WatchErrorLimiter {
    consecutive_errors: u32,
    last_notified_at: Option<Instant>,
}

/// Lightweight zero-dependency wakeup signal that safely bridges `notify` background thread events to the GPUI foreground `Task`.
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
    filter_state: Arc<Mutex<Arc<WatcherFilterState>>>,
    signal: Arc<WatcherSignal>,
    cancelled: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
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
    pub(super) fn start(
        root: PathBuf,
        show_hidden_files: bool,
        cx: &mut Context<WorkspaceSidebarView>,
    ) -> Self {
        let show_hidden_flag = Arc::new(AtomicBool::new(show_hidden_files));
        let filter_state = Arc::new(Mutex::new(Arc::new(WatcherFilterState::default())));
        let error_limiter = Arc::new(Mutex::new(WatchErrorLimiter::default()));
        let signal = Arc::new(WatcherSignal::new());
        let cancelled = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(false));
        let debouncer_slot = Arc::new(Mutex::new(None));
        let is_test = cx.is_test();
        let background_executor = cx.background_executor().clone();

        let watch_root = root.clone();
        let callback_root = root.clone();
        let callback_hidden = Arc::clone(&show_hidden_flag);
        let callback_filter = Arc::clone(&filter_state);
        let callback_limiter = Arc::clone(&error_limiter);
        let callback_failed = Arc::clone(&failed);
        let callback_signal = Arc::clone(&signal);
        let setup_cancelled = Arc::clone(&cancelled);
        let setup_failed = Arc::clone(&failed);
        let task_failed = Arc::clone(&failed);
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
                            if callback_failed.load(Ordering::Acquire) {
                                return;
                            }
                            let events = match result {
                                Ok(events) => {
                                    let mut limiter = callback_limiter
                                        .lock()
                                        .unwrap_or_else(PoisonError::into_inner);
                                    limiter.consecutive_errors = 0;
                                    events
                                }
                                Err(_) => {
                                    let should_notify = {
                                        let mut limiter = callback_limiter
                                            .lock()
                                            .unwrap_or_else(PoisonError::into_inner);
                                        limiter.consecutive_errors =
                                            limiter.consecutive_errors.saturating_add(1);
                                        if limiter.consecutive_errors > MAX_CONSECUTIVE_WATCH_ERRORS
                                        {
                                            callback_failed.store(true, Ordering::Release);
                                            false
                                        } else {
                                            let now = Instant::now();
                                            let cooled =
                                                limiter.last_notified_at.is_none_or(|last| {
                                                    now.duration_since(last)
                                                        >= WATCH_ERROR_RESCAN_COOLDOWN
                                                });
                                            if cooled {
                                                limiter.last_notified_at = Some(now);
                                            }
                                            cooled
                                        }
                                    };
                                    if should_notify {
                                        callback_signal.notify();
                                    }
                                    return;
                                }
                            };
                            let include_hidden = callback_hidden.load(Ordering::Acquire);
                            // Clone immutable snapshot Arc under the mutex and drop immediately so UI swaps never wait on FS checks.
                            let filter = Arc::clone(
                                &callback_filter
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner),
                            );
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
                        Err(_) => {
                            setup_failed.store(true, Ordering::Release);
                            return false;
                        }
                    };
                    if setup_cancelled.load(Ordering::Acquire) {
                        return false;
                    }
                    if debouncer
                        .watch(&watch_root, RecursiveMode::Recursive)
                        .is_err()
                    {
                        setup_failed.store(true, Ordering::Release);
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
                if task_failed.load(Ordering::Acquire) {
                    break;
                }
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
            failed,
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

    /// Returns whether this watcher is actively watching `root` and has not failed or tripped its error circuit breaker.
    pub(super) fn is_watching(&self, root: &Path) -> bool {
        path_identity_eq(&self.root, root) && !self.failed.load(Ordering::Acquire)
    }

    /// Syncs the hidden-file filter switch in place, without rebuilding the underlying OS watcher.
    pub(super) fn set_show_hidden_files(&self, show: bool) {
        self.show_hidden_files.store(show, Ordering::Release);
    }

    /// Replaces the root and nested `.gitignore` stack map atomically via an `Arc` swap.
    pub(super) fn update_gitignores(&self, gitignores: WorkspaceGitIgnoreMap) {
        let mut guard = self
            .filter_state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let next = WatcherFilterState {
            gitignores,
            collapsed_ignored_dir_keys: guard.collapsed_ignored_dir_keys.clone(),
            expanded_dir_keys: guard.expanded_dir_keys.clone(),
        };
        *guard = Arc::new(next);
    }

    /// Replaces the expanded/collapsed ignored directory key sets atomically via an `Arc` swap.
    pub(super) fn set_expansion_state(
        &self,
        collapsed_ignored_dir_keys: HashSet<String>,
        expanded_dir_keys: HashSet<String>,
    ) {
        let mut guard = self
            .filter_state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let next = WatcherFilterState {
            gitignores: guard.gitignores.clone(),
            collapsed_ignored_dir_keys,
            expanded_dir_keys,
        };
        *guard = Arc::new(next);
    }
}

impl WorkspaceSidebarView {
    /// Binds or updates the debounced file watch for the current root without blocking the UI thread; retries if a previous watcher failed.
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

    /// Replaces the watcher's compiled root + nested `.gitignore` map after a preview or full scan completes.
    pub(super) fn update_watcher_gitignores(&self, gitignores: WorkspaceGitIgnoreMap) {
        if let Some(watcher) = self.fs_watcher.as_ref() {
            watcher.update_gitignores(gitignores);
        }
    }

    /// Syncs collapsed ignored directories and expanded directories to the watcher so nested build output does not trigger rescans.
    pub(super) fn sync_watcher_filter_state(&self) {
        let Some(watcher) = self.fs_watcher.as_ref() else {
            return;
        };
        let mut collapsed_ignored = HashSet::new();
        if let Some(tree) = self.file_tree.as_ref() {
            collect_collapsed_ignored_dirs(tree, &self.expanded, &mut collapsed_ignored);
        }
        let expanded_dirs: HashSet<String> = self
            .expanded
            .iter()
            .filter_map(|id| id.strip_prefix("file:"))
            .map(|raw| path_identity_key(Path::new(raw)))
            .collect();
        watcher.set_expansion_state(collapsed_ignored, expanded_dirs);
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

/// Collects normalized identity keys of collapsed ignored directory nodes, pruning recursion once a directory is collapsed.
fn collect_collapsed_ignored_dirs(
    node: &WorkspaceTreeNode,
    expanded: &HashSet<String>,
    out: &mut HashSet<String>,
) {
    if !node.is_directory() {
        return;
    }
    if node.ignored && !expanded.contains(&node.id) {
        out.insert(path_identity_key(node.path()));
        return;
    }
    for child in &node.children {
        collect_collapsed_ignored_dirs(child, expanded, out);
    }
}

/// Returns true when `path` lies strictly beneath a `.gitignore`-matched directory that is currently collapsed.
///
/// Tracks both inherited ignore status and the deepest active nested `.gitignore` stack across strict ancestors from shallowest to deepest:
/// - If `target/` is expanded but `target/debug/` is collapsed, `target/debug` itself refreshes while `target/debug/deps/foo.o` is suppressed.
/// - If `subdir/.gitignore` ignores `target/`, `subdir/target/debug/foo.o` is suppressed while `subdir/target` itself still refreshes.
pub(super) fn is_under_collapsed_ignored_dir(
    root: &Path,
    path: &Path,
    filter: &WatcherFilterState,
) -> bool {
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

    let root_key = path_identity_key(root);
    let mut active_gitignore = filter.gitignores.get(&root_key);
    let mut inherited_ignored = false;

    for ancestor in ancestors {
        let key = path_identity_key(ancestor);
        if filter.collapsed_ignored_dir_keys.contains(&key) {
            return true;
        }
        if !inherited_ignored
            && active_gitignore.is_some_and(|gi| gi.is_entry_ignored(ancestor, true))
        {
            inherited_ignored = true;
        }
        if inherited_ignored && !filter.expanded_dir_keys.contains(&key) {
            return true;
        }
        if let Some(nested_gi) = filter.gitignores.get(&key) {
            active_gitignore = Some(nested_gi);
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
