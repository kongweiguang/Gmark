// @author kongweiguang

//! Wave 4B `.gitignore` discovery regressions for complete file trees and the command palette.

use std::fs;

use gmark_config::VisualAccessibilityPreferences;
use gmark_ui::{
    i18n::I18nStrings, theme::ThemeManager, visual_preferences::VisualPreferencesManager,
};
use gmark_workbench::{
    CommandDispatchResult, Workbench,
    chrome::{
        CommandPaletteExecution, CommandPaletteView, default_command_palette_catalog_localized,
    },
    workspace::{
        WorkspaceContextMenuItem, WorkspaceSidebarSlot, WorkspaceSidebarView,
        workspace_context_menu_label,
    },
};
use gpui::{AppContext as _, TestAppContext, point, px};

const TOGGLE_ID: &str = "workspace.toggle_gitignore";

/// Initializes only the global services needed by these workspace and palette tests.
fn init_test_app(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
}

/// Verifies checked context-menu labels and palette text in both built-in languages.
#[test]
fn gitignore_toggle_labels_and_palette_entry_are_localized() {
    let en = I18nStrings::en_us();
    let zh = I18nStrings::zh_cn();
    assert_eq!(
        workspace_context_menu_label(WorkspaceContextMenuItem::ToggleRespectGitignore, true, &en,)
            .as_ref(),
        "☑ Respect .gitignore"
    );
    assert_eq!(
        workspace_context_menu_label(WorkspaceContextMenuItem::ToggleRespectGitignore, false, &zh,)
            .as_ref(),
        "☐ 遵循 .gitignore"
    );

    for (strings, expected) in [
        (&en, "Toggle .gitignore in File Tree"),
        (&zh, "切换文件树 .gitignore 过滤"),
    ] {
        let catalog = default_command_palette_catalog_localized(strings);
        let command = catalog
            .iter()
            .find(|command| command.id.as_ref() == TOGGLE_ID)
            .expect("gitignore palette command");
        assert_eq!(command.label.as_ref(), expected);
    }
}

/// Verifies both context menus expose and execute the toggle after a complete scan.
#[gpui::test]
fn complete_tree_directory_and_blank_menus_toggle_gitignore(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("src")).expect("source directory");
    fs::write(root.join(".gitignore"), "ignored.txt\n").expect("ignore file");
    fs::write(root.join("ignored.txt"), "ignored").expect("ignored source");
    fs::write(root.join("src/lib.rs"), "pub fn visible() {}\n").expect("visible source");

    let (sidebar, vcx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("initial scan");
        view
    });
    vcx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            assert!(!view.scan_truncated());
            view.open_node_context_menu(root.clone(), true, point(px(12.0), px(12.0)), cx);
            assert!(
                view.context_menu().is_some_and(|menu| {
                    menu.items
                        .contains(&WorkspaceContextMenuItem::ToggleRespectGitignore)
                }),
                "directory menu must expose the toggle without a truncation notice"
            );
            view.trigger_context_menu_item(
                WorkspaceContextMenuItem::ToggleRespectGitignore,
                window,
                cx,
            );
            assert!(!view.respect_gitignore());
        });
    });
    vcx.run_until_parked();

    vcx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            assert!(!view.scan_truncated());
            view.open_blank_area_context_menu(point(px(20.0), px(20.0)), cx);
            assert!(
                view.context_menu().is_some_and(|menu| {
                    menu.items
                        .contains(&WorkspaceContextMenuItem::ToggleRespectGitignore)
                }),
                "blank-area menu must expose the same toggle"
            );
            view.trigger_context_menu_item(
                WorkspaceContextMenuItem::ToggleRespectGitignore,
                window,
                cx,
            );
            assert!(view.respect_gitignore());
        });
    });
    vcx.run_until_parked();
    sidebar.read_with(vcx, |view, _| {
        assert!(view.respect_gitignore());
        assert!(!view.scan_truncated());
    });
}

/// Verifies palette execution reaches the real sidebar and reveals ignored files.
#[gpui::test]
fn command_palette_toggles_real_complete_workspace_without_a_document(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().to_path_buf();
    fs::write(root.join(".gitignore"), "ignored.txt\n").expect("ignore file");
    fs::write(root.join("ignored.txt"), "ignored").expect("ignored source");
    fs::write(root.join("visible.txt"), "visible").expect("visible source");

    let mut sidebar_out = None;
    let mut palette_out = None;
    let (wb, vcx) = cx.add_window_view(|window, cx| {
        let mut wb = Workbench::new(cx);
        let sidebar = cx.new(|cx| {
            let mut view = WorkspaceSidebarView::new(cx);
            view.scan_root_sync(root.clone(), cx).expect("initial scan");
            view
        });
        sidebar_out = Some(sidebar.clone());
        wb.set_workspace_slot(Box::new(WorkspaceSidebarSlot::new(sidebar, cx)), cx);
        let weak_wb = cx.entity().downgrade();
        palette_out = Some(cx.new(|cx| CommandPaletteView::new(weak_wb, window, cx)));
        wb
    });
    let sidebar = sidebar_out.expect("workspace sidebar");
    let palette = palette_out.expect("command palette");

    vcx.update(|window, cx| {
        assert!(!sidebar.read(cx).scan_truncated());
        assert!(palette.update(cx, |view, cx| view.open(window, cx)));
        palette.read_with(cx, |view, _| {
            assert_eq!(view.is_command_enabled(TOGGLE_ID), Some(true));
        });
        let execution = palette.update(cx, |view, cx| view.execute_by_id(TOGGLE_ID, window, cx));
        assert_eq!(
            execution,
            CommandPaletteExecution::DispatchedDocument(CommandDispatchResult::Handled)
        );
        assert!(!sidebar.read(cx).respect_gitignore());
        assert!(wb.read(cx).overlays().transient().is_none());
    });
    vcx.run_until_parked();
    sidebar.read_with(vcx, |view, _| {
        assert!(!view.respect_gitignore());
        assert!(!view.scan_truncated());
        assert!(
            view.all_files()
                .iter()
                .any(|path| path.ends_with("ignored.txt")),
            "palette toggle must rescan and reveal ignored files"
        );
    });
}
