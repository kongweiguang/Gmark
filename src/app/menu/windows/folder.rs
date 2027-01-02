// @author kongweiguang

//! Classification of directory and mixed CLI/IPC input paths, workspace window creation, and batch tab mounting.
//!
//! Key constraints:
//! - Any directory path (CLI, single-instance forwarding, macOS OpenURL, or direct `open_file_in_new_window` calls)
//!   opens as a workspace root, never falling into ordinary file probing errors;
//! - when directories and files are passed together, the first directory becomes the workspace root and same-batch files open as tabs in that window;
//! - when only directories are passed and a `README.md` exists at the root, it opens automatically in the workspace window for instant reading,
//!   otherwise a clean unnamed page opens, with the left workspace file tree always expanded.

use super::open::{open_file_in_new_window, window_options_for};
use super::open_flow::{
    FILE_OPEN_DEADLINE, OpenCancellation, mount_prepared_file_outcome, prepare_file_open,
};
use super::*;

use std::sync::Arc;

use futures::future::{Either, select};
use gmark_document::LoadingPolicy;
use gmark_plugin_media::OpenFailureKind;
use gmark_session::OpenRouteOutcome;

use crate::composition::DesktopComposition;

/// Normalized open plan for CLI / single-instance IPC input paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LaunchInputPlan {
    Empty,
    FilesOnly(Vec<PathBuf>),
    Workspace {
        primary_folder: PathBuf,
        files: Vec<PathBuf>,
        extra_folders: Vec<PathBuf>,
    },
}

/// Classify input paths by filesystem metadata, distinguishing pure files, pure directories, and mixed directory+file scenarios.
pub(crate) fn classify_launch_input_paths(paths: &[PathBuf]) -> LaunchInputPlan {
    classify_launch_input_paths_with(paths, |path| path.is_dir())
}

/// Pure path classification function with injectable directory predicate, enabling no-IO unit tests covering all routing branches.
pub(crate) fn classify_launch_input_paths_with(
    paths: &[PathBuf],
    mut is_dir: impl FnMut(&Path) -> bool,
) -> LaunchInputPlan {
    let mut folders = Vec::new();
    let mut files = Vec::new();
    for path in paths {
        if path.as_os_str().is_empty() {
            continue;
        }
        if is_dir(path) {
            folders.push(path.clone());
        } else {
            files.push(path.clone());
        }
    }
    if folders.is_empty() {
        if files.is_empty() {
            LaunchInputPlan::Empty
        } else {
            LaunchInputPlan::FilesOnly(files)
        }
    } else {
        let primary_folder = folders.remove(0);
        LaunchInputPlan::Workspace {
            primary_folder,
            files,
            extra_folders: folders,
        }
    }
}

/// The workspace title preserves the path's real case; falls back to the full path when there is no leaf name such as at drive roots.
pub(crate) fn folder_window_title(folder: &Path) -> SharedString {
    let name = folder
        .file_name()
        .map(|segment| segment.to_string_lossy().into_owned())
        .filter(|segment| !segment.is_empty())
        .unwrap_or_else(|| folder.to_string_lossy().into_owned());
    format!("{name} — Gmark").into()
}

/// Decide the initial file list to open in the new workspace window: explicit files first; when only a directory is passed, probe the root README through `read_dir`, exactly preserving on-disk filename case.
pub(crate) fn resolve_folder_initial_files(
    folder: &Path,
    explicit_files: &[PathBuf],
) -> Vec<PathBuf> {
    if !explicit_files.is_empty() {
        return explicit_files.to_vec();
    }
    if let Some(readme) = find_disk_readme_file(folder) {
        vec![readme]
    } else {
        Vec::new()
    }
}

/// Scan directory entries matching `README.md` case-insensitively while keeping the real on-disk entry name,
/// preferring exact `README.md` matches, avoiding Windows case-insensitive path concatenation showing lowercase `readme.md` in the Tab.
fn find_disk_readme_file(folder: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(folder).ok()?;
    let mut matches: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.eq_ignore_ascii_case("readme.md") {
            continue;
        }
        let path = entry.path();
        if path.is_file() {
            matches.push((name_str.to_owned(), path));
        }
    }
    if let Some((_, exact)) = matches.iter().find(|(name, _)| name == "README.md") {
        return Some(exact.clone());
    }
    matches.sort_by(|a, b| a.0.cmp(&b.0));
    matches.into_iter().next().map(|(_, path)| path)
}

