// @author kongweiguang

//! Regression tests for sidebar file-tree keyboard navigation, context-menu keyboard isolation, and the 200px root toolbar layout.

use std::fs;

use gmark_workbench::workspace::normalize_workspace_path;
use gmark_workbench::workspace::tree::path_identity_eq;
use gpui::{Focusable, TestAppContext, point, px, size};
use tempfile::TempDir;

use super::{init_sidebar_test, row_path, sidebar_for_root, visible_rows};

/// Right/Left/Home/End keyboard navigation and context-menu keyboard isolation must follow tree semantics.
#[gpui::test]
fn keyboard_tree_navigation_and_context_menu_isolate_keys(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("a/sub")).expect("a sub");
    fs::write(root.join("a/sub/inner.txt"), "inner").expect("inner");
    fs::write(root.join("a/child.txt"), "child").expect("child");
    fs::create_dir_all(root.join("b")).expect("b");
    fs::write(root.join("z.txt"), "z").expect("z");
    let (sidebar, visual_cx) = sidebar_for_root(cx, &root);
    let a_path = normalize_workspace_path(&root.join("a"));
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            window.focus(&view.focus_handle(cx), cx);
            view.set_focused_file_path(Some(a_path.clone()));
            assert!(view.reveal_active_file(cx));
            assert!(
                view.selected_path()
                    .is_some_and(|p| path_identity_eq(p, &a_path))
            );
        });
        window.draw(cx).clear(cx);
    });
    visual_cx.simulate_keystrokes("right");
    let rows = visible_rows(visual_cx, &sidebar);
    assert!(rows.iter().find(|r| r.label == "a").expect("a").expanded);
    visual_cx.simulate_keystrokes("right");
    let first_child = visible_rows(visual_cx, &sidebar)
        .into_iter()
        .find(|r| r.label == "sub")
        .expect("sub row");
    let first_child_path = row_path(&first_child);
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(
                view.selected_path()
                    .is_some_and(|p| path_identity_eq(p, &first_child_path))
            );
        });
    });
    visual_cx.simulate_keystrokes("left");
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(
                view.selected_path()
                    .is_some_and(|p| path_identity_eq(p, &a_path))
            );
        });
    });
    visual_cx.simulate_keystrokes("left");
    let collapsed = visible_rows(visual_cx, &sidebar);
    assert!(
        !collapsed
            .iter()
            .find(|r| r.label == "a")
            .expect("a")
            .expanded
    );
    assert!(collapsed.iter().all(|r| r.label != "sub"));
    let last_path = row_path(collapsed.last().expect("last row"));
    visual_cx.simulate_keystrokes("end");
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(
                view.selected_path()
                    .is_some_and(|p| path_identity_eq(p, &last_path))
            );
        });
    });
    let root_path = normalize_workspace_path(&root);
    visual_cx.simulate_keystrokes("home");
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(
                view.selected_path()
                    .is_some_and(|p| path_identity_eq(p, &root_path))
            );
        });
    });

    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.reveal_active_file(cx);
            view.open_node_context_menu(a_path.clone(), true, point(px(10.0), px(10.0)), cx);
        });
    });
    let a_before = visible_rows(visual_cx, &sidebar)
        .into_iter()
        .find(|r| r.label == "a")
        .expect("a before");
    visual_cx.simulate_keystrokes("down enter down");
    let a_after = visible_rows(visual_cx, &sidebar)
        .into_iter()
        .find(|r| r.label == "a")
        .expect("a after");
    assert_eq!(
        a_after.expanded, a_before.expanded,
        "Enter must not toggle tree behind context menu"
    );
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(view.context_menu().is_some());
            assert!(
                view.selected_path()
                    .is_some_and(|p| path_identity_eq(p, &a_path))
            );
        });
    });
    visual_cx.simulate_keystrokes("escape");
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| assert!(view.context_menu().is_none()));
    });
}

/// Requesting 180px must be clamped to the 200px minimum width, and all five root-row buttons must land fully inside the sidebar.
#[gpui::test]
fn root_toolbar_min_width_clamps_to_200px_and_fits(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::write(root.join("readme.md"), "# readme").expect("readme");
    let (sidebar, visual_cx) = sidebar_for_root(cx, &root);
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| view.set_width(180.0, cx));
    });
    visual_cx.simulate_resize(size(px(1280.0), px(800.0)));
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));
    let sidebar_bounds = visual_cx
        .debug_bounds("wb-workspace-sidebar")
        .expect("sidebar bounds");
    assert!((f32::from(sidebar_bounds.size.width) - 200.0).abs() <= 1.0);
    let toolbar_bounds = visual_cx
        .debug_bounds("wb-workspace-root-toolbar")
        .expect("toolbar bounds");
    assert!(
        toolbar_bounds.right() <= sidebar_bounds.right(),
        "toolbar must fit inside minimum sidebar width: toolbar={toolbar_bounds:?} sidebar={sidebar_bounds:?}"
    );
    for id in [
        "wb-root-toolbar-new-file",
        "wb-root-toolbar-new-folder",
        "wb-root-toolbar-refresh",
        "wb-root-toolbar-collapse-all",
        "wb-root-toolbar-locate",
    ] {
        let bounds = visual_cx.debug_bounds(id).expect("toolbar button bounds");
        assert!(
            bounds.left() >= sidebar_bounds.left() && bounds.right() <= sidebar_bounds.right(),
            "toolbar button {id} must render inside minimum sidebar: button={bounds:?} sidebar={sidebar_bounds:?}"
        );
    }
}

/// In a 200px narrow sidebar, the root row's five toolbar buttons must land fully within the sidebar's right edge.
#[gpui::test]
fn root_toolbar_fits_inside_200px_sidebar(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::write(root.join("readme.md"), "# readme").expect("readme");
    let (sidebar, visual_cx) = sidebar_for_root(cx, &root);
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| view.set_width(200.0, cx));
    });
    visual_cx.simulate_resize(size(px(1280.0), px(800.0)));
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));
    let sidebar_bounds = visual_cx
        .debug_bounds("wb-workspace-sidebar")
        .expect("sidebar bounds");
    assert!((f32::from(sidebar_bounds.size.width) - 200.0).abs() <= 1.0);
    let toolbar_bounds = visual_cx
        .debug_bounds("wb-workspace-root-toolbar")
        .expect("toolbar bounds");
    assert!(
        toolbar_bounds.right() <= sidebar_bounds.right(),
        "toolbar must fit inside 200px sidebar"
    );
    for id in [
        "wb-root-toolbar-new-file",
        "wb-root-toolbar-new-folder",
        "wb-root-toolbar-refresh",
        "wb-root-toolbar-collapse-all",
        "wb-root-toolbar-locate",
    ] {
        let bounds = visual_cx.debug_bounds(id).expect("toolbar button bounds");
        assert!(
            bounds.left() >= sidebar_bounds.left() && bounds.right() <= sidebar_bounds.right(),
            "toolbar button {id} must render inside sidebar"
        );
    }
}
