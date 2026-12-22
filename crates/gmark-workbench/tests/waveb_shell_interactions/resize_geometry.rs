// @author kongweiguang

//! 无 Chrome 垂直拆分手柄对齐、外半区防抢焦点、点击序列与非有限宽度回归测试。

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

/// Pi-A2 回归 3：无 Chrome（NoopChromeSlot）下垂直拆分手柄中心 Y 与物理边界对齐（≤1.5px）。
#[gpui::test]
fn vertical_split_handle_aligns_with_physical_boundary_no_chrome(cx: &mut TestAppContext) {
    init_test_app(cx);
    // Workbench::new 默认使用 NoopChromeSlot：无标题栏、无状态栏。
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    vcx.simulate_resize(size(px(1000.0), px(800.0)));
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
            // 向下拆分 -> SplitAxis::Vertical（上下结构）。
            let _ = wb
                .split_focused(PaneSplitDirection::Down, false, None, window, cx)
                .expect("split down");
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 收集两个叶子的 debug selector。
    let leaf_selectors: Vec<&'static str> = wb.read_with(vcx, |w, _| {
        fn collect(node: &gmark_workbench::PaneNode, out: &mut Vec<String>) {
            match node {
                gmark_workbench::PaneNode::Leaf(id) => {
                    out.push(format!("wb-pane-leaf-{}", id.as_uuid()));
                }
                gmark_workbench::PaneNode::Split { first, second, .. } => {
                    collect(first, out);
                    collect(second, out);
                }
            }
        }
        let mut out = Vec::new();
        collect(w.pane_tree().root(), &mut out);
        out.into_iter()
            .map(|s| Box::leak(s.into_boxed_str()) as &'static str)
            .collect()
    });
    assert_eq!(leaf_selectors.len(), 2);

    let top_leaf = vcx.debug_bounds(leaf_selectors[0]).expect("top leaf");
    let bottom_leaf = vcx.debug_bounds(leaf_selectors[1]).expect("bottom leaf");
    let handle = vcx
        .debug_bounds("wb-pane-split-handle-root")
        .expect("vertical split handle");

    // 手柄中心 Y 应与「上叶子底边 + 下叶子顶边」的中点对齐（1px 分隔线居中）。
    let boundary_y = (f32::from(top_leaf.bottom()) + f32::from(bottom_leaf.top())) / 2.0;
    let handle_center_y = f32::from(handle.center().y);
    assert!(
        (handle_center_y - boundary_y).abs() <= 1.5,
        "handle center Y {handle_center_y} must align with physical boundary {boundary_y} within 1.5px (top.bottom={}, bottom.top={})",
        f32::from(top_leaf.bottom()),
        f32::from(bottom_leaf.top())
    );
}

