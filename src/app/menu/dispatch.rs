// @author kongweiguang

//! Application and workbench menu action dispatch + idempotent multi-window quit coordination.

use super::*;

use std::time::Duration;

use gmark_application::OpenEntryPoint;
use gmark_document_runtime::DocumentId;
use gmark_workbench::{
    CloseRequestOutcome, CommandDispatchResult, DocumentCommand, DocumentOpenRequest,
    ModalDialogState, NoticeLevel, workspace::WorkspacePathOpen,
};

use crate::composition::DesktopComposition;

#[cfg(test)]
fn is_workbench_scoped_menu_action(action: &dyn Action) -> bool {
    command_catalog::is_workbench_scoped_action(action)
}

/// 这些 action 必须沿窗口焦点路径分发，才能由当前焦点文档视图或输入框处理。
fn is_focused_window_dispatch_action(action: &dyn Action) -> bool {
    command_catalog::is_focused_window_action(action)
}

#[cfg(test)]
pub(super) fn is_window_context_menu_action(action: &dyn Action) -> bool {
    command_catalog::is_window_context_action(action)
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
        #[cfg(not(target_os = "macos"))]
        let _ = request_quit_application(cx);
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
///
/// 仅结算指定 `window_id` 名下的待决文档，且仍留在任意存活窗口中的脏文档绝不会被标记为已处理，
/// 根治关闭窗口 B 误吞窗口 A 未决脏文档的 BUG-001 以及跨窗共享脏文档提前关窗的 BUG-026。
pub(crate) fn continue_pending_quit_for_window(window_id: WindowId, cx: &mut App) {
    let still_dirty = collect_live_dirty_documents(cx);
    if QuitCoordinator::schedule_continuation_for_window(cx, window_id, &still_dirty) {
        cx.defer(evaluate_quit_application);
    }
}

/// 在未保存确认弹窗完成保存/丢弃后继续评估（无具体窗口标识时仅结算已不再脏的文档）。
#[cfg(test)]
pub(crate) fn continue_pending_quit(cx: &mut App) {
    let still_dirty = collect_live_dirty_documents(cx);
    if QuitCoordinator::schedule_continuation(cx, &still_dirty) {
        cx.defer(evaluate_quit_application);
    }
}

/// 收集所有存活 `Workbench` 窗口中当前仍处于脏状态的文档集合。
fn collect_live_dirty_documents(cx: &mut App) -> std::collections::BTreeSet<DocumentId> {
    let mut dirty = std::collections::BTreeSet::new();
    for candidate in current_window_candidates(cx) {
        let Some(window) = candidate.downcast::<Workbench>() else {
            continue;
        };
        let _ = window.update(cx, |workbench, _window, cx| {
            for (_, entry) in workbench.pane_tree().all_tabs() {
                if entry.item.is_dirty(cx) {
                    let doc_id = entry
                        .item
                        .shared_document_id(cx)
                        .unwrap_or_else(|| DocumentId::from_uuid(entry.tab_id.as_uuid()));
                    dirty.insert(doc_id);
                }
            }
        });
    }
    dirty
}

/// 在用户取消关闭、保存失败或存在未解决外部冲突时中止当前退出流程。
pub(crate) fn abort_pending_quit(cx: &mut App) {
    let _ = QuitCoordinator::abort(cx);
}

enum WindowQuitCheck {
    Approved,
    Vetoed(Vec<DocumentId>),
    AbortedExternalConflict,
    /// 关闭被保存/IME/待恢复门禁阻塞且无弹窗可继续；整次退出回到 Idle 以便稍后重试。
    AbortedBlocked,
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
                Some(ModalDialogState::ExternalConflict(_) | ModalDialogState::DocumentDiff(_))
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
                    WindowQuitCheck::AbortedBlocked
                }
                CloseRequestOutcome::NotFound => WindowQuitCheck::Approved,
            }
        })
        .ok()
}

const RECOVERY_EXIT_BARRIER_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(test)]
thread_local! {
    static RECOVERY_EXIT_BARRIER_TEST_ERROR: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None::<String>) };
    static RECOVERY_JOIN_EXIT_BARRIER_TEST_ERROR: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None::<String>) };
}

/// 测试辅助：注入下一次恢复退出屏障失败，并在读取后自动清空，避免跨测试污染。
#[cfg(test)]
pub(crate) fn set_recovery_exit_barrier_test_error(error: Option<String>) {
    RECOVERY_EXIT_BARRIER_TEST_ERROR.with(|slot| {
        *slot.borrow_mut() = error;
    });
}

/// 测试辅助：仅向 join=true 的退出清理阶段注入一次失败，便于区分 flush 与最终 join 门禁顺序。
#[cfg(test)]
pub(crate) fn set_recovery_join_exit_barrier_test_error(error: Option<String>) {
    RECOVERY_JOIN_EXIT_BARRIER_TEST_ERROR.with(|slot| {
        *slot.borrow_mut() = error;
    });
}

