// @author kongweiguang

//! Wave 4B regressions for workbench-wide code-reading key contexts.

use crate::common;

use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_ui::actions::{CODE_READING_KEY_CONTEXT, NextTab, OpenFolder, PreviousTab};
use gmark_workbench::{
    DocumentCommand, Workbench,
    chrome::ShellChromeAction,
    workspace::{WorkspaceSidebarSlot, WorkspaceSidebarTab, WorkspaceSidebarView},
};
use gpui::{App, AppContext as _, Focusable, TestAppContext};

use common::{MockDocData, MockPaneItem, init_test_app};

/// Creates a source-backed mock document at a stable path for navigation assertions.
fn item(path: &str, cx: &mut App) -> MockPaneItem {
    let path = PathBuf::from(path);
    let doc = MockDocData::new("context.rs", "fn target() {}\n", Some(path), false);
    MockPaneItem::create(
        FormatId::PLAIN_TEXT,
        DocumentCapabilities::source_text(),
        doc,
        "source",
        None,
        cx,
    )
}

/// Returns the platform's conflicting tab keys and symbol-picker key for portable assertions.
fn platform_shortcut_keys() -> (&'static str, &'static str, &'static str) {
    if cfg!(target_os = "macos") {
        ("cmd-shift-[", "cmd-shift-]", "cmd-shift-o")
    } else {
        ("alt-left", "alt-right", "ctrl-shift-o")
    }
}

/// Verifies sidebar code navigation and preservation of empty-workspace global shortcuts.
#[gpui::test]
fn code_reading_keys_work_from_workspace_focus_without_stealing_empty_workspace_keys(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let (previous_tab_key, next_tab_key, symbol_picker_key) = platform_shortcut_keys();
    let previous_tabs = Arc::new(AtomicUsize::new(0));
    let next_tabs = Arc::new(AtomicUsize::new(0));
    let open_folders = Arc::new(AtomicUsize::new(0));
    cx.update(|cx| {
        let previous = Arc::clone(&previous_tabs);
        cx.on_action(move |_: &PreviousTab, _| {
            previous.fetch_add(1, Ordering::SeqCst);
        });
        let next = Arc::clone(&next_tabs);
        cx.on_action(move |_: &NextTab, _| {
            next.fetch_add(1, Ordering::SeqCst);
        });
        let open = Arc::clone(&open_folders);
        cx.on_action(move |_: &OpenFolder, _| {
            open.fetch_add(1, Ordering::SeqCst);
        });
    });

    let mut sidebar_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let sidebar = cx.new(WorkspaceSidebarView::new);
        sidebar_out = Some(sidebar.clone());
        wb.set_workspace_slot(Box::new(WorkspaceSidebarSlot::new(sidebar, cx)), cx);
        wb
    });
    let sidebar = sidebar_out.expect("workspace sidebar");
    let shell_actions = Arc::new(Mutex::new(Vec::new()));
    let (first, second) = vcx.update(|_window, cx| {
        let first = item("/tmp/wave4b-context-a.rs", cx);
        let second = item("/tmp/wave4b-context-b.rs", cx);
        let recorded = Arc::clone(&shell_actions);
        wb.update(cx, |wb, cx| {
            wb.set_on_shell_action(Arc::new(move |action, _, _| {
                if let Ok(mut actions) = recorded.lock() {
                    actions.push(action);
                }
            }));
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, first.clone().into_any(), true, cx)
                .expect("open first document");
            wb.open_item_in_pane(pane, second.clone().into_any(), true, cx)
                .expect("open second document");
        });
        (first, second)
    });

    // F12, Shift+F12 and Alt+Z must remain code-reading commands while the file tree owns focus.
    for (keys, expected) in [
        ("f12", DocumentCommand::GoToDefinition),
        ("shift-f12", DocumentCommand::FindUsages),
        ("alt-z", DocumentCommand::ToggleSoftWrap),
    ] {
        vcx.update(|window, cx| {
            let focus = sidebar.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            window.draw(cx).clear(cx);
        });
        vcx.simulate_keystrokes(keys);
        assert!(
            second
                .state
                .lock()
                .expect("mock state")
                .received_commands
                .contains(&expected),
            "{keys} must dispatch {expected:?} from workspace focus"
        );
    }

    // The platform symbol shortcut opens the symbol picker rather than global OpenFolder.
    vcx.update(|window, cx| {
        let focus = sidebar.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });
    vcx.simulate_keystrokes(symbol_picker_key);
    vcx.run_until_parked();
    assert!(
        shell_actions
            .lock()
            .expect("shell actions")
            .contains(&ShellChromeAction::OpenSymbolPicker)
    );
    assert_eq!(open_folders.load(Ordering::SeqCst), 0);

    // Alt+Left/Right navigate document history, not tabs, from the same non-editor focus.
    vcx.update(|window, cx| {
        let focus = sidebar.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });
    vcx.simulate_keystrokes("alt-left");
    assert_eq!(
        wb.read_with(vcx, |wb, cx| wb
            .focused_item()
            .and_then(|item| item.file_path(cx))),
        Some(PathBuf::from("/tmp/wave4b-context-a.rs"))
    );
    assert_eq!(previous_tabs.load(Ordering::SeqCst), 0);

    vcx.update(|window, cx| {
        let focus = sidebar.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });
    vcx.simulate_keystrokes("alt-right");
    assert_eq!(
        wb.read_with(vcx, |wb, cx| wb
            .focused_item()
            .and_then(|item| item.file_path(cx))),
        Some(PathBuf::from("/tmp/wave4b-context-b.rs"))
    );
    assert_eq!(next_tabs.load(Ordering::SeqCst), 0);
    let _ = first;

    // With no document, the existing global OpenFolder and tab shortcuts must remain intact.
    let (empty_wb, empty_vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    empty_vcx.update(|window, cx| {
        let focus = empty_wb.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });
    empty_vcx.simulate_keystrokes(symbol_picker_key);
    empty_vcx.simulate_keystrokes(previous_tab_key);
    empty_vcx.simulate_keystrokes(next_tab_key);
    assert_eq!(open_folders.load(Ordering::SeqCst), 1);
    assert_eq!(previous_tabs.load(Ordering::SeqCst), 1);
    assert_eq!(next_tabs.load(Ordering::SeqCst), 1);
}

