// @author kongweiguang

//! Regression tests for sidebar `.gitignore` visibility, lazy loading, ordered positioning, drop hints, and `.git` metadata exclusion.

use gmark_config::VisualAccessibilityPreferences;
use gmark_ui::{theme::ThemeManager, visual_preferences::VisualPreferencesManager};
use gmark_workbench::workspace::WorkspaceSidebarView;
use gpui::TestAppContext;

use super::*;
#[gpui::test]
fn sidebar_tree_shows_ignored_dimmed_and_supports_lazy_expansion(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("src")).expect("src dir");
    fs::create_dir_all(root.join("target/debug")).expect("target dirs");
    fs::write(root.join(".gitignore"), "target/\nignored.txt\n").expect("ignore");
    fs::write(root.join("ignored.txt"), "ignored").expect("ignored file");
    fs::write(root.join("target/debug/output.rs"), "ignored").expect("target file");
    fs::write(root.join("src/lib.rs"), "pub fn visible() {}\n").expect("source file");

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("initial scan");
        view
    });

    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            assert!(!view.scan_truncated());

            let rows = view.visible_rows(cx);
            // Ignored entries appear in visible rows.
            let target_row = rows
                .iter()
                .find(|row| row.label == "target")
                .cloned()
                .expect("target row");
            assert!(target_row.ignored, "target row is dimmed");
            assert!(!target_row.children_loaded, "target is lazily deferred");
            assert!(target_row.has_children, "target shows chevron");

            let ignored_row = rows
                .iter()
                .find(|row| row.label == "ignored.txt")
                .cloned()
                .expect("ignored.txt row");
            assert!(ignored_row.ignored);

            // all_files excludes ignored entries.
            assert!(
                !view
                    .all_files()
                    .iter()
                    .any(|path| path.ends_with("ignored.txt"))
            );
            assert!(
                !view
                    .all_files()
                    .iter()
                    .any(|path| path.to_string_lossy().contains("target"))
            );

            // Expand the ignored target directory; triggers lazy load.
            view.activate_row(&target_row, window, cx);
        });
    });

    // Allow the background lazy load to complete.
    visual_cx.run_until_parked();

    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, cx| {
            let rows = view.visible_rows(cx);
            let target_row = rows
                .iter()
                .find(|row| row.label == "target")
                .expect("target row after expand");
            assert!(target_row.expanded, "target should be expanded");
            // After lazy load, children should be visible.
            let has_debug = rows.iter().any(|row| row.label == "debug");
            assert!(has_debug, "lazy-loaded children should appear");
        });
    });
}

#[gpui::test]
fn sidebar_toolbar_helpers_collapse_and_reveal(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("a/b/c")).expect("deep dirs");
    fs::write(root.join("a/b/c/deep.txt"), "deep").expect("deep file");
    fs::write(root.join("top.txt"), "top").expect("top file");

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("initial scan");
        view
    });

    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            // Iteratively expand all directories level by level.
            for _ in 0..10 {
                let rows = view.visible_rows(cx);
                let collapsed: Vec<String> = rows
                    .iter()
                    .filter(|r| r.has_children && !r.expanded)
                    .map(|r| r.id.clone())
                    .collect();
                if collapsed.is_empty() {
                    break;
                }
                for id in collapsed {
                    view.toggle_directory(&id, cx);
                }
            }
            let rows = view.visible_rows(cx);
            assert!(rows.iter().any(|r| r.label == "deep.txt"));

            // collapse_all_folders collapses everything except root.
            view.collapse_all_folders(cx);
            let rows = view.visible_rows(cx);
            assert!(!rows.iter().any(|r| r.label == "deep.txt"));
            assert!(
                rows.iter().any(|r| r.label == "a / b / c"),
                "single-child chain compacts into one row: {rows:?}"
            );

            // has_revealable_active_file is false without a focused file.
            assert!(!view.has_revealable_active_file());
        });
    });

    // Set a focused file path and reveal it.
    let deep_path = normalize_workspace_path(&root.join("a/b/c/deep.txt"));
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.set_focused_file_path(Some(deep_path.clone()));
            assert!(view.has_revealable_active_file());
            let revealed = view.reveal_active_file(cx);
            assert!(revealed);
            assert!(
                view.selected_path()
                    .is_some_and(|p| p.ends_with("deep.txt"))
            );
            let rows = view.visible_rows(cx);
            assert!(rows.iter().any(|r| r.label == "deep.txt"));
        });
    });
}

