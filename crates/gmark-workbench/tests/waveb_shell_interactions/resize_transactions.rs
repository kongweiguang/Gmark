// @author kongweiguang

//! 拖拽事务隔离、模态取消、嵌套 1:1 跟随、跨窗口 Escape 隔离与紧凑态拆分回归测试。

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_workbench::{
    InfoModal, ModalDialogState, PaneSplitDirection, Workbench,
    chrome::StandardChromeSlot,
    workspace::{WorkspaceSidebarSlot, WorkspaceSidebarView},
};
use gpui::{
    AppContext as _, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px, size,
};

use super::common::{MockDocData, MockPaneItem, init_test_app};

/// Pi-Fix-WB 回归 1：拖拽可见侧栏时，已关闭（Hidden）的对侧侧栏偏好宽度绝不被腐蚀。
///
/// 场景：右侧大纲偏好宽度设为 600px 但处于关闭态（effective=0），拖拽左侧栏从 256px
/// 到 420px 并松手。旧实现会在提交时把 `opposite_effective_width`（0）写回右侧偏好，
/// 被钳制为最小值 160px；修复后必须保持 600px 不变。
#[gpui::test]
fn hidden_opposite_sidebar_width_never_corrupted_when_dragging_visible_sidebar(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        // 右侧大纲：偏好宽度 600px，但处于关闭态（open=false）。
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(false, 600.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(1600.0), px(800.0)));
    vcx.update(|_window, cx| {
        sidebar.update(cx, |s, cx| s.set_width(256.0, cx));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 确认右侧偏好宽度确实是 600px（关闭态不影响持久化偏好）。
    let doc_before = wb.read_with(vcx, |w, cx| {
        w.serialize_session(cx)
            .document_sidebar_width
            .unwrap_or(0.0)
    });
    assert!(
        (doc_before - 600.0).abs() < 0.01,
        "document sidebar preferred width must be 600 before drag, got {doc_before}"
    );

    // 拖拽左侧栏从 256px 向右拖 164px 到 420px 并松手。
    let ws_handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws resize handle");
    vcx.simulate_mouse_down(ws_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let target = point(ws_handle.center().x + px(164.0), ws_handle.center().y);
    vcx.simulate_mouse_move(target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 左侧栏宽度确实变了（拖拽生效）。
    let ws_after = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        ws_after > 256.0 + 100.0,
        "workspace sidebar should have widened, got {ws_after}"
    );

    // 关键断言：右侧已关闭侧栏的偏好宽度必须仍为 600px，绝不能被覆盖为 160px。
    let doc_after = wb.read_with(vcx, |w, cx| {
        w.serialize_session(cx)
            .document_sidebar_width
            .unwrap_or(0.0)
    });
    assert!(
        (doc_after - 600.0).abs() < 0.01,
        "hidden document sidebar preferred width must stay 600 after dragging visible sidebar, got {doc_after}"
    );
}

/// Pi-Fix-WB 回归 2：侧栏手柄快速 down+up 且中间没有 draw 时，绝不残留陈旧拖拽。
///
/// 旧实现的侧栏手柄没有 `on_mouse_up`/`on_mouse_up_out`，快速点击时 down 武装拖拽、
/// up 在下一帧背景重绘前到达，导致拖拽状态残留。修复后 down+up 后 backdrop 必须为 None。
#[gpui::test]
fn sidebar_quick_down_up_without_draw_leaves_no_stale_drag(cx: &mut TestAppContext) {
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

    // 关键：mouse_down 后立即 mouse_up，中间绝不调用 draw。
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(handle.center(), MouseButton::Left, Modifiers::none());

    // 现在才 draw：backdrop 必须为 None（零陈旧拖拽）。
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "quick down+up without intervening draw must not leave a stale drag backdrop"
    );
}

/// Pi-Fix-WB 回归 3：拖拽进行中打开模态会同步取消拖拽，松手时绝不提交。
#[gpui::test]
fn modal_open_during_drag_cancels_synchronously_and_release_does_not_commit(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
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

    // 开始拖拽左侧栏并移动 +150px。
    let handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let moved = point(handle.center().x + px(150.0), handle.center().y);
    vcx.simulate_mouse_move(moved, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "backdrop should be active during drag"
    );

    // 拖拽进行中打开模态：必须同步取消拖拽。
    vcx.update(|_window, cx| {
        wb.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::Info(InfoModal {
                    title: "Test".into(),
                    body: "modal opened during drag".into(),
                    warning: false,
                }),
                cx,
            );
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "backdrop must be gone immediately after modal opens during drag"
    );

    // 此时松手：绝不能提交之前的预览值。
    vcx.simulate_mouse_up(moved, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let ws_after = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        (ws_after - ws_before).abs() < 0.01,
        "width must not commit after modal-cancelled drag: before={ws_before} after={ws_after}"
    );
}

/// Pi-Fix-WB 回归 4：侧栏拖拽嵌套窗格拆分时编辑区宽度 1:1 跟随（无符号错误/无累积漂移）。
///
/// 旧实现对 `last_pane_tree_bounds` 累加 delta 且 Workspace 方向符号错误，
/// 导致多次中间移动后渲染宽度与 `pane_tree_container_size` 严重偏离。
#[gpui::test]
fn sidebar_drag_with_nested_split_keeps_editor_width_one_to_one(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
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
    vcx.simulate_resize(size(px(1600.0), px(800.0)));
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
            // 打开 2 个水平窗格（根拆分 + 嵌套拆分）。
            let _ = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split 1");
            let _ = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split 2");
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 开始拖拽左侧栏，分 3 次中间移动共 +120px，每步验证渲染宽度与计算宽度一致。
    let handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let start_x = handle.center().x;
    for step in [40.0_f32, 80.0, 120.0] {
        let target = point(start_x + px(step), handle.center().y);
        vcx.simulate_mouse_move(target, MouseButton::Left, Modifiers::none());
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        // 渲染的 pane 容器宽度。
        let rendered = vcx
            .debug_bounds("wb-pane-tree-container")
            .expect("pane container");
        let rendered_w = f32::from(rendered.size.width);

        // 核心断言：渲染宽度必须 > 0 且随拖拽单调变化，不出现符号翻转或累积漂移。
        assert!(
            rendered_w > 1.0,
            "pane container width must stay positive at step {step}, got {rendered_w}"
        );

        // 验证渲染宽度与「内容宽度 - 左侧栏当前渲染宽度」一致（1:1 跟随，无漂移）。
        let ws_rendered = vcx
            .debug_bounds("wb-workspace-sidebar")
            .expect("ws sidebar during drag");
        let ws_rendered_w = f32::from(ws_rendered.size.width);
        let expected_pane_w = (1600.0_f32 - ws_rendered_w).max(1.0);
        assert!(
            (rendered_w - expected_pane_w).abs() <= 1.5,
            "pane container width {rendered_w} must match content({}) - sidebar({ws_rendered_w}) = {expected_pane_w} within 1.5px at step {step}",
            1600.0_f32
        );
    }

    // 松手提交。
    let final_target = point(start_x + px(120.0), handle.center().y);
    vcx.simulate_mouse_up(final_target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 提交后渲染宽度与持久化宽度一致（零 release jump）。
    let persisted_ws = _sidebar.read_with(vcx, |s, _| s.width());
    let rendered_ws = vcx
        .debug_bounds("wb-workspace-sidebar")
        .expect("ws sidebar after drag");
    assert!(
        (f32::from(rendered_ws.size.width) - persisted_ws).abs() <= 1.5,
        "rendered width {} must match persisted {persisted_ws} within 1.5px after release",
        f32::from(rendered_ws.size.width)
    );
}

/// Pi-Fix-WB 回归 5：Escape 拦截器限定到发起拖拽的窗口，跨窗口 Escape 绝不误取消。
#[gpui::test]
fn cross_window_escape_isolation(cx: &mut TestAppContext) {
    init_test_app(cx);

    // 创建两个独立窗口。
    let wb1_handle = cx.add_window(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(false, 248.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        wb
    });
    let wb2_handle = cx.add_window(|_window, cx| Workbench::new(cx));

    // 为两个窗口分别创建 VisualTestContext（各自持有克隆的 TestAppContext）。
    let cx_clone = cx.clone();
    let mut vcx1 = VisualTestContext::from_window(*wb1_handle, &cx_clone);
    let mut vcx2 = VisualTestContext::from_window(*wb2_handle, &cx_clone);

    vcx1.simulate_resize(size(px(1400.0), px(800.0)));
    vcx2.simulate_resize(size(px(1400.0), px(800.0)));
    vcx1.update(|window, cx| window.draw(cx).clear(cx));
    vcx2.update(|window, cx| window.draw(cx).clear(cx));

    // 在 wb1 中开始侧栏拖拽。
    let handle = vcx1
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle in wb1");
    vcx1.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx1.update(|window, cx| window.draw(cx).clear(cx));
    let moved = point(handle.center().x + px(80.0), handle.center().y);
    vcx1.simulate_mouse_move(moved, MouseButton::Left, Modifiers::none());
    vcx1.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx1.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "wb1 drag backdrop should be active"
    );

    // 在 wb2 中 dispatch Escape：wb1 的拖拽必须仍然活跃（跨窗口隔离）。
    cx.simulate_keystrokes(*wb2_handle, "escape");
    vcx1.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx1.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "wb1 drag must survive Escape dispatched in wb2 (cross-window isolation)"
    );

    // 在 wb1 中 dispatch Escape：wb1 的拖拽必须被取消。
    cx.simulate_keystrokes(*wb1_handle, "escape");
    vcx1.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx1.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "wb1 drag must be cancelled by Escape dispatched in wb1"
    );
}

