// @author kongweiguang

//! Wave 2B Workbench navigation-history integration tests.

use crate::common;

use std::fs;
use std::path::{Path, PathBuf};

use gmark_application::workflows::CloseTargetScope;
use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_workbench::{
    ContextMenuOverlay, DocumentCommand, ModalDialogState, OverlayMenuEntry, PaneItemEvent,
    StatusBarContribution, SymbolNavigationRequest, TransientOverlayState, UnsavedChangesModal,
    Workbench, WorkbenchWorkspaceSlot,
    workspace::{normalize_workspace_path, sync_pane_tree_path_renamed},
};
use gpui::{App, Focusable as _, Modifiers, MouseButton, NavigationDirection, TestAppContext};

use common::{MockDocData, MockPaneItem, init_test_app};

fn item(path: &Path, line: usize, column: usize, cx: &mut App) -> MockPaneItem {
    let title = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "mock.rs".to_owned());
    let doc = MockDocData::new(&title, "fn target() {}\n", Some(path.to_path_buf()), false);
    let item = MockPaneItem::create(
        FormatId::PLAIN_TEXT,
        DocumentCapabilities::source_text(),
        doc,
        "source",
        None,
        cx,
    );
    item.state.lock().expect("mock state").status_bar = StatusBarContribution {
        cursor_line: Some(line),
        cursor_column: Some(column),
        ..StatusBarContribution::default()
    };
    item
}

fn last_command(item: &MockPaneItem) -> DocumentCommand {
    item.state
        .lock()
        .expect("mock state")
        .received_commands
        .last()
        .cloned()
        .expect("recorded command")
}

struct EmptyRoot(PathBuf);

impl WorkbenchWorkspaceSlot for EmptyRoot {
    /// Restricts symbol searches to this test's isolated temporary directory.
    fn workspace_root(&self) -> Option<PathBuf> {
        Some(self.0.clone())
    }
}

#[gpui::test]
fn cursor_tab_back_forward_suppression_and_rename_relocate_are_wired(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let path_a = PathBuf::from("/tmp/wave2b-a.rs");
    let path_b = PathBuf::from("/tmp/wave2b-b.rs");

    let (_item_a, item_b) = vcx.update(|window, cx| {
        let item_a = item(&path_a, 1, 1, cx);
        let item_b = item(&path_b, 1, 1, cx);
        wb.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, item_a.clone().into_any(), true, cx)
                .expect("open a");
            assert_eq!(wb.navigation_history().len(), 1);

            wb.handle_item_event(
                PaneItemEvent::CursorJumped {
                    item_id: item_a.item_id,
                    file_path: Some(path_a.clone()),
                    line: 2,
                    column: 4,
                    forced: true,
                },
                window,
                cx,
            );
            assert_eq!(wb.navigation_history().len(), 2);
            item_a
                .state
                .lock()
                .expect("mock state")
                .status_bar
                .cursor_line = Some(3);
            item_a
                .state
                .lock()
                .expect("mock state")
                .status_bar
                .cursor_column = Some(5);

            wb.open_item_in_pane(pane, item_b.clone().into_any(), true, cx)
                .expect("open b");
            assert_eq!(
                wb.navigation_history().len(),
                3,
                "tab switch records both spots"
            );
            assert!(wb.navigation_history().can_go_back());

            let len = wb.navigation_history().len();
            assert!(wb.navigate_back(window, cx));
            assert_eq!(
                last_command(&item_a),
                DocumentCommand::Custom("workspace:jump_line:3:5".to_owned())
            );
            // Simulate the pane's deferred CursorJumped arriving before suppression is released.
            wb.handle_item_event(
                PaneItemEvent::CursorJumped {
                    item_id: item_a.item_id,
                    file_path: Some(path_a.clone()),
                    line: 2,
                    column: 4,
                    forced: true,
                },
                window,
                cx,
            );
            assert_eq!(wb.navigation_history().len(), len, "no back-feedback entry");
        });
        (item_a, item_b)
    });
    vcx.run_until_parked();

    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            let len = wb.navigation_history().len();
            assert!(wb.navigate_forward(window, cx));
            assert_eq!(
                last_command(&item_b),
                DocumentCommand::Custom("workspace:jump_line:1:1".to_owned())
            );
            wb.handle_item_event(
                PaneItemEvent::CursorJumped {
                    item_id: item_b.item_id,
                    file_path: Some(path_b.clone()),
                    line: 0,
                    column: 0,
                    forced: true,
                },
                window,
                cx,
            );
            assert_eq!(
                wb.navigation_history().len(),
                len,
                "no forward-feedback entry"
            );

            let renamed = PathBuf::from("/tmp/wave2b-renamed.rs");
            let _ = sync_pane_tree_path_renamed(wb, &path_a, &renamed, window, cx);
            assert!(
                wb.navigation_history()
                    .spots()
                    .iter()
                    .any(|spot| spot.path.as_deref() == Some(renamed.as_path()))
            );
        });
    });
    vcx.run_until_parked();
}

