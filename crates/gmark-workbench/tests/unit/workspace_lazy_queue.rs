// @author kongweiguang

//! BUG-038 regression tests: lazy-load queueing during active full scans and O(M+N) index merge.

use std::fs;

use gmark_config::VisualAccessibilityPreferences;
use gmark_ui::{theme::ThemeManager, visual_preferences::VisualPreferencesManager};
use gpui::TestAppContext;
use tempfile::TempDir;

use super::super::paths::normalize_workspace_path;
use super::super::paths::{path_identity_eq, path_identity_key};
use super::super::tree::WorkspaceTreeNode;
use super::super::view::{TreeRevision, WorkspaceSidebarView};

fn init_test_app(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
}

/// BUG-038: calling `enqueue_lazy_load` or `reveal_active_file` while a full workspace scan is
/// active (`applied_revision != tree_revision`) must queue requests instead of dropping them,
/// preserve high-priority ordering, and complete reveal once the scan finishes.
#[gpui::test]
fn reveal_and_lazy_load_during_active_scan_are_queued_and_replayed(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("target/generated")).expect("target/generated");
    fs::create_dir_all(root.join("other_ignored")).expect("other_ignored");
    fs::write(root.join(".gitignore"), "target/\nother_ignored/\n").expect("gitignore");
    fs::write(root.join("target/generated/deep.md"), "# deep").expect("deep.md");
    fs::write(root.join("other_ignored/a.txt"), "a").expect("a.txt");

    let (sidebar, vcx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("initial scan");
        view
    });

    let deep_path = normalize_workspace_path(&root.join("target/generated/deep.md"));
    let target_dir = normalize_workspace_path(&root.join("target"));
    let other_dir = normalize_workspace_path(&root.join("other_ignored"));

    vcx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            // Simulate an active full scan by advancing tree_revision ahead of applied_revision.
            view.start_scan(root.clone(), cx);
            assert_ne!(view.applied_revision, view.tree_revision);

            // Enqueue a normal-priority lazy load, then reveal_active_file (high priority).
            view.enqueue_lazy_load(&other_dir, true, false, cx);
            assert_eq!(view.lazy_load_queue.len(), 1);
            assert!(
                view.loading_dirs.is_empty(),
                "must not spawn while scan is active"
            );

            view.set_focused_file_path(Some(deep_path.clone()));
            assert!(view.reveal_active_file(cx));
            assert!(view.has_pending_reveal_target());
            assert_eq!(
                view.lazy_load_queue.len(),
                2,
                "reveal must enqueue target/ instead of dropping it during active scan"
            );
            assert!(
                path_identity_eq(&view.lazy_load_queue[0].0, &target_dir),
                "high-priority reveal ancestor must be promoted to the front of lazy_load_queue"
            );
        });
    });

    vcx.run_until_parked();

    vcx.update(|_window, cx| {
        sidebar.read_with(cx, |view, cx| {
            let rows = view.visible_rows(cx);
            assert!(
                rows.iter().any(|row| row.label == "deep.md"),
                "queued reveal must materialize target/generated/deep.md after scan completes"
            );
            assert!(
                view.selected_path()
                    .is_some_and(|path| path_identity_eq(path, &deep_path)),
                "deep.md must be selected after queued reveal completes"
            );
            assert!(
                !view.has_pending_reveal_target(),
                "pending_reveal_target must clear once revealed"
            );
            let idx = view
                .last_revealed_row_index()
                .expect("revealed row index recorded");
            assert_eq!(rows[idx].label, "deep.md");
        });
    });
}

/// Cross-root scan replacement must discard lazy-load requests queued under the previous root.
#[gpui::test]
fn cross_root_scan_clears_stale_lazy_load_queue(cx: &mut TestAppContext) {
    init_test_app(cx);
    let root_a = TempDir::new().expect("root a");
    let root_b = TempDir::new().expect("root b");
    fs::create_dir_all(root_a.path().join("ignored")).expect("ignored dir");
    fs::write(root_a.path().join(".gitignore"), "ignored/\n").expect("gitignore");
    fs::write(root_a.path().join("ignored/file.txt"), "x").expect("file");
    fs::write(root_b.path().join("b.md"), "b").expect("b.md");

    let (sidebar, vcx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root_a.path().to_path_buf(), cx)
            .expect("scan a");
        view
    });

    vcx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.tree_revision = TreeRevision::new(root_a.path(), view.scan_generation + 1);
            view.enqueue_lazy_load(&root_a.path().join("ignored"), true, true, cx);
            assert_eq!(view.lazy_load_queue.len(), 1);

            view.scan_root_sync(root_b.path().to_path_buf(), cx)
                .expect("scan b");
            assert!(
                view.lazy_load_queue.is_empty(),
                "cross-root scan must discard old root queued requests"
            );
        });
    });
}

/// Deduplication in `merge_lazy_children` must add each new non-ignored file exactly once.
#[gpui::test]
fn merge_lazy_children_deduplicates_non_ignored_files(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    let dir = root.join("notes");
    fs::create_dir_all(&dir).expect("notes");
    let existing = dir.join("existing.md");
    let fresh = dir.join("fresh.md");
    let ignored = dir.join("skip.log");
    fs::write(root.join(".gitignore"), "skip.log\n").expect("gitignore");
    fs::write(&existing, "e").expect("e");
    fs::write(&ignored, "i").expect("i");

    let (sidebar, vcx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("scan");
        view
    });
    // Create `fresh.md` AFTER initial scan so `merge_lazy_children` genuinely adds a new entry.
    fs::write(&fresh, "f").expect("f");

    let norm_dir = normalize_workspace_path(&dir);
    let norm_existing = normalize_workspace_path(&existing);
    let norm_fresh = normalize_workspace_path(&fresh);
    let norm_ignored = normalize_workspace_path(&ignored);

    vcx.update(|_window, cx| {
        sidebar.update(cx, |view, _cx| {
            let rev_before = view.file_index_revision();
            let make_file = |p: std::path::PathBuf, is_ignored: bool| WorkspaceTreeNode {
                id: format!("file:{}", p.to_string_lossy()),
                label: p
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                kind: super::super::tree::WorkspaceTreeKind::File(p),
                children: Vec::new(),
                ignored: is_ignored,
                children_loaded: true,
                has_children: false,
            };
            view.merge_lazy_children(
                &norm_dir,
                vec![
                    make_file(norm_existing.clone(), false),
                    make_file(norm_fresh.clone(), false),
                    make_file(norm_fresh.clone(), false),
                    make_file(norm_ignored.clone(), true),
                ],
            );
            assert!(view.file_index_revision() > rev_before);
            let existing_key = path_identity_key(&norm_existing);
            let fresh_key = path_identity_key(&norm_fresh);
            let ignored_key = path_identity_key(&norm_ignored);
            assert_eq!(
                view.all_files()
                    .iter()
                    .filter(|p| path_identity_key(p) == existing_key)
                    .count(),
                1
            );
            assert_eq!(
                view.all_files()
                    .iter()
                    .filter(|p| path_identity_key(p) == fresh_key)
                    .count(),
                1
            );
            assert!(
                !view
                    .all_files()
                    .iter()
                    .any(|p| path_identity_key(p) == ignored_key)
            );
        });
    });
}