/// Pi-Fix-WB 第三轮回归 1：紧凑窗口（<900px）内必须允许拖拽窗格拆分线。
///
/// 旧实现在 `validate_resize_drag_lifecycle` 中只要 `layout.is_compact` 就取消
/// PaneSplit 拖拽，导致紧凑窗口内拆分线完全无法拖拽。修复后仅在紧凑状态
/// 相对拖拽起点发生翻转时才取消。
#[gpui::test]
fn compact_window_pane_split_drag_succeeds(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    // 820px < 900px 紧凑断点。
    vcx.simulate_resize(size(px(820.0), px(700.0)));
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
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let ratio_before = wb.read_with(vcx, |w, _| match w.pane_tree().root() {
        gmark_workbench::PaneNode::Split { ratio, .. } => *ratio,
        _ => panic!("expected split root"),
    });

    // 在紧凑窗口内拖拽根拆分线 +80px。
    let handle = vcx
        .debug_bounds("wb-pane-split-handle-root")
        .expect("split handle in compact window");
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "backdrop must appear when starting split drag in compact window"
    );
    let target = point(handle.center().x + px(80.0), handle.center().y);
    vcx.simulate_mouse_move(target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "backdrop must persist during split drag move in compact window"
    );
    vcx.simulate_mouse_up(target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let ratio_after = wb.read_with(vcx, |w, _| match w.pane_tree().root() {
        gmark_workbench::PaneNode::Split { ratio, .. } => *ratio,
        _ => panic!("expected split root"),
    });
    assert!(
        (ratio_after - ratio_before).abs() > 0.01,
        "split ratio must change after dragging in compact window: before={ratio_before} after={ratio_after}"
    );
}

