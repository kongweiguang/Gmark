// @author kongweiguang

//! Workspace tree scanning regressions for `.gitignore`, graceful limits, and explicit file ops.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use gmark_config::VisualAccessibilityPreferences;
use gmark_ui::{theme::ThemeManager, visual_preferences::VisualPreferencesManager};
use gmark_workbench::workspace::{
    WorkspaceCreateKind, WorkspaceScanOptions, WorkspaceSidebarView, WorkspaceTreeNode,
    insert_workspace_file, normalize_workspace_path, plan_workspace_create, plan_workspace_rename,
    scan_workspace, snapshot_path_is_directory,
};
use gpui::TestAppContext;
use tempfile::TempDir;

fn scan(
    root: &Path,
    options: &WorkspaceScanOptions,
) -> gmark_workbench::workspace::WorkspaceScanResult {
    scan_workspace(root, options, &AtomicBool::new(false)).expect("workspace scan")
}

fn relative_files(root: &Path, files: &[PathBuf]) -> Vec<String> {
    // Normalize both root and scanned paths so Windows 8.3 TempDir aliases strip cleanly.
    let canonical_root = normalize_workspace_path(root);
    let mut result: Vec<String> = files
        .iter()
        .map(|path| {
            let normalized = normalize_workspace_path(path);
            normalized
                .strip_prefix(&canonical_root)
                .unwrap_or(&normalized)
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    result.sort();
    result
}

fn assert_tree_sorted(node: &WorkspaceTreeNode) {
    // Directories are allowed to precede files, so check each adjacent pair by the public sort
    // rule rather than comparing only the label vector.
    for pair in node.children.windows(2) {
        let left = &pair[0];
        let right = &pair[1];
        assert!(
            left.is_directory() || !right.is_directory(),
            "files must not precede directories"
        );
        if left.is_directory() == right.is_directory() {
            assert!(left.label.to_lowercase() <= right.label.to_lowercase());
        }
    }
    for child in &node.children {
        assert_tree_sorted(child);
    }
}

#[test]
fn gitignore_prunes_target_and_files_by_default_and_toggle_reveals_them() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    fs::create_dir_all(root.join("target/debug")).expect("target dirs");
    fs::create_dir_all(root.join(".git")).expect("git metadata");
    fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").expect("git HEAD");
    fs::write(root.join(".gitignore"), "target/\n*.log\n!root-keep.log\n").expect("root ignore");
    fs::write(root.join("target/debug/output.rs"), "ignored").expect("target file");
    fs::write(root.join("debug.log"), "ignored").expect("ignored log");
    fs::write(root.join("root-keep.log"), "kept").expect("negated log");
    fs::write(root.join("visible.txt"), "visible").expect("visible file");

    let filtered = scan(root, &WorkspaceScanOptions::default());
    let files = relative_files(root, &filtered.all_files);
    assert!(!files.iter().any(|path| path.starts_with("target/")));
    assert!(!files.iter().any(|path| path == "debug.log"));
    assert!(files.iter().any(|path| path == "root-keep.log"));
    assert!(files.iter().any(|path| path == "visible.txt"));
    assert!(!filtered.truncated);
    assert!(filtered.ignored_skipped >= 2);

    let revealed = scan(
        root,
        &WorkspaceScanOptions {
            show_hidden_files: true,
            respect_gitignore: false,
            ..WorkspaceScanOptions::default()
        },
    );
    let files = relative_files(root, &revealed.all_files);
    assert!(files.iter().any(|path| path == "target/debug/output.rs"));
    assert!(files.iter().any(|path| path == "debug.log"));
    assert!(!files.iter().any(|path| path == ".git/HEAD"));
    assert_eq!(revealed.ignored_skipped, 0);
}

#[test]
fn nested_gitignore_and_negation_are_scoped_to_their_directory() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    fs::create_dir_all(root.join("nested")).expect("nested dir");
    fs::create_dir_all(root.join("other")).expect("other dir");
    fs::write(root.join(".gitignore"), "*.log\n").expect("root ignore");
    fs::write(root.join("nested/.gitignore"), "!keep.log\nlocal.txt\n").expect("nested ignore");
    for path in [
        "outside.log",
        "nested/drop.log",
        "nested/keep.log",
        "nested/local.txt",
        "nested/visible.txt",
        "other/local.txt",
        "other/keep.log",
    ] {
        fs::write(root.join(path), path).expect("fixture file");
    }

    let result = scan(root, &WorkspaceScanOptions::default());
    let files = relative_files(root, &result.all_files);
    assert!(!files.iter().any(|path| path == "outside.log"));
    assert!(!files.iter().any(|path| path == "nested/drop.log"));
    assert!(!files.iter().any(|path| path == "nested/local.txt"));
    assert!(files.iter().any(|path| path == "nested/keep.log"));
    assert!(files.iter().any(|path| path == "nested/visible.txt"));
    assert!(files.iter().any(|path| path == "other/local.txt"));
    assert!(!files.iter().any(|path| path == "other/keep.log"));
    assert_eq!(result.ignored_skipped, 4);
}

