// @author kongweiguang

//! Regression tests for Escape cancellation, click-without-movement preference preservation, focus retention, compact-breakpoint switching, and nested-split extremes.

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_workbench::{
    PaneSplitDirection, Workbench,
    chrome::StandardChromeSlot,
    workspace::{WorkspaceSidebarSlot, WorkspaceSidebarView},
};
use gpui::{
    AppContext as _, Focusable as _, Modifiers, MouseButton, TestAppContext, point, px, size,
};

use super::common::{MockDocData, MockPaneItem, init_test_app};

/// Phase B: Escape cleanly cancels in-progress sidebar drags and split drags; preview values are not committed and preferences are not overwritten.
#[gpui::test]
fn escape_cancels_active_sidebar_and_split_drags_cleanly(cx: &mut TestAppContext) {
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
    vcx.simulate_resize(size(px(1400.0), px(800.0)));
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
                .expect("split");
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 1. Sidebar drag: press, move +200px (backdrop appears and preview widens), then Escape to cancel.
    let ws_before = sidebar.read_with(vcx, |s, _| s.width());
    let ws_handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_mouse_down(ws_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let moved = point(ws_handle.center().x + px(200.0), ws_handle.center().y);
    vcx.simulate_mouse_move(moved, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "backdrop should be visible during active drag"
    );
    let preview_bounds = vcx
        .debug_bounds("wb-workspace-sidebar")
        .expect("ws sidebar during drag");
    assert!(
        f32::from(preview_bounds.size.width) > ws_before + 50.0,
        "visual preview should widen during drag"
    );

    vcx.simulate_keystrokes("escape");
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "backdrop must be gone after Escape"
    );
    let ws_after_escape = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        (ws_after_escape - ws_before).abs() < 0.01,
        "preferred width must be unchanged after Escape: before={ws_before} after={ws_after_escape}"
    );
    let rendered_after = vcx
        .debug_bounds("wb-workspace-sidebar")
        .expect("ws sidebar after escape");
    assert!(
        (f32::from(rendered_after.size.width) - ws_before).abs() <= 1.0,
        "rendered width must revert to pre-drag value"
    );

    // 2. Split drag: press the root split handle, move, Escape; the ratio reverts.
    let ratio_before = wb.read_with(vcx, |w, _| match w.pane_tree().root() {
        gmark_workbench::PaneNode::Split { ratio, .. } => *ratio,
        _ => panic!("expected split root"),
    });
    let split_handle = vcx
        .debug_bounds("wb-pane-split-handle-root")
        .expect("split handle");
    vcx.simulate_mouse_down(split_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let split_moved = point(split_handle.center().x + px(150.0), split_handle.center().y);
    vcx.simulate_mouse_move(split_moved, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("wb-resize-drag-backdrop").is_some());

    vcx.simulate_keystrokes("escape");
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("wb-resize-drag-backdrop").is_none());
    let ratio_after = wb.read_with(vcx, |w, _| match w.pane_tree().root() {
        gmark_workbench::PaneNode::Split { ratio, .. } => *ratio,
        _ => panic!("expected split root"),
    });
    assert!(
        (ratio_after - ratio_before).abs() < 0.001,
        "split ratio must revert after Escape: before={ratio_before} after={ratio_after}"
    );
}

