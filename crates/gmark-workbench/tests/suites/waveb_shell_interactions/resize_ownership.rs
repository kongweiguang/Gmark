// @author kongweiguang

//! Regression tests for window-level drag ownership, lost-button cancellation (`dragging: false`), direct commit of release-point coordinates, and first-frame unmeasured splits.

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_ui::resize_drag::ResizeDragCoordinator;
use gmark_workbench::{
    PaneSplitDirection, Workbench,
    chrome::StandardChromeSlot,
    workspace::{WorkspaceSidebarSlot, WorkspaceSidebarView},
};
use gpui::{
    AppContext as _, Modifiers, MouseButton, MouseMoveEvent, TestAppContext, point, px, size,
};

use super::common::{MockDocData, MockPaneItem, init_test_app};

/// When a keyless `MouseMoveEvent` arrives mid sidebar drag, the drag must be canceled without overwriting the preferred width.
#[gpui::test]
fn buttonless_mouse_move_cancels_active_workbench_drag_without_commit(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (_wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(false, 248.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(1400.0), px(800.0)));
    vcx.update(|_window, cx| {
        sidebar.update(cx, |s, cx| s.set_width(300.0, cx));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let ws_before = sidebar.read_with(vcx, |s, _| s.width());
    let handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let moved = point(handle.center().x + px(140.0), handle.center().y);
    vcx.simulate_mouse_move(moved, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("wb-resize-drag-backdrop").is_some());

    // Simulates the keyless movement produced when the user releases the button outside the window and then re-enters it.
    vcx.simulate_event(MouseMoveEvent {
        position: moved,
        pressed_button: None,
        modifiers: Modifiers::none(),
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "buttonless move must cancel active workbench drag"
    );
    let ws_after = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        (ws_after - ws_before).abs() < 0.01,
        "cancelled drag must not commit preview width: before={ws_before} after={ws_after}"
    );
}

/// When a fast drag receives `mouse_up` directly (skipping intermediate `mouse_move` events), the release-point coordinates must still be applied and committed.
#[gpui::test]
fn mouse_up_applies_final_position_without_intermediate_move(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (_wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(false, 248.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(1400.0), px(800.0)));
    vcx.update(|_window, cx| {
        sidebar.update(cx, |s, cx| s.set_width(300.0, cx));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    let release = point(handle.center().x + px(120.0), handle.center().y);
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(release, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let ws_after = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        (ws_after - 420.0).abs() <= 2.0,
        "mouse_up must apply final coordinate directly, got {ws_after}"
    );
}

/// When an external resize transaction in the same window takes over the `ResizeDragCoordinator`, the workbench's active drag must cancel in sync.
#[gpui::test]
fn external_coordinator_owner_cancels_active_workbench_drag(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (_wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(false, 248.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let _sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(1400.0), px(800.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("wb-resize-drag-backdrop").is_some());

    vcx.update(|window, cx| {
        let window_id = window.window_handle().window_id();
        let token = ResizeDragCoordinator::begin(window, cx, |_| {});
        assert!(ResizeDragCoordinator::end(window_id, token, cx));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "workbench drag must cancel when another owner acquires the coordinator"
    );
}

/// When a drag starts on the very first paint after splitting, it must not self-cancel due to the initial-state change of `last_pane_tree_bounds`.
#[gpui::test]
fn first_frame_pane_split_drag_succeeds_without_self_cancel(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    vcx.simulate_resize(size(px(1200.0), px(700.0)));
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            let doc_a = MockDocData::new("a.md", "# A", None, false);
            let item_a = MockPaneItem::create(
                FormatId::MARKDOWN,
                DocumentCapabilities::markdown(),
                doc_a,
                "live",
                None,
                cx,
            );
            let p1 = wb.focused_pane_id();
            wb.open_item_in_pane(p1, item_a.into_any(), true, cx)
                .expect("open a");
            let _ = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
        });
    });
    // Start the drag immediately after a single paint.
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let split_handle = vcx
        .debug_bounds("wb-pane-split-handle-root")
        .expect("split handle");
    vcx.simulate_mouse_down(split_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "first-frame split drag must remain active"
    );
    let moved = point(split_handle.center().x + px(90.0), split_handle.center().y);
    vcx.simulate_mouse_move(moved, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(moved, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let ratio = wb.read_with(vcx, |w, _| match w.pane_tree().root() {
        gmark_workbench::PaneNode::Split { ratio, .. } => *ratio,
        _ => panic!("expected split root"),
    });
    assert!(
        ratio > 0.54,
        "first-frame split drag should update ratio, got {ratio}"
    );
}