/// 根应用退出前必须确认所有共享恢复 worker 已排空；失败时保持 worker/journal
/// 原状并取消退出，绝不能把未确认写入伪装成成功退出。
fn abort_quit_for_recovery_failure(cx: &mut App, error: &str) {
    eprintln!("recovery exit barrier failed; quit cancelled: {error}");
    let message = format!("Crash recovery write failed; quit cancelled: {error}");
    let _ = with_active_workbench(cx, |workbench, _window, cx| {
        workbench.show_notice(NoticeLevel::Error, message.clone(), cx);
    });
    QuitCoordinator::abort(cx);
}

/// Exit gate bridge: flush now, or flush and join only after the quit/handoff decision.
fn confirm_recovery_before_quit(join_workers: bool) -> Result<(), String> {
    #[cfg(test)]
    if let Some(error) = RECOVERY_EXIT_BARRIER_TEST_ERROR.with(|slot| slot.borrow_mut().take()) {
        return Err(error);
    }
    #[cfg(test)]
    if join_workers
        && let Some(error) =
            RECOVERY_JOIN_EXIT_BARRIER_TEST_ERROR.with(|slot| slot.borrow_mut().take())
    {
        return Err(error);
    }
    if join_workers {
        gmark_plugin_source::recovery::shutdown_recovery_workers(RECOVERY_EXIT_BARRIER_TIMEOUT)
    } else {
        gmark_plugin_source::recovery::flush_recovery_workers(RECOVERY_EXIT_BARRIER_TIMEOUT)
    }
}

