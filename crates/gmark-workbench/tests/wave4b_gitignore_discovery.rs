// @author kongweiguang

//! Wave 4B `.gitignore` discovery regressions for the post-cleanup contract.
//!
//! The file tree always shows ignored entries dimmed; the old tree/palette toggle is gone,
//! while workspace search continues to apply `.gitignore` by default.

use std::cell::Cell;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use gmark_config::VisualAccessibilityPreferences;
use gmark_ui::{
    i18n::I18nStrings, theme::ThemeManager, visual_preferences::VisualPreferencesManager,
};
use gmark_workbench::{
    chrome::default_command_palette_catalog_localized,
    workspace::{
        WorkspaceContextMenuItem, WorkspaceSearchOptions, WorkspaceSidebarView,
        normalize_workspace_path, search_workspace,
    },
};
use gpui::{TestAppContext, point, px};

const REMOVED_PALETTE_ID: &str = "workspace.toggle_gitignore";
const REMOVED_ROUTING_ID: &str = "workspace:toggle_respect_gitignore";

/// Initializes only the global services needed by these workspace and palette tests.
fn init_test_app(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
}

/// Creates a small workspace whose visible and ignored files contain the same search needle.
fn create_gitignore_workspace(root: &Path) {
    fs::write(root.join(".gitignore"), "ignored.txt\n").expect("ignore file");
    fs::write(root.join("ignored.txt"), "needle ignored\n").expect("ignored source");
    fs::write(root.join("visible.txt"), "needle visible\n").expect("visible source");
}

/// The removed toggle must not remain in either built-in language's command catalog.
#[test]
fn gitignore_toggle_is_absent_from_localized_palette_catalogs() {
    for strings in [I18nStrings::en_us(), I18nStrings::zh_cn()] {
        let catalog = default_command_palette_catalog_localized(&strings);
        assert!(
            catalog.iter().all(|command| {
                let id: &str = command.id.as_ref();
                id != REMOVED_PALETTE_ID && id != REMOVED_ROUTING_ID
            }),
            "the removed .gitignore toggle must not be exposed by the command palette"
        );
    }
}

/// Directory, file, and blank-area menus omit the toggle while ignored rows stay visible/dimmed.
#[gpui::test]
fn gitignore_toggle_is_absent_from_context_menus_and_ignored_rows_are_dimmed(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().to_path_buf();
    create_gitignore_workspace(&root);

    let (sidebar, vcx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("initial scan");
        view
    });

    vcx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            let rows = view.visible_rows(cx);
            let ignored = rows
                .iter()
                .find(|row| row.label == "ignored.txt")
                .expect("ignored file remains in the tree");
            assert!(
                ignored.ignored,
                "ignored file must be marked for dimmed rendering"
            );
            assert!(view.respect_gitignore());

            for (path, is_directory) in [(root.clone(), true), (root.join("visible.txt"), false)] {
                view.open_node_context_menu(path, is_directory, point(px(12.0), px(12.0)), cx);
                assert!(
                    view.context_menu().is_some_and(|menu| {
                        !menu
                            .items
                            .contains(&WorkspaceContextMenuItem::ToggleRespectGitignore)
                    }),
                    "node context menu must not expose the removed toggle"
                );
            }

            view.open_blank_area_context_menu(point(px(20.0), px(20.0)), cx);
            assert!(
                view.context_menu().is_some_and(|menu| {
                    !menu
                        .items
                        .contains(&WorkspaceContextMenuItem::ToggleRespectGitignore)
                }),
                "blank-area context menu must not expose the removed toggle"
            );
        });
    });
}

/// Workspace search keeps its independent, default-on `.gitignore` filtering contract.
#[test]
fn workspace_search_still_respects_gitignore() {
    let temp = tempfile::tempdir().expect("tempdir");
    create_gitignore_workspace(temp.path());

    let matches = search_workspace(
        temp.path(),
        "needle",
        WorkspaceSearchOptions::default(),
        false,
        &AtomicBool::new(false),
    )
    .expect("workspace search");

    assert_eq!(matches.len(), 1, "only the visible file should match");
    assert!(matches[0].path.ends_with("visible.txt"));
    assert!(!matches.iter().any(|m| m.path.ends_with("ignored.txt")));
}

/// Focused-path changes drive Locate availability immediately and duplicate syncs do not notify.
#[gpui::test]
fn focused_file_path_updates_revealability_and_notifies_only_on_change(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("workspace tempdir");
    let outside_temp = tempfile::tempdir().expect("outside tempdir");
    let root = temp.path().to_path_buf();
    fs::write(root.join("inside.txt"), "inside").expect("inside file");
    let outside = outside_temp.path().join("outside.txt");
    fs::write(&outside, "outside").expect("outside file");

    let (sidebar, vcx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("initial scan");
        view
    });

    let notifications = Rc::new(Cell::new(0_usize));
    let observed_notifications = Rc::clone(&notifications);
    vcx.update(|window, cx| {
        window
            .observe(&sidebar, cx, move |_, _, _| {
                observed_notifications.set(observed_notifications.get() + 1);
            })
            .detach();
    });
    vcx.run_until_parked();
    notifications.set(0);

    let inside = normalize_workspace_path(&root.join("inside.txt"));
    vcx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            assert!(!view.has_revealable_active_file());
            view.set_focused_file_path_with_context(Some(inside.clone()), cx);
            assert!(view.has_revealable_active_file());
            // Re-syncing the same active tab must not cause another notification/render.
            view.set_focused_file_path_with_context(Some(inside.clone()), cx);
        });
    });
    vcx.run_until_parked();
    assert_eq!(notifications.get(), 1);

    // An active tab without a file path (for example, an untitled/settings tab) disables Locate.
    vcx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.set_focused_file_path_with_context(None, cx);
            view.set_focused_file_path_with_context(None, cx);
            assert!(!view.has_revealable_active_file());
        });
    });
    vcx.run_until_parked();
    assert_eq!(notifications.get(), 2);

    // A file outside the workspace root is also not revealable, and duplicate syncs stay quiet.
    let outside = normalize_workspace_path(&outside);
    vcx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.set_focused_file_path_with_context(Some(outside.clone()), cx);
            view.set_focused_file_path_with_context(Some(outside.clone()), cx);
            assert!(!view.has_revealable_active_file());
        });
    });
    vcx.run_until_parked();
    assert_eq!(notifications.get(), 3);

    // Returning to an in-root active file re-enables the same Locate action and reveals it.
    vcx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.set_focused_file_path_with_context(Some(inside.clone()), cx);
            assert!(view.has_revealable_active_file());
            assert!(view.reveal_active_file(cx));
            assert!(
                view.selected_path()
                    .is_some_and(|path| path == inside.as_path())
            );
        });
    });
}
