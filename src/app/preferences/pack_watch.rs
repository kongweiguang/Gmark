// @author kongweiguang

//! Debounce-based non-recursive file watch and hot reload distribution for five types of user
//! extension package directories (`themes/`, `styles/`, `languages/`, `snippets/`,
//! `export-templates/`.
//!
//! Ensured key security and stability:
//! - If the directory exists but is missing, it will be safely created using `AppDirs::ensure_pack_dir` mechanism. Any symbolic links or renamespoons will be rejected in this case.
//! - If the preparation of a single directory or the OS watcher fails, only warnings will be recorded. The startup process will never be blocked or crashed.
//! - Filter the allowed suffixes based on the type of extension package. Where `languages` represents `.json`/`.jsonc`, and `.json`/`.toml` for the rest.
//! - Debounce every 250ms, and merge any backlog events on the main thread consumer side. This prevents expiration by [`ReloadGenerationGuard`], ensuring that new states are overwritten accordingly.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gmark_config::{AppDirs, PackKind};
#[cfg(test)]
use gpui::BorrowAppContext as _;
use gpui::{App, Global, Task};
use notify_debouncer_full::notify::{Config, RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, NoCache, new_debouncer_opt};

use super::extension_packs::{
    ExtensionWatchEvent, ReloadGenerationGuard, classify_pack_event_kind, is_relevant_pack_file,
};
#[cfg(test)]
use crate::theme::{ThemeManager, sync_current_gpui_kit_theme};

const PACK_WATCH_DEBOUNCE: Duration = Duration::from_millis(250);

/// It maintains the global state of processes that hold five types of extended package directories:
/// debouncer, hot reload tasks, and generational guards. When dropping, the tasks are immediately
/// canceled, and the background watch threads are stopped.
pub(crate) struct ExtensionPackWatchState {
    _reload_task: Option<Task<()>>,
    debouncer: Option<Debouncer<RecommendedWatcher, NoCache>>,
    reload_guard: ReloadGenerationGuard,
}

impl Global for ExtensionPackWatchState {}

impl ExtensionPackWatchState {
    /// Returns the shared hot reload intergenerational guard, which is used by async reload tasks to check whether it has expired before submitting back to the main thread.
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

/// It supports the watch status aliases of theme packages with old names, pointing to the unified [`ExtensionPackWatchState`].
#[cfg(test)]
pub(crate) type ThemePackWatchState = ExtensionPackWatchState;

/// When the desktop combination root is started, install the watch for the five types of extension package directories, and distribute the debounced [`ExtensionWatchEvent`] to `on_reload`.
///
/// If the watch fails, only warning logs will be printed, and it will never affect the startup of the main window.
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

/// Bind the explicit [`AppDirs`] to enable hot reload monitoring for the five types of extended package directories (to facilitate isolated temporary directories during headless integration testing).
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
                    // Merge the debounce batches that have accumulated during the main thread scheduling intervals, to avoid unnecessary triggering of full re-scans.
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

/// Compatible with old test entry points: Bind explicit [`AppDirs`] to start listening for the five types of extended package directories and override `ThemeManager`.
#[cfg(test)]
pub(crate) fn install_theme_pack_watcher_for_dirs(dirs: &AppDirs, cx: &mut App) {
    install_extension_pack_watcher_for_dirs(dirs, default_theme_style_reload_callback, cx);
}

/// Establish a non-recursive debounce watch of the given [`AppDirs`] and directory list for 250ms, and generate [`ExtensionWatchEvent`] aggregated by category.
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

/// Compatibility with old test entries: Establish a non-recursive debounce watch for a given set of directories, with a duration of 250 milliseconds.
///
/// If the directory name matches the specified directory names for the five categories of extended packages, it will be filtered according to the corresponding allowlist. Otherwise, it will fall back to `.json`/`.toml`.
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
) -> anyhow::Result<Debouncer<RecommendedWatcher, NoCache>>
where
    F: FnMut(&[PathBuf]) + Send + 'static,
{
    let mut debouncer = new_debouncer_opt(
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
        NoCache,
        Config::default(),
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
    // Even if the currently active theme remains unchanged, the settings page cards for newly added/modified non-active theme packages still need to be repainted.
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
