// @author kongweiguang

//! Two-way synchronization between desktop windows `Entity<Workbench>` and native interfaces `AccessibilityBridge`.
//!
//! - Install the accessibility API through GPUI's custom settings for a single owner. The test window will be automatically disabled during installation.
//! - Every time the state of `Workbench` or the global state changes, a bounded update of `EditorAccessibilitySnapshot` is performed.
//! - Translate the `ActionRequest` value sent by the platform's auxiliary technologies into
//!   `PaneAccessibilityAction`. Also, determine whether to close/update the window, and send the
//!   decision to `Workbench` / `UpdateCoordinator`.

use std::rc::Rc;

use accesskit::{Action, ActionData, ActionRequest, NodeId};
use futures::StreamExt as _;
use gmark_workbench::{ModalDialogState, Workbench};
use gpui::{App, Entity, WeakEntity, Window};

use crate::accessibility::{
    AccessibilityBridge, AccessibilityFoldTarget, AccessibilityMathPage, CLOSE_CANCEL_ID,
    CLOSE_DISCARD_ID, CLOSE_SAVE_ID, ERROR_ID, EditorAccessibilitySnapshot, FIND_ID, GO_TO_LINE_ID,
    MATH_INPUT_ID, MATH_PAGE_ID, MATH_STRUCTURES_TAB_ID, MATH_SYMBOLS_TAB_ID,
    PaneAccessibilityAction, SAVE_ID, UPDATE_PRIMARY_ID, UPDATE_SECONDARY_ID, math_action_index,
    math_grid_cell_for_node, source_line_for_fold_node,
};
use crate::updater::{UpdateCoordinator, UpdateState};

/// Prepares the single-owner accessibility provider before the native window exists.
pub(crate) fn prepare_window_accessibility() -> (
    AccessibilityBridge,
    gpui::WindowAccessibility,
    futures::channel::mpsc::UnboundedReceiver<()>,
) {
    AccessibilityBridge::prepare()
}

/// Binds semantic publishers and the action consumer to an already-opened window.
pub(crate) fn bind_accessibility_bridge(
    bridge: AccessibilityBridge,
    mut wake_rx: futures::channel::mpsc::UnboundedReceiver<()>,
    workbench: &Entity<Workbench>,
    window: &mut Window,
    cx: &mut App,
) {
    let bridge = Rc::new(bridge);
    // Avoid constructing an AccessKit snapshot on window open when no screen reader is active.
    if bridge.is_active() {
        let initial = build_window_accessibility_snapshot(workbench, cx);
        bridge.publish(window, initial);
    }
    let weak_wb = workbench.downgrade();
    let window_id = window.window_handle().window_id();

    // Observers never hold a borrow or mutex across native tree publication and completely
    // short-circuit snapshot construction when no accessibility client is active.
    let sync_bridge = Rc::clone(&bridge);
    window
        .observe(workbench, cx, move |wb, window, cx| {
            if !sync_bridge.is_active() {
                return;
            }
            let snapshot = build_window_accessibility_snapshot(&wb, cx);
            sync_bridge.publish(window, snapshot);
        })
        .detach();

    // Update actions are part of the same window-level semantic snapshot.
    // Tie the observer to the window lifecycle so closed windows never leak closures on the global entity.
    if cx.try_global::<UpdateCoordinator>().is_some() {
        let update_entity = UpdateCoordinator::entity(cx);
        let update_bridge = Rc::downgrade(&bridge);
        let update_wb = weak_wb.clone();
        let subscription = window.observe(&update_entity, cx, move |_service, window, cx| {
            let Some(update_bridge) = update_bridge.upgrade() else {
                return;
            };
            if !update_bridge.is_active() {
                return;
            }
            if let Some(wb) = update_wb.upgrade() {
                let snapshot = build_window_accessibility_snapshot(&wb, cx);
                update_bridge.publish(window, snapshot);
            }
        });
        super::lifecycle_wiring::register_window_subscription(window_id, subscription, cx);
    }

    // Only the platform-owned action callback owns the sender. Once that callback
    // is dropped during window teardown, this receiver closes and the task exits.
    let action_bridge = Rc::clone(&bridge);
    let actions_queue = bridge.actions_queue();
    let action_wb = weak_wb;
    window
        .spawn(cx, async move |cx| {
            while wake_rx.next().await.is_some() {
                let requests = AccessibilityBridge::take_actions_from(&actions_queue);
                let needs_initial = action_bridge.needs_initial_snapshot();
                if requests.is_empty() && !needs_initial {
                    continue;
                }
                let _ = cx.update(|window, cx| {
                    for request in requests {
                        dispatch_accessibility_request(&action_wb, request, window, cx);
                    }
                    if action_bridge.is_active()
                        && let Some(wb) = action_wb.upgrade()
                    {
                        let snapshot = build_window_accessibility_snapshot(&wb, cx);
                        action_bridge.publish(window, snapshot);
                    }
                });
            }
        })
        .detach();
}