#[test]
fn entry_and_depth_limits_return_sorted_partial_trees_instead_of_errors() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    for name in ["c.txt", "a.txt", "b.txt"] {
        fs::write(root.join(name), name).expect("fixture file");
    }
    let result = scan(
        root,
        &WorkspaceScanOptions {
            max_entries: 2,
            ..WorkspaceScanOptions::default()
        },
    );
    assert!(result.truncated);
    assert_eq!(result.all_files.len(), 2);
    let files = relative_files(root, &result.all_files);
    let mut sorted = files.clone();
    sorted.sort_by_key(|path| path.to_lowercase());
    assert_eq!(files, sorted);
    assert_tree_sorted(&result.tree);

    let deep = TempDir::new().expect("deep temp dir");
    fs::create_dir_all(deep.path().join("one/two")).expect("deep dirs");
    fs::write(deep.path().join("one/two/file.txt"), "deep").expect("deep file");
    let depth_limited = scan(
        deep.path(),
        &WorkspaceScanOptions {
            max_depth: 1,
            ..WorkspaceScanOptions::default()
        },
    );
    assert!(depth_limited.truncated);
    assert!(depth_limited.all_files.is_empty());
    assert_tree_sorted(&depth_limited.tree);

    let empty = TempDir::new().expect("empty temp dir");
    fs::create_dir(empty.path().join("empty")).expect("empty dir");
    let empty_depth = scan(
        empty.path(),
        &WorkspaceScanOptions {
            max_depth: 1,
            ..WorkspaceScanOptions::default()
        },
    );
    assert!(
        !empty_depth.truncated,
        "an empty depth boundary is complete"
    );
}

#[test]
fn ignored_entries_do_not_consume_the_entry_budget_and_cancellation_still_fails() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    fs::write(root.join(".gitignore"), "ignored.txt\n").expect("ignore");
    fs::write(root.join("ignored.txt"), "ignored").expect("ignored");
    fs::write(root.join("a.txt"), "a").expect("a");
    fs::write(root.join("b.txt"), "b").expect("b");
    let result = scan(
        root,
        &WorkspaceScanOptions {
            max_entries: 2,
            ..WorkspaceScanOptions::default()
        },
    );
    assert!(!result.truncated);
    assert_eq!(result.all_files.len(), 2);
    assert_eq!(result.ignored_skipped, 1);

    let cancelled = AtomicBool::new(true);
    assert!(
        scan_workspace(root, &WorkspaceScanOptions::default(), &cancelled).is_err(),
        "cancellation must remain an error"
    );
}

#[cfg(unix)]
#[test]
fn symlinks_remain_skipped_when_gitignore_is_disabled() {
    let temp = TempDir::new().expect("temp dir");
    let outside = TempDir::new().expect("outside temp dir");
    let root = temp.path();
    fs::write(outside.path().join("outside.txt"), "outside").expect("outside file");
    fs::create_dir(outside.path().join("outside-dir")).expect("outside dir");
    fs::write(outside.path().join("outside-dir/nested.txt"), "nested").expect("nested file");
    std::os::unix::fs::symlink(outside.path().join("outside.txt"), root.join("link.txt"))
        .expect("file symlink");
    std::os::unix::fs::symlink(outside.path().join("outside-dir"), root.join("link-dir"))
        .expect("dir symlink");

    let result = scan(
        root,
        &WorkspaceScanOptions {
            respect_gitignore: false,
            ..WorkspaceScanOptions::default()
        },
    );
    assert!(result.all_files.is_empty());
    assert!(result.tree.children.is_empty());
}

