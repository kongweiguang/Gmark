// @author kongweiguang

//! Progressive root-preview scan, same-root expansion preservation, and symlink/junction rejection tests.

use std::fs;
use std::sync::atomic::AtomicBool;

use gmark_workbench::workspace::{
    WorkspaceScanOptions, WorkspaceSidebarView, normalize_workspace_path,
    scan_single_directory_children, scan_workspace_root_preview,
};
use gpui::TestAppContext;
use tempfile::TempDir;

use super::{find_node, init_sidebar_test};

#[test]
fn scan_workspace_root_preview_loads_only_root_entries_without_recursing() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    fs::write(root.join(".gitignore"), "target/\n").expect("gitignore");
    fs::write(root.join("README.md"), "# demo").expect("readme");
    fs::create_dir_all(root.join(".git/objects")).expect(".git");
    fs::create_dir_all(root.join("src/nested/deep")).expect("src");
    fs::write(root.join("src/nested/deep/file.rs"), "fn main() {}").expect("src file");
    fs::create_dir_all(root.join("target/debug")).expect("target");
    fs::write(root.join("target/debug/out.bin"), "x").expect("target file");

    let (preview, _gitignore) = scan_workspace_root_preview(
        root,
        &WorkspaceScanOptions::default(),
        &AtomicBool::new(false),
    )
    .expect("preview scan");

    assert!(preview.tree.children_loaded);
    assert!(preview.tree.has_children);
    assert!(!preview.truncated);
    assert!(find_node(&preview.tree, ".git").is_none());

    let src = find_node(&preview.tree, "src").expect("src node");
    assert!(!src.ignored);
    assert!(!src.children_loaded);
    assert!(src.has_children);
    assert!(src.children.is_empty());

    let target = find_node(&preview.tree, "target").expect("target node");
    assert!(target.ignored);
    assert!(!target.children_loaded);
    assert!(target.has_children);
    assert!(target.children.is_empty());

    assert!(
        preview
            .all_files
            .iter()
            .any(|p| p.file_name().is_some_and(|n| n == "README.md"))
    );
    assert!(
        !preview
            .all_files
            .iter()
            .any(|p| p.to_string_lossy().contains("nested"))
    );
}

#[gpui::test]
fn set_root_same_root_preserves_expanded_folders(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    let docs = root.join("docs");
    fs::create_dir_all(&docs).expect("docs");
    fs::write(docs.join("guide.md"), "# guide").expect("guide");

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("initial scan");
        view
    });

    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            let docs_id = view
                .visible_rows(cx)
                .into_iter()
                .find(|row| row.label == "docs")
                .expect("docs row")
                .id;
            view.toggle_directory(&docs_id, cx);
            assert!(
                view.visible_rows(cx)
                    .iter()
                    .any(|row| row.label == "guide.md")
            );

            // Re-setting the exact same root must NOT collapse expanded directories before scan returns.
            view.set_root(root.clone(), cx);
            assert!(
                view.visible_rows(cx)
                    .iter()
                    .any(|row| row.label == "guide.md"),
                "same-root set_root must not flash-collapse expanded rows"
            );
        });
    });

    visual_cx.run_until_parked();
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, cx| {
            assert!(
                view.visible_rows(cx)
                    .iter()
                    .any(|row| row.label == "guide.md"),
                "same-root set_root must preserve expanded rows after scan completes"
            );
        });
    });
}

#[test]
fn scan_single_directory_children_rejects_symlink_or_junction_directory() {
    let temp = TempDir::new().expect("temp dir");
    let root = normalize_workspace_path(temp.path());
    let target = root.join("real_dir");
    let link = root.join("link_dir");
    fs::create_dir_all(&target).expect("real dir");
    fs::write(target.join("inside.md"), "secret").expect("inside file");

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&target, &link).expect("create symlink");
    }
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &target.to_string_lossy(),
            ])
            .status()
            .expect("create junction");
        assert!(status.success(), "mklink /J must succeed in temp dir");
    }

    let err = scan_single_directory_children(
        &root,
        &link,
        &WorkspaceScanOptions::default(),
        false,
        &AtomicBool::new(false),
    )
    .expect_err("symlink/junction directory must be rejected");
    assert!(
        err.to_string().contains("symlink"),
        "unexpected error message: {err}"
    );
}

#[gpui::test]
fn scan_failed_state_renders_retry_and_open_folder_buttons(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let missing_root = TempDir::new()
        .expect("temp dir")
        .path()
        .join("does-not-exist");

    let (_sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.set_root(missing_root.clone(), cx);
        view
    });
    visual_cx.run_until_parked();
    visual_cx.simulate_resize(gpui::size(gpui::px(900.0), gpui::px(600.0)));
    visual_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let err_bounds = visual_cx.debug_bounds("wb-workspace-scan-error");
    let retry_bounds = visual_cx.debug_bounds("wb-workspace-scan-retry-btn");
    let open_bounds = visual_cx.debug_bounds("wb-workspace-scan-open-folder-btn");
    assert!(err_bounds.is_some(), "scan error container must render");
    assert!(
        retry_bounds.is_some_and(|b| f32::from(b.size.height) > 0.0),
        "retry button must render with positive height"
    );
    assert!(
        open_bounds.is_some_and(|b| f32::from(b.size.height) > 0.0),
        "open folder button must render with positive height"
    );
}
