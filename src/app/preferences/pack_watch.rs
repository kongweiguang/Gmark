// @author kongweiguang

//! 五类用户扩展包目录（`themes/`、`styles/`、`languages/`、`snippets/`、`export-templates/`）
//! 的非递归防抖文件监听与热重载分发。
//!
//! 关键安全与稳定性保证：
//! - 目录缺失或存在时统一经 `AppDirs::ensure_pack_dir` 安全创建并拒绝符号链接/重解析点；
//! - 单个目录准备或 OS watcher 失败仅记录警告，绝不阻塞或崩溃启动流程；
//! - 按扩展包类别过滤允许后缀（`languages` 为 `.json`/`.jsonc`，其余为 `.json`/`.toml`）；
//! - 250ms 防抖并在主线程消费端合并积压事件，经 [`ReloadGenerationGuard`] 避免过期重载覆盖新状态。

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gmark_config::{AppDirs, PackKind};
#[cfg(test)]
use gpui::BorrowAppContext as _;
use gpui::{App, Global, Task};
use notify_debouncer_full::notify::{RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};

use super::extension_packs::{
    ExtensionWatchEvent, ReloadGenerationGuard, classify_pack_event_kind, is_relevant_pack_file,
};
#[cfg(test)]
use crate::theme::{ThemeManager, sync_current_gpui_kit_theme};

const PACK_WATCH_DEBOUNCE: Duration = Duration::from_millis(250);

/// 持有五类扩展包目录 debouncer、热重载任务与代际守卫的进程级全局状态；
/// Drop 时立即取消任务并停止后台监听线程。
pub(crate) struct ExtensionPackWatchState {
    _reload_task: Option<Task<()>>,
    debouncer: Option<Debouncer<RecommendedWatcher, RecommendedCache>>,
    reload_guard: ReloadGenerationGuard,
}

impl Global for ExtensionPackWatchState {}

impl ExtensionPackWatchState {
    /// 返回共享的热重载代际守卫，供异步重载任务在回主线程提交前校验是否过期。
    #[must_use]
    pub(crate) fn reload_guard(&self) -> ReloadGenerationGuard {
        self.reload_guard.clone()
    }
}

impl Drop for ExtensionPackWatchState {
    fn drop(&mut self) {
        self._reload_task.take();
        if let Some(debouncer) = self.debouncer.take() {
            debouncer.stop_nonblocking();
        }
    }
}

/// 兼容旧命名的主题包监听状态别名，指向统一的 [`ExtensionPackWatchState`]。
#[cfg(test)]
pub(crate) type ThemePackWatchState = ExtensionPackWatchState;

/// 在桌面组合根启动时安装五类扩展包目录监听，并将防抖后的 [`ExtensionWatchEvent`] 分发给 `on_reload`。
///
/// 监听失败仅打印警告日志，绝不影响主窗口启动。
pub(crate) fn install_extension_pack_watcher<F>(on_reload: F, cx: &mut App)
where
    F: FnMut(ExtensionWatchEvent, &mut App) + 'static,
{
    if cx.try_global::<ExtensionPackWatchState>().is_some() {
        return;
    }
    let Ok(dirs) = AppDirs::from_system() else {
        return;
    };
    install_extension_pack_watcher_for_dirs(&dirs, on_reload, cx);
}

/// 绑定显式 [`AppDirs`] 启动五类扩展包目录热重载监听（便于无头集成测试隔离临时目录）。
pub(crate) fn install_extension_pack_watcher_for_dirs<F>(
    dirs: &AppDirs,
    mut on_reload: F,
    cx: &mut App,
) where
    F: FnMut(ExtensionWatchEvent, &mut App) + 'static,
{
    let watched_dirs = prepare_pack_watch_dirs(dirs);
    if watched_dirs.is_empty() {
        return;
    }

    match start_extension_pack_watch(dirs, &watched_dirs) {
        Ok((mut guard, mut receiver)) => {
            let reload_guard = guard.reload_guard();
            let reload_task = cx.spawn(async move |cx| {
                while let Some(mut event) = receiver.next().await {
                    // 合并主线程调度间隙内已积压的防抖批次，避免无意义地多次触发全量重扫。
                    while let Ok(pending) = receiver.try_recv() {
                        event.merge(pending);
                    }
                    if event.is_empty() {
                        continue;
                    }
                    let _generation = reload_guard.next();
                    cx.update(|cx| {
                        on_reload(event, cx);
                    });
                }
            });
            guard._reload_task = Some(reload_task);
            cx.set_global(guard);
        }
        Err(error) => {
            eprintln!("failed to start extension pack watcher: {error:#}");
        }
    }
}

/// 兼容旧测试入口：绑定显式 [`AppDirs`] 启动五类扩展包目录监听并重载 `ThemeManager`。
#[cfg(test)]
pub(crate) fn install_theme_pack_watcher_for_dirs(dirs: &AppDirs, cx: &mut App) {
    install_extension_pack_watcher_for_dirs(dirs, default_theme_style_reload_callback, cx);
}

