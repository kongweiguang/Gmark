// @author kongweiguang

//! Regression tests for the three kinds of resize-handle drags, editor-area minimum-width protection, and precise double-click reset.

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_workbench::{
    PaneSplitDirection, Workbench,
    chrome::StandardChromeSlot,
    workspace::{WorkspaceSidebarSlot, WorkspaceSidebarView},
};
use gpui::{
    AppContext as _, Modifiers, MouseButton, MouseDownEvent, TestAppContext, point, px, size,
};

use super::common::{MockDocData, MockPaneItem, init_test_app};

#[gpui::test]
fn three_resize_handles_adjust_sidebars_and_split_ratio(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(true, 240.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(1200.0), px(800.0)));
    vcx.update(|window, cx| {
        let doc_a = MockDocData::new("a.md", "# A", None, false);
        let doc_b = MockDocData::new("b.md", "# B", None, false);
        let item_a = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc_a,
            "live",
            None,
            cx,
        );
        let item_b = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc_b,
            "live",
            None,
            cx,
        );
        wb.update(cx, |wb, cx| {
            let p1 = wb.focused_pane_id();
            wb.open_item_in_pane(p1, item_a.into_any(), true, cx)
                .expect("open a");
            let (p2, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split");
            wb.open_item_in_pane(p2, item_b.into_any(), true, cx)
                .expect("open b");
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 1. Drag-resize the left workspace sidebar.
    let ws_before = sidebar.read_with(vcx, |s, _| s.width());
    let ws_handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws resize handle");
    vcx.simulate_mouse_down(ws_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_move(
        point(ws_handle.center().x + px(40.0), ws_handle.center().y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        point(ws_handle.center().x + px(40.0), ws_handle.center().y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(sidebar.read_with(vcx, |s, _| s.width()) > ws_before + 20.0);

    // 2. Drag-resize the right document-navigation sidebar (dragging left widens it).
    let doc_before = wb.read_with(vcx, |w, cx| {
        w.serialize_session(cx)
            .document_sidebar_width
            .unwrap_or(0.0)
    });
    let doc_handle = vcx
        .debug_bounds("wb-document-sidebar-resize-handle")
        .expect("doc sidebar resize handle");
    vcx.simulate_mouse_down(doc_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_move(
        point(doc_handle.center().x - px(45.0), doc_handle.center().y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        point(doc_handle.center().x - px(45.0), doc_handle.center().y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let doc_after = wb.read_with(vcx, |w, cx| {
        w.serialize_session(cx)
            .document_sidebar_width
            .unwrap_or(0.0)
    });
    assert!(doc_after > doc_before + 20.0);

    // 3. Drag-resize the multi-pane split line ratio.
    let split_handle = vcx
        .debug_bounds("wb-pane-split-handle-root")
        .expect("pane split resize handle");
    vcx.simulate_mouse_down(split_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_move(
        point(split_handle.center().x + px(90.0), split_handle.center().y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        point(split_handle.center().x + px(90.0), split_handle.center().y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let ratio = wb.read_with(vcx, |w, _| match w.pane_tree().root() {
        gmark_workbench::PaneNode::Split { ratio, .. } => *ratio,
        _ => panic!("expected split root"),
    });
    assert!(
        ratio > 0.55,
        "split ratio should increase after dragging right, got {ratio}"
    );
}

/// Phase B/C1: in wide windows, starting a drag from the handle's outer half (editor side) is not occluded by the pane container,
/// the committed persisted preference matches the rendered width after the drag, and the editor area's 400px minimum width is always protected.
#[gpui::test]
fn wide_drag_respects_editor_minimum_and_outer_handle_half_is_not_occluded(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(true, 248.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(1800.0), px(800.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 1. Press at +2px outside the left sidebar boundary (inside the editor-side 4px half of the 8px handle), proving it is not occluded.
    let ws_sidebar_bounds = vcx
        .debug_bounds("wb-workspace-sidebar")
        .expect("ws sidebar");
    let drag_start = point(
        ws_sidebar_bounds.right() + px(2.0),
        ws_sidebar_bounds.center().y,
    );
    vcx.simulate_mouse_down(drag_start, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "drag backdrop must appear when pressing the outer editor-side half of the handle"
    );

    // Drag right 500px so the left sidebar exceeds 700px, then release to commit.
    let drag_target = point(drag_start.x + px(500.0), drag_start.y);
    vcx.simulate_mouse_move(drag_target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(drag_target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let persisted_ws = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        persisted_ws >= 700.0,
        "persisted workspace width should be >= 700, got {persisted_ws}"
    );
    let rendered_ws = vcx
        .debug_bounds("wb-workspace-sidebar")
        .expect("ws sidebar after drag");
    assert!(
        (f32::from(rendered_ws.size.width) - persisted_ws).abs() <= 1.0,
        "rendered width {} should match persisted {persisted_ws}",
        f32::from(rendered_ws.size.width)
    );

    // 2. Drag the right document sidebar leftward beyond 600px; the editor area stays >= 399px (400px minimum with 1px tolerance).
    let doc_handle = vcx
        .debug_bounds("wb-document-sidebar-resize-handle")
        .expect("doc handle");
    vcx.simulate_mouse_down(doc_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let doc_target = point(doc_handle.center().x - px(400.0), doc_handle.center().y);
    vcx.simulate_mouse_move(doc_target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(doc_target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let persisted_doc = wb.read_with(vcx, |w, cx| {
        w.serialize_session(cx)
            .document_sidebar_width
            .unwrap_or(0.0)
    });
    assert!(
        persisted_doc >= 600.0,
        "persisted document width should be >= 600, got {persisted_doc}"
    );
    let pane_container = vcx
        .debug_bounds("wb-pane-tree-container")
        .expect("pane container");
    assert!(
        f32::from(pane_container.size.width) >= 399.0,
        "editor width should stay >= 399 (400px min, 1px tolerance), got {}",
        f32::from(pane_container.size.width)
    );

    // 3. Extreme drag: drag the left sidebar handle off-screen; the editor area width never drops below 399px.
    let ws_handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_mouse_down(ws_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let extreme = point(px(10_000.0), ws_handle.center().y);
    vcx.simulate_mouse_move(extreme, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(extreme, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let pane_after = vcx
        .debug_bounds("wb-pane-tree-container")
        .expect("pane container after extreme drag");
    assert!(
        f32::from(pane_after.size.width) >= 399.0,
        "editor minimum must hold at extreme drag, got {}",
        f32::from(pane_after.size.width)
    );
}

/// Phase B: double-click reset precision -- sidebars return to their defaults, and a split line resets only its own node without affecting siblings.
#[gpui::test]
fn double_click_resets_sidebars_and_targeted_split_only(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(true, 248.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(2400.0), px(800.0)));

    // First drag both sidebars away from their defaults.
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
                .expect("split 1");
            let _ = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split 2");
        });
        sidebar.update(cx, |s, cx| s.set_width(500.0, cx));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 1. Double-click the left sidebar handle -> back to the default 256px, leaving no drag backdrop behind.
    let ws_handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_event(MouseDownEvent {
        position: ws_handle.center(),
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let ws_after = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        (ws_after - 256.0).abs() < 0.01,
        "double-click should reset workspace sidebar to 256, got {ws_after}"
    );
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "no drag backdrop should remain after double-click reset"
    );

    // 2. Double-click the right sidebar handle -> back to the default 248px.
    let doc_handle = vcx
        .debug_bounds("wb-document-sidebar-resize-handle")
        .expect("doc handle");
    vcx.simulate_event(MouseDownEvent {
        position: doc_handle.center(),
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let doc_after = wb.read_with(vcx, |w, cx| {
        w.serialize_session(cx)
            .document_sidebar_width
            .unwrap_or(0.0)
    });
    assert!(
        (doc_after - 248.0).abs() < 0.01,
        "double-click should reset document sidebar to 248, got {doc_after}"
    );
    assert!(vcx.debug_bounds("wb-resize-drag-backdrop").is_none());

    // 3. Three-pane tree: first drag both the root split and the nested split away from 0.5, then double-click the root handle -- only the root resets.
    // Root split handle: wb-pane-split-handle-root; nested split handle (the root's second child node): wb-pane-split-handle-1.
    let root_handle = vcx
        .debug_bounds("wb-pane-split-handle-root")
        .expect("root split handle");
    vcx.simulate_mouse_down(root_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let root_drag = point(root_handle.center().x + px(120.0), root_handle.center().y);
    vcx.simulate_mouse_move(root_drag, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(root_drag, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let nested_handle = vcx
        .debug_bounds("wb-pane-split-handle-1")
        .expect("nested split handle");
    vcx.simulate_mouse_down(nested_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let nested_drag = point(
        nested_handle.center().x - px(80.0),
        nested_handle.center().y,
    );
    vcx.simulate_mouse_move(nested_drag, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(nested_drag, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let (root_before, nested_before) = wb.read_with(vcx, |w, _| {
        let root_ratio = match w.pane_tree().root() {
            gmark_workbench::PaneNode::Split { ratio, .. } => *ratio,
            _ => panic!("expected split root"),
        };
        let nested_ratio = match w.pane_tree().root() {
            gmark_workbench::PaneNode::Split { second, .. } => match second.as_ref() {
                gmark_workbench::PaneNode::Split { ratio, .. } => *ratio,
                _ => panic!("expected nested split"),
            },
            _ => panic!("expected split root"),
        };
        (root_ratio, nested_ratio)
    });
    assert!(
        (root_before - 0.5).abs() > 0.01,
        "root ratio should have been dragged away from 0.5, got {root_before}"
    );
    assert!(
        (nested_before - 0.5).abs() > 0.01,
        "nested ratio should have been dragged away from 0.5, got {nested_before}"
    );

    // Double-clicking the root split handle: only the root resets to 0.5; the nested split keeps its ratio.
    let root_handle2 = vcx
        .debug_bounds("wb-pane-split-handle-root")
        .expect("root split handle again");
    vcx.simulate_event(MouseDownEvent {
        position: root_handle2.center(),
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let (root_after, nested_after) = wb.read_with(vcx, |w, _| {
        let root_ratio = match w.pane_tree().root() {
            gmark_workbench::PaneNode::Split { ratio, .. } => *ratio,
            _ => panic!("expected split root"),
        };
        let nested_ratio = match w.pane_tree().root() {
            gmark_workbench::PaneNode::Split { second, .. } => match second.as_ref() {
                gmark_workbench::PaneNode::Split { ratio, .. } => *ratio,
                _ => panic!("expected nested split"),
            },
            _ => panic!("expected split root"),
        };
        (root_ratio, nested_ratio)
    });
    assert!(
        (root_after - 0.5).abs() < 0.001,
        "double-click should reset only the root split to 0.5, got {root_after}"
    );
    assert!(
        (nested_after - nested_before).abs() < 0.001,
        "sibling nested split must keep its ratio {nested_before}, got {nested_after}"
    );
    assert!(vcx.debug_bounds("wb-resize-drag-backdrop").is_none());
}