/// Pi-Fix-WB 第三轮回归 2：拖拽中关闭被压缩的对侧侧栏必须取消拖拽且不腐蚀偏好宽度。
///
/// 场景：1000x800 窗口，左右偏好 (700, 600) 被压缩为有效 (300, 300)。
/// 开始拖拽左侧栏、移动 -40px，然后中途关闭右侧文档侧栏，再松手。
/// 修复后：validate 检测到 opposite_docked变化 → 取消拖拽；
/// 序列化的 document_sidebar_width 必须仍为 600.0。
#[gpui::test]
fn hiding_compressed_opposite_sidebar_mid_drag_cancels_and_preserves_preference(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        // 右侧文档侧栏：打开状态，偏好宽度 600px。
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(true, 600.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let sidebar = sidebar_out.expect("sidebar");
    // 1000x800：内容宽度 1000，编辑区最小保留 400，双侧栏预算 600，
    // 偏好 (700, 600) 总和 1300 > 600 → 被压缩。
    vcx.simulate_resize(size(px(1000.0), px(800.0)));
    vcx.update(|_window, cx| {
        sidebar.update(cx, |s, cx| s.set_width(700.0, cx));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    //确认右侧偏好宽度是 600px。
    let doc_before = wb.read_with(vcx, |w, cx| {
        w.serialize_session(cx)
            .document_sidebar_width
            .unwrap_or(0.0)
    });
    assert!(
        (doc_before - 600.0).abs() < 0.01,
        "document sidebar preferred width must be 600 before drag, got {doc_before}"
    );

    // 开始拖拽左侧栏并向左移动 -40px（缩小左侧栏）。
    let handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let moved = point(handle.center().x - px(40.0), handle.center().y);
    vcx.simulate_mouse_move(moved, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "backdrop should be active during drag"
    );

    // 拖拽中途关闭右侧文档侧栏：替换 chrome slot 为关闭态（保留相同偏好宽度 600）。
    // set_chrome_slot 触发 notify → 下一帧 render 时 validate_resize_drag_lifecycle
    // 检测到 opposite_docked 从 true 变为 false → 同步取消拖拽。
    vcx.update(|_window, cx| {
        wb.update(cx, |wb, cx| {
            let weak_wb = cx.entity().downgrade();
            let chrome =
                StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(false, 600.0);
            wb.set_chrome_slot(Box::new(chrome), cx);
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 关键断言 1：渲染后拖拽必须已被同步取消（backdrop 消失），
    // 旧实现缺少 opposite_docked 变化检查，此处 backdrop 仍会残留。
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "backdrop must be gone immediately after opposite sidebar is closed mid-drag"
    );

    // 此时松手：拖拽已取消，finish_resize_drag 应为 no-op，绝不提交陈旧预览值。
    vcx.simulate_mouse_up(moved, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 关键断言 2：右侧文档侧栏的偏好宽度必须仍为 600px。
    // 旧实现会在松手时把陈旧的 opposite_effective_width（压缩值约 300）
    // 写入新插槽，将偏好从 600 覆盖为 300。
    let doc_after = wb.read_with(vcx, |w, cx| {
        w.serialize_session(cx)
            .document_sidebar_width
            .unwrap_or(0.0)
    });
    assert!(
        (doc_after - 600.0).abs() < 0.01,
        "document sidebar preferred width must stay 600 after mid-drag close, got {doc_after}"
    );
}
