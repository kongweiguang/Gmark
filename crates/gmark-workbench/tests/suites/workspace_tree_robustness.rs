// @author kongweiguang

//! Workspace file-tree robustness regressions covering virtualized layout under truncation,
//! breadth-first scan fairness with lazy fallback, dotfile peek resilience, single-level lazy
//! directory loading, truncation recovery on collapse, and incremental tree invariants.

use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use gmark_config::VisualAccessibilityPreferences;
use gmark_ui::{theme::ThemeManager, visual_preferences::VisualPreferencesManager};
use gmark_workbench::workspace::{
    WORKSPACE_SCAN_MAX_ENTRIES, WorkspaceScanOptions, WorkspaceSidebarView, WorkspaceTreeNode,
    normalize_workspace_path, remove_workspace_path, scan_single_directory_children,
    scan_workspace, stable_node_hash,
    tree::{strip_workspace_prefix, workspace_path_is_git_metadata_dir},
};

#[path = "workspace_tree_robustness/progressive_scan.rs"]
mod progressive_scan;
use gpui::{TestAppContext, px, size};
use tempfile::TempDir;

/// Initializes minimal global services required by GPUI sidebar rendering tests.
fn init_sidebar_test(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
}

fn find_node<'a>(node: &'a WorkspaceTreeNode, label: &str) -> Option<&'a WorkspaceTreeNode> {
    if node.label == label {
        return Some(node);
    }
    node.children
        .iter()
        .find_map(|child| find_node(child, label))
}

fn scan(
    root: &Path,
    options: &WorkspaceScanOptions,
) -> gmark_workbench::workspace::WorkspaceScanResult {
    scan_workspace(root, options, &AtomicBool::new(false)).expect("workspace scan")
}

/// Regression for the blank truncated file tree: when `scan_truncated()` is true,
/// the warning banner and the virtualized `uniform_list` rows must BOTH render with
/// positive height rather than collapsing the list to 0px.
#[gpui::test]
fn truncated_sidebar_still_renders_visible_tree_rows_with_positive_bounds(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    // Five direct files with max_entries=2 genuinely truncate the root's own listing.
    for idx in 0..5 {
        fs::write(root.join(format!("file_{idx}.txt")), "content").expect("root file");
    }

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.set_scan_max_entries(2);
        view.scan_root_sync(root.clone(), cx)
            .expect("truncated initial scan");
        view
    });
    visual_cx.simulate_resize(size(px(1280.0), px(800.0)));
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));

    let (truncated, root_row_selector, child_row_selector) = visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, cx| {
            let rows = view.visible_rows(cx);
            let root_row = rows.iter().find(|r| r.depth == 0).expect("root row");
            let child_row = rows.iter().find(|r| r.depth == 1).expect("child row");
            (
                view.scan_truncated(),
                format!("wb-tree-row-{}", stable_node_hash(&root_row.id)),
                format!("wb-tree-row-{}", stable_node_hash(&child_row.id)),
            )
        })
    });

    assert!(
        truncated,
        "directly truncated root should trigger scan_truncated"
    );
    let banner_bounds = visual_cx
        .debug_bounds("wb-workspace-scan-truncated")
        .expect("truncation notice must render");
    assert!(
        f32::from(banner_bounds.size.height) > 0.0,
        "truncation banner must have positive height"
    );

    let root_row_selector: &'static str = Box::leak(root_row_selector.into_boxed_str());
    let child_row_selector: &'static str = Box::leak(child_row_selector.into_boxed_str());
    let root_bounds = visual_cx
        .debug_bounds(root_row_selector)
        .expect("root tree row must render even when truncated");
    assert!(
        f32::from(root_bounds.size.height) > 0.0,
        "root tree row must have positive height when truncated"
    );
    let child_bounds = visual_cx
        .debug_bounds(child_row_selector)
        .expect("child tree row must render even when truncated");
    assert!(
        f32::from(child_bounds.size.height) > 0.0,
        "child tree row must have positive height when truncated"
    );
    assert!(
        visual_cx
            .debug_bounds("wb-workspace-root-toolbar")
            .is_some(),
        "root toolbar must remain rendered when truncated"
    );
}