/// Phase B: a press-release without movement must not write the window-compressed effective width back into preferences; after widening, the preference fully restores.
#[gpui::test]
fn noop_click_preserves_compressed_preferred_width(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (_wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        // The right sidebar is closed, simplifying the budget model.
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(false, 248.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let sidebar = sidebar_out.expect("sidebar");

    // With a 1920px-wide window, set the preferred width to 700px.
    vcx.simulate_resize(size(px(1920.0), px(800.0)));
    vcx.update(|_window, cx| {
        sidebar.update(cx, |s, cx| s.set_width(700.0, cx));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let preferred_initial = sidebar.read_with(vcx, |s, _| s.width());
    assert!((preferred_initial - 700.0).abs() < 0.01);

    // Shrinking to 1000px: the effective width is compressed, but the preference stays at 700px.
    vcx.simulate_resize(size(px(1000.0), px(800.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let compressed_rendered = vcx
        .debug_bounds("wb-workspace-sidebar")
        .expect("ws sidebar compressed");
    let compressed_width = f32::from(compressed_rendered.size.width);
    assert!(
        compressed_width < 700.0,
        "effective width should compress below preferred on narrow window, got {compressed_width}"
    );
    let preferred_compressed = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        (preferred_compressed - 700.0).abs() < 0.01,
        "preferred width must stay 700 while compressed, got {preferred_compressed}"
    );

    // Press the resize handle and release without moving (no-op click).
    let handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // The preference must still not be overwritten by the no-op click.
    let preferred_after_click = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        (preferred_after_click - 700.0).abs() < 0.01,
        "no-op click must not overwrite compressed preferred width, got {preferred_after_click}"
    );

    // Widening back to 1920px: both the rendered width and the preference restore to 700px.
    vcx.simulate_resize(size(px(1920.0), px(800.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let restored_rendered = vcx
        .debug_bounds("wb-workspace-sidebar")
        .expect("ws sidebar restored");
    assert!(
        (f32::from(restored_rendered.size.width) - 700.0).abs() <= 1.0,
        "rendered width should restore to 700, got {}",
        f32::from(restored_rendered.size.width)
    );
    let preferred_restored = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        (preferred_restored - 700.0).abs() < 0.01,
        "preferred width should still be 700 after restore, got {preferred_restored}"
    );
}

/// Phase B: sidebar resize drags never steal keyboard focus throughout; focus inside the sidebar stays unchanged.
#[gpui::test]
fn keyboard_focus_is_preserved_during_resize_drag(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (_wb, vcx) = cx.add_window_view(|_window, cx| {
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
    let _sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(1400.0), px(800.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // Focus the sidebar view and confirm focus takes effect.
    let sidebar_focus = _sidebar.read_with(vcx, |s, cx| s.focus_handle(cx));
    vcx.update(|window, cx| {
        window.focus(&sidebar_focus, cx);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|window, _cx| {
        assert!(
            sidebar_focus.is_focused(window),
            "sidebar focus handle should be focused before drag"
        );
    });

    // Drag the resize handle.
    let handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let target = point(handle.center().x + px(80.0), handle.center().y);
    vcx.simulate_mouse_move(target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // Focus is still on the sidebar, not stolen by the drag logic.
    vcx.update(|window, _cx| {
        assert!(
            sidebar_focus.is_focused(window),
            "sidebar focus must survive resize drag"
        );
    });
}

/// Phase B: when the window shrinks below the compact breakpoint mid-drag, the active drag is cleared, resize handles hide, and the drawer does not overflow.
#[gpui::test]
fn compact_transition_clears_active_drag_and_hides_handles(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (_wb, vcx) = cx.add_window_view(|_window, cx| {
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
    vcx.simulate_resize(size(px(1200.0), px(800.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // Start dragging the left sidebar and move it; confirm the backdrop appears.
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
        "backdrop should be present during drag on wide window"
    );

    // Shrink the window to 820px (< the 900px compact breakpoint).
    vcx.simulate_resize(size(px(820.0), px(800.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // The active drag is cleared: the backdrop and both resize handles all disappear.
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "drag backdrop must be cleared on compact transition"
    );
    assert!(
        vcx.debug_bounds("wb-workspace-resize-handle").is_none(),
        "workspace resize handle must be hidden in compact mode"
    );
    assert!(
        vcx.debug_bounds("wb-document-sidebar-resize-handle")
            .is_none(),
        "document resize handle must be hidden in compact mode"
    );

    // The compact drawer stays inside the viewport without overflowing.
    let drawer = vcx
        .debug_bounds("wb-compact-workspace-drawer")
        .expect("compact workspace drawer");
    assert!(
        f32::from(drawer.size.width) <= 820.0,
        "drawer width {} must fit inside 820px viewport",
        f32::from(drawer.size.width)
    );
    assert!(
        drawer.left() >= px(0.0) && drawer.right() <= px(820.0),
        "drawer must stay within viewport bounds: {drawer:?}"
    );
}

/// Phase C1: a three-pane horizontal split still respects pixel minimums under extreme drags; all panes stay visible.
#[gpui::test]
fn nested_three_pane_split_respects_pixel_minimums_at_extremes(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    vcx.simulate_resize(size(px(1000.0), px(800.0)));
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            for name in ["a.md", "b.md", "c.md"] {
                let doc = MockDocData::new(name, "# Doc", None, false);
                let item = MockPaneItem::create(
                    FormatId::MARKDOWN,
                    DocumentCapabilities::markdown(),
                    doc,
                    "live",
                    None,
                    cx,
                );
                let pane = wb.focused_pane_id();
                wb.open_item_in_pane(pane, item.into_any(), true, cx)
                    .expect("open item");
                if name != "c.md" {
                    let _ = wb
                        .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                        .expect("split");
                }
            }
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(wb.read_with(vcx, |w, _| w.pane_tree().pane_count()), 3);

    // Collect the debug selectors of the three leaves (test code; leaking is allowed to obtain 'static references).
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
    assert_eq!(leaf_selectors.len(), 3);

    // Drag the root split handle extremely to the right.
    let root_handle = vcx
        .debug_bounds("wb-pane-split-handle-root")
        .expect("root handle");
    vcx.simulate_mouse_down(root_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let extreme_right = point(px(10_000.0), root_handle.center().y);
    vcx.simulate_mouse_move(extreme_right, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(extreme_right, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // All three leaves are still visible with non-zero widths.
    for selector in &leaf_selectors {
        let bounds = vcx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("leaf {selector} should remain visible"));
        assert!(
            f32::from(bounds.size.width) > 0.0,
            "leaf {selector} must have non-zero width at extreme right drag"
        );
    }

    // Then drag extremely to the left.
    let root_handle2 = vcx
        .debug_bounds("wb-pane-split-handle-root")
        .expect("root handle again");
    vcx.simulate_mouse_down(root_handle2.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let extreme_left = point(px(-5_000.0), root_handle2.center().y);
    vcx.simulate_mouse_move(extreme_left, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(extreme_left, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    for selector in &leaf_selectors {
        let bounds = vcx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("leaf {selector} should remain visible"));
        assert!(
            f32::from(bounds.size.width) > 0.0,
            "leaf {selector} must have non-zero width at extreme left drag"
        );
    }
}
