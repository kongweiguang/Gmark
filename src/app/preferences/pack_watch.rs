// @author kongweiguang

//! 用户主题包与 Markdown 样式包目录（`themes_dir` / `styles_dir`）的防抖文件监听与热重载。
//!
//! 关键安全保证：
//! - 目录缺失时先通过 `AppDirs::ensure_config_parent` 安全创建；
//! - 任何文件系统或 OS watcher 失败仅记录警告，绝不阻塞或崩溃启动流程；
//! - 仅在 `.json` / `.toml` 变更时触发 250ms 防抖回调，在 GPUI 主线程执行
//!   `ThemeManager::reload_user_packs()` 并同步 `gpui-kit` 主题与全窗重绘。

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gpui::{App, BorrowAppContext as _, Global, Task};
use notify_debouncer_full::notify::{RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};

use crate::config::AppDirs;
use crate::theme::{ThemeManager, sync_current_gpui_kit_theme};

const PACK_WATCH_DEBOUNCE: Duration = Duration::from_millis(250);

/// 持有用户主题与样式目录 debouncer 及热重载任务的进程级全局守卫；Drop 时立即取消任务并停止后台线程。
pub(crate) struct ThemePackWatchState {
    _reload_task: Option<Task<()>>,
    debouncer: Option<Debouncer<RecommendedWatcher, RecommendedCache>>,
}

impl Global for ThemePackWatchState {}

impl Drop for ThemePackWatchState {
    fn drop(&mut self) {
        self._reload_task.take();
        if let Some(debouncer) = self.debouncer.take() {
            debouncer.stop_nonblocking();
        }
    }
}

/// 在桌面组合根启动时安装用户 `themes_dir` / `styles_dir` 监听并挂载热重载任务。
///
/// 监听失败仅打印警告日志，绝不影响主窗口启动。
pub(crate) fn install_theme_pack_watcher(cx: &mut App) {
    if cx.try_global::<ThemePackWatchState>().is_some() {
        return;
    }
    let Ok(dirs) = AppDirs::from_system() else {
        return;
    };
    install_theme_pack_watcher_for_dirs(&dirs, cx);
}

/// 绑定显式 [`AppDirs`] 启动主题/样式目录热重载监听（便于无头集成测试隔离临时目录）。
pub(crate) fn install_theme_pack_watcher_for_dirs(dirs: &AppDirs, cx: &mut App) {
    let themes_dir = dirs.themes_dir();
    let styles_dir = dirs.styles_dir();
    let mut watched_dirs = Vec::new();
    for (dir, sentinel) in [
        (&themes_dir, ".gmark-themes-watch"),
        (&styles_dir, ".gmark-styles-watch"),
    ] {
        match dirs.ensure_config_parent(&dir.join(sentinel)) {
            Ok(()) => watched_dirs.push(dir.clone()),
            Err(error) => {
                eprintln!(
                    "theme/style watch skipped for '{}': {error:#}",
                    dir.display()
                );
            }
        }
    }
    if watched_dirs.is_empty() {
        return;
    }

    match start_pack_dirs_watch(&watched_dirs) {
        Ok((mut guard, mut receiver)) => {
            let reload_task = cx.spawn(async move |cx| {
                while receiver.next().await.is_some() {
                    cx.update(|cx| {
                        if cx.try_global::<ThemeManager>().is_none() {
                            return;
                        }
                        let changed = cx.update_global::<ThemeManager, _>(|manager, _cx| {
                            manager.reload_user_packs()
                        });
                        if changed {
                            sync_current_gpui_kit_theme(cx);
                        }
                        // 即使当前激活主题未变，新增/修改的非激活主题包也需重绘打开中的设置页卡片。
                        cx.refresh_windows();
                    });
                }
            });
            guard._reload_task = Some(reload_task);
            cx.set_global(guard);
        }
        Err(error) => {
            eprintln!("failed to start theme/style pack watcher: {error:#}");
        }
    }
}

/// 为给定目录集合建立非递归 250ms 防抖监听，仅放行 `.json` / `.toml` 变更事件。
pub(crate) fn start_pack_dirs_watch(
    directories: &[PathBuf],
) -> anyhow::Result<(ThemePackWatchState, UnboundedReceiver<()>)> {
    let (sender, receiver) = unbounded();
    let mut debouncer = new_debouncer(
        PACK_WATCH_DEBOUNCE,
        None,
        move |result: DebounceEventResult| match result {
            Ok(events)
                if events.iter().any(|event| {
                    event
                        .event
                        .paths
                        .iter()
                        .any(|path| is_pack_watch_path(path))
                }) =>
            {
                let _ = sender.unbounded_send(());
            }
            Ok(_) => {}
            Err(errors) => {
                eprintln!("theme/style pack watcher error: {errors:?}");
            }
        },
    )?;

    for dir in directories {
        if let Err(error) = debouncer.watch(dir, RecursiveMode::NonRecursive) {
            eprintln!("failed to watch pack dir '{}': {error}", dir.display());
        }
    }

    Ok((
        ThemePackWatchState {
            _reload_task: None,
            debouncer: Some(debouncer),
        },
        receiver,
    ))
}

fn is_pack_watch_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json") || ext.eq_ignore_ascii_case("toml"))
}