/// Breadth-first fairness: one huge early non-ignored directory must NOT starve sibling
/// top-level directories or files, and deferred directories must stay lazily expandable.
#[test]
fn bfs_scan_does_not_starve_root_siblings_and_defers_unfinished_dirs() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();

    let huge = root.join("aaa_huge");
    fs::create_dir_all(&huge).expect("aaa_huge");
    for i in 0..30 {
        fs::write(huge.join(format!("item_{i:02}.txt")), "x").expect("huge item");
    }
    fs::create_dir_all(root.join("zzz_sibling")).expect("zzz_sibling");
    fs::write(root.join("zzz_sibling/keep.rs"), "pub fn ok() {}").expect("sibling file");
    fs::write(root.join("README.md"), "# root").expect("readme");

    let result = scan(
        root,
        &WorkspaceScanOptions {
            max_entries: 10,
            ..WorkspaceScanOptions::default()
        },
    );

    assert!(result.truncated, "budget exceeded should mark truncated");
    // All top-level siblings must be materialized before descending into aaa_huge.
    let huge_node = find_node(&result.tree, "aaa_huge").expect("aaa_huge at root");
    let sibling_node = find_node(&result.tree, "zzz_sibling").expect("zzz_sibling at root");
    assert!(
        find_node(&result.tree, "README.md").is_some(),
        "README.md must not be starved by aaa_huge"
    );

    // At least one of the deferred dirs must remain lazily expandable instead of a dead end.
    assert!(
        !huge_node.children_loaded && huge_node.has_children,
        "unfinished huge dir must be marked lazily expandable (children_loaded=false, has_children=true)"
    );
    // Sibling dir should either be loaded with keep.rs or marked lazily expandable.
    assert!(
        (sibling_node.children_loaded && find_node(sibling_node, "keep.rs").is_some())
            || (!sibling_node.children_loaded && sibling_node.has_children),
        "sibling dir must not be a dead end"
    );
}

/// Depth-limited non-ignored directories must remain lazily expandable instead of dead ends.
#[test]
fn depth_limited_non_ignored_directory_stays_lazily_expandable() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    fs::create_dir_all(root.join("one/two")).expect("deep dirs");
    fs::write(root.join("one/two/file.txt"), "deep").expect("deep file");

    let result = scan(
        root,
        &WorkspaceScanOptions {
            max_depth: 1,
            ..WorkspaceScanOptions::default()
        },
    );

    assert!(result.truncated);
    let one = find_node(&result.tree, "one").expect("one dir");
    assert!(
        !one.children_loaded,
        "depth-limited directory must be deferred for lazy load"
    );
    assert!(
        one.has_children,
        "depth-limited non-empty directory must still display expand chevron"
    );
}

/// Single-level lazy load for a non-ignored directory must load direct children only and
/// leave nested subdirectories deferred rather than re-triggering a deep recursive crawl.
#[test]
fn scan_single_directory_children_loads_one_level_for_non_ignored_dirs() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    fs::create_dir_all(root.join("parent/sub/nested")).expect("nested dirs");
    fs::write(root.join("parent/direct.txt"), "direct").expect("direct");
    fs::write(root.join("parent/sub/nested/deep.txt"), "deep").expect("deep");

    let parent_path = normalize_workspace_path(&root.join("parent"));
    let (children, truncated) = scan_single_directory_children(
        root,
        &parent_path,
        &WorkspaceScanOptions::default(),
        false,
        &AtomicBool::new(false),
    )
    .expect("single dir scan");

    assert!(!truncated);
    assert!(children.iter().any(|n| n.label == "direct.txt"));
    let sub = children
        .iter()
        .find(|n| n.label == "sub")
        .expect("direct child dir sub");
    assert!(
        !sub.children_loaded,
        "single-directory lazy scan must keep child subdirs lazily deferred"
    );
    assert!(sub.has_children, "sub must still show expand chevron");
    assert!(
        sub.children.is_empty(),
        "sub must not have eagerly loaded grandchildren"
    );
}

/// On NTFS/alphabetical filesystems, dotfiles sort before normal entries; an ignored
/// directory with >8 dotfiles followed by a visible file must still report `has_children=true`.
#[test]
fn ignored_directory_with_many_dotfiles_still_detects_visible_child() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    let ignored_dir = root.join("ignored_repo");
    fs::create_dir_all(&ignored_dir).expect("ignored_repo");
    fs::write(root.join(".gitignore"), "ignored_repo/\n").expect("gitignore");
    for i in 0..15 {
        fs::write(ignored_dir.join(format!(".dot_{i:02}")), "hidden").expect("dotfile");
    }
    fs::write(ignored_dir.join("visible.txt"), "visible").expect("visible file");

    let result = scan(
        root,
        &WorkspaceScanOptions {
            show_hidden_files: false,
            ..WorkspaceScanOptions::default()
        },
    );

    let dir_node = find_node(&result.tree, "ignored_repo").expect("ignored_repo node");
    assert!(dir_node.ignored);
    assert!(!dir_node.children_loaded);
    assert!(
        dir_node.has_children,
        "directory with >8 leading dotfiles and a visible file must still be expandable"
    );
}