/// Open a directory as a new workspace window, auto-mounting and expanding the left file tree.
pub(crate) fn open_folder_in_new_window(cx: &mut App, folder: &Path) -> anyhow::Result<()> {
    open_folder_in_new_window_with_files(cx, folder, &[])
}

/// Open a new `Workbench` window with the specified directory mounted, resolving initial files (including root `README.md`) off the UI thread.
pub(crate) fn open_folder_in_new_window_with_files(
    cx: &mut App,
    folder: &Path,
    explicit_files: &[PathBuf],
) -> anyhow::Result<()> {
    let composition = DesktopComposition::ensure(cx);
    let loading = DesktopComposition::live_loading_policy(cx);
    let title = folder_window_title(folder);
    let options = window_options_for(cx, title, None);

    let handle = composition.open_workbench_window(cx, options, loading, |_wb, _window, _cx| {})?;

    let folder_root = folder.to_path_buf();
    if let Some(slots) = DesktopComposition::window_slots(handle.window_id(), cx) {
        let _ = slots.workspace_sidebar.update(cx, |sidebar, cx| {
            sidebar.set_root(folder_root.clone(), cx);
            sidebar.set_open(true, cx);
        });
    }
    let _ = handle.update(cx, |_wb, window, cx| {
        window.activate_window();
        cx.notify();
    });

    spawn_folder_initial_files(cx, handle, folder_root, explicit_files.to_vec(), loading);
    Ok(())
}

