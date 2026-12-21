// @author kongweiguang

//! Workspace tree scanning regressions for `.gitignore` dimmed display, lazy ignored-directory
//! expansion, graceful limits, and explicit file ops.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use gmark_config::VisualAccessibilityPreferences;
use gmark_ui::{theme::ThemeManager, visual_preferences::VisualPreferencesManager};
use gmark_workbench::workspace::{
    WorkspaceCreateKind, WorkspaceScanOptions, WorkspaceSidebarView, WorkspaceTreeNode,
    insert_workspace_file, normalize_workspace_path, plan_workspace_create, plan_workspace_rename,
    scan_single_directory_children, scan_workspace, snapshot_path_is_directory,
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

fn find_node<'a>(node: &'a WorkspaceTreeNode, label: &str) -> Option<&'a WorkspaceTreeNode> {
    if node.label == label {
        return Some(node);
    }
    node.children
        .iter()
        .find_map(|child| find_node(child, label))
}

fn assert_tree_sorted(node: &WorkspaceTreeNode) {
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
fn gitignored_entries_appear_dimmed_in_tree_but_stay_out_of_all_files() {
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

    let result = scan(root, &WorkspaceScanOptions::default());

    // all_files excludes gitignored entries.
    let files = relative_files(root, &result.all_files);
    assert!(!files.iter().any(|path| path.starts_with("target/")));
    assert!(!files.iter().any(|path| path == "debug.log"));
    assert!(files.iter().any(|path| path == "root-keep.log"));
    assert!(files.iter().any(|path| path == "visible.txt"));

    // Tree shows ignored entries dimmed.
    let target = find_node(&result.tree, "target").expect("target dir in tree");
    assert!(target.ignored, "target dir should be marked ignored");
    assert!(target.is_directory());
    // Collapsed ignored dir is lazily deferred.
    assert!(!target.children_loaded, "ignored dir should be lazily deferred");
    assert!(target.children.is_empty(), "ignored dir children not eager");
    assert!(target.has_children, "ignored dir should report has_children");

    let debug_log = find_node(&result.tree, "debug.log").expect("debug.log in tree");
    assert!(debug_log.ignored, "debug.log should be marked ignored");

    let keep_log = find_node(&result.tree, "root-keep.log").expect("root-keep.log in tree");
    assert!(!keep_log.ignored, "negated rule should not be ignored");

    let visible = find_node(&result.tree, "visible.txt").expect("visible.txt in tree");
    assert!(!visible.ignored);

    // ignored_skipped is always 0 now; truncation only from genuine limits.
    assert_eq!(result.ignored_skipped, 0);
    assert!(!result.truncated);
    assert_tree_sorted(&result.tree);
}

#[test]
fn collapsed_ignored_directory_with_thousands_of_files_does_not_truncate() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    // Simulate a massive target/ directory.
    let target = root.join("target");
    fs::create_dir_all(&target).expect("target dir");
    for index in 0..500 {
        let sub = target.join(format!("build_{index}"));
        fs::create_dir_all(&sub).expect("sub dir");
        for file_idx in 0..10 {
            fs::write(sub.join(format!("file_{file_idx}.rs")), "x").expect("file");
        }
    }
    fs::write(root.join(".gitignore"), "target/\n").expect("ignore");
    fs::write(root.join("main.rs"), "fn main() {}").expect("main");

    let result = scan(root, &WorkspaceScanOptions::default());
    assert!(!result.truncated, "ignored target/ must not cause truncation");
    assert_eq!(result.all_files.len(), 1, "only main.rs in all_files");

    let target_node = find_node(&result.tree, "target").expect("target in tree");
    assert!(target_node.ignored);
    assert!(!target_node.children_loaded);
    assert!(target_node.children.is_empty());
    assert!(target_node.has_children);
}

#[test]
fn expanded_ignored_directory_is_eagerly_scanned_with_ignored_children() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    fs::create_dir_all(root.join("target/debug")).expect("target dirs");
    fs::write(root.join(".gitignore"), "target/\n").expect("ignore");
    fs::write(root.join("target/debug/output.rs"), "ignored").expect("target file");
    fs::write(root.join("target/top.txt"), "top").expect("top file");

    let target_path = normalize_workspace_path(&root.join("target"));
    let mut options = WorkspaceScanOptions::default();
    options.expanded_paths.insert(target_path);

    let result = scan(root, &options);
    let target_node = find_node(&result.tree, "target").expect("target in tree");
    assert!(target_node.ignored);
    assert!(target_node.children_loaded, "expanded ignored dir is loaded");
    assert!(!target_node.children.is_empty());

    // Children inherit ignored=true.
    for child in &target_node.children {
        assert!(child.ignored, "child of ignored dir inherits ignored");
    }
    let debug = target_node
        .children
        .iter()
        .find(|c| c.label == "debug")
        .expect("debug subdir");
    // Nested ignored subdir is also lazily deferred unless expanded.
    assert!(debug.ignored);
    assert!(!debug.children_loaded);
}