/// Deleting the last child from a loaded directory must clear `has_children` so no stale
/// expand chevron remains.
#[test]
fn remove_workspace_path_clears_has_children_when_last_child_removed() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    fs::create_dir_all(root.join("folder")).expect("folder");
    let only_file = root.join("folder/only.txt");
    fs::write(&only_file, "only").expect("only file");

    let mut result = scan(root, &WorkspaceScanOptions::default());
    let folder_before = find_node(&result.tree, "folder").expect("folder before");
    assert!(folder_before.has_children);

    let canonical_only = normalize_workspace_path(&only_file);
    assert!(remove_workspace_path(&mut result.tree, &canonical_only));

    let folder_after = find_node(&result.tree, "folder").expect("folder after");
    assert!(folder_after.children.is_empty());
    assert!(
        !folder_after.has_children,
        "empty loaded directory must clear has_children after deleting its last child"
    );
}

/// Expanding a truncated ignored directory surfaces `scan_truncated()` while keeping rows
/// rendered with positive height, and collapsing it clears the truncation notice instead of
/// sticking forever.
#[gpui::test]
fn collapsing_truncated_lazy_directory_clears_truncation_notice(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    let target = root.join("target");
    fs::create_dir_all(&target).expect("target");
    fs::write(root.join(".gitignore"), "target/\n").expect("gitignore");
    fs::write(root.join("main.rs"), "fn main() {}").expect("main");
    for i in 0..12 {
        fs::write(target.join(format!("artifact_{i:02}.o")), "x").expect("artifact");
    }

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.set_scan_max_entries(5);
        view.scan_root_sync(root.clone(), cx).expect("initial scan");
        view
    });
    visual_cx.simulate_resize(size(px(1280.0), px(800.0)));
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));

    // Before expanding target/, initial scan only saw 2 root items (target + main.rs) -> not truncated.
    let target_row = visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            assert!(!view.scan_truncated());
            let rows = view.visible_rows(cx);
            let target_row = rows
                .iter()
                .find(|r| r.label == "target")
                .cloned()
                .expect("target row");
            view.activate_row(&target_row, window, cx);
            target_row
        })
    });
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));

    // After lazy load hits max_entries=5: scan_truncated() is true AND both banner and rows render!
    let main_selector = visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, cx| {
            assert!(
                view.scan_truncated(),
                "truncated lazy load must surface scan_truncated"
            );
            let rows = view.visible_rows(cx);
            assert!(
                rows.iter().any(|r| r.label.starts_with("artifact_")),
                "partial lazy children must still appear"
            );
            let main_row = rows.iter().find(|r| r.label == "main.rs").expect("main.rs");
            format!("wb-tree-row-{}", stable_node_hash(&main_row.id))
        })
    });
    let main_selector: &'static str = Box::leak(main_selector.into_boxed_str());
    assert!(
        visual_cx
            .debug_bounds("wb-workspace-scan-truncated")
            .is_some(),
        "truncation banner must appear when truncated lazy dir is expanded"
    );
    let main_bounds = visual_cx
        .debug_bounds(main_selector)
        .expect("tree rows must remain visible under lazy truncation");
    assert!(f32::from(main_bounds.size.height) > 0.0);

    // Collapsing the truncated lazy directory clears the truncation notice.
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.toggle_directory(&target_row.id, cx);
            assert!(
                !view.scan_truncated(),
                "collapsing the truncated lazy dir must clear scan_truncated"
            );
        });
    });
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        visual_cx
            .debug_bounds("wb-workspace-scan-truncated")
            .is_none(),
        "truncation banner must disappear after collapsing the truncated lazy dir"
    );
}