#[test]
fn ignored_pinned_directory_is_not_counted_twice() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    let ignored = root.join("ignored");
    fs::create_dir(&ignored).expect("ignored dir");
    fs::write(root.join(".gitignore"), "ignored/\n").expect("ignore");
    let result = scan(
        root,
        &WorkspaceScanOptions {
            pinned_empty_directories: vec![ignored],
            ..WorkspaceScanOptions::default()
        },
    );
    assert_eq!(result.ignored_skipped, 1);
    assert!(!result.truncated);
}

#[test]
fn explicit_create_and_rename_do_not_depend_on_a_complete_tree_snapshot() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    let parent = root.join("parent-not-in-partial-scan");
    fs::create_dir_all(&parent).expect("parent");
    fs::write(parent.join("old.txt"), "old").expect("old file");
    fs::write(root.join("aaa.txt"), "a").expect("aaa");
    fs::write(root.join("zzz.txt"), "z").expect("zzz");
    let mut partial = scan(
        root,
        &WorkspaceScanOptions {
            max_entries: 1,
            ..WorkspaceScanOptions::default()
        },
    );
    assert!(partial.truncated);

    let create = plan_workspace_create(root, &parent, "created.md", WorkspaceCreateKind::File)
        .expect("explicit create plan");
    create.execute().expect("execute create");
    insert_workspace_file(&mut partial.tree, &partial.root, &create.path);
    assert_eq!(
        snapshot_path_is_directory(&partial.tree, &create.path),
        Some(false)
    );

    let rename = plan_workspace_rename(root, &create.path, "renamed.md").expect("rename plan");
    rename.execute().expect("execute rename");
    assert!(rename.destination.is_file());
    assert!(!create.path.exists());
}

#[gpui::test]
fn sidebar_rescan_preserves_expansion_and_selection_and_toggles_ignore_state(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("src")).expect("src dir");
    fs::write(root.join(".gitignore"), "ignored.txt\n").expect("ignore");
    fs::write(root.join("ignored.txt"), "ignored").expect("ignored file");
    fs::write(root.join("src/lib.rs"), "pub fn visible() {}\n").expect("source file");

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("initial scan");
        view
    });

    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            assert!(view.respect_gitignore());
            assert_eq!(view.ignored_skipped(), 1);
            assert!(!view.scan_truncated());
            let rows = view.visible_rows(cx);
            let directory = rows
                .iter()
                .find(|row| row.label == "src")
                .cloned()
                .expect("src row");
            view.activate_row(&directory, window, cx);
            let rows = view.visible_rows(cx);
            let file = rows
                .iter()
                .find(|row| row.label == "lib.rs")
                .cloned()
                .expect("lib row");
            view.activate_row(&file, window, cx);
            assert!(
                view.selected_path()
                    .is_some_and(|path| path.ends_with("src/lib.rs"))
            );

            view.scan_root_sync(root.clone(), cx)
                .expect("same-root rescan");
            assert!(
                view.selected_path()
                    .is_some_and(|path| path.ends_with("src/lib.rs"))
            );
            let rows = view.visible_rows(cx);
            assert!(
                rows.iter()
                    .find(|row| row.label == "src")
                    .is_some_and(|row| row.expanded)
            );
            assert!(rows.iter().any(|row| row.label == "lib.rs"));
        });
    });

    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| view.set_respect_gitignore(false, cx));
    });
    visual_cx.run_until_parked();
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(!view.respect_gitignore());
            assert_eq!(view.ignored_skipped(), 0);
            assert!(
                view.all_files()
                    .iter()
                    .any(|path| path.ends_with("ignored.txt"))
            );
        });
    });
}