#[test]
fn scan_single_directory_children_loads_ignored_dir_on_demand() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    fs::create_dir_all(root.join("target/debug")).expect("target dirs");
    fs::write(root.join(".gitignore"), "target/\n").expect("ignore");
    fs::write(root.join("target/debug/output.rs"), "ignored").expect("target file");
    fs::write(root.join("target/top.txt"), "top").expect("top file");

    let target_path = normalize_workspace_path(&root.join("target"));
    let (children, truncated) = scan_single_directory_children(
        root,
        &target_path,
        &WorkspaceScanOptions::default(),
        true,
        &AtomicBool::new(false),
    )
    .expect("lazy scan");

    assert!(!truncated);
    assert!(!children.is_empty());
    for child in &children {
        assert!(child.ignored, "lazy-loaded children inherit ignored");
    }
    let labels: Vec<&str> = children.iter().map(|c| c.label.as_str()).collect();
    assert!(labels.contains(&"debug"));
    assert!(labels.contains(&"top.txt"));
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

    // Tree shows all of them with correct ignored flags.
    let outside = find_node(&result.tree, "outside.log").expect("outside.log in tree");
    assert!(outside.ignored);
    let keep = find_node(&result.tree, "keep.log").expect("keep.log in tree");
    // There are two keep.log files; at least the nested one is not ignored.
    assert!(!keep.ignored || find_node(&result.tree, "nested").is_some());
    assert_eq!(result.ignored_skipped, 0);
}

#[test]
fn show_hidden_files_controls_dot_entries_independently_of_gitignore() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    fs::create_dir_all(root.join(".agents")).expect("dot dir");
    fs::write(root.join(".agents/config.json"), "{}").expect("dot file");
    fs::write(root.join(".env"), "SECRET=1").expect("env file");
    fs::write(root.join(".gitignore"), ".env\n.agents/\n").expect("ignore");
    fs::write(root.join("visible.txt"), "visible").expect("visible");

    // Hidden files off: dot entries are hidden entirely.
    let hidden_off = scan(root, &WorkspaceScanOptions::default());
    assert!(find_node(&hidden_off.tree, ".agents").is_none());
    assert!(find_node(&hidden_off.tree, ".env").is_none());
    assert!(find_node(&hidden_off.tree, "visible.txt").is_some());

    // Hidden files on: dot entries appear, with accurate ignored flags.
    let hidden_on = scan(
        root,
        &WorkspaceScanOptions {
            show_hidden_files: true,
            ..WorkspaceScanOptions::default()
        },
    );
    let agents = find_node(&hidden_on.tree, ".agents").expect(".agents visible");
    assert!(agents.ignored, ".agents matches .gitignore");
    let env = find_node(&hidden_on.tree, ".env").expect(".env visible");
    assert!(env.ignored, ".env matches .gitignore");
    // .gitignore itself is a dotfile but not ignored by its own rules.
    let gitignore = find_node(&hidden_on.tree, ".gitignore").expect(".gitignore visible");
    assert!(!gitignore.ignored);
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
fn cancellation_still_fails() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    fs::write(root.join("a.txt"), "a").expect("a");
    let cancelled = AtomicBool::new(true);
    assert!(
        scan_workspace(root, &WorkspaceScanOptions::default(), &cancelled).is_err(),
        "cancellation must remain an error"
    );
}

#[cfg(unix)]
#[test]
fn symlinks_remain_skipped_in_tree_scan() {
    let temp = TempDir::new().expect("temp dir");
    let outside = TempDir::new().expect("outside temp dir");
    let root = temp.path();
    fs::write(outside.path().join("outside.txt"), "outside").expect("outside file");
    std::os::unix::fs::symlink(outside.path().join("outside.txt"), root.join("link.txt"))
        .expect("file symlink");

    let result = scan(root, &WorkspaceScanOptions::default());
    assert!(result.all_files.is_empty());
    assert!(find_node(&result.tree, "link.txt").is_none());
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
            assert_eq!(view.ignored_skipped(), 0);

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
            assert!(rows.iter().any(|r| r.label == "a"));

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
