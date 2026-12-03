// @author kongweiguang

//! Application and workbench menu action dispatch + idempotent multi-window quit coordination.

use super::*;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_document_runtime::DocumentId;
use gmark_workbench::{
    CloseRequestOutcome, CommandDispatchResult, DocumentOpenRequest, ModalDialogState, NoticeLevel,
    workspace::WorkspacePathOpen,
};

use crate::composition::DesktopComposition;

#[cfg(test)]
fn is_workbench_scoped_menu_action(action: &dyn Action) -> bool {
    let any = action.as_any();
    is_focused_window_dispatch_action(action)
        || any.is::<SaveDocument>()
        || any.is::<SaveDocumentAs>()
        || any.is::<ExportHtml>()
        || any.is::<ExportImage>()
        || any.is::<ExportPdf>()
        || any.is::<ExportSelection>()
        || any.is::<ShowDocumentInfo>()
        || any.is::<ShowDocumentOutline>()
        || any.is::<ShowStructureView>()
        || any.is::<ShowStructuredInspector>()
        || any.is::<FocusStructuredFilter>()
        || any.is::<FocusStructuredColumns>()
        || any.is::<NormalizeLineEndingsLf>()
        || any.is::<NormalizeLineEndingsCrLf>()
        || any.is::<NormalizeLineEndingsCr>()
        || any.is::<QuitApplication>()
        || any.is::<CloseWindow>()
        || any.is::<NewTab>()
        || any.is::<CloseTab>()
        || any.is::<ReopenClosedTab>()
        || any.is::<CheckForUpdates>()
        || any.is::<ShowAbout>()
        || any.is::<InstallCliTool>()
        || any.is::<UninstallCliTool>()
        || any.is::<ToggleWorkspace>()
        || any.is::<ToggleDocumentSidebar>()
        || any.is::<OpenFolder>()
        || any.is::<InsertResource>()
        || any.is::<ToggleFocusMode>()
        || any.is::<ToggleTypewriterMode>()
}

/// 这些 action 必须沿窗口焦点路径分发，才能由当前焦点文档视图或输入框处理。
fn is_focused_window_dispatch_action(action: &dyn Action) -> bool {
    let any = action.as_any();
    any.is::<Undo>()
        || any.is::<Redo>()
        || any.is::<Cut>()
        || any.is::<Copy>()
        || any.is::<CopyAsMarkdown>()
        || any.is::<Paste>()
        || any.is::<PasteAsPlainText>()
        || any.is::<SelectAll>()
        || any.is::<DuplicateLine>()
        || any.is::<DeleteLine>()
        || any.is::<MoveLineUp>()
        || any.is::<MoveLineDown>()
        || any.is::<FindInDocument>()
        || any.is::<ReplaceInDocument>()
        || any.is::<FindNext>()
        || any.is::<FindPrevious>()
        || any.is::<BoldSelection>()
        || any.is::<ItalicSelection>()
        || any.is::<StrikethroughSelection>()
        || any.is::<UnderlineSelection>()
        || any.is::<HighlightSelection>()
        || any.is::<SuperscriptSelection>()
        || any.is::<SubscriptSelection>()
        || any.is::<InlineMathSelection>()
        || any.is::<CodeSelection>()
        || any.is::<LinkSelection>()
}

#[cfg(test)]
pub(super) fn is_window_context_menu_action(action: &dyn Action) -> bool {
    action.as_any().is::<NewWindow>()
        || action.as_any().is::<OpenFile>()
        || action.as_any().is::<OpenSafeSource>()
        || action.as_any().is::<OpenPreferences>()
        || action.as_any().is::<OpenRecentFile>()
        || action.as_any().is::<NoRecentFiles>()
        || action.as_any().is::<AddLanguageConfig>()
        || action.as_any().is::<InstallCliTool>()
        || action.as_any().is::<UninstallCliTool>()
        || action.as_any().is::<OpenCrashReports>()
        || action.as_any().is::<OpenPrivacyPolicy>()
        || is_workbench_scoped_menu_action(action)
}

pub(super) fn current_window_candidates(cx: &mut App) -> Vec<AnyWindowHandle> {
    let mut candidates = Vec::new();
    let mut push_unique = |window: AnyWindowHandle| {
        if candidates
            .iter()
            .all(|candidate: &AnyWindowHandle| candidate.window_id() != window.window_id())
        {
            candidates.push(window);
        }
    };

    if let Some(window) = cx.active_window() {
        push_unique(window);
    }
    if let Some(windows) = cx.window_stack() {
        for window in windows {
            push_unique(window);
        }
    }
    for window in cx.windows() {
        push_unique(window);
    }

    candidates
}

