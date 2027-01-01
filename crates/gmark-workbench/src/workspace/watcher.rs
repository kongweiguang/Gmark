// @author kongweiguang

//! 基于 `notify-debouncer-full` 的工作区文件系统监听与防抖自动刷新控制器（BUG-045）。
//!
//! 关键约束：
//! - 使用 250ms 防抖合并批量写入、重命名与外部构建输出，避免高频重扫；
//! - 始终忽略 `.git` / `.worktrees` 元数据目录与工作区外路径；当 `show_hidden_files` 关闭时忽略隐藏项；
//! - 忽略纯文件内容/元数据改动（`.gitignore` 内容改动除外），仅在创建、删除、重命名或需重扫标记时触发刷新；
//! - 持有者替换根目录或 `Drop` 视图时先关闭信号并唤醒任务，再停止底层 watcher 线程，零泄漏。

use std::ffi::OsStr;
#[cfg(not(test))]
use std::future::Future;
use std::path::{Path, PathBuf};
#[cfg(not(test))]
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
#[cfg(not(test))]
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

/// 工作区文件系统监听防抖窗口。
pub(super) const WORKSPACE_WATCH_DEBOUNCE: Duration = Duration::from_millis(250);

/// 轻量零依赖唤醒信号，将 `notify` 后台线程事件安全桥接到 GPUI 前台 `Task`。
///
/// 与 `futures::channel::mpsc` 相比避免引入额外依赖；合并连续突发事件为单次待处理标记，
/// 并在 `close()` 时立即唤醒挂起的 Future 使其干净退出。
struct WatcherSignal {
    state: Mutex<SignalState>,
}

#[derive(Default)]
struct SignalState {
    pending: bool,
    closed: bool,
    #[cfg(not(test))]
    waker: Option<Waker>,
}

impl WatcherSignal {
    fn new() -> Self {
        Self {
            state: Mutex::new(SignalState::default()),
        }
    }

    fn notify(&self) {
        #[cfg(not(test))]
        let waker = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.closed {
                return;
            }
            state.pending = true;
            state.waker.take()
        };
        #[cfg(not(test))]
        if let Some(waker) = waker {
            waker.wake();
        }
        #[cfg(test)]
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if !state.closed {
                state.pending = true;
            }
        }
    }

    fn close(&self) {
        #[cfg(not(test))]
        let waker = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.closed = true;
            state.waker.take()
        };
        #[cfg(not(test))]
        if let Some(waker) = waker {
            waker.wake();
        }
        #[cfg(test)]
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.closed = true;
        }
    }

    #[cfg(not(test))]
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

#[cfg(not(test))]
struct WatcherNext<'a> {
    signal: &'a WatcherSignal,
}

#[cfg(not(test))]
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

/// 绑定到单个工作区根目录的防抖文件监听句柄；随根目录切换或视图销毁自动释放。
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
    /// 启动对 `root` 的递归防抖监听，并把相关事件投递回 `WorkspaceSidebarView` 刷新树。
    ///
    /// 系统 watch 资源耗尽或权限受限时返回错误，调用方应降级为仅手动刷新而不中断打开工作区。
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

        // In unit tests (`gpui::test`), waking a LocalExecutor task from the external notify OS
        // thread trips TestScheduler's determinism guard; tests drain `signal.take_pending()` on
        // the test thread instead while production remains 100% event-driven (0 Hz idle).
        #[cfg(test)]
        let task: Option<Task<()>> = {
            let _ = cx;
            None
        };
        #[cfg(not(test))]
        let task = {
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

    /// 测试辅助：在当前线程消费已防抖的待刷新标记，避免后台线程直接唤醒 `TestScheduler`。
    #[cfg(test)]
    pub(super) fn take_pending(&self) -> bool {
        self.signal.take_pending()
    }

    /// 判断当前 watcher 是否已在监听指定根目录。
    pub(super) fn is_watching(&self, root: &Path) -> bool {
        path_identity_eq(&self.root, root)
    }

    /// 原地同步隐藏文件过滤开关，无需重建底层 OS watcher。
    pub(super) fn set_show_hidden_files(&self, show: bool) {
        self.show_hidden_files.store(show, Ordering::Release);
    }
}

impl WorkspaceSidebarView {
    /// 绑定或更新当前根目录的防抖文件监听；切换根目录或系统拒绝监听时安全替换/降级。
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

    /// 测试辅助：在测试线程内驱动已到达的防抖 FS 监听信号刷新文件树。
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

/// 判定单个防抖 FS 事件是否应触发工作区文件树刷新。
///
/// 仅响应目录结构变化（创建、删除、重命名）、`.gitignore` 内容更新或 OS 溢出重扫提示；
/// 始终排除工作区外路径以及 `.git` / `.worktrees` 元数据目录。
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