/// Resolves and prepares the initial file set of the directory window in the background through the unique `OpenRouter`,
/// keeping `fs::read_dir` README probing completely off the UI thread.
fn spawn_folder_initial_files(
    cx: &mut App,
    handle: WindowHandle<Workbench>,
    folder_root: PathBuf,
    explicit_files: Vec<PathBuf>,
    loading: LoadingPolicy,
) {
    let composition = DesktopComposition::ensure(cx);
    let router = composition.open_router();
    let cancellation = OpenCancellation::default();
    cx.spawn(async move |cx| {
        let worker_folder = folder_root.clone();
        let worker_explicit = explicit_files.clone();
        let is_auto_readme = explicit_files.is_empty();
        let worker_cancellation = cancellation.clone();
        let target_path_slot = Arc::new(std::sync::Mutex::new(explicit_files.first().cloned()));
        let worker_target_slot = Arc::clone(&target_path_slot);
        let operation = cx.background_spawn(async move {
            let resolved_files = resolve_folder_initial_files(&worker_folder, &worker_explicit);
            if let Ok(mut slot) = worker_target_slot.lock()
                && let Some(first) = resolved_files.first()
            {
                *slot = Some(first.clone());
            }
            let mut prepared = Vec::with_capacity(resolved_files.len());
            for path in resolved_files {
                let item = prepare_file_open(
                    Arc::clone(&router),
                    path,
                    loading,
                    worker_cancellation.clone(),
                )?;
                prepared.push(item);
            }
            Ok::<_, anyhow::Error>(prepared)
        });
        let result = match select(
            operation,
            cx.background_executor().timer(FILE_OPEN_DEADLINE),
        )
        .await
        {
            Either::Left((result, _timer)) => result,
            Either::Right((_elapsed, _operation)) => {
                cancellation.cancel();
                Err(anyhow::anyhow!(
                    "timed out opening workspace files; the request was cancelled"
                ))
            }
        };
        let failed_target = target_path_slot
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .unwrap_or_else(|| folder_root.clone());
        cx.update(move |cx| {
            let mut opened_recent_paths = Vec::new();
            let composition = DesktopComposition::ensure(cx);
            let root_still_matches = DesktopComposition::window_slots(handle.window_id(), cx)
                .and_then(|slots| {
                    slots
                        .workspace_sidebar
                        .read_with(cx, |s, _| s.workspace_root())
                        .ok()
                        .flatten()
                })
                .is_some_and(|current| {
                    gmark_workbench::workspace::normalize_workspace_path(&current)
                        == gmark_workbench::workspace::normalize_workspace_path(&folder_root)
                });
            let _ = handle.update(cx, |wb, window, cx| {
                let pane_id = wb.focused_pane_id();
                let pane_tab_count = wb
                    .pane_tree()
                    .pane(pane_id)
                    .map_or(0, |leaf| leaf.tabs().len());
                // Do not clobber tabs or mount an old auto-discovered README if the user already switched roots or opened files.
                if is_auto_readme && (!root_still_matches || pane_tab_count > 0) {
                    return;
                }
                let mut mounted_first = None;
                match result {
                    Ok(prepared_list) => {
                        for prepared in prepared_list {
                            let succeeded = !matches!(
                                prepared.outcome,
                                OpenRouteOutcome::Unsupported { .. }
                                    | OpenRouteOutcome::Failed { .. }
                            );
                            let path = prepared.path;
                            let before_count = wb
                                .pane_tree()
                                .pane(pane_id)
                                .map_or(0, |leaf| leaf.tabs().len());
                            mount_prepared_file_outcome(
                                wb,
                                prepared.outcome,
                                &composition,
                                loading,
                                window,
                                cx,
                            );
                            if mounted_first.is_none()
                                && let Some(leaf) = wb.pane_tree().pane(pane_id)
                                && leaf.tabs().len() > before_count
                            {
                                mounted_first = leaf.tabs().last().map(|t| t.tab_id);
                            }
                            if succeeded {
                                opened_recent_paths.push(path);
                            }
                        }
                    }
                    Err(error) => {
                        let first_path = failed_target;
                        let reason = error.to_string();
                        let ext = first_path
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(str::to_owned);
                        let kind = OpenFailureKind::classify(&reason, ext);
                        let failure_request = super::open_flow::build_open_failure_request(
                            first_path,
                            kind,
                            reason,
                            gmark_session::OpenEntryPoint::NewWindow,
                            None,
                        );
                        if let Err(fallback_error) =
                            wb.open_document(failure_request, None, window, cx)
                        {
                            eprintln!(
                                "failed to mount open-failure tab via registry: {fallback_error:#}"
                            );
                        }
                    }
                }
                if let Some(tab_id) = mounted_first {
                    let _ = wb.set_active_tab(pane_id, tab_id, window, cx);
                } else if wb
                    .pane_tree()
                    .pane(pane_id)
                    .is_some_and(|leaf| leaf.tabs().is_empty())
                    && let Err(error) = wb.open_new_untitled_tab(Some(pane_id), window, cx)
                {
                    eprintln!(
                        "failed to open initial untitled tab for workspace window: {error:#}"
                    );
                }
                cx.notify();
            });
            for path in opened_recent_paths {
                crate::app_menu::record_recent_file_and_refresh(&path, cx);
            }
        });
    })
    .detach();
}

/// Aggregate-open the input path list from CLI / single-instance forwarding; returns `true` if at least one window opened.
pub(crate) fn open_input_paths_in_windows(cx: &mut App, paths: &[PathBuf]) -> bool {
    match classify_launch_input_paths(paths) {
        LaunchInputPlan::Empty => false,
        LaunchInputPlan::FilesOnly(files) => {
            let mut opened_any = false;
            for path in &files {
                match open_file_in_new_window(cx, path) {
                    Ok(()) => opened_any = true,
                    Err(err) => eprintln!(
                        "failed to read '{}': {err}; file was not opened.",
                        path.display()
                    ),
                }
            }
            opened_any
        }
        LaunchInputPlan::Workspace {
            primary_folder,
            files,
            extra_folders,
        } => {
            let mut opened_any = false;
            match open_folder_in_new_window_with_files(cx, &primary_folder, &files) {
                Ok(()) => opened_any = true,
                Err(err) => eprintln!(
                    "failed to open folder '{}': {err}",
                    primary_folder.display()
                ),
            }
            for folder in &extra_folders {
                match open_folder_in_new_window(cx, folder) {
                    Ok(()) => opened_any = true,
                    Err(err) => eprintln!("failed to open folder '{}': {err}", folder.display()),
                }
            }
            opened_any
        }
    }
}