fn request_close_workbench_window(window: AnyWindowHandle, cx: &mut App) -> bool {
    let Some(window) = window.downcast::<Workbench>() else {
        return false;
    };

    window
        .update(cx, |workbench, window, cx| {
            // 关闭完成统一由 `WorkbenchEvent::WindowCloseCompleted` 订阅器单点执行 `window.remove_window()`，
            // 此处不再二次销毁窗口。
            let _ = workbench.request_close_window(window, cx);
        })
        .is_ok()
}

fn request_close_current_workbench_window(cx: &mut App) {
    let candidates = current_window_candidates(cx);
    if candidates.is_empty() {
        cx.quit();
        return;
    }

    for window in candidates {
        if request_close_workbench_window(window, cx) {
            return;
        }
    }
}

/// 发起用户主动退出流程；实际窗口检查延后至下一 GPUI 回合，避免在实体回调中持锁重入。
pub(crate) fn request_quit_application(cx: &mut App) -> QuitRequestOutcome {
    request_quit_with_intent(QuitIntent::UserQuit, cx)
}

/// 发起更新重启退出流程；仅记录意图并延后检查所有窗口，所有脏文档批准后才移交安装器。
pub(crate) fn request_update_quit_application(cx: &mut App) -> QuitRequestOutcome {
    request_quit_with_intent(QuitIntent::ApplyUpdate, cx)
}

fn request_quit_with_intent(intent: QuitIntent, cx: &mut App) -> QuitRequestOutcome {
    let outcome = QuitCoordinator::begin(cx, intent);
    if outcome == QuitRequestOutcome::Scheduled {
        cx.defer(evaluate_quit_application);
    }
    outcome
}

/// 在未保存确认弹窗完成保存/丢弃或窗口关闭后继续评估剩余窗口的退出批准状态。
pub(crate) fn continue_pending_quit(cx: &mut App) {
    if QuitCoordinator::schedule_continuation(cx) {
        cx.defer(evaluate_quit_application);
    }
}

/// 在用户取消关闭、保存失败或存在未解决外部冲突时中止当前退出流程。
pub(crate) fn abort_pending_quit(cx: &mut App) {
    let _ = QuitCoordinator::abort(cx);
}

enum WindowQuitCheck {
    Approved,
    Vetoed(Vec<DocumentId>),
    AbortedExternalConflict,
}

/// 在单扇 `Workbench` 窗口上检查退出前置条件：
/// - 干净窗口直接批准且不提前销毁窗口（防止后续脏窗口取消时误关干净窗口）；
/// - 存在未解决外部冲突模态时立即中止整次退出；
/// - 存在未处理脏文档或不可分离项时委托 `Workbench::request_close_window` 弹出唯一模态。
fn check_workbench_for_quit(
    window: WindowHandle<Workbench>,
    cx: &mut App,
) -> Option<WindowQuitCheck> {
    window
        .update(cx, |workbench, window, cx| {
            if matches!(
                workbench.overlays().modal(),
                Some(ModalDialogState::ExternalConflict(_))
            ) {
                return WindowQuitCheck::AbortedExternalConflict;
            }
            if matches!(
                workbench.overlays().modal(),
                Some(ModalDialogState::UnsavedChanges(_))
            ) {
                window.activate_window();
                return WindowQuitCheck::Vetoed(Vec::new());
            }

            let mut blocked = false;
            let mut unhandled_dirty_docs = Vec::new();
            for (_, entry) in workbench.pane_tree().all_tabs() {
                if !entry.item.can_detach(cx).is_allowed() {
                    blocked = true;
                }
                if entry.item.is_dirty(cx) {
                    let doc_id = entry
                        .item
                        .shared_document_id(cx)
                        .unwrap_or_else(|| DocumentId::from_uuid(entry.tab_id.as_uuid()));
                    if !QuitCoordinator::is_document_handled(cx, doc_id)
                        && !unhandled_dirty_docs.contains(&doc_id)
                    {
                        unhandled_dirty_docs.push(doc_id);
                    }
                }
            }

            if !blocked && unhandled_dirty_docs.is_empty() {
                return WindowQuitCheck::Approved;
            }

            match workbench.request_close_window(window, cx) {
                CloseRequestOutcome::ClosedImmediately => WindowQuitCheck::Approved,
                CloseRequestOutcome::PromptingUser { .. } => {
                    window.activate_window();
                    WindowQuitCheck::Vetoed(unhandled_dirty_docs)
                }
                CloseRequestOutcome::Blocked(_) => {
                    window.activate_window();
                    WindowQuitCheck::Vetoed(Vec::new())
                }
                CloseRequestOutcome::NotFound => WindowQuitCheck::Approved,
            }
        })
        .ok()
}