/// 为给定 [`AppDirs`] 与目录列表建立非递归 250ms 防抖监听，产出按类别聚合的 [`ExtensionWatchEvent`]。
pub(crate) fn start_extension_pack_watch(
    dirs: &AppDirs,
    directories: &[PathBuf],
) -> anyhow::Result<(
    ExtensionPackWatchState,
    UnboundedReceiver<ExtensionWatchEvent>,
)> {
    let dirs = dirs.clone();
    let (sender, receiver) = unbounded();
    let debouncer = start_debouncer(directories, move |paths| {
        let kinds = collect_relevant_pack_kinds(&dirs, paths);
        if !kinds.is_empty() {
            let _ = sender.unbounded_send(ExtensionWatchEvent::new(kinds));
        }
    })?;
    Ok((
        ExtensionPackWatchState {
            _reload_task: None,
            debouncer: Some(debouncer),
            reload_guard: ReloadGenerationGuard::new(),
        },
        receiver,
    ))
}

/// 兼容旧测试入口：为给定目录集合建立非递归 250ms 防抖监听。
///
/// 若目录名匹配五类扩展包约定目录名，则按对应类别白名单过滤；否则回退为 `.json`/`.toml`。
#[cfg(test)]
pub(crate) fn start_pack_dirs_watch(
    directories: &[PathBuf],
) -> anyhow::Result<(ThemePackWatchState, UnboundedReceiver<()>)> {
    let dir_kinds = directories
        .iter()
        .map(|dir| (dir.clone(), infer_pack_kind_from_dir(dir)))
        .collect::<Vec<_>>();
    let (sender, receiver) = unbounded();
    let debouncer = start_debouncer(directories, move |paths| {
        let relevant = paths.iter().any(|path| {
            dir_kinds
                .iter()
                .find(|(dir, _)| path.starts_with(dir) && path != dir)
                .map(|(_, kind)| match kind {
                    Some(pack_kind) => is_relevant_pack_file(*pack_kind, path),
                    None => is_fallback_pack_path(path),
                })
                .unwrap_or_else(|| is_fallback_pack_path(path))
        });
        if relevant {
            let _ = sender.unbounded_send(());
        }
    })?;
    Ok((
        ExtensionPackWatchState {
            _reload_task: None,
            debouncer: Some(debouncer),
            reload_guard: ReloadGenerationGuard::new(),
        },
        receiver,
    ))
}

fn prepare_pack_watch_dirs(dirs: &AppDirs) -> Vec<PathBuf> {
    let mut watched_dirs = Vec::with_capacity(PackKind::all().len());
    for kind in PackKind::all() {
        match dirs.ensure_pack_dir(kind) {
            Ok(dir) => watched_dirs.push(dir),
            Err(error) => {
                eprintln!(
                    "extension pack watch skipped for '{}' ({}): {error:#}",
                    kind.dir_name(),
                    kind.resolve_dir(dirs).display()
                );
            }
        }
    }
    watched_dirs
}

fn start_debouncer<F>(
    directories: &[PathBuf],
    mut on_paths: F,
) -> anyhow::Result<Debouncer<RecommendedWatcher, RecommendedCache>>
where
    F: FnMut(&[PathBuf]) + Send + 'static,
{
    let mut debouncer = new_debouncer(
        PACK_WATCH_DEBOUNCE,
        None,
        move |result: DebounceEventResult| match result {
            Ok(events) => {
                let mut paths = Vec::new();
                for event in events {
                    paths.extend(event.event.paths);
                }
                if !paths.is_empty() {
                    on_paths(&paths);
                }
            }
            Err(errors) => {
                eprintln!("extension pack watcher error: {errors:?}");
            }
        },
    )?;

    for dir in directories {
        if let Err(error) = debouncer.watch(dir, RecursiveMode::NonRecursive) {
            eprintln!("failed to watch pack dir '{}': {error}", dir.display());
        }
    }
    Ok(debouncer)
}

fn collect_relevant_pack_kinds(dirs: &AppDirs, paths: &[PathBuf]) -> BTreeSet<PackKind> {
    let mut kinds = BTreeSet::new();
    for path in paths {
        if let Some(kind) = classify_pack_event_kind(dirs, path)
            && is_relevant_pack_file(kind, path)
        {
            kinds.insert(kind);
        }
    }
    kinds
}

#[cfg(test)]
fn default_theme_style_reload_callback(event: ExtensionWatchEvent, cx: &mut App) {
    if !event.affects_theme_or_style() || cx.try_global::<ThemeManager>().is_none() {
        return;
    }
    let changed = cx.update_global::<ThemeManager, _>(|manager, _cx| manager.reload_user_packs());
    if changed {
        sync_current_gpui_kit_theme(cx);
    }
    // 即使当前激活主题未变，新增/修改的非激活主题包也需重绘打开中的设置页卡片。
    cx.refresh_windows();
}

#[cfg(test)]
fn infer_pack_kind_from_dir(dir: &std::path::Path) -> Option<PackKind> {
    let dir_name = dir.file_name()?.to_str()?;
    PackKind::all()
        .into_iter()
        .find(|kind| kind.dir_name().eq_ignore_ascii_case(dir_name))
}

#[cfg(test)]
fn is_fallback_pack_path(path: &std::path::Path) -> bool {
    is_relevant_pack_file(PackKind::Theme, path)
}