fn evaluate_quit_application(cx: &mut App) {
    let Some(intent) = QuitCoordinator::begin_evaluation(cx) else {
        return;
    };

    // Pass 1 (read-only across ALL windows): detect conflicts, active prompts, detach blocks,
    // and shared dirty document counts BEFORE prompting or closing any window (BUG-001, BUG-026).
    let mut dirty_windows: Vec<(WindowHandle<Workbench>, Vec<DocumentId>)> = Vec::new();
    let mut dirty_window_counts: std::collections::BTreeMap<DocumentId, usize> =
        std::collections::BTreeMap::new();
    let mut existing_prompt_window: Option<(WindowHandle<Workbench>, Vec<DocumentId>)> = None;

    for candidate in current_window_candidates(cx) {
        let Some(window) = candidate.downcast::<Workbench>() else {
            continue;
        };
        enum ScanResult {
            Clean,
            Dirty(Vec<DocumentId>),
            AlreadyPrompting(Vec<DocumentId>),
            Aborted,
        }
        let scan = window
            .update(cx, |workbench, _window, cx| {
                if matches!(
                    workbench.overlays().modal(),
                    Some(ModalDialogState::ExternalConflict(_) | ModalDialogState::DocumentDiff(_))
                ) {
                    return ScanResult::Aborted;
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
                if matches!(
                    workbench.overlays().modal(),
                    Some(ModalDialogState::UnsavedChanges(_))
                ) {
                    return ScanResult::AlreadyPrompting(unhandled_dirty_docs);
                }
                if blocked {
                    return ScanResult::Aborted;
                }
                if unhandled_dirty_docs.is_empty() {
                    ScanResult::Clean
                } else {
                    ScanResult::Dirty(unhandled_dirty_docs)
                }
            })
            .ok();
        match scan {
            Some(ScanResult::Clean) | None => {}
            Some(ScanResult::Aborted) => {
                QuitCoordinator::abort(cx);
                return;
            }
            Some(ScanResult::AlreadyPrompting(docs)) => {
                if existing_prompt_window.is_none() {
                    existing_prompt_window = Some((window, docs));
                }
            }
            Some(ScanResult::Dirty(docs)) => {
                for &doc_id in &docs {
                    *dirty_window_counts.entry(doc_id).or_insert(0) += 1;
                }
                dirty_windows.push((window, docs));
            }
        }
    }

    if let Some((window, docs)) = existing_prompt_window {
        let window_id = window.window_id();
        let _ = window.update(cx, |_, window, _| window.activate_window());
        for doc_id in docs {
            let _ = QuitCoordinator::mark_window_document_pending(cx, window_id, doc_id);
        }
        QuitCoordinator::veto(cx);
        return;
    }

    // Pass 2: prompt the first dirty window (preferring a window that exclusively owns at least
    // one dirty document). Never close a clean window or a non-last shared view early before every
    // dirty document has been approved across all windows.
    let ordered_dirty = {
        let mut preferred = Vec::new();
        let mut shared_only = Vec::new();
        for (window, docs) in dirty_windows {
            let has_exclusive = docs
                .iter()
                .any(|doc_id| dirty_window_counts.get(doc_id).copied().unwrap_or(0) == 1);
            if has_exclusive {
                preferred.push((window, docs));
            } else {
                shared_only.push((window, docs));
            }
        }
        preferred.extend(shared_only);
        preferred
    };

    for (window, docs) in ordered_dirty {
        let window_id = window.window_id();
        let is_shared_only = docs
            .iter()
            .all(|doc_id| dirty_window_counts.get(doc_id).copied().unwrap_or(0) > 1);
        if is_shared_only {
            // BUG-026: A shared dirty document split across 2+ windows has owned_leases < total_leases
            // in every single window. Prompt explicitly on this window WITHOUT closing it early.
            match window
                .update(cx, |workbench, window, cx| {
                    workbench.request_close_window_for_quit(window, cx)
                })
                .ok()
            {
                Some(CloseRequestOutcome::PromptingUser { .. }) => {
                    let _ = window.update(cx, |_, window, _| window.activate_window());
                    for doc_id in docs {
                        let _ =
                            QuitCoordinator::mark_window_document_pending(cx, window_id, doc_id);
                    }
                    QuitCoordinator::veto(cx);
                    return;
                }
                Some(CloseRequestOutcome::Blocked(_)) => {
                    let _ = window.update(cx, |_, window, _| window.activate_window());
                    QuitCoordinator::abort(cx);
                    return;
                }
                _ => {}
            }
            continue;
        }
        match check_workbench_for_quit(window, cx) {
            Some(WindowQuitCheck::Approved) | None => {}
            Some(WindowQuitCheck::AbortedExternalConflict | WindowQuitCheck::AbortedBlocked) => {
                QuitCoordinator::abort(cx);
                return;
            }
            Some(WindowQuitCheck::Vetoed(pending_docs)) => {
                for doc_id in pending_docs {
                    let _ = QuitCoordinator::mark_window_document_pending(cx, window_id, doc_id);
                }
                QuitCoordinator::veto(cx);
                return;
            }
        }
    }

    crate::composition::extensions_wiring::flush_preferences_store_now(cx);

    match intent {
        QuitIntent::UserQuit => {
            if let Err(error) = confirm_recovery_before_quit(true) {
                abort_quit_for_recovery_failure(cx, &error);
                return;
            }
            QuitCoordinator::complete(cx);
            cx.quit();
        }
        QuitIntent::ApplyUpdate => {
            // 恢复屏障必须在启动安装等待器之前完成全部可失败校验；交接成功后
            // 不再保留会拒绝退出的门禁，避免不可撤销的等待器与普通退出/重试叠加。
            if let Err(error) = confirm_recovery_before_quit(false) {
                abort_quit_for_recovery_failure(cx, &error);
                return;
            }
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

/// 在已持有的 `Workbench` 与 `&mut Window` 上直接恢复最近关闭的标签页，避免同帧重入 `window.update`。
pub(crate) fn reopen_closed_tab_on_workbench(
    wb: &mut Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let router = DesktopComposition::ensure(cx).open_router();
    let policy = DesktopComposition::live_loading_policy(cx);
    let Some(record) = wb.pop_closed_tab() else {
        return;
    };
    let target_pane = wb
        .pane_tree()
        .pane(record.original_pane)
        .map(|_| record.original_pane);
    let result = if let Some(path) = record.path {
        wb.open_path_via_router(
            WorkspacePathOpen::new(path, target_pane, OpenEntryPoint::ReopenClosedTab, policy),
            router.as_ref(),
            window,
            cx,
        )
        .map(|_| ())
    } else {
        let mut request = DocumentOpenRequest::new_untitled(record.format_id);
        request.recovery_id = record.recovery_id;
        request.view_state = Some(record.view_state);
        request.entry_point = OpenEntryPoint::ReopenClosedTab;
        wb.open_document(request, target_pane, window, cx)
            .map(|_| ())
    };
    if let Err(error) = result {
        eprintln!("failed to reopen closed tab: {error:#}");
        let title = cx
            .global::<I18nManager>()
            .strings()
            .open_failed_title
            .clone();
        wb.show_notice(NoticeLevel::Error, format!("{title}: {error}"), cx);
    }
}

/// 恢复活跃工作台窗口中最近关闭的标签页；若当前窗口正被借用则延后至帧外执行，防止 `window not found` 静默失效。
fn reopen_closed_tab_on_active_workbench(cx: &mut App) {
    if with_active_workbench(cx, reopen_closed_tab_on_workbench).is_none() {
        cx.defer(|cx| {
            let _ = with_active_workbench(cx, reopen_closed_tab_on_workbench);
        });
    }
}

/// 供 `initialization.rs` 经 `cx.on_action` 延后派发使用：
/// 仅跳过 `is_focused_window_dispatch_action`（因为到达全局监听器意味着窗口焦点树已经遍历过且无人消费，
/// 再次 `window.dispatch_action` 会触发无限重入），其余所有菜单命令全部复用到 `dispatch_menu_action`。
pub(super) fn dispatch_global_menu_action(action: &dyn Action, cx: &mut App) {
    if is_focused_window_dispatch_action(action) {
        return;
    }
    dispatch_menu_action(action, cx);
}

/// Executes one of the app-menu actions against the current application state.
pub(crate) fn dispatch_menu_action(action: &dyn Action, cx: &mut App) {
    if action.as_any().is::<NewWindow>() {
        if let Err(error) = open_editor_window(cx, String::new(), None) {
            eprintln!("failed to open workbench window: {error}");
        }
    } else if action.as_any().is::<NewTab>() {
        if with_active_workbench(cx, |wb, window, cx| {
            if let Err(error) = wb.open_new_untitled_tab(None, window, cx) {
                eprintln!("failed to open new untitled tab: {error:#}");
                let title = cx
                    .global::<I18nManager>()
                    .strings()
                    .open_failed_title
                    .clone();
                wb.show_notice(NoticeLevel::Error, format!("{title}: {error}"), cx);
            }
        })
        .is_none()
            && let Err(error) = open_editor_window(cx, String::new(), None)
        {
            eprintln!("failed to open workbench window for new tab: {error}");
        }
    } else if action.as_any().is::<OpenFile>() {
        prompt_and_open_files(cx);
    } else if action.as_any().is::<OpenSafeSource>() {
        prompt_and_open_safe_source(cx);
    } else if action.as_any().is::<OpenFolder>() {
        if let Some(window) = primary_window(cx) {
            prompt_open_folder_in_window(window.window_id(), cx);
        } else {
            prompt_open_folder_for_app(cx);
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
            // 模态弹窗打开时阻止全局菜单文档命令穿透；非 Typst 标签触发跳预览静默忽略，避免误弹警告。
            if wb.overlays().has_modal() {
                return;
            }
            if matches!(&command, DocumentCommand::Custom(raw) if raw == "typst.jump_to_preview")
                && wb
                    .focused_item()
                    .is_none_or(|item| item.format_id() != gmark_document_core::FormatId::TYPST)
            {
                return;
            }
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
                show_window_prompt(primary_window(cx), &title, &err.to_string(), cx);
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
        if let Some(window) = primary_window(cx) {
            toggle_workspace_sidebar_for_window(window.window_id(), cx);
            cx.refresh_windows();
        }
    } else if action.as_any().is::<ToggleDocumentSidebar>() {
        if let Some(window) = primary_window(cx) {
            toggle_document_sidebar_for_window(window.window_id(), cx);
            cx.refresh_windows();
        }
    } else if action.as_any().is::<CommandPalette>() {
        if let Some(window) = primary_window(cx) {
            let window_id = window.window_id();
            let _ = window.update(cx, |_view, window, cx| {
                let _ = DesktopComposition::open_command_palette_for_window(window_id, window, cx);
            });
        }
    } else if action.as_any().is::<QuickOpen>() {
        if let Some(window) = primary_window(cx) {
            let window_id = window.window_id();
            let _ = window.update(cx, |_view, window, cx| {
                let _ = DesktopComposition::open_quick_open_for_window(window_id, window, cx);
            });
        }
    } else if action.as_any().is::<SplitRight>() {
        let _ = with_active_workbench(cx, |wb, window, cx| {
            let _ = wb.split_focused(
                gmark_workbench::PaneSplitDirection::Right,
                true,
                None,
                window,
                cx,
            );
        });
    } else if action.as_any().is::<SplitDown>() {
        let _ = with_active_workbench(cx, |wb, window, cx| {
            let _ = wb.split_focused(
                gmark_workbench::PaneSplitDirection::Down,
                true,
                None,
                window,
                cx,
            );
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
    } else if action.as_any().is::<HideApplication>() {
        cx.hide();
    } else if action.as_any().is::<HideOtherApplications>() {
        cx.hide_other_apps();
    } else if action.as_any().is::<ShowAllApplications>() {
        cx.unhide_other_apps();
    } else if action.as_any().is::<MinimizeWindow>() {
        if let Some(window) = primary_window(cx) {
            let _ = window.update(cx, |_, window, _| window.minimize_window());
        }
    } else if action.as_any().is::<ZoomWindow>() {
        if let Some(window) = primary_window(cx) {
            let _ = window.update(cx, |_, window, _| window.zoom_window());
        }
    } else if action.as_any().is::<ToggleFullScreen>() {
        if let Some(window) = primary_window(cx) {
            let _ = window.update(cx, |_, window, _| window.toggle_fullscreen());
        }
    } else if action.as_any().is::<CloseWindow>() {
        request_close_current_workbench_window(cx);
    }
}
