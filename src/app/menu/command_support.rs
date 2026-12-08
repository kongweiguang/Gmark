// @author kongweiguang

//! Shared menu command helpers and recent-file actions for `Entity<Workbench>`.

use super::*;

use std::sync::atomic::Ordering;
use std::time::Duration;

use futures::future::{Either, select};
use gmark_workbench::DocumentCommand;

use crate::composition::DesktopComposition;
use crate::net::update_v2::CheckOrigin;
use crate::updater::UpdateCoordinator;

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

pub(super) fn with_active_workbench<R>(
    cx: &mut App,
    update: impl FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>) -> R,
) -> Option<R> {
    let window = cx.active_window()?.downcast::<Workbench>()?;
    window.update(cx, update).ok()
}

pub(super) fn toggle_workspace_sidebar_for_window(window_id: WindowId, cx: &mut App) {
    if let Some(slots) = DesktopComposition::window_slots(window_id, cx) {
        let _ = slots.workspace_sidebar.update(cx, |sidebar, cx| {
            sidebar.set_open(!sidebar.is_open(), cx);
        });
    }
}

pub(super) fn toggle_document_sidebar_for_window(window_id: WindowId, cx: &mut App) {
    if let Some(slots) = DesktopComposition::window_slots(window_id, cx) {
        let prev = slots.document_sidebar_open.load(Ordering::Acquire);
        slots.document_sidebar_open.store(!prev, Ordering::Release);
    }
}

pub(crate) fn prompt_open_folder_in_window(window_id: WindowId, cx: &mut App) {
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
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = prompt.await
            && let Some(folder) = paths.into_iter().next()
        {
            cx.update(move |cx| {
                if let Some(slots) = DesktopComposition::window_slots(window_id, cx) {
                    let _ = slots.workspace_sidebar.update(cx, |sidebar, cx| {
                        sidebar.set_root(folder, cx);
                        sidebar.set_open(true, cx);
                    });
                    cx.refresh_windows();
                }
            });
        }
    })
    .detach();
}

/// 在已持有的 `Workbench` 上直接打开「关于 Gmark」弹窗，避免帧内重入 `window.update`。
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

pub(super) fn show_about_dialog_on_active_workbench(cx: &mut App) {
    let _ = with_active_workbench(cx, |wb, _window, cx| {
        show_about_dialog_on_workbench(wb, cx);
    });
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
            show_window_prompt(cx.active_window(), &title, &error.to_string(), cx);
        }
    }
}

pub(super) fn open_recent_file(cx: &mut App, path: PathBuf) {
    let error_window = cx.active_window();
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

/// 将原生菜单动作映射为工作台文档命令，交由当前焦点 `PaneItemHandle` 处理。
pub(super) fn action_to_document_command(action: &dyn Action) -> Option<DocumentCommand> {
    let any = action.as_any();
    if any.is::<SaveDocument>() {
        Some(DocumentCommand::Save)
    } else if any.is::<SaveDocumentAs>() {
        Some(DocumentCommand::SaveAs)
    } else if any.is::<ExportHtml>() {
        Some(DocumentCommand::ExportHtml)
    } else if any.is::<ExportImage>() {
        Some(DocumentCommand::ExportImage)
    } else if any.is::<ExportMarkdown>() {
        Some(DocumentCommand::ExportMarkdown)
    } else if any.is::<ExportPdf>() {
        Some(DocumentCommand::ExportPdf)
    } else if any.is::<ExportTypst>() {
        Some(DocumentCommand::ExportTypst)
    } else if any.is::<ExportSvg>() {
        Some(DocumentCommand::ExportSvg)
    } else if any.is::<ExportSelection>() {
        Some(DocumentCommand::ExportSelection)
    } else if any.is::<ShowDocumentInfo>() {
        Some(DocumentCommand::ShowDocumentInfo)
    } else if any.is::<ShowDocumentOutline>() {
        Some(DocumentCommand::ShowDocumentOutline)
    } else if any.is::<ShowStructureView>() {
        Some(DocumentCommand::ShowStructureView)
    } else if any.is::<ShowStructuredInspector>() {
        Some(DocumentCommand::ShowStructuredInspector)
    } else if any.is::<FocusStructuredFilter>() {
        Some(DocumentCommand::FocusStructuredFilter)
    } else if any.is::<FocusStructuredColumns>() {
        Some(DocumentCommand::FocusStructuredColumns)
    } else if any.is::<InsertResource>() {
        Some(DocumentCommand::InsertResource)
    } else if any.is::<NormalizeLineEndingsLf>() {
        Some(DocumentCommand::NormalizeLineEndings("lf".to_owned()))
    } else if any.is::<NormalizeLineEndingsCrLf>() {
        Some(DocumentCommand::NormalizeLineEndings("crlf".to_owned()))
    } else if any.is::<NormalizeLineEndingsCr>() {
        Some(DocumentCommand::NormalizeLineEndings("cr".to_owned()))
    } else if any.is::<FormatDocument>() {
        Some(DocumentCommand::FormatDocument)
    } else if any.is::<FormatSelection>() {
        Some(DocumentCommand::FormatSelection)
    } else if any.is::<CancelFormatting>() {
        Some(DocumentCommand::CancelFormatting)
    } else if any.is::<GoToLine>() {
        Some(DocumentCommand::GoToLine)
    } else if any.is::<CollapseFold>() {
        Some(DocumentCommand::CollapseFold)
    } else if any.is::<ExpandFold>() {
        Some(DocumentCommand::ExpandFold)
    } else if any.is::<CollapseAllFolds>() {
        Some(DocumentCommand::CollapseAllFolds)
    } else if any.is::<ExpandAllFolds>() {
        Some(DocumentCommand::ExpandAllFolds)
    } else if any.is::<ToggleViewMode>() {
        Some(DocumentCommand::ToggleViewMode)
    } else {
        block_kind_custom_command(action)
    }
}

fn block_kind_custom_command(action: &dyn Action) -> Option<DocumentCommand> {
    let any = action.as_any();
    let tag = if any.is::<SetHeading1>() {
        "markdown:set_block:h1"
    } else if any.is::<SetHeading2>() {
        "markdown:set_block:h2"
    } else if any.is::<SetHeading3>() {
        "markdown:set_block:h3"
    } else if any.is::<SetHeading4>() {
        "markdown:set_block:h4"
    } else if any.is::<SetHeading5>() {
        "markdown:set_block:h5"
    } else if any.is::<SetHeading6>() {
        "markdown:set_block:h6"
    } else if any.is::<SetParagraph>() {
        "markdown:set_block:paragraph"
    } else if any.is::<SetBulletedList>() {
        "markdown:set_block:bulleted_list"
    } else if any.is::<SetNumberedList>() {
        "markdown:set_block:numbered_list"
    } else if any.is::<SetTaskList>() {
        "markdown:set_block:task_list"
    } else if any.is::<SetQuote>() {
        "markdown:set_block:quote"
    } else if any.is::<SetCodeBlock>() {
        "markdown:set_block:code_block"
    } else if any.is::<ToggleFocusMode>() {
        "markdown:toggle_focus_mode"
    } else if any.is::<ToggleTypewriterMode>() {
        "markdown:toggle_typewriter_mode"
    } else {
        return None;
    };
    Some(DocumentCommand::Custom(tag.to_owned()))
}
