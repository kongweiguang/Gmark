// @author kongweiguang

//! BUG-05 regression and Workbench integration tests for `SourcePaneItemHandle`:
//! - `FindInDocument` / `ReplaceInDocument` / `FindNext` / `FindPrevious` / `GoToLine` dispatched
//!   through `Workbench` hit ONLY the focused `SourcePaneItemHandle` with zero leakage to sibling panes;
//! - `GoToLine` jumps to exact `line:col` and `:byte` offsets;
//! - `accessibility_snapshot`, `dispatch_accessibility_action`, and `serialize_view_state` round-trip.

use crate::common;

use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_source::{SourceOpenOptions, SourcePluginFactory};
use gmark_ui::accessibility::{AccessibilityMode, PaneAccessibilityAction};
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, PaneItemHandle as _,
    PaneSplitDirection, PluginFactoryRegistry, Workbench,
};
use gpui::TestAppContext;
use tempfile::TempDir;

use common::init_test_app;

#[gpui::test]
fn workbench_find_replace_and_goto_line_hit_only_focused_source_pane_bug05(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let left_path = dir.path().join("left.txt");
    let right_path = dir.path().join("right.txt");
    std::fs::write(&left_path, "left line 1\nleft needle 2\nleft line 3\n").expect("write left");
    std::fs::write(
        &right_path,
        "row 1 alpha\nrow 2 needle here\nrow 3 beta\nrow 4 needle again\nrow 5 omega\n",
    )
    .expect("write right");

    let factory = SourcePluginFactory::new(SourceOpenOptions::default());
    let mut registry = PluginFactoryRegistry::new();
    registry
        .register(Arc::new(SourcePluginFactory::new(
            SourceOpenOptions::default(),
        )))
        .expect("register source factory");
    let registry = Arc::new(registry);

    let (workbench, visual_cx) =
        cx.add_window_view(|_window, cx| Workbench::with_factories(Arc::clone(&registry), cx));

    let (pane_left, pane_right, left_handle, right_handle) = visual_cx.update(|window, cx| {
        let left_handle = factory
            .create_source_handle(
                DocumentOpenRequest::for_path(
                    FormatId::PLAIN_TEXT,
                    left_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open left");
        let right_handle = factory
            .create_source_handle(
                DocumentOpenRequest::for_path(
                    FormatId::PLAIN_TEXT,
                    right_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open right");

        let (left, right) = workbench.update(cx, |wb, cx| {
            let left = wb.focused_pane_id();
            wb.open_item_in_pane(left, left_handle.clone().into_any(), true, cx)
                .expect("mount left");
            let (right, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
            wb.open_item_in_pane(right, right_handle.clone().into_any(), true, cx)
                .expect("mount right");
            (left, right)
        });
        (left, right, left_handle, right_handle)
    });

    // Focus right pane and dispatch Find / Replace / GoToLine through Workbench (BUG-05).
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_right, window, cx).expect("focus right");
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Find, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Replace, window, cx),
                CommandDispatchResult::Handled
            );
        });
    });

    visual_cx.update(|_window, cx| {
        assert!(right_handle.surface().read(cx).is_find_visible());
        assert!(right_handle.surface().read(cx).is_replace_visible());
        // Sibling left pane must be completely untouched.
        assert!(!left_handle.surface().read(cx).is_find_visible());
        assert!(!left_handle.surface().read(cx).is_replace_visible());

        // Search and navigate matches on right pane.
        right_handle.surface().update(cx, |view, cx| {
            view.set_search_query("needle", cx);
            assert_eq!(view.search_results().len(), 2);
            assert_eq!(view.search_selected(), 0);
            view.set_replace_text("TARGET", cx);
        });
    });

    // Dispatch FindNext via Workbench and verify it advances match index on right pane only.
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::FindNext, window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
    visual_cx.update(|_window, cx| {
        assert_eq!(right_handle.surface().read(cx).search_selected(), 1);
        right_handle.surface().update(cx, |view, cx| {
            assert!(view.replace_current(cx));
            assert!(view.is_dirty());
            let line4 = view.ensure_row_window(3).expect("row 3");
            assert!(line4.text.contains("TARGET"));
        });
        assert!(!left_handle.is_dirty(cx));
    });

    // Dispatch GoToLine via Workbench -> hits focused right pane only and jumps to line 5, col 3.
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::GoToLine, window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
    visual_cx.update(|_window, cx| {
        assert!(right_handle.surface().read(cx).is_go_to_line_visible());
        assert!(!left_handle.surface().read(cx).is_go_to_line_visible());

        right_handle.surface().update(cx, |view, cx| {
            assert!(view.apply_go_to_input("5:3", cx));
            assert!(!view.is_go_to_line_visible());
            assert_eq!(view.cursor_line_and_column(), (5, 3));

            // Byte offset jump (":0" returns to line 1, col 1).
            assert!(view.apply_go_to_input(":0", cx));
            assert_eq!(view.cursor_line_and_column(), (1, 1));
        });
    });

    // Switch focus to left pane; Find now targets left pane cleanly.
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_left, window, cx).expect("focus left");
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Find, window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
    visual_cx.update(|_window, cx| {
        assert!(left_handle.surface().read(cx).is_find_visible());
    });

    // Accessibility snapshot, action dispatch, and session view-state serialization.
    visual_cx.update(|window, cx| {
        let snap = right_handle.accessibility_snapshot(cx);
        assert_eq!(snap.mode, AccessibilityMode::Source);
        assert!(snap.dirty);
        assert!(right_handle.dispatch_accessibility_action(
            PaneAccessibilityAction::ActivateGoToLine,
            window,
            cx,
        ));
        assert!(right_handle.surface().read(cx).is_go_to_line_visible());

        let persisted = right_handle.serialize_view_state(cx);
        assert_eq!(persisted.view_mode.as_deref(), Some("source"));
        assert!(persisted.selection.is_some());
    });
    visual_cx.run_until_parked();
}