#[gpui::test]
fn empty_back_forward_history_has_localized_actionable_feedback(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            assert!(!wb.navigate_back(window, cx));
            let notice = wb.last_notice().expect("empty-history notice");
            assert!(notice.1.contains("No earlier navigation location"));
            assert!(!wb.navigate_forward(window, cx));
            let notice = wb.last_notice().expect("empty-forward notice");
            assert!(notice.1.contains("No forward navigation location"));
        });
    });
}

/// Root capture handles native side buttons while the editor owns focus, and deferred replay
/// events leave both the history cursor and its forward branch untouched.
#[gpui::test]
fn root_mouse_navigation_buttons_restore_exact_spots_without_replay_feedback(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let path = PathBuf::from("/tmp/wave2b-mouse-navigation.rs");
    let item = vcx.update(|window, cx| {
        let item = item(&path, 1, 1, cx);
        {
            let mut state = item.state.lock().expect("mock state");
            state.emit_cursor_jumps = true;
            state.event_workbench = Some(wb.downgrade());
        }
        wb.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, item.clone().into_any(), true, cx)
                .expect("open mouse navigation fixture");
            for (line, column) in [(2, 4), (5, 2)] {
                wb.handle_item_event(
                    PaneItemEvent::CursorJumped {
                        item_id: item.item_id,
                        file_path: Some(path.clone()),
                        line,
                        column,
                        forced: true,
                    },
                    window,
                    cx,
                );
            }
            let focus = item.view_entity.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            assert!(focus.is_focused(window), "editor must own focus");
        });
        item
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.run_until_parked();
    let history_len = wb.read_with(vcx, |wb, _| wb.navigation_history().len());
    let root = vcx
        .debug_bounds("gmark-workbench-root")
        .expect("workbench root bounds");

    vcx.simulate_mouse_down(
        root.center(),
        MouseButton::Navigate(NavigationDirection::Back),
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        root.center(),
        MouseButton::Navigate(NavigationDirection::Back),
        Modifiers::none(),
    );
    vcx.run_until_parked();
    assert_eq!(
        last_command(&item),
        DocumentCommand::Custom("workspace:jump_line:3:5".to_owned())
    );
    assert_eq!(
        wb.read_with(vcx, |wb, _| wb
            .navigation_history()
            .current()
            .map(|spot| (spot.line, spot.column))),
        Some((2, 4))
    );
    assert_eq!(
        wb.read_with(vcx, |wb, _| wb.navigation_history().len()),
        history_len,
        "back replay must not insert an entry"
    );
    assert!(wb.read_with(vcx, |wb, _| wb.navigation_history().can_go_forward()));

    vcx.simulate_mouse_down(
        root.center(),
        MouseButton::Navigate(NavigationDirection::Forward),
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        root.center(),
        MouseButton::Navigate(NavigationDirection::Forward),
        Modifiers::none(),
    );
    vcx.run_until_parked();
    assert_eq!(
        last_command(&item),
        DocumentCommand::Custom("workspace:jump_line:6:3".to_owned())
    );
    assert_eq!(
        wb.read_with(vcx, |wb, _| wb
            .navigation_history()
            .current()
            .map(|spot| (spot.line, spot.column))),
        Some((5, 2))
    );
    assert_eq!(
        wb.read_with(vcx, |wb, _| wb.navigation_history().len()),
        history_len,
        "forward replay must not insert an entry"
    );
    assert!(!wb.read_with(vcx, |wb, _| wb.navigation_history().can_go_forward()));
}