/// Verifies unique code-reading keys cannot bubble out of a workspace text input.
#[gpui::test]
fn code_reading_context_does_not_leak_into_workspace_search_inputs(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (previous_tab_key, _, _) = platform_shortcut_keys();
    let previous_tabs = Arc::new(AtomicUsize::new(0));
    cx.update(|cx| {
        let previous = Arc::clone(&previous_tabs);
        cx.on_action(move |_: &PreviousTab, _| {
            previous.fetch_add(1, Ordering::SeqCst);
        });
    });
    let mut sidebar_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let sidebar = cx.new(WorkspaceSidebarView::new);
        sidebar_out = Some(sidebar.clone());
        wb.set_workspace_slot(Box::new(WorkspaceSidebarSlot::new(sidebar, cx)), cx);
        wb
    });
    let sidebar = sidebar_out.expect("workspace sidebar");
    let document = vcx.update(|_window, cx| {
        let document = item("/tmp/wave4b-input-context.rs", cx);
        wb.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(document.clone().into_any(), cx)
                .expect("open document");
        });
        sidebar.update(cx, |view, cx| {
            view.set_active_tab(WorkspaceSidebarTab::Search, cx);
        });
        document
    });

    vcx.update(|window, cx| {
        let focus = sidebar.read(cx).search_input().read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
        assert!(
            window
                .context_stack()
                .iter()
                .all(|context| !context.contains(CODE_READING_KEY_CONTEXT)),
            "text inputs must not inherit the workbench CodeReader context"
        );
    });
    vcx.simulate_keystrokes("f12");
    vcx.simulate_keystrokes(previous_tab_key);
    assert!(
        !document
            .state
            .lock()
            .expect("mock state")
            .received_commands
            .contains(&DocumentCommand::GoToDefinition)
    );
    assert_eq!(previous_tabs.load(Ordering::SeqCst), 1);
}