/// The aggregate focus `Workbench` includes buttons for non-disabled snapshots and global update status actions.
pub(crate) fn build_window_accessibility_snapshot(
    workbench: &Entity<Workbench>,
    cx: &App,
) -> EditorAccessibilitySnapshot {
    let mut snapshot = workbench.read(cx).accessibility_snapshot(cx);
    if let Some(update_status) = UpdateCoordinator::accessibility_status(cx) {
        snapshot.status = update_status;
        snapshot.busy = true;
    }
    snapshot.update_actions = update_accessibility_actions(cx);
    snapshot.bounded()
}

fn update_accessibility_actions(cx: &App) -> Vec<String> {
    match UpdateCoordinator::try_state(cx) {
        Some(UpdateState::Available(_)) => vec!["Later".to_owned(), "Download".to_owned()],
        Some(UpdateState::Ready { .. } | UpdateState::Staged { .. }) => {
            vec!["Later".to_owned(), "Restart and Install".to_owned()]
        }
        Some(UpdateState::Failed {
            retryable: true, ..
        }) => vec!["Dismiss".to_owned(), "Retry".to_owned()],
        _ => Vec::new(),
    }
}

fn dispatch_accessibility_request(
    workbench: &WeakEntity<Workbench>,
    request: ActionRequest,
    window: &mut Window,
    cx: &mut App,
) {
    let target = request.target_node;
    if target == UPDATE_SECONDARY_ID {
        UpdateCoordinator::dismiss(cx);
        return;
    }
    if target == UPDATE_PRIMARY_ID {
        match UpdateCoordinator::try_state(cx) {
            Some(UpdateState::Available(_)) => UpdateCoordinator::download(cx),
            Some(UpdateState::Ready { .. } | UpdateState::Staged { .. }) => {
                UpdateCoordinator::install_and_restart(cx)
            }
            Some(UpdateState::Failed {
                retryable: true, ..
            }) => UpdateCoordinator::retry(cx),
            _ => {}
        }
        return;
    }

    let Some(wb) = workbench.upgrade() else {
        return;
    };

    if let Some(slot) = modal_action_slot(target) {
        let should_abort_quit = slot == 0
            && (wb.read(cx).pending_close_dirty_count() > 0
                || matches!(
                    wb.read(cx).overlays().modal(),
                    Some(
                        ModalDialogState::UnsavedChanges(_)
                            | ModalDialogState::ExternalConflict(_)
                            | ModalDialogState::EncodingConversion(_)
                    )
                ));
        let handled = wb.update(cx, |this, cx| {
            this.dispatch_modal_accessibility_action(slot, window, cx)
        });
        if handled && should_abort_quit {
            crate::app_menu::abort_pending_quit(cx);
        }
        return;
    }

    if let Some(action) = translate_pane_accessibility_action(&wb, request, cx) {
        wb.update(cx, |this, cx| {
            let _ = this.dispatch_accessibility_action(action, window, cx);
        });
    }
}