/// A caret-driven cursor event immediately closes an active not-found bubble.
#[gpui::test]
fn cursor_jump_dismisses_definition_not_found_bubble(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("tempdir");
    let root = normalize_workspace_path(temp.path());
    let origin_path = root.join("origin.rs");
    fs::write(&origin_path, "fn caller() {}\n").expect("write origin");
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let origin = vcx.update(|window, cx| {
        let origin = item(&origin_path, 1, 1, cx);
        wb.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(EmptyRoot(root.clone())), cx);
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, origin.clone().into_any(), true, cx)
                .expect("open not-found fixture");
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: SymbolNavigationRequest::GoToDefinition {
                        symbol: "missing".to_owned(),
                        language: "rust".to_owned(),
                        origin_path: Some(origin_path.clone()),
                        origin_line: 0,
                        origin_col: 0,
                        anchor: None,
                    },
                },
                window,
                cx,
            );
        });
        origin
    });
    vcx.run_until_parked();
    assert!(wb.read_with(vcx, |wb, _| matches!(
        wb.overlays().transient(),
        Some(TransientOverlayState::DefinitionNotFound(_))
    )));

    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::CursorJumped {
                    item_id: origin.item_id,
                    file_path: Some(origin_path.clone()),
                    line: 0,
                    column: 0,
                    forced: false,
                },
                window,
                cx,
            );
        });
    });
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
}

/// R4 overlay policy gate: Mouse Back/Forward must NOT navigate while a modal dialog
/// is open — the modal retains control and the document underneath never changes.
#[gpui::test]
fn mouse_navigation_button_is_consumed_while_modal_is_open(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let path = PathBuf::from("/tmp/wave2b-modal-gate.rs");
    let item = vcx.update(|window, cx| {
        let item = item(&path, 1, 1, cx);
        wb.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, item.clone().into_any(), true, cx)
                .expect("open modal gate fixture");
            for (line, column) in [(2, 4), (5, 2)] {
                wb.handle_item_event(
                    PaneItemEvent::CursorJumped {
                        item_id: item.item_id,
                        file_path: Some(path.clone()),
                        line,
                        column,
                        forced: true,
                    },
                    window,
                    cx,
                );
            }
            // Open a modal dialog on top of the document.
            wb.open_modal(
                ModalDialogState::UnsavedChanges(UnsavedChangesModal {
                    scope: CloseTargetScope::Window,
                    target_pane_tab: None,
                    dirty_count: 1,
                    summary: "Save?".into(),
                }),
                cx,
            );
            assert!(wb.overlays().has_modal());
        });
        item
    });
    vcx.run_until_parked();

    let history_len = wb.read_with(vcx, |wb, _| wb.navigation_history().len());
    let history_cursor = wb.read_with(vcx, |wb, _| {
        wb.navigation_history()
            .current()
            .map(|spot| (spot.line, spot.column))
    });
    let commands_before = item
        .state
        .lock()
        .expect("mock state")
        .received_commands
        .len();

    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            // Mouse Back while modal is open: consumed, no navigation.
            assert!(!wb.handle_mouse_navigation_button(NavigationDirection::Back, window, cx,));
            assert!(wb.overlays().has_modal(), "modal must stay open");
            // Mouse Forward while modal is open: also consumed.
            assert!(!wb.handle_mouse_navigation_button(NavigationDirection::Forward, window, cx,));
            assert!(wb.overlays().has_modal(), "modal must stay open");
        });
    });
    vcx.run_until_parked();

    assert_eq!(
        wb.read_with(vcx, |wb, _| wb.navigation_history().len()),
        history_len,
        "modal gate must not mutate navigation history"
    );
    assert_eq!(
        wb.read_with(vcx, |wb, _| wb
            .navigation_history()
            .current()
            .map(|spot| (spot.line, spot.column))),
        history_cursor,
        "modal gate must not move the history cursor"
    );
    assert_eq!(
        item.state
            .lock()
            .expect("mock state")
            .received_commands
            .len(),
        commands_before,
        "modal gate must not dispatch jump commands to the document underneath"
    );
}

