// @author kongweiguang

//! 目录与混合 CLI/IPC 输入路径的分类、工作区窗口创建与批量标签页挂载。
//!
//! 关键约束：
//! - 任何目录路径（CLI、单实例转发、macOS OpenURL、或直调 `open_file_in_new_window`）
//!   都作为工作区根目录打开，绝不落入普通文件探测报错；
//! - 同时传入目录与文件时，首个目录作为工作区根，同批文件直接在该窗口作为标签页打开；
//! - 仅传入目录且根目录存在 `README.md` 时自动在工作区窗口打开 `README.md` 方便即时阅读，
//!   否则打开干净未命名页，且左侧工作区文件树始终展开。

use super::open::{default_loading_policy, open_file_in_new_window, window_options_for};
use super::open_parts::{
    FILE_OPEN_DEADLINE, OpenCancellation, mount_prepared_file_outcome, prepare_file_open,
};
use super::*;

use std::sync::Arc;

use futures::future::{Either, select};
use gmark_application::OpenRouteOutcome;
use gmark_document_core::{FormatId, LoadingPolicy};
use gmark_plugin_media::OpenFailureKind;
use gmark_workbench::{DocumentOpenRequest, NoticeLevel};

use crate::composition::DesktopComposition;

/// CLI / 单实例 IPC 输入路径的归一化打开计划。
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

/// 按文件系统元数据分类输入路径，区分纯文件、纯目录与目录+文件混合场景。
pub(crate) fn classify_launch_input_paths(paths: &[PathBuf]) -> LaunchInputPlan {
    classify_launch_input_paths_with(paths, |path| path.is_dir())
}

/// 可注入目录谓词的纯路径分类函数，便于无 IO 单测覆盖全部路由分支。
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

/// 生成工作区文件夹窗口标题（例如 `gmark-docs — GMark`），根盘符等无末级名称时回退完整路径。
pub(crate) fn folder_window_title(folder: &Path) -> SharedString {
    let name = folder
        .file_name()
        .map(|segment| segment.to_string_lossy().into_owned())
        .filter(|segment| !segment.is_empty())
        .unwrap_or_else(|| folder.to_string_lossy().into_owned());
    format!("{name} — GMark").into()
}

/// 决定新工作区窗口初始要打开的文件列表：显式文件优先；仅传目录时通过 `read_dir` 精确保留磁盘真实文件名大小写探测根目录 README。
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

/// 扫描目录条目按大小写不敏感匹配 `README.md` 并保留磁盘真实条目名，
/// 优先精确匹配 `README.md`，避免 Windows 大小写不敏感路径拼接导致 Tab 展示小写 `readme.md`。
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

/// 将目录作为新工作区窗口打开，自动挂载并展开左侧文件树。
pub(crate) fn open_folder_in_new_window(cx: &mut App, folder: &Path) -> anyhow::Result<()> {
    open_folder_in_new_window_with_files(cx, folder, &[])
}

/// 打开挂载指定目录的新 `Workbench` 窗口，并按需在同一窗口内挂载初始文件标签页。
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
            if !has_initial_files
                && let Err(error) = wb.open_document(
                    DocumentOpenRequest::new_untitled(FormatId::MARKDOWN),
                    None,
                    window,
                    cx,
                )
            {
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

/// 后台经唯一 `OpenRouter` 准备目录窗口的初始文件集合，并在 UI 线程一次性挂载到同一工作区窗口。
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
                        let weak_wb = cx.entity().downgrade();
                        let ext = first_path
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(str::to_owned);
                        let kind = OpenFailureKind::classify(&reason, ext);
                        let item = composition
                            .media_factory_for(weak_wb, loading)
                            .create_open_failure(first_path, kind, reason, None, cx)
                            .into_any_item();
                        let _ = wb.open_item_in_focused_pane(item, cx);
                    }
                }
                if let Some(first_tab) = wb
                    .pane_tree()
                    .pane(pane_id)
                    .and_then(|leaf| leaf.tabs().first().map(|tab| tab.tab_id))
                {
                    let _ = wb.set_active_tab(pane_id, first_tab, window, cx);
                } else {
                    let _ = wb.open_document(
                        DocumentOpenRequest::new_untitled(FormatId::MARKDOWN),
                        Some(pane_id),
                        window,
                        cx,
                    );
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

/// 聚合打开 CLI / 单实例转发的输入路径列表；至少打开一扇窗口时返回 `true`。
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
