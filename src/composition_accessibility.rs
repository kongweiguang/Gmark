// @author kongweiguang

//! 桌面窗口 `Entity<Workbench>` 与原生 `AccessibilityBridge` 的双向同步桥接。
//!
//! - 仅在真实桌面进程中安装（测试窗口自动由 `AccessibilityBridge::new` 跳过）；
//! - 每次 `Workbench` 或全局更新状态变化时推送有界 `EditorAccessibilitySnapshot`；
//! - 将平台辅助技术发来的 `ActionRequest` 翻译为 `PaneAccessibilityAction` 或窗口级
//!   关闭/更新决策并派发给 `Workbench` / `UpdateCoordinator`。

use std::cell::RefCell;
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

/// 在 `open_window` 构造闭包内为 `Workbench` 安装原生 AccessKit 桥接并绑定同步订阅。
pub(crate) fn install_accessibility_bridge(
    workbench: &Entity<Workbench>,
    window: &mut Window,
    cx: &mut App,
) {
    let initial = build_window_accessibility_snapshot(workbench, cx);
    let Some((bridge, mut wake_rx)) = AccessibilityBridge::new(window, initial) else {
        return;
    };
    let bridge = Rc::new(RefCell::new(bridge));
    let weak_wb = workbench.downgrade();

    // 监听工作台状态变化，持续向平台辅助技术推送最新语义快照。
    let sync_bridge = Rc::clone(&bridge);
    let sync_wb = weak_wb.clone();
    window
        .observe(workbench, cx, move |wb, _window, cx| {
            let snapshot = build_window_accessibility_snapshot(&wb, cx);
            sync_bridge.borrow_mut().update(snapshot);
        })
        .detach();

    // 同步窗口激活态到 macOS/Linux AccessKit 适配器。
    let focus_bridge = Rc::clone(&bridge);
    workbench.update(cx, |_, cx| {
        cx.observe_window_activation(window, move |_, window, _| {
            focus_bridge
                .borrow_mut()
                .update_focus(window.is_window_active());
        })
        .detach();
    });

    // 监听全局更新协调器状态变化，使更新动作按钮及时进入语义树。
    if cx.try_global::<UpdateCoordinator>().is_some() {
        let update_entity = UpdateCoordinator::entity(cx);
        let update_bridge = Rc::clone(&bridge);
        let update_wb = weak_wb.clone();
        window
            .observe(&update_entity, cx, move |_service, _window, cx| {
                if let Some(wb) = update_wb.upgrade() {
                    let snapshot = build_window_accessibility_snapshot(&wb, cx);
                    update_bridge.borrow_mut().update(snapshot);
                }
            })
            .detach();
    }

    // 在窗口主线程循环消费来自辅助技术的 `ActionRequest`。
    let action_bridge = Rc::clone(&bridge);
    let action_wb = sync_wb;
    window
        .spawn(cx, async move |cx| {
            while wake_rx.next().await.is_some() {
                let requests = action_bridge.borrow().take_actions();
                if requests.is_empty() {
                    continue;
                }
                let _ = cx.update(|window, cx| {
                    for request in requests {
                        dispatch_accessibility_request(&action_wb, request, window, cx);
                    }
                    if let Some(wb) = action_wb.upgrade() {
                        let snapshot = build_window_accessibility_snapshot(&wb, cx);
                        action_bridge.borrow_mut().update(snapshot);
                    }
                });
            }
        })
        .detach();
}

/// 聚合焦点 `Workbench` 无障碍快照与全局更新状态动作按钮。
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

/// 将模态弹窗的 AccessKit 节点 ID 映射为 `ModalDialogState::accessibility_actions()` 槽位。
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

/// 窗口关闭按钮拦截器：将 OS 级关闭请求转发给 `Workbench::request_close_window`。
///
/// 始终返回 `false`，将实际窗口销毁统一收口至 `WorkbenchEvent::WindowCloseCompleted` 订阅器单点执行，
/// 避免 `on_window_should_close` 返回 `true` 与 `window.remove_window()` 重叠触发双重销毁。
pub(crate) fn should_close_workbench_window(
    workbench: &Entity<Workbench>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let _ = workbench.update(cx, |wb, cx| wb.request_close_window(window, cx));
    false
}