/// A non-ignored directory deferred by BFS budget limit can still be lazily expanded and
/// sequentially revealed via `reveal_active_file`.
#[gpui::test]
fn budget_deferred_non_ignored_dir_reveals_lazily(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    let huge = root.join("aaa_huge");
    fs::create_dir_all(huge.join("nested")).expect("aaa_huge/nested");
    for i in 0..10 {
        fs::write(huge.join(format!("item_{i:02}.txt")), "x").expect("item");
    }
    let deep_target = huge.join("nested/target.md");
    fs::write(&deep_target, "# deep target\n").expect("target.md");
    fs::write(root.join("README.md"), "# root\n").expect("readme");

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.set_scan_max_entries(5);
        view.scan_root_sync(root.clone(), cx)
            .expect("budgeted initial scan");
        view
    });

    // Increase limit before lazy reveal so nested lazy loads can see all direct children.
    let canonical_target = normalize_workspace_path(&deep_target);
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            assert!(
                !view.scan_truncated(),
                "deferred huge dir must not surface a false truncation banner"
            );
            let rows = view.visible_rows(cx);
            let huge_row = rows
                .iter()
                .find(|r| r.label == "aaa_huge")
                .expect("aaa_huge present at root");
            assert!(!huge_row.children_loaded, "aaa_huge deferred by BFS budget");
            assert!(huge_row.has_children, "aaa_huge shows chevron");
            assert!(
                rows.iter().any(|r| r.label == "README.md"),
                "root sibling README.md preserved"
            );

            view.set_scan_max_entries(WORKSPACE_SCAN_MAX_ENTRIES);
            view.set_focused_file_path(Some(canonical_target.clone()));
            assert!(view.reveal_active_file(cx));
        });
    });

    visual_cx.run_until_parked();

    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, cx| {
            let rows = view.visible_rows(cx);
            assert!(
                rows.iter().any(|r| r.label == "target.md"),
                "target.md materialized through deferred non-ignored ancestors"
            );
            assert!(
                view.selected_path()
                    .is_some_and(|p| p.ends_with("target.md"))
            );
            assert!(view.last_revealed_row_index().is_some());
            assert!(!view.has_pending_reveal_target());
        });
    });
}

/// Deep depth-deferred workspaces must not surface a false truncation banner because no
/// directory's own direct listing was actually cut off.
#[gpui::test]
fn deep_or_deferred_workspace_does_not_show_false_truncation_banner(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    let mut deep = root.join("aaa_deep_chain");
    for idx in 0..68 {
        deep = deep.join(format!("d{idx}"));
    }
    fs::create_dir_all(&deep).expect("deep directory chain");
    fs::write(deep.join("leaf.md"), "# leaf\n").expect("deep leaf");
    fs::write(root.join("README.md"), "# root\n").expect("readme");
    fs::create_dir_all(root.join("src")).expect("src dir");
    fs::write(root.join("src/main.rs"), "fn main() {}").expect("main");

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx)
            .expect("deep initial scan");
        view
    });
    visual_cx.simulate_resize(size(px(1280.0), px(800.0)));
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));

    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(
                !view.scan_truncated(),
                "depth-deferred directories must not report scan_truncated"
            );
        });
    });
    assert!(
        visual_cx
            .debug_bounds("wb-workspace-scan-truncated")
            .is_none(),
        "depth-deferred workspace must not render the truncation banner"
    );
}

/// Lazy single-directory scanning must reject a canonical directory outside the workspace root.
#[test]
fn scan_single_directory_children_rejects_directory_outside_root() {
    let root = TempDir::new().expect("root temp dir");
    let sibling = TempDir::new().expect("sibling temp dir");
    fs::write(sibling.path().join("outside.txt"), "outside").expect("outside file");

    let error = scan_single_directory_children(
        root.path(),
        sibling.path(),
        &WorkspaceScanOptions::default(),
        false,
        &AtomicBool::new(false),
    )
    .expect_err("directory outside root must be rejected");
    let message = error.to_string();
    assert!(
        message.contains("outside workspace root"),
        "unexpected error: {message}"
    );
}

/// Many oversized sibling directories must stay bounded, leave the small sibling loaded, and
/// keep every unfinished root sibling lazily expandable instead of starving or hanging.
#[test]
fn many_oversized_sibling_directories_stay_bounded_and_preserve_root_siblings() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    for dir_idx in 0..16 {
        let dir = root.join(format!("sib_{dir_idx:02}"));
        fs::create_dir_all(&dir).expect("sibling dir");
        for file_idx in 0..80 {
            fs::write(dir.join(format!("file_{file_idx:03}.txt")), "x").expect("oversized file");
        }
    }
    fs::create_dir_all(root.join("zzz_small")).expect("small sibling");
    fs::write(root.join("zzz_small/keep.rs"), "pub fn ok() {}").expect("small sibling file");
    fs::write(root.join("README.md"), "# root").expect("root readme");

    let result = scan(
        root,
        &WorkspaceScanOptions {
            max_entries: 20,
            ..WorkspaceScanOptions::default()
        },
    );

    assert!(
        result.truncated,
        "oversized siblings must trigger truncation"
    );
    for dir_idx in 0..16 {
        let name = format!("sib_{dir_idx:02}");
        let node = find_node(&result.tree, &name).expect("root sibling present");
        assert!(
            !node.children_loaded && node.has_children,
            "oversized sibling must remain lazily expandable"
        );
    }
    let small = find_node(&result.tree, "zzz_small").expect("small sibling at root");
    assert!(small.children_loaded, "small sibling must be fully loaded");
    assert!(
        find_node(small, "keep.rs").is_some(),
        "small root sibling must not be starved"
    );
    assert!(
        find_node(&result.tree, "README.md").is_some(),
        "root file must not be starved"
    );
    assert_eq!(
        result.all_files.len(),
        2,
        "deferred oversized siblings must not be fully traversed"
    );
}

