// @author kongweiguang

//! Regression tests for drag-transaction isolation, modal cancellation, nested 1:1 following, cross-window Escape isolation, and compact-state splits.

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

/// Pi-Fix-WB regression 1: while dragging a visible sidebar, the preferred width of the closed (Hidden) opposite sidebar must never be corrupted.
///
/// Scenario: the right outline sidebar's preferred width is 600px but it is closed (effective=0); drag the left sidebar from 256px
/// to 420px and release. The old implementation wrote `opposite_effective_width` (0) back into the right preference on commit,
/// clamped to the 160px minimum; after the fix it must stay at 600px unchanged.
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
        // Right outline sidebar: preferred width 600px, but closed (open=false).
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

    // Confirm the right preferred width is indeed 600px (being closed does not affect the persisted preference).
    let doc_before = wb.read_with(vcx, |w, cx| {
        w.serialize_session(cx)
            .document_sidebar_width
            .unwrap_or(0.0)
    });
    assert!(
        (doc_before - 600.0).abs() < 0.01,
        "document sidebar preferred width must be 600 before drag, got {doc_before}"
    );

    // Drag the left sidebar 164px to the right, from 256px to 420px, and release.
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

    // The left sidebar width did change (the drag took effect).
    let ws_after = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        ws_after > 256.0 + 100.0,
        "workspace sidebar should have widened, got {ws_after}"
    );

    // Key assertion: the closed right sidebar's preferred width must still be 600px, never overwritten to 160px.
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

/// Pi-Fix-WB regression 2: a fast down+up on the sidebar handle with no draw in between must never leave a stale drag behind.
///
/// The old implementation's sidebar handle had no `on_mouse_up`/`on_mouse_up_out`: on a fast click, down armed the drag and
/// up arrived before the next frame's background redraw, leaving the drag state stuck. After the fix, the backdrop must be None after down+up.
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

    // Key: mouse_up immediately after mouse_down, never drawing in between.
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(handle.center(), MouseButton::Left, Modifiers::none());

    // Only now draw: the backdrop must be None (zero stale drags).
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "quick down+up without intervening draw must not leave a stale drag backdrop"
    );
}

/// Pi-Fix-WB regression 3: opening a modal mid-drag synchronously cancels the drag, and releasing must never commit.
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

    // Start dragging the left sidebar and move +150px.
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

    // Opening a modal mid-drag: the drag must be canceled synchronously.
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

    // Releasing now must never commit the earlier preview value.
    vcx.simulate_mouse_up(moved, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let ws_after = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        (ws_after - ws_before).abs() < 0.01,
        "width must not commit after modal-cancelled drag: before={ws_before} after={ws_after}"
    );
}

/// Pi-Fix-WB regression 4: with nested pane splits, the editor area width follows sidebar drags 1:1 (no sign errors, no accumulated drift).
///
/// The old implementation accumulated deltas onto `last_pane_tree_bounds` with the wrong sign on Workspace,
/// causing the rendered width to diverge badly from `pane_tree_container_size` after multiple intermediate moves.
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
            // Open 2 horizontal panes (root split + nested split).
            let _ = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split 1");
            let _ = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split 2");
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // Start dragging the left sidebar with 3 intermediate moves totaling +120px, verifying rendered width matches computed width at each step.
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

        // The rendered width of the pane container.
        let rendered = vcx
            .debug_bounds("wb-pane-tree-container")
            .expect("pane container");
        let rendered_w = f32::from(rendered.size.width);

        // Core assertion: the rendered width must be > 0 and change monotonically with the drag, with no sign flips or accumulated drift.
        assert!(
            rendered_w > 1.0,
            "pane container width must stay positive at step {step}, got {rendered_w}"
        );

        // Verify the rendered width matches "content width - current rendered left-sidebar width" (1:1 following, no drift).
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

    // Release to commit.
    let final_target = point(start_x + px(120.0), handle.center().y);
    vcx.simulate_mouse_up(final_target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // After committing, the rendered width matches the persisted width (zero release jump).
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

/// Pi-Fix-WB regression 5: the Escape interceptor is scoped to the window that started the drag; cross-window Escape must never wrongly cancel.
#[gpui::test]
fn cross_window_escape_isolation(cx: &mut TestAppContext) {
    init_test_app(cx);

    // Create two independent windows.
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

    // Create a VisualTestContext for each window (each holding its own cloned TestAppContext).
    let cx_clone = cx.clone();
    let mut vcx1 = VisualTestContext::from_window(*wb1_handle, &cx_clone);
    let mut vcx2 = VisualTestContext::from_window(*wb2_handle, &cx_clone);

    vcx1.simulate_resize(size(px(1400.0), px(800.0)));
    vcx2.simulate_resize(size(px(1400.0), px(800.0)));
    vcx1.update(|window, cx| window.draw(cx).clear(cx));
    vcx2.update(|window, cx| window.draw(cx).clear(cx));

    // Start a sidebar drag in wb1.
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

    // Dispatch Escape in wb2: wb1's drag must still be active (cross-window isolation).
    cx.simulate_keystrokes(*wb2_handle, "escape");
    vcx1.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx1.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "wb1 drag must survive Escape dispatched in wb2 (cross-window isolation)"
    );

    // Dispatch Escape in wb1: wb1's drag must be canceled.
    cx.simulate_keystrokes(*wb1_handle, "escape");
    vcx1.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx1.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "wb1 drag must be cancelled by Escape dispatched in wb1"
    );
}