/// R2 regression: multi-level nested ignored ancestor reveal materializes sequentially
/// (target -> generated -> deep), selects file.md, and records the scrolled row index.
#[gpui::test]
fn sequential_reveal_materializes_nested_ignored_ancestors_and_scrolls(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    // Build root/target/generated/deep/file.md where target/ is gitignored.
    fs::create_dir_all(root.join("target/generated/deep")).expect("nested dirs");
    fs::write(root.join(".gitignore"), "target/\n").expect("ignore");
    fs::write(root.join("target/generated/deep/file.md"), "# deep\n").expect("deep file");
    fs::write(root.join("top.txt"), "top").expect("top file");

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("initial scan");
        view
    });

    let deep_path = normalize_workspace_path(&root.join("target/generated/deep/file.md"));
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            // Initially, target is lazily deferred; file.md is not in visible rows.
            let rows = view.visible_rows(cx);
            assert!(!rows.iter().any(|r| r.label == "file.md"));
            let target_row = rows
                .iter()
                .find(|r| r.label == "target")
                .expect("target row");
            assert!(!target_row.children_loaded, "target starts lazily deferred");

            view.set_focused_file_path(Some(deep_path.clone()));
            assert!(view.has_revealable_active_file());
            assert!(view.reveal_active_file(cx));
            // After the first reveal call, the shallowest unloaded ancestor (target)
            // should have been expanded and a lazy load spawned.
            assert!(view.has_pending_reveal_target());
        });
    });

    // Run until all sequential lazy loads complete.
    visual_cx.run_until_parked();

    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, cx| {
            let rows = view.visible_rows(cx);
            // All ancestors materialized and compacted: target / generated / deep -> file.md
            let compact_row = rows
                .iter()
                .find(|r| r.label == "target / generated / deep")
                .expect("compacted target / generated / deep row");
            let seg_labels: Vec<&str> = compact_row
                .compact_segments
                .iter()
                .map(|seg| seg.label.as_str())
                .collect();
            assert_eq!(seg_labels, vec!["target", "generated", "deep"]);
            assert!(
                rows.iter().any(|r| r.label == "file.md"),
                "file.md materialized"
            );
            // Target file is selected.
            assert!(
                view.selected_path().is_some_and(|p| p.ends_with("file.md")),
                "file.md should be selected"
            );
            // The scrolled row index was recorded and points at file.md.
            let idx = view
                .last_revealed_row_index()
                .expect("revealed row index recorded");
            assert_eq!(
                rows[idx].label, "file.md",
                "scrolled row index targets file.md"
            );
            // Pending reveal target cleared after successful materialization.
            assert!(!view.has_pending_reveal_target());
        });
    });
}

/// R2 regression: start_scan bumps TreeRevision and discards in-flight lazy results.
#[gpui::test]
fn start_scan_invalidates_in_flight_lazy_loads(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("target/debug")).expect("target dirs");
    fs::write(root.join(".gitignore"), "target/\n").expect("ignore");
    fs::write(root.join("target/debug/output.rs"), "ignored").expect("target file");

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("initial scan");
        view
    });

    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            let rows = view.visible_rows(cx);
            let target_row = rows
                .iter()
                .find(|r| r.label == "target")
                .expect("target row");
            // Expand target to spawn a lazy load under the current revision.
            view.toggle_directory(&target_row.id, cx);
            let rev_before = view.tree_revision().clone();
            // Now trigger a full rescan, which bumps the revision and cancels lazy loads.
            view.start_scan(root.clone(), cx);
            assert_ne!(
                view.tree_revision().scan_generation,
                rev_before.scan_generation,
                "start_scan must bump scan_generation"
            );
        });
    });

    visual_cx.run_until_parked();

    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, cx| {
            // After the rescan completes, the tree reflects the fresh scan.
            // The stale lazy result (if it arrived) must not have merged.
            assert!(view.file_tree().is_some());
            let rows = view.visible_rows(cx);
            assert!(rows.iter().any(|r| r.label == "target"));
        });
    });
}