/// Zero entry/depth budgets must handle empty and non-empty roots cleanly without panicking.
#[test]
fn zero_entry_and_depth_budgets_handle_empty_and_non_empty_roots() {
    let empty = TempDir::new().expect("empty temp dir");
    let empty_zero_entries = scan(
        empty.path(),
        &WorkspaceScanOptions {
            max_entries: 0,
            ..WorkspaceScanOptions::default()
        },
    );
    assert!(
        !empty_zero_entries.truncated,
        "empty root with max_entries=0 is complete"
    );
    assert!(empty_zero_entries.tree.children.is_empty());

    let empty_zero_depth = scan(
        empty.path(),
        &WorkspaceScanOptions {
            max_depth: 0,
            ..WorkspaceScanOptions::default()
        },
    );
    assert!(
        !empty_zero_depth.truncated,
        "empty root with max_depth=0 is complete"
    );
    assert!(empty_zero_depth.tree.children_loaded);
    assert!(!empty_zero_depth.tree.has_children);

    let non_empty = TempDir::new().expect("non-empty temp dir");
    fs::write(non_empty.path().join("file.txt"), "content").expect("root file");

    let non_empty_zero_entries = scan(
        non_empty.path(),
        &WorkspaceScanOptions {
            max_entries: 0,
            ..WorkspaceScanOptions::default()
        },
    );
    assert!(
        non_empty_zero_entries.truncated,
        "non-empty root with max_entries=0 must truncate"
    );
    assert!(non_empty_zero_entries.tree.children.is_empty());

    let non_empty_zero_depth = scan(
        non_empty.path(),
        &WorkspaceScanOptions {
            max_depth: 0,
            ..WorkspaceScanOptions::default()
        },
    );
    assert!(
        non_empty_zero_depth.truncated,
        "non-empty root with max_depth=0 must truncate"
    );
    assert!(!non_empty_zero_depth.tree.children_loaded);
    assert!(non_empty_zero_depth.tree.has_children);
    assert!(non_empty_zero_depth.tree.children.is_empty());
}

/// Windows casing and verbatim prefixes must normalize consistently for metadata detection and
/// prefix stripping without touching the filesystem.
#[test]
fn workspace_path_metadata_and_prefix_stripping_handle_windows_casing() {
    #[cfg(windows)]
    {
        let root = Path::new(r"C:\WorkSpace\Root");
        let nested = Path::new(r"c:\workspace\root\src\.GIT\config");
        let stripped = strip_workspace_prefix(root, nested).expect("prefix strip with casing");
        assert_eq!(stripped, Path::new(r"src\.GIT\config"));
        assert!(workspace_path_is_git_metadata_dir(root, nested));
        assert!(workspace_path_is_git_metadata_dir(
            root,
            Path::new(r"\\?\c:\WORKSPACE\root\sub\.gIt\HEAD")
        ));
        assert!(!workspace_path_is_git_metadata_dir(
            root,
            Path::new(r"c:\workspace\root\src\.gitignore")
        ));
        assert!(!workspace_path_is_git_metadata_dir(
            root,
            Path::new(r"c:\workspace\other\.git\HEAD")
        ));
        assert_eq!(
            strip_workspace_prefix(
                Path::new(r"\\?\C:\WorkSpace\Root"),
                Path::new(r"\\?\c:\workspace\root\Docs\A.md")
            )
            .as_deref(),
            Some(Path::new(r"Docs\A.md"))
        );
        assert_eq!(
            strip_workspace_prefix(
                Path::new(r"C:\WorkSpace\Über"),
                Path::new(r"c:\workspace\über\file.txt")
            )
            .as_deref(),
            Some(Path::new("file.txt"))
        );
    }
    #[cfg(not(windows))]
    {
        let root = Path::new("/workspace/Root");
        assert_eq!(
            strip_workspace_prefix(root, Path::new("/workspace/Root/src/file.rs")).as_deref(),
            Some(Path::new("src/file.rs"))
        );
        assert!(workspace_path_is_git_metadata_dir(
            root,
            Path::new("/workspace/Root/.git/HEAD")
        ));
        assert!(!workspace_path_is_git_metadata_dir(
            root,
            Path::new("/workspace/Root/.GIT/HEAD")
        ));
    }
}