/// Pi-A2 回归 4：多窗格外半区手柄拖拽不抢焦点（`.occlude()` 阻止穿透）。
#[gpui::test]
fn multi_pane_outer_half_handle_drag_does_not_steal_focus(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    vcx.simulate_resize(size(px(1200.0), px(800.0)));
    let left_pane = vcx.update(|window, cx| {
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
            let (p2, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
            let doc_b = MockDocData::new("b.md", "# B", None, false);
            let item_b = MockPaneItem::create(
                FormatId::MARKDOWN,
                DocumentCapabilities::markdown(),
                doc_b,
                "live",
                None,
                cx,
            );
            wb.open_item_in_pane(p2, item_b.into_any(), true, cx)
                .expect("open b");
            // 聚焦左窗格。
            let _ = wb.focus_pane(p1, window, cx);
            p1
        })
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(wb.read_with(vcx, |w, _| w.focused_pane_id()), left_pane);

    // 按下拆分手柄的右半区（+2px，进入未聚焦的右窗格一侧）并拖拽。
    let handle = vcx
        .debug_bounds("wb-pane-split-handle-root")
        .expect("split handle");
    let press = point(handle.center().x + px(2.0), handle.center().y);
    vcx.simulate_mouse_down(press, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let drag = point(press.x + px(30.0), press.y);
    vcx.simulate_mouse_move(drag, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(drag, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 焦点必须仍在左窗格，未被右窗格的 capture_any_mouse_down 抢走。
    assert_eq!(
        wb.read_with(vcx, |w, _| w.focused_pane_id()),
        left_pane,
        "focus must stay on left pane after dragging the right (outer) half of the split handle"
    );
}

/// Pi-A2 回归 5：完整 click1 -> click2 -> click3 序列（武装/重置/忽略）。
#[gpui::test]
fn full_click_sequence_arm_reset_ignore(cx: &mut TestAppContext) {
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
        sidebar.update(cx, |s, cx| s.set_width(500.0, cx));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");

    // Click 1（click_count=1）：down 武装拖拽，up 无位移结束 -> 不提交，宽度不变。
    vcx.simulate_event(MouseDownEvent {
        position: handle.center(),
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 1,
        first_mouse: false,
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        (sidebar.read_with(vcx, |s, _| s.width()) - 500.0).abs() < 0.01,
        "click 1 with no movement must not change width"
    );

    // Click 2（click_count=2）：重置为默认值 256，且不残留拖拽遮罩。
    vcx.simulate_event(MouseDownEvent {
        position: handle.center(),
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        (sidebar.read_with(vcx, |s, _| s.width()) - 256.0).abs() < 0.01,
        "click 2 must reset to default 256"
    );
    assert!(vcx.debug_bounds("wb-resize-drag-backdrop").is_none());

    // 恢复到 500 以验证 click 3 被忽略。
    vcx.update(|_window, cx| {
        sidebar.update(cx, |s, cx| s.set_width(500.0, cx));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // Click 3（click_count=3）：忽略（stop_propagation），不重置、不武装。
    vcx.simulate_event(MouseDownEvent {
        position: handle.center(),
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 3,
        first_mouse: false,
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        (sidebar.read_with(vcx, |s, _| s.width()) - 500.0).abs() < 0.01,
        "click 3 must be ignored (width stays 500, no reset)"
    );
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "click 3 must not leave a drag backdrop"
    );
}

/// Pi-A2 回归 6：停靠态拖拽进行中窗口缩放（仍停靠）时活动拖拽被取消、编辑区达标。
#[gpui::test]
fn window_resize_during_active_docked_drag_cancels_cleanly(cx: &mut TestAppContext) {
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
    vcx.simulate_resize(size(px(1800.0), px(800.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 开始左侧栏拖拽并移动，确认遮罩出现。
    let handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let target = point(handle.center().x + px(100.0), handle.center().y);
    vcx.simulate_mouse_move(target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "backdrop should be present during active drag"
    );

    // 窗口缩放到 1000x800（仍 >900px 断点，保持停靠态）。
    vcx.simulate_resize(size(px(1000.0), px(800.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 活动拖拽被生命周期校验取消：遮罩消失。
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "drag backdrop must be cleared when window resizes during active docked drag"
    );
    // 编辑区宽度仍满足 >= 399px（400px 最小值含 1px 容差）。
    let pane_container = vcx
        .debug_bounds("wb-pane-tree-container")
        .expect("pane container");
    assert!(
        f32::from(pane_container.size.width) >= 399.0,
        "editor width must stay >= 399 after window resize during drag, got {}",
        f32::from(pane_container.size.width)
    );
}

/// Pi-A2 回归 8：运行时 setter 传入 NaN 时保留既有宽度。
#[gpui::test]
fn runtime_setter_nan_preserves_existing_width(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (_wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    vcx.simulate_resize(size(px(1400.0), px(800.0)));

    // WorkspaceSidebarView::set_width：NaN 保留 700。
    let sidebar = vcx.update(|_window, cx| cx.new(WorkspaceSidebarView::new));
    vcx.update(|_window, cx| {
        sidebar.update(cx, |s, cx| {
            s.set_width(700.0, cx);
            assert!((s.width() - 700.0).abs() < 0.01);
            s.set_width(f32::NAN, cx);
            assert!(
                (s.width() - 700.0).abs() < 0.01,
                "WorkspaceSidebarView::set_width(NAN) must preserve existing width 700, got {}",
                s.width()
            );
            s.set_width(f32::INFINITY, cx);
            assert!(
                (s.width() - 700.0).abs() < 0.01,
                "WorkspaceSidebarView::set_width(INFINITY) must preserve existing width 700, got {}",
                s.width()
            );
        });
    });

    // OutlineSidebarState::set_width：NaN 保留 600。
    let mut outline_state = gmark_workbench::workspace::OutlineSidebarState::default();
    outline_state.set_width(600.0);
    assert!((outline_state.width - 600.0).abs() < 0.01);
    outline_state.set_width(f32::NAN);
    assert!(
        (outline_state.width - 600.0).abs() < 0.01,
        "OutlineSidebarState::set_width(NAN) must preserve existing width 600, got {}",
        outline_state.width
    );
    outline_state.set_width(f32::NEG_INFINITY);
    assert!(
        (outline_state.width - 600.0).abs() < 0.01,
        "OutlineSidebarState::set_width(NEG_INFINITY) must preserve existing width 600, got {}",
        outline_state.width
    );
}
