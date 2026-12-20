// @author kongweiguang

//! Wave 2B Workbench navigation-history integration tests.

mod common;

use std::path::{Path, PathBuf};

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_workbench::{
    DocumentCommand, PaneItemEvent, StatusBarContribution, Workbench,
    workspace::sync_pane_tree_path_renamed,
};
use gpui::{App, TestAppContext};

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
