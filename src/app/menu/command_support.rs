// @author kongweiguang

//! Shared menu command helpers and recent-file actions for `Entity<Workbench>`.

use super::*;

use std::sync::atomic::Ordering;
use std::time::Duration;

use futures::future::{Either, select};
use gmark_workbench::DocumentCommand;

use crate::composition::DesktopComposition;
use crate::updater::UpdateCoordinator;
use gmark_updater::transport::CheckOrigin;

pub(super) fn show_window_prompt(
    window: Option<AnyWindowHandle>,
    title: &str,
    detail: &str,
    cx: &mut App,
) {
    if let Some(window) = window {
        let ok = cx.global::<I18nManager>().strings().info_dialog_ok.clone();
        let _ = window.update(cx, |_view, window, cx| {
            let buttons = [ok.as_str()];
            let _ = window.prompt(PromptLevel::Critical, title, Some(detail), &buttons, cx);
        });
    } else {
        eprintln!("{title}: {detail}");
    }
}

/// Resolve the current frontmost window handle: prefer `cx.active_window()`, and when `NSApp.mainWindow` is temporarily
/// empty during macOS native menu bar callbacks or popup dismissal moments, fall back in order to the front of the true Z-ordered `cx.window_stack()` and then `cx.windows()`.
pub(crate) fn primary_window(cx: &App) -> Option<AnyWindowHandle> {
    cx.active_window()
        .or_else(|| cx.window_stack().and_then(|stack| stack.into_iter().next()))
        .or_else(|| cx.windows().last().copied())
}

/// Execute operations on the current frontmost `Workbench` window, avoiding commands being silently swallowed or extra blank windows opened
/// when macOS native menu bar triggers fire with `mainWindow == NULL`.
pub(super) fn with_active_workbench<R>(
    cx: &mut App,
    update: impl FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>) -> R,
) -> Option<R> {
    let window = cx
        .active_window()
        .and_then(|window| window.downcast::<Workbench>())
        .or_else(|| {
            cx.window_stack().and_then(|stack| {
                stack
                    .into_iter()
                    .find_map(|window| window.downcast::<Workbench>())
            })
        })
        .or_else(|| {
            cx.windows()
                .into_iter()
                .rev()
                .find_map(|window| window.downcast::<Workbench>())
        })?;
    window.update(cx, update).ok()
}

/// After sidebar toggles via global actions or native menus, the compact drawer collapsed state must be cleared in sync and the corresponding `Workbench` notified to repaint,
/// otherwise window layout and the macOS native View menu checkmark state lag behind until the next unrelated refresh.
fn notify_workbench_sidebar_change(window_id: WindowId, cx: &mut App) {
    if let Some(window) = cx
        .windows()
        .into_iter()
        .find(|window| window.window_id() == window_id)
        .and_then(|window| window.downcast::<Workbench>())
    {
        let _ = window.update(cx, |workbench, _window, cx| {
            workbench.clear_compact_drawer_dismissal(cx);
            cx.notify();
        });
    }
    #[cfg(target_os = "macos")]
    super::schedule_native_menu_sync(cx);
}

pub(super) fn toggle_workspace_sidebar_for_window(window_id: WindowId, cx: &mut App) {
    if let Some(slots) = DesktopComposition::window_slots(window_id, cx) {
        let _ = slots.workspace_sidebar.update(cx, |sidebar, cx| {
            sidebar.set_open(!sidebar.is_open(), cx);
        });
        notify_workbench_sidebar_change(window_id, cx);
    }
}

pub(super) fn toggle_document_sidebar_for_window(window_id: WindowId, cx: &mut App) {
    if let Some(slots) = DesktopComposition::window_slots(window_id, cx) {
        let prev = slots.document_sidebar_open.load(Ordering::Acquire);
        slots.document_sidebar_open.store(!prev, Ordering::Release);
        notify_workbench_sidebar_change(window_id, cx);
    }
}

pub(crate) fn prompt_open_folder_in_window(window_id: WindowId, cx: &mut App) {
    let strings = cx.global::<I18nManager>().strings();
    let prompt_title = strings.menu_open_folder.clone();
    let open_failed_title = strings.open_failed_title.clone();
    let prompt = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(prompt_title.into()),
    });
    cx.spawn(async move |cx| match prompt.await {
        Ok(Ok(Some(paths))) => {
            if let Some(folder) = paths.into_iter().next() {
                cx.update(move |cx| {
                    let Some(slots) = DesktopComposition::window_slots(window_id, cx) else {
                        return;
                    };
                    let focus_handle = slots.workspace_sidebar.update(cx, |sidebar, cx| {
                        sidebar.set_root(folder.clone(), cx);
                        sidebar.set_open(true, cx);
                        sidebar.set_active_tab(
                            gmark_workbench::workspace::WorkspaceSidebarTab::Files,
                            cx,
                        );
                        sidebar.focus_handle(cx)
                    });
                    if let Ok(focus_handle) = focus_handle
                        && let Some(handle) = cx
                            .windows()
                            .into_iter()
                            .find(|h| h.window_id() == window_id)
                    {
                        let title = super::windows::folder_window_title(&folder);
                        let _ = handle.update(cx, |_view, window, cx| {
                            window.set_window_title(&title);
                            window.focus(&focus_handle, cx);
                        });
                    }
                    notify_workbench_sidebar_change(window_id, cx);
                    cx.refresh_windows();
                });
            }
        }
        Ok(Ok(None)) => {}
        Ok(Err(error)) => {
            cx.update(move |cx| {
                let window = cx
                    .windows()
                    .into_iter()
                    .find(|h| h.window_id() == window_id);
                show_window_prompt(window, &open_failed_title, &error.to_string(), cx);
            });
        }
        Err(_) => {}
    })
    .detach();
}