fn evaluate_quit_application(cx: &mut App) {
    let Some(intent) = QuitCoordinator::begin_evaluation(cx) else {
        return;
    };

    let mut vetoed = false;
    for candidate in current_window_candidates(cx) {
        let Some(window) = candidate.downcast::<Workbench>() else {
            continue;
        };
        match check_workbench_for_quit(window, cx) {
            Some(WindowQuitCheck::Approved) | None => {}
            Some(WindowQuitCheck::AbortedExternalConflict) => {
                QuitCoordinator::abort(cx);
                return;
            }
            Some(WindowQuitCheck::Vetoed(pending_docs)) => {
                for doc_id in pending_docs {
                    let _ = QuitCoordinator::mark_document_pending(cx, doc_id);
                }
                vetoed = true;
                break;
            }
        }
    }

    if vetoed {
        QuitCoordinator::veto(cx);
        return;
    }

    match intent {
        QuitIntent::UserQuit => {
            QuitCoordinator::complete(cx);
            cx.quit();
        }
        QuitIntent::ApplyUpdate => {
            QuitCoordinator::mark_handoff(cx);
            if crate::updater::UpdateCoordinator::handoff_install_after_quit_approval(cx) {
                QuitCoordinator::complete(cx);
                cx.quit();
            } else {
                QuitCoordinator::abort(cx);
            }
        }
    }
}

fn reopen_closed_tab_on_active_workbench(cx: &mut App) {
    let router = DesktopComposition::ensure(cx).open_router();
    let policy = windows::default_loading_policy();
    let _ = with_active_workbench(cx, move |wb, window, cx| {
        let Some(record) = wb.pop_closed_tab() else {
            return;
        };
        let target_pane = wb
            .pane_tree()
            .pane(record.original_pane)
            .map(|_| record.original_pane);
        if let Some(path) = record.path {
            if let Err(error) = wb.open_path_via_router(
                WorkspacePathOpen::new(
                    path.clone(),
                    target_pane,
                    OpenEntryPoint::ReopenClosedTab,
                    policy,
                ),
                router.as_ref(),
                window,
                cx,
            ) {
                eprintln!(
                    "failed to reopen closed tab '{}': {error:#}",
                    path.display()
                );
                let title = cx
                    .global::<I18nManager>()
                    .strings()
                    .open_failed_title
                    .clone();
                wb.show_notice(NoticeLevel::Error, format!("{title}: {error}"), cx);
            }
        } else {
            let mut request = DocumentOpenRequest::new_untitled(record.format_id);
            request.recovery_id = record.recovery_id;
            request.view_state = Some(record.view_state);
            request.entry_point = OpenEntryPoint::ReopenClosedTab;
            if let Err(error) = wb.open_document(request, target_pane, window, cx) {
                eprintln!("failed to reopen untitled tab: {error:#}");
                let title = cx
                    .global::<I18nManager>()
                    .strings()
                    .open_failed_title
                    .clone();
                wb.show_notice(NoticeLevel::Error, format!("{title}: {error}"), cx);
            }
        }
    });
}

