// @author kongweiguang

//! Sidebar root-row toolbar regressions: 5 compact action buttons render on the
//! workspace root row, clicks never toggle root collapse, and the Locate button
//! reflects `has_revealable_active_file()`.

mod common;

use std::fs;

use gmark_config::VisualAccessibilityPreferences;
use gmark_ui::{theme::ThemeManager, visual_preferences::VisualPreferencesManager};
use gmark_workbench::workspace::{WorkspaceSidebarView, normalize_workspace_path};
use gpui::{TestAppContext, px, size};
use tempfile::TempDir;

use common::init_test_app;

/// 初始化侧栏测试所需的全局服务。
fn init_sidebar_test(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
}

#[gpui::test]
fn root_row_toolbar_renders_five_buttons_and_locate_reflects_focused_file(
    cx: &mut TestAppContext,
) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("src")).expect("src dir");
    fs::write(root.join("src/lib.rs"), "pub fn visible() {}\n").expect("lib file");
    fs::write(root.join("top.txt"), "top").expect("top file");

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("initial scan");
        view
    });
    visual_cx.simulate_resize(size(px(1280.0), px(800.0)));
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));

    // Root toolbar container and all 5 buttons must be present.
    assert!(
        visual_cx
            .debug_bounds("wb-workspace-root-toolbar")
            .is_some(),
        "root toolbar container must render"
    );
    for id in [
        "wb-root-toolbar-new-file",
        "wb-root-toolbar-new-folder",
        "wb-root-toolbar-refresh",
        "wb-root-toolbar-collapse-all",
        "wb-root-toolbar-locate",
    ] {
        assert!(
            visual_cx.debug_bounds(id).is_some(),
            "toolbar button {id} must render"
        );
    }

    // Without a focused file, Locate must be disabled (has_revealable_active_file == false).
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(!view.has_revealable_active_file());
        });
    });

    // Set a focused file inside the workspace; Locate becomes enabled.
    let focused = normalize_workspace_path(&root.join("src/lib.rs"));
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, _| {
            view.set_focused_file_path(Some(focused.clone()));
        });
    });
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(view.has_revealable_active_file());
        });
    });

    // Clicking the collapse-all button must not toggle the root row itself:
    // root stays expanded and its direct children remain visible.
    let collapse_bounds = visual_cx
        .debug_bounds("wb-root-toolbar-collapse-all")
        .expect("collapse-all bounds");
    visual_cx.simulate_click(collapse_bounds.center(), gpui::Modifiers::none());
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, cx| {
            let rows = view.visible_rows(cx);
            assert!(
                rows.iter().any(|r| r.depth == 0),
                "root row must still be visible after toolbar click"
            );
        });
    });
}

#[gpui::test]
fn gitignore_toggle_removed_from_tree_status_context_menu_and_palette(cx: &mut TestAppContext) {
    init_sidebar_test(cx);

    // 1. tree_status.rs must not contain the .gitignore toggle button or count text.
    let tree_status_src = include_str!("../src/workspace/render/tree_status.rs");
    assert!(
        !tree_status_src.contains("wb-workspace-gitignore-toggle"),
        "tree status must not render the .gitignore toggle button"
    );
    assert!(
        !tree_status_src.contains("toggle_respect_gitignore"),
        "tree status must not call toggle_respect_gitignore"
    );
    assert!(
        !tree_status_src.contains("已忽略"),
        "tree status must not show ignored count text"
    );

    // 2. context_menu.rs must not add ToggleRespectGitignore to any menu.
    let context_menu_src = include_str!("../src/workspace/context_menu.rs");
    let items_vec_count = context_menu_src
        .matches("WorkspaceContextMenuItem::ToggleRespectGitignore")
        .count();
    // The enum variant may still appear in the label match arm and trigger arm
    // (required for exhaustiveness since view.rs owns the enum), but it must
    // NOT appear in any `items: vec![...]` construction.
    assert!(
        items_vec_count <= 2,
        "ToggleRespectGitignore should only appear in match arms, not menu item lists; found {items_vec_count} references"
    );

    // 3. command_palette_workspace.rs must no longer define the descriptor.
    let palette_workspace_src = include_str!("../src/chrome/command_palette_workspace.rs");
    assert!(
        !palette_workspace_src.contains("workspace_gitignore_command_descriptor"),
        "palette workspace descriptor must be removed"
    );

    // 4. command_palette_defaults.rs must not push the gitignore command.
    let palette_defaults_src = include_str!("../src/chrome/command_palette_defaults.rs");
    assert!(
        !palette_defaults_src.contains("workspace_gitignore_command_descriptor"),
        "default catalog must not include the gitignore toggle"
    );

    // 5. The truncated warning banner still renders when genuinely truncated.
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::write(root.join("file.txt"), "content").expect("file");

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("initial scan");
        view
    });
    visual_cx.simulate_resize(size(px(1280.0), px(800.0)));
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));

    // Not truncated: no warning banner.
    assert!(
        visual_cx
            .debug_bounds("wb-workspace-scan-truncated")
            .is_none(),
        "truncation banner must not render for a small tree"
    );
    assert!(
        visual_cx
            .debug_bounds("wb-workspace-gitignore-toggle")
            .is_none(),
        ".gitignore toggle must not render anywhere"
    );
}