/// When there is no active window (typically after closing all windows on macOS and clicking Open Folder in the menu bar), pop up the directory picker,
/// and after selection create a new window with the workspace directory through the unified entry.
pub(super) fn prompt_open_folder_for_app(cx: &mut App) {
    let prompt_title = cx
        .global::<I18nManager>()
        .strings()
        .menu_open_folder
        .clone();
    let prompt = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(prompt_title.into()),
    });
    cx.spawn(async move |cx| match prompt.await {
        Ok(Ok(Some(paths))) => {
            if let Some(folder) = paths.into_iter().next() {
                cx.update(move |cx| {
                    let _ = open_input_paths_in_windows(cx, &[folder]);
                    install_menus(cx);
                    cx.refresh_windows();
                });
            }
        }
        Ok(Err(error)) => {
            eprintln!("failed to open folder picker: {error}");
        }
        Ok(Ok(None)) | Err(_) => {}
    })
    .detach();
}

/// Open the About Gmark popup directly on the already-held `Workbench`, avoiding in-frame re-entrancy of `window.update`.
pub(crate) fn show_about_dialog_on_workbench(wb: &mut Workbench, cx: &mut Context<Workbench>) {
    let strings = cx.global::<I18nManager>().strings().clone();
    let title = strings.help_about_title.clone();
    let body = format!(
        "Gmark {}\n{}\n\n{}",
        env!("CARGO_PKG_VERSION"),
        strings.shell.about_tagline,
        strings.help_about_message,
    );
    wb.open_modal(
        gmark_workbench::ModalDialogState::Info(gmark_workbench::InfoModal {
            title: title.into(),
            body: body.into(),
            warning: false,
        }),
        cx,
    );
}

/// Show the About Gmark popup on the currently active workbench; in macOS zero-window state create a window first then pop it, avoiding silent no-op of menu-bar menus.
pub(super) fn show_about_dialog_on_active_workbench(cx: &mut App) {
    if with_active_workbench(cx, |wb, _window, cx| {
        show_about_dialog_on_workbench(wb, cx);
    })
    .is_none()
        && let Ok(handle) = open_editor_window(cx, String::new(), None)
    {
        let _ = handle.update(cx, |wb, window, cx| {
            window.activate_window();
            show_about_dialog_on_workbench(wb, cx);
        });
    }
}

pub(super) fn request_update_check_on_active_workbench(cx: &mut App) {
    if cx.try_global::<UpdateCoordinator>().is_some() {
        UpdateCoordinator::check(CheckOrigin::Manual, cx);
    }
}

pub(super) fn open_crash_reports(cx: &mut App) {
    match crate::crash_report::open_reports_directory() {
        Ok(()) => {}
        Err(error) => {
            let title = cx
                .global::<I18nManager>()
                .strings()
                .open_failed_title
                .clone();
            show_window_prompt(primary_window(cx), &title, &error.to_string(), cx);
        }
    }
}

pub(super) fn open_recent_file(cx: &mut App, path: PathBuf) {
    let error_window = primary_window(cx);
    open_recent_file_with_error_window(cx, path, error_window);
}

pub(super) fn open_recent_file_with_error_window(
    cx: &mut App,
    path: PathBuf,
    error_window: Option<AnyWindowHandle>,
) {
    let path_for_probe = path.clone();
    cx.spawn(async move |cx| {
        let exists = match select(
            cx.background_spawn(async move { path_for_probe.is_file() }),
            cx.background_executor().timer(Duration::from_secs(30)),
        )
        .await
        {
            Either::Left((exists, _timer)) => Some(exists),
            Either::Right((_elapsed, _probe)) => {
                eprintln!(
                    "timed out checking recent file '{}'; opening asynchronously",
                    path.display()
                );
                None
            }
        };

        cx.update(move |cx| {
            if exists == Some(false) {
                remove_recent_file_and_refresh(&path, cx);
                let strings = cx.global::<I18nManager>().strings().clone();
                let detail = strings
                    .recent_file_missing_message_template
                    .replace("{path}", &path.to_string_lossy());
                show_window_prompt(
                    error_window,
                    &strings.recent_file_missing_title,
                    &detail,
                    cx,
                );
                return;
            }

            if let Err(error) = open_file_in_new_window(cx, &path) {
                let title = cx
                    .global::<I18nManager>()
                    .strings()
                    .open_failed_title
                    .clone();
                show_window_prompt(error_window, &title, &error.to_string(), cx);
            }
        });
    })
    .detach();
}

/// Map native menu actions to workbench document commands, handled by the currently focused `PaneItemHandle`.
pub(super) fn action_to_document_command(action: &dyn Action) -> Option<DocumentCommand> {
    command_catalog::to_document_command(action)
}