/// Executes one of the app-menu actions against the current application state.
pub(crate) fn dispatch_menu_action(action: &dyn Action, cx: &mut App) {
    if action.as_any().is::<NewWindow>() {
        if let Err(error) = open_editor_window(cx, String::new(), None) {
            eprintln!("failed to open workbench window: {error}");
        }
    } else if action.as_any().is::<NewTab>() {
        let _ = with_active_workbench(cx, |wb, window, cx| {
            if let Err(error) = wb.open_document(
                DocumentOpenRequest::new_untitled(FormatId::MARKDOWN),
                None,
                window,
                cx,
            ) {
                eprintln!("failed to open new untitled tab: {error:#}");
                let title = cx
                    .global::<I18nManager>()
                    .strings()
                    .open_failed_title
                    .clone();
                wb.show_notice(NoticeLevel::Error, format!("{title}: {error}"), cx);
            }
        });
    } else if action.as_any().is::<OpenFile>() {
        prompt_and_open_files(cx);
    } else if action.as_any().is::<OpenSafeSource>() {
        prompt_and_open_safe_source(cx);
    } else if action.as_any().is::<OpenFolder>() {
        if let Some(window) = cx.active_window() {
            prompt_open_folder_in_window(window.window_id(), cx);
        }
    } else if action.as_any().is::<OpenPreferences>() {
        if let Err(error) = open_settings_tab(cx) {
            eprintln!("failed to open settings tab: {error}");
        }
    } else if let Some(action) = action.as_any().downcast_ref::<OpenRecentFile>() {
        open_recent_file(cx, PathBuf::from(&action.path));
    } else if action.as_any().is::<NoRecentFiles>() {
    } else if action.as_any().is::<AddLanguageConfig>() {
        prompt_and_import_language_config(cx);
    } else if is_focused_window_dispatch_action(action) {
        let action = action.boxed_clone();
        let _ = with_active_workbench(cx, |_wb, window, cx| {
            window.dispatch_action(action, cx);
        });
    } else if let Some(command) = action_to_document_command(action) {
        let _ = with_active_workbench(cx, move |wb, window, cx| {
            if let CommandDispatchResult::Unsupported(reason) =
                wb.dispatch_document_command(command, window, cx)
            {
                eprintln!("document command unsupported: {reason}");
                let msg = cx
                    .global::<I18nManager>()
                    .strings()
                    .shell
                    .command_unsupported_template
                    .replace("{detail}", &reason);
                wb.show_notice(NoticeLevel::Warning, msg, cx);
            }
        });
    } else if let Some(action) = action.as_any().downcast_ref::<SelectLanguage>() {
        match apply_configured_language(cx, &action.language_id) {
            Ok(changed) => {
                if changed {
                    install_menus(cx);
                    cx.refresh_windows();
                }
            }
            Err(err) => {
                let title = cx
                    .global::<I18nManager>()
                    .strings()
                    .preferences_save_failed_title
                    .clone();
                show_window_prompt(cx.active_window(), &title, &err.to_string(), cx);
            }
        }
    } else if action.as_any().is::<CheckForUpdates>() {
        request_update_check_on_active_workbench(cx);
    } else if action.as_any().is::<OpenCrashReports>() {
        open_crash_reports(cx);
    } else if action.as_any().is::<OpenPrivacyPolicy>() {
        cx.open_url(PRIVACY_POLICY_URL);
    } else if action.as_any().is::<ShowAbout>() {
        show_about_dialog_on_active_workbench(cx);
    } else if action.as_any().is::<InstallCliTool>() {
        install_cli_tool(cx);
    } else if action.as_any().is::<UninstallCliTool>() {
        uninstall_cli_tool(cx);
    } else if action.as_any().is::<ToggleWorkspace>() {
        if let Some(window) = cx.active_window() {
            toggle_workspace_sidebar_for_window(window.window_id(), cx);
            cx.refresh_windows();
        }
    } else if action.as_any().is::<ToggleDocumentSidebar>() {
        if let Some(window) = cx.active_window() {
            toggle_document_sidebar_for_window(window.window_id(), cx);
            cx.refresh_windows();
        }
    } else if action.as_any().is::<CommandPalette>() {
        if let Some(window) = cx.active_window() {
            let window_id = window.window_id();
            let _ = window.update(cx, |_view, window, cx| {
                let _ = DesktopComposition::open_command_palette_for_window(window_id, window, cx);
            });
        }
    } else if action.as_any().is::<QuickOpen>() {
        if let Some(window) = cx.active_window() {
            let window_id = window.window_id();
            let _ = window.update(cx, |_view, window, cx| {
                let _ = DesktopComposition::open_quick_open_for_window(window_id, window, cx);
            });
        }
    } else if action.as_any().is::<SplitRight>() {
        let _ = with_active_workbench(cx, |wb, window, cx| {
            let _ = wb.split_focused(gmark_workbench::PaneSplitDirection::Right, true, None, window, cx);
        });
    } else if action.as_any().is::<SplitDown>() {
        let _ = with_active_workbench(cx, |wb, window, cx| {
            let _ = wb.split_focused(gmark_workbench::PaneSplitDirection::Down, true, None, window, cx);
        });
    } else if action.as_any().is::<ClosePane>() {
        let _ = with_active_workbench(cx, |wb, window, cx| {
            let pane_id = wb.focused_pane_id();
            let _ = wb.request_close_pane(pane_id, window, cx);
        });
    } else if action.as_any().is::<BalancePanes>() {
        let _ = with_active_workbench(cx, |wb, _window, cx| wb.balance_panes(cx));
    } else if action.as_any().is::<CloseTab>() {
        let _ = with_active_workbench(cx, |wb, window, cx| {
            let pane_id = wb.focused_pane_id();
            if let Some(tab_id) = wb
                .pane_tree()
                .pane(pane_id)
                .and_then(|leaf| leaf.active_tab_id())
            {
                let _ = wb.request_close_tab(pane_id, tab_id, window, cx);
            }
        });
    } else if action.as_any().is::<ReopenClosedTab>() {
        reopen_closed_tab_on_active_workbench(cx);
    } else if action.as_any().is::<QuitApplication>() {
        request_quit_application(cx);
    } else if action.as_any().is::<CloseWindow>() {
        request_close_current_workbench_window(cx);
    }
}