/// Map the AccessKit node ID in the modal window to the `ModalDialogState::accessibility_actions()` slot.
fn modal_action_slot(target: NodeId) -> Option<usize> {
    if target == CLOSE_CANCEL_ID {
        Some(0)
    } else if target == CLOSE_DISCARD_ID {
        Some(1)
    } else if target == CLOSE_SAVE_ID {
        Some(2)
    } else {
        None
    }
}

fn translate_pane_accessibility_action(
    workbench: &Entity<Workbench>,
    request: ActionRequest,
    cx: &App,
) -> Option<PaneAccessibilityAction> {
    let target = request.target_node;
    if target == SAVE_ID {
        return Some(PaneAccessibilityAction::ActivateSave);
    }
    if target == FIND_ID {
        return Some(PaneAccessibilityAction::ActivateFind);
    }
    if target == GO_TO_LINE_ID {
        return Some(PaneAccessibilityAction::ActivateGoToLine);
    }
    if target == ERROR_ID {
        return Some(PaneAccessibilityAction::ActivateError);
    }
    if target == MATH_INPUT_ID {
        return match (request.action, request.data) {
            (Action::ReplaceSelectedText, Some(ActionData::Value(text))) => Some(
                PaneAccessibilityAction::ReplaceMathSlotText(text.into_string()),
            ),
            (Action::SetTextSelection, Some(ActionData::SetTextSelection(sel))) => {
                Some(PaneAccessibilityAction::SetMathSlotSelection {
                    start_char: sel.anchor.character_index,
                    end_char: sel.focus.character_index,
                })
            }
            _ => Some(PaneAccessibilityAction::FocusMathInput),
        };
    }
    if target == MATH_SYMBOLS_TAB_ID {
        return Some(PaneAccessibilityAction::SelectMathPage(
            AccessibilityMathPage::Symbols,
        ));
    }
    if target == MATH_STRUCTURES_TAB_ID {
        return Some(PaneAccessibilityAction::SelectMathPage(
            AccessibilityMathPage::Structures,
        ));
    }
    if target == MATH_PAGE_ID {
        let next = match workbench.read(cx).accessibility_snapshot(cx).math {
            Some(math) if math.page == AccessibilityMathPage::Symbols => {
                AccessibilityMathPage::Structures
            }
            _ => AccessibilityMathPage::Symbols,
        };
        return Some(PaneAccessibilityAction::SelectMathPage(next));
    }
    if let Some(index) = math_action_index(target) {
        return Some(PaneAccessibilityAction::TriggerMathControl(index));
    }
    if let Some((row, column)) = math_grid_cell_for_node(target) {
        return Some(PaneAccessibilityAction::FocusMathGridCell { row, column });
    }
    if let Some(source_line) = source_line_for_fold_node(target) {
        let fold_target = workbench
            .read(cx)
            .accessibility_snapshot(cx)
            .folds
            .into_iter()
            .find(|fold| fold.start_line == source_line as u64)
            .and_then(|fold| fold.target)
            .or(Some(AccessibilityFoldTarget::SourceLine));
        return Some(PaneAccessibilityAction::ToggleFold {
            target: fold_target,
            source_line,
        });
    }
    None
}

/// Window close button interceptor: Forwards the OS-level close request to `Workbench::request_close_window`.
///
/// It always returns `false`. The actual window destruction is unified and executed through the
/// `WorkbenchEvent::WindowCloseCompleted` subscriber. This prevents `on_window_should_close` from
/// returning `true` and `window.remove_window()`, thereby avoiding double destruction due to
/// overlapping events.
pub(crate) fn should_close_workbench_window(
    workbench: &Entity<Workbench>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let _ = workbench.update(cx, |wb, cx| wb.request_close_window(window, cx));
    false
}
