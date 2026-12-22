// @author kongweiguang

//! 三类调宽手柄拖拽、编辑区最小宽度保护与双击精准重置回归测试。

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

    // 1. 左侧工作区侧栏拖拽调宽。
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

    // 2. 右侧文档导航侧栏拖拽调宽（向左拖变宽）。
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

    // 3. 多窗格拆分线拖拽调比。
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

/// Phase B/C1: 宽窗下从调宽手柄外侧（编辑器侧）半区发起拖拽不被 pane 容器遮挡，
/// 拖拽提交后持久化偏好与渲染宽度一致，且编辑区 400px 最小宽度始终受保护。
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

    // 1. 从左侧栏边界外侧 +2px（8px 手柄的编辑器侧 4px 半区内）按下，证明未被遮挡。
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

    // 向右拖拽 500px，使左侧栏超过 700px 后松手提交。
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

    // 2. 右侧文档栏向左拖拽使其超过 600px，编辑区保持 >= 399px（400px 最小值含 1px 容差）。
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

    // 3. 极限拖拽：把左侧栏手柄拖到屏幕外，编辑区宽度绝不跌破 399px。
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

/// Phase B: 双击调宽手柄精准重置——侧栏回到默认值、拆分线只重置当前节点不波及兄弟节点。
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

    // 先把两个侧栏拖离默认值。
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

    // 1. 双击左侧栏手柄 -> 回到默认 256px，且不残留拖拽遮罩。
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

    // 2. 双击右侧栏手柄 -> 回到默认 248px。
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

    // 3. 三窗格树：先把根拆分和嵌套拆分都拖离 0.5，再双击根手柄，仅根重置。
    // 根拆分柄：wb-pane-split-handle-root；嵌套拆分柄（根的 second 子节点）：wb-pane-split-handle-1。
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

    // 双击根拆分柄：仅根重置为 0.5，嵌套拆分保持原比例。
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