/// R2 regression: lazy-load truncation propagates into tree status.
#[test]
fn lazy_load_truncation_propagates_to_scan_truncated() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    // Create an ignored directory with enough entries to exceed a tiny max_entries on lazy load.
    fs::create_dir_all(root.join("target")).expect("target dir");
    fs::write(root.join(".gitignore"), "target/\n").expect("ignore");
    for i in 0..10 {
        fs::write(root.join(format!("target/file_{i}.txt")), "x").expect("file");
    }

    // Directly verify the scan_single_directory_children truncation flag propagates.
    let target_path = normalize_workspace_path(&root.join("target"));
    let options = WorkspaceScanOptions {
        max_entries: 2,
        ..WorkspaceScanOptions::default()
    };
    let (_children, truncated) = scan_single_directory_children(
        &root,
        &target_path,
        &options,
        true,
        &AtomicBool::new(false),
    )
    .expect("lazy scan");
    assert!(
        truncated,
        "tiny max_entries must truncate the lazy directory scan"
    );
}

/// R2 regression: dropping a folder when root is None mounts that folder directly
/// instead of discarding it or popping up the OS picker dialog.
#[gpui::test]
fn no_root_folder_drop_routes_to_open_folder(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
    let temp = TempDir::new().expect("temp dir");
    let dropped_dir = temp.path().join("dropped-folder");
    fs::create_dir_all(&dropped_dir).expect("dropped dir");
    fs::write(dropped_dir.join("file.txt"), "content").expect("file");

    let open_folder_called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let open_folder_flag = std::sync::Arc::clone(&open_folder_called);

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        // No root set — view starts with root == None.
        view.set_on_open_folder(std::sync::Arc::new(move |_window, _cx| {
            open_folder_flag.store(true, std::sync::atomic::Ordering::Release);
        }));
        view
    });

    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            assert!(view.workspace_root().is_none(), "root must be None");
            view.handle_external_drop(vec![dropped_dir.clone()], window, cx);
        });
    });
    visual_cx.run_until_parked();

    assert!(
        !open_folder_called.load(std::sync::atomic::Ordering::Acquire),
        "dropping a folder with no root must mount it directly instead of opening the OS picker"
    );
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, cx| {
            let root = view.workspace_root().expect("dropped folder mounted");
            assert_eq!(
                normalize_workspace_path(&root),
                normalize_workspace_path(&dropped_dir)
            );
            assert!(
                view.visible_rows(cx)
                    .iter()
                    .any(|row| row.label == "file.txt"),
                "dropped folder contents must render after scan completes"
            );
        });
    });
}

/// R2 regression: copy completion surfaces a localized notice from format_drop_copy_notice.
#[gpui::test]
fn copy_completion_surfaces_localized_notice(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::write(root.join("existing.txt"), "existing").expect("existing file");

    let source_dir = TempDir::new().expect("source dir");
    let source_file = source_dir.path().join("new-file.txt");
    fs::write(&source_file, "new content").expect("source file");

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("initial scan");
        view
    });

    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            assert!(view.drop_copy_notice().is_none(), "no notice before drop");
            view.handle_external_drop_into_target(vec![source_file.clone()], root.clone(), cx);
        });
    });

    // Allow the background copy task to complete.
    visual_cx.run_until_parked();

    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _cx| {
            let notice = view
                .drop_copy_notice()
                .expect("copy notice must be surfaced");
            let (_is_warning, message) = notice;
            assert!(!message.is_empty(), "copy notice message must not be empty");
            // The file should have been copied into the workspace root.
            assert!(root.join("new-file.txt").is_file(), "file must be copied");
        });
    });
}

/// P1-N6 regression: direct lazy scan on `.git` or nested `.git/refs` returns empty without
/// exposing repository metadata entries.
#[test]
fn scan_single_directory_children_excludes_git_metadata_paths() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    let git_dir = root.join(".git");
    let git_refs = git_dir.join("refs");
    let git_heads = git_refs.join("heads");
    fs::create_dir_all(&git_heads).expect("git dirs");
    fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n").expect("HEAD");
    fs::write(
        git_heads.join("main"),
        "0000000000000000000000000000000000000000\n",
    )
    .expect("main");

    let (git_children, git_truncated) = scan_single_directory_children(
        root,
        &git_dir,
        &WorkspaceScanOptions::default(),
        true,
        &AtomicBool::new(false),
    )
    .expect("scan .git");
    assert!(git_children.is_empty(), ".git must return empty children");
    assert!(!git_truncated, "excluded .git must not report truncated");

    let (refs_children, refs_truncated) = scan_single_directory_children(
        root,
        &git_refs,
        &WorkspaceScanOptions::default(),
        true,
        &AtomicBool::new(false),
    )
    .expect("scan .git/refs");
    assert!(
        refs_children.is_empty(),
        ".git/refs must return empty children"
    );
    assert!(
        !refs_truncated,
        "excluded .git/refs must not report truncated"
    );
}
