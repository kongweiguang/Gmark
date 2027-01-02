// @author kongweiguang

//! Application and workbench menu action dispatch + idempotent multi-window quit coordination.

use super::*;

use std::time::Duration;

use gmark_session::{DocumentId, OpenEntryPoint};
use gmark_workbench::{
    CloseRequestOutcome, CommandDispatchResult, DocumentCommand, DocumentOpenRequest,
    ModalDialogState, NoticeLevel, workspace::WorkspacePathOpen,
};

use crate::composition::DesktopComposition;

/// These actions must be dispatched along the window focus path so the currently focused document view or input box can handle them.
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
            // Close completion is uniformly executed by the `WorkbenchEvent::WindowCloseCompleted` subscriber as the single point calling `window.remove_window()`;
            // the window is not destroyed a second time here.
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

/// Initiate the user-driven quit flow; actual window checks are deferred to the next GPUI turn to avoid lock re-entrancy inside entity callbacks.
pub(crate) fn request_quit_application(cx: &mut App) -> QuitRequestOutcome {
    request_quit_with_intent(QuitIntent::UserQuit, cx)
}

/// Initiate the update-restart quit flow; only the intent is recorded and all windows are checked later, handing over to the installer only after all dirty documents approve.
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

/// After the unsaved-confirmation popup finishes saving/discarding or the window closes, continue evaluating the quit approval state of remaining windows.
///
/// Only settle pending documents under the specified `window_id`, and dirty documents still present in any surviving window are never marked as handled,
/// fixing BUG-001 where closing window B swallowed window A's pending dirty documents, and BUG-026 where cross-window shared dirty documents closed windows early.
pub(crate) fn continue_pending_quit_for_window(window_id: WindowId, cx: &mut App) {
    let still_dirty = collect_live_dirty_documents(cx);
    if QuitCoordinator::schedule_continuation_for_window(cx, window_id, &still_dirty) {
        cx.defer(evaluate_quit_application);
    }
}

/// Collect the set of documents currently in dirty state across all surviving `Workbench` windows.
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

/// Abort the current quit flow when the user cancels closing, saving fails, or unresolved external conflicts exist.
pub(crate) fn abort_pending_quit(cx: &mut App) {
    let _ = QuitCoordinator::abort(cx);
}

enum WindowQuitCheck {
    Approved,
    Vetoed(Vec<DocumentId>),
    AbortedExternalConflict,
    /// Closing is blocked by save/IME/pending-recovery gates with no popup to continue; the whole quit returns to Idle for later retry.
    AbortedBlocked,
}

/// Check quit preconditions on a single `Workbench` window:
/// - clean windows are approved directly without early destruction (preventing mistakenly closing clean windows when a later dirty window cancels);
/// - abort the whole quit immediately when an unresolved external-conflict modal exists;
/// - delegate to `Workbench::request_close_window` to pop the single modal when unhandled dirty documents or undetachable items exist.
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

/// Test helper: inject the next recovery exit barrier failure, auto-cleared after reading to avoid cross-test pollution.
#[cfg(test)]
pub(crate) fn set_recovery_exit_barrier_test_error(error: Option<String>) {
    RECOVERY_EXIT_BARRIER_TEST_ERROR.with(|slot| {
        *slot.borrow_mut() = error;
    });
}

/// Test helper: inject a failure once only into the join=true exit cleanup phase, making it easy to distinguish flush from final join gate ordering.
#[cfg(test)]
pub(crate) fn set_recovery_join_exit_barrier_test_error(error: Option<String>) {
    RECOVERY_JOIN_EXIT_BARRIER_TEST_ERROR.with(|slot| {
        *slot.borrow_mut() = error;
    });
}

/// Before the root application exits it must confirm all shared recovery workers have drained; on failure the worker/journal
/// state is kept as-is and the quit cancelled, never disguising unconfirmed writes as a successful exit.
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
        // Under unit tests, parallel tests share the process-global `LIVE_RECOVERY_STATES` registry;
        // flushing validates the barrier without tearing down another test's active worker.
        #[cfg(not(test))]
        {
            gmark_plugin_source::recovery::shutdown_recovery_workers(RECOVERY_EXIT_BARRIER_TIMEOUT)
        }
        #[cfg(test)]
        {
            gmark_plugin_source::recovery::flush_recovery_workers(RECOVERY_EXIT_BARRIER_TIMEOUT)
        }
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
            // The recovery barrier must complete all failable validation before starting the install waiter; after successful handover
            // no exit-refusing gates remain, avoiding the irrevocable waiter stacking with normal quit/retry.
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

/// Restore the most recently closed tab directly on the already-held `Workbench` and `&mut Window`, avoiding same-frame re-entrancy of `window.update`.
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

/// Restore the most recently closed tab in the active workbench window; if the current window is being borrowed, defer execution out-of-frame to prevent silent failure from `window not found`.
fn reopen_closed_tab_on_active_workbench(cx: &mut App) {
    if with_active_workbench(cx, reopen_closed_tab_on_workbench).is_none() {
        cx.defer(|cx| {
            let _ = with_active_workbench(cx, reopen_closed_tab_on_workbench);
        });
    }
}

/// For deferred dispatch by `initialization.rs` via `cx.on_action`:
/// only `is_focused_window_dispatch_action` is skipped (because reaching the global listener means the window focus tree was already traversed and unconsumed,
/// and dispatching `window.dispatch_action` again would trigger infinite re-entrancy); all other menu commands are fully reused into `dispatch_menu_action`.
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
            // While a modal popup is open, block global menu document commands from passing through; jump-preview triggered from non-Typst tabs is silently ignored to avoid false warnings.
            if wb.overlays().has_modal() {
                return;
            }
            if matches!(&command, DocumentCommand::Custom(raw) if raw == "typst.jump_to_preview")
                && wb
                    .focused_item()
                    .is_none_or(|item| item.format_id() != gmark_document::FormatId::TYPST)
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
