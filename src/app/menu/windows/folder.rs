// @author kongweiguang

//! Classification of directory and mixed CLI/IPC input paths, workspace window creation, and batch tab mounting.
//!
//! Key constraints:
//! - Any directory path (CLI, single-instance forwarding, macOS OpenURL, or direct `open_file_in_new_window` calls)
//!   opens as a workspace root, never falling into ordinary file probing errors;
//! - when directories and files are passed together, the first directory becomes the workspace root and same-batch files open as tabs in that window;
//! - when only directories are passed and a `README.md` exists at the root, it opens automatically in the workspace window for instant reading,
//!   otherwise a clean unnamed page opens, with the left workspace file tree always expanded.

use super::open::{default_loading_policy, open_file_in_new_window, window_options_for};
use super::open_flow::{
    FILE_OPEN_DEADLINE, OpenCancellation, mount_prepared_file_outcome, prepare_file_open,
};
use super::*;

use std::sync::Arc;

use futures::future::{Either, select};
use gmark_application::OpenRouteOutcome;
use gmark_document_core::LoadingPolicy;
use gmark_plugin_media::OpenFailureKind;
use gmark_workbench::NoticeLevel;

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

/// Open a new `Workbench` window with the specified directory mounted, mounting initial file tabs in the same window as needed.
pub(crate) fn open_folder_in_new_window_with_files(
    cx: &mut App,
    folder: &Path,
    explicit_files: &[PathBuf],
) -> anyhow::Result<()> {
    let composition = DesktopComposition::ensure(cx);
    let loading = default_loading_policy();
    let title = folder_window_title(folder);
    let options = window_options_for(cx, title, None);
    let initial_files = resolve_folder_initial_files(folder, explicit_files);
    let has_initial_files = !initial_files.is_empty();

    let handle =
        composition.open_workbench_window(cx, options, loading, move |wb, window, cx| {
            if !has_initial_files && let Err(error) = wb.open_new_untitled_tab(None, window, cx) {
                eprintln!("failed to open initial untitled tab for workspace window: {error:#}");
                let open_failed = cx
                    .global::<I18nManager>()
                    .strings()
                    .open_failed_title
                    .clone();
                wb.show_notice(NoticeLevel::Error, format!("{open_failed}: {error}"), cx);
            }
        })?;

    let folder_root = folder.to_path_buf();
    if let Some(slots) = DesktopComposition::window_slots(handle.window_id(), cx) {
        let _ = slots.workspace_sidebar.update(cx, |sidebar, cx| {
            sidebar.set_root(folder_root, cx);
            sidebar.set_open(true, cx);
        });
    }
    let _ = handle.update(cx, |_wb, window, cx| {
        window.activate_window();
        cx.notify();
    });

    if initial_files.is_empty() {
        return Ok(());
    }

    spawn_folder_initial_files(cx, handle, initial_files, loading);
    Ok(())
}

/// In the background prepare the initial file set of the directory window through the unique `OpenRouter`, then mount them all at once on the UI thread into the same workspace window.
fn spawn_folder_initial_files(
    cx: &mut App,
    handle: WindowHandle<Workbench>,
    initial_files: Vec<PathBuf>,
    loading: LoadingPolicy,
) {
    let composition = DesktopComposition::ensure(cx);
    let router = composition.open_router();
    let cancellation = OpenCancellation::default();
    cx.spawn(async move |cx| {
        let worker_files = initial_files.clone();
        let worker_cancellation = cancellation.clone();
        let operation = cx.background_spawn(async move {
            let mut prepared = Vec::with_capacity(worker_files.len());
            for path in worker_files {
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
        cx.update(move |cx| {
            let mut opened_recent_paths = Vec::new();
            let composition = DesktopComposition::ensure(cx);
            let _ = handle.update(cx, |wb, window, cx| {
                let pane_id = wb.focused_pane_id();
                match result {
                    Ok(prepared_list) => {
                        for prepared in prepared_list {
                            let succeeded = !matches!(
                                prepared.outcome,
                                OpenRouteOutcome::Unsupported { .. }
                                    | OpenRouteOutcome::Failed { .. }
                            );
                            let path = prepared.path;
                            mount_prepared_file_outcome(
                                wb,
                                prepared.outcome,
                                &composition,
                                loading,
                                window,
                                cx,
                            );
                            if succeeded {
                                opened_recent_paths.push(path);
                            }
                        }
                    }
                    Err(error) => {
                        let first_path = initial_files.first().cloned().unwrap_or_default();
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
                            gmark_application::OpenEntryPoint::NewWindow,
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
                if let Some(first_tab) = wb
                    .pane_tree()
                    .pane(pane_id)
                    .and_then(|leaf| leaf.tabs().first().map(|tab| tab.tab_id))
                {
                    let _ = wb.set_active_tab(pane_id, first_tab, window, cx);
                } else {
                    let _ = wb.open_new_untitled_tab(Some(pane_id), window, cx);
                }
                window.activate_window();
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