/// R4 overlay policy gate: Mouse Back/Forward dismisses an interactive transient
/// overlay (ContextMenu) cleanly WITHOUT navigating underneath it.
#[gpui::test]
fn mouse_navigation_button_dismisses_interactive_transient_without_navigating(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let path = PathBuf::from("/tmp/wave2b-transient-gate.rs");
    let item = vcx.update(|window, cx| {
        let item = item(&path, 1, 1, cx);
        wb.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, item.clone().into_any(), true, cx)
                .expect("open transient gate fixture");
            for (line, column) in [(2, 4), (5, 2)] {
                wb.handle_item_event(
                    PaneItemEvent::CursorJumped {
                        item_id: item.item_id,
                        file_path: Some(path.clone()),
                        line,
                        column,
                        forced: true,
                    },
                    window,
                    cx,
                );
            }
            // Open an interactive transient overlay (context menu).
            assert!(wb.open_transient(
                TransientOverlayState::ContextMenu(ContextMenuOverlay {
                    title: Some("Test Menu".into()),
                    anchor_x: 100.0,
                    anchor_y: 100.0,
                    items: vec![OverlayMenuEntry {
                        id: "test-action".into(),
                        label: "Test Action".into(),
                        shortcut: None,
                        disabled: false,
                        danger: false,
                        command: None,
                    }],
                }),
                cx,
            ));
            assert!(wb.overlays().has_transient());
        });
        item
    });
    vcx.run_until_parked();

    let history_len = wb.read_with(vcx, |wb, _| wb.navigation_history().len());
    let history_cursor = wb.read_with(vcx, |wb, _| {
        wb.navigation_history()
            .current()
            .map(|spot| (spot.line, spot.column))
    });
    let commands_before = item
        .state
        .lock()
        .expect("mock state")
        .received_commands
        .len();

    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            // Mouse Back while context menu is open: dismiss menu, do NOT navigate.
            assert!(!wb.handle_mouse_navigation_button(NavigationDirection::Back, window, cx,));
            assert!(
                wb.overlays().transient().is_none(),
                "interactive transient must be dismissed"
            );
        });
    });
    vcx.run_until_parked();

    assert_eq!(
        wb.read_with(vcx, |wb, _| wb.navigation_history().len()),
        history_len,
        "transient gate must not mutate navigation history"
    );
    assert_eq!(
        wb.read_with(vcx, |wb, _| wb
            .navigation_history()
            .current()
            .map(|spot| (spot.line, spot.column))),
        history_cursor,
        "transient gate must not move the history cursor"
    );
    assert_eq!(
        item.state
            .lock()
            .expect("mock state")
            .received_commands
            .len(),
        commands_before,
        "transient gate must not dispatch jump commands underneath the menu"
    );

    // After the menu is dismissed, the next Mouse Back navigates normally.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            assert!(wb.handle_mouse_navigation_button(NavigationDirection::Back, window, cx,));
        });
    });
    vcx.run_until_parked();
    assert!(
        item.state
            .lock()
            .expect("mock state")
            .received_commands
            .len()
            > commands_before,
        "after dismissing the transient, navigation must work normally"
    );
}

/// R4 overlay policy gate: Mouse Back/Forward dismisses a passive `DefinitionNotFound`
/// bubble AND still navigates — the bubble is non-interactive so back/forward is the
/// natural next action.
#[gpui::test]
fn mouse_navigation_button_dismisses_definition_not_found_and_navigates(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("tempdir");
    let root = normalize_workspace_path(temp.path());
    let origin_path = root.join("origin.rs");
    fs::write(&origin_path, "fn caller() {}\n").expect("write origin");
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let origin = vcx.update(|window, cx| {
        let origin = item(&origin_path, 1, 1, cx);
        wb.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(EmptyRoot(root.clone())), cx);
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, origin.clone().into_any(), true, cx)
                .expect("open not-found gate fixture");
            // Build some navigation history first.
            for (line, column) in [(2, 4), (5, 2)] {
                wb.handle_item_event(
                    PaneItemEvent::CursorJumped {
                        item_id: origin.item_id,
                        file_path: Some(origin_path.clone()),
                        line,
                        column,
                        forced: true,
                    },
                    window,
                    cx,
                );
            }
            // Trigger a not-found bubble via symbol navigation.
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: SymbolNavigationRequest::GoToDefinition {
                        symbol: "missing".to_owned(),
                        language: "rust".to_owned(),
                        origin_path: Some(origin_path.clone()),
                        origin_line: 0,
                        origin_col: 0,
                        anchor: None,
                    },
                },
                window,
                cx,
            );
        });
        origin
    });
    vcx.run_until_parked();
    assert!(wb.read_with(vcx, |wb, _| matches!(
        wb.overlays().transient(),
        Some(TransientOverlayState::DefinitionNotFound(_))
    )));

    let history_len = wb.read_with(vcx, |wb, _| wb.navigation_history().len());
    let commands_before = origin
        .state
        .lock()
        .expect("mock state")
        .received_commands
        .len();

    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            // Mouse Back while not-found bubble is open: dismiss bubble AND navigate.
            assert!(wb.handle_mouse_navigation_button(NavigationDirection::Back, window, cx,));
            assert!(
                wb.overlays().transient().is_none(),
                "not-found bubble must be dismissed"
            );
        });
    });
    vcx.run_until_parked();

    assert!(
        origin
            .state
            .lock()
            .expect("mock state")
            .received_commands
            .len()
            > commands_before,
        "not-found dismissal must still execute the back navigation"
    );
    assert_eq!(
        wb.read_with(vcx, |wb, _| wb.navigation_history().len()),
        history_len,
        "back navigation must not insert a feedback entry"
    );
}