/// Pi-Fix-WB round-3 regression 1: pane split lines must remain draggable inside compact windows (<900px).
///
/// The old implementation canceled any PaneSplit drag in `validate_resize_drag_lifecycle` whenever `layout.is_compact`,
/// making split lines completely undraggable inside compact windows. After the fix, cancellation only happens when the compact state
/// flips relative to the drag start.
#[gpui::test]
fn compact_window_pane_split_drag_succeeds(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    // 820px < 900px compact breakpoint.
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

    // Drag the root split line +80px inside the compact window.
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

/// Pi-Fix-WB round-3 regression 2: closing the compressed opposite sidebar mid-drag must cancel the drag without corrupting its preferred width.
///
/// Scenario: 1000x800 window, left/right preferences (700, 600) compressed to effective (300, 300).
/// Start dragging the left sidebar, move -40px, then close the right document sidebar mid-drag, and release.
/// After the fix: validate detects the opposite_docked change -> cancels the drag;
/// the serialized document_sidebar_width must still be 600.0.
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
        // Right document sidebar: open, preferred width 600px.
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(true, 600.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let sidebar = sidebar_out.expect("sidebar");
    // 1000x800: content width 1000, editor area keeps a 400px minimum, sidebar budget 600,
    // preferences (700, 600) total 1300 > 600 -> compressed.
    vcx.simulate_resize(size(px(1000.0), px(800.0)));
    vcx.update(|_window, cx| {
        sidebar.update(cx, |s, cx| s.set_width(700.0, cx));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // Confirm the right preferred width is 600px.
    let doc_before = wb.read_with(vcx, |w, cx| {
        w.serialize_session(cx)
            .document_sidebar_width
            .unwrap_or(0.0)
    });
    assert!(
        (doc_before - 600.0).abs() < 0.01,
        "document sidebar preferred width must be 600 before drag, got {doc_before}"
    );

    // Start dragging the left sidebar and move -40px to the left (shrinking it).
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

    // Mid-drag, close the right document sidebar: replace the chrome slot with the closed state (keeping the same 600 preference).
    // set_chrome_slot triggers notify -> on the next frame's render, validate_resize_drag_lifecycle
    // detects opposite_docked flipping from true to false -> synchronously cancels the drag.
    vcx.update(|_window, cx| {
        wb.update(cx, |wb, cx| {
            let weak_wb = cx.entity().downgrade();
            let chrome =
                StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(false, 600.0);
            wb.set_chrome_slot(Box::new(chrome), cx);
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // Key assertion 1: after rendering, the drag must have been synchronously canceled (backdrop gone);
    // the old implementation lacked the opposite_docked-change check, so the backdrop would still linger here.
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "backdrop must be gone immediately after opposite sidebar is closed mid-drag"
    );

    // Releasing now: the drag is already canceled, finish_resize_drag should be a no-op, never committing the stale preview value.
    vcx.simulate_mouse_up(moved, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // Key assertion 2: the right document sidebar's preferred width must still be 600px.
    // The old implementation wrote the stale opposite_effective_width (compressed value ~300) into the new slot on release,
    // overwriting the preference from 600 down to 300.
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
