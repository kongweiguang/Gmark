// @author kongweiguang

//! Workspace sidebar state lifecycle, root-switch isolation, controlled deletion, cancelable reveal, and keyboard/visual regression tests.

#[path = "workspace_tree_lifecycle/keyboard_and_toolbar.rs"]
mod keyboard_and_toolbar;
#[path = "workspace_tree_lifecycle/regressions.rs"]
mod regressions;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::Result;
use gmark_config::VisualAccessibilityPreferences;
use gmark_ui::{theme::ThemeManager, visual_preferences::VisualPreferencesManager};
use gmark_workbench::workspace::tree::path_identity_eq;
use gmark_workbench::workspace::{
    DirectoryTrashPort, VisibleTreeRow, WorkspaceOperationKind, WorkspaceSidebarView,
    WorkspaceTrashPort, WorkspaceTreeKind, normalize_workspace_path,
};
use gpui::{Focusable, TestAppContext, VisualTestContext};
use tempfile::TempDir;

/// Initializes the global theme, visual preferences, and actions needed by sidebar tests.
fn init_sidebar_test(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
}

/// Creates a real-window sidebar mounted at the given workspace root with the initial synchronous scan completed.
fn sidebar_for_root<'a>(
    cx: &'a mut TestAppContext,
    root: &Path,
) -> (
    gpui::Entity<WorkspaceSidebarView>,
    &'a mut VisualTestContext,
) {
    cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.to_path_buf(), cx)
            .expect("initial scan");
        view
    })
}

/// Reads a snapshot of the currently flattened visible file-tree rows.
fn visible_rows(
    visual_cx: &mut VisualTestContext,
    sidebar: &gpui::Entity<WorkspaceSidebarView>,
) -> Vec<VisibleTreeRow> {
    visual_cx.update(|_window, cx| sidebar.read_with(cx, |view, cx| view.visible_rows(cx)))
}

/// Extracts the on-disk paths corresponding to the visible rows.
fn row_path(row: &VisibleTreeRow) -> PathBuf {
    match &row.kind {
        WorkspaceTreeKind::Directory(path) | WorkspaceTreeKind::File(path) => path.clone(),
    }
}

/// Plans and confirms through the public delete dialog, waiting for the async recycle-bin task to settle.
fn delete_via_dialog(
    visual_cx: &mut VisualTestContext,
    sidebar: &gpui::Entity<WorkspaceSidebarView>,
    path: &Path,
) {
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            view.open_delete_dialog(path.to_path_buf(), window, cx);
        });
    });
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| view.confirm_delete_operation(window, cx));
    });
    visual_cx.run_until_parked();
}

/// Isolated recycle-bin port that records invocation counts.
struct CountingTrashPort {
    inner: DirectoryTrashPort,
    calls: Arc<AtomicUsize>,
}

impl WorkspaceTrashPort for CountingTrashPort {
    fn move_to_trash(&self, path: &Path) -> Result<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.move_to_trash(path)
    }
}

/// After a refresh enters the lazy deferred state, expanded directories must automatically reload instead of staying in an empty expanded state.
#[gpui::test]
fn refresh_into_deferred_state_reconciles_expanded_directory(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("dir")).expect("dir");
    fs::write(root.join("dir/child.txt"), "child").expect("child");
    let (sidebar, visual_cx) = sidebar_for_root(cx, &root);
    let dir_row = visible_rows(visual_cx, &sidebar)
        .into_iter()
        .find(|row| row.label == "dir")
        .expect("dir row");
    assert!(dir_row.children_loaded, "dir loads eagerly initially");
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.toggle_directory(&dir_row.id, cx);
            view.set_scan_max_entries(1);
            view.trigger_refresh_tree(cx);
        });
    });
    visual_cx.run_until_parked();
    let rows = visible_rows(visual_cx, &sidebar);
    let dir = rows
        .iter()
        .find(|row| row.label == "dir")
        .expect("dir after refresh");
    assert!(dir.expanded, "expanded directory stays expanded");
    assert!(
        dir.children_loaded,
        "expanded deferred directory must auto lazy-load"
    );
    assert!(
        rows.iter().any(|row| row.label == "child.txt"),
        "reconciled expanded directory must not remain empty"
    );
}

/// Creating a file inside an unloaded ignored directory must load siblings, mark it ignored, and exclude it from the index.
#[gpui::test]
fn create_inside_unloaded_ignored_directory_materializes_siblings(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    let target = root.join("target");
    fs::create_dir_all(&target).expect("target");
    fs::write(root.join(".gitignore"), "target/\n").expect("gitignore");
    fs::write(target.join("sibling.txt"), "sibling").expect("sibling");
    let (sidebar, visual_cx) = sidebar_for_root(cx, &root);
    let target_row = visible_rows(visual_cx, &sidebar)
        .into_iter()
        .find(|row| row.label == "target")
        .expect("target row");
    assert!(target_row.ignored && !target_row.children_loaded);
    let target_path = normalize_workspace_path(&target);
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            view.open_text_operation_dialog(
                WorkspaceOperationKind::NewFile,
                target_path.clone(),
                target_path.clone(),
                "new.txt".to_owned(),
                window,
                cx,
            );
            view.submit_operation_dialog(window, cx);
        });
    });
    visual_cx.run_until_parked();
    assert!(target.join("new.txt").is_file());
    let rows = visible_rows(visual_cx, &sidebar);
    let new_row = rows
        .iter()
        .find(|row| row.label == "new.txt")
        .expect("new file row");
    assert!(new_row.ignored, "created file inherits ignored parent");
    assert!(
        rows.iter().any(|row| row.label == "sibling.txt"),
        "existing sibling materialized by parent lazy load"
    );
    let target_after = rows
        .iter()
        .find(|row| row.label == "target")
        .expect("target row");
    assert!(target_after.children_loaded, "parent lazy load completes");
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(
                view.all_files()
                    .iter()
                    .all(|path| !path.ends_with("new.txt") && !path.ends_with("sibling.txt")),
                "ignored directory entries must stay out of all_files"
            );
        });
    });
}

/// Switching the root directory must synchronously and immediately clear the old workspace rows, tree, and file index.
#[gpui::test]
fn root_switch_atomically_clears_previous_rows_and_files(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp_a = TempDir::new().expect("root a");
    let temp_b = TempDir::new().expect("root b");
    fs::write(temp_a.path().join("a.txt"), "a").expect("a");
    fs::write(temp_b.path().join("b.txt"), "b").expect("b");
    let (sidebar, visual_cx) = sidebar_for_root(cx, temp_a.path());
    assert!(
        visible_rows(visual_cx, &sidebar)
            .iter()
            .any(|row| row.label == "a.txt")
    );
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.set_root(temp_b.path().to_path_buf(), cx);
            assert!(view.file_tree().is_none(), "old tree cleared immediately");
            assert!(view.all_files().is_empty(), "old files cleared immediately");
            assert!(
                view.visible_rows(cx).is_empty(),
                "old rows cleared immediately"
            );
        });
    });
    visual_cx.run_until_parked();
    let rows = visible_rows(visual_cx, &sidebar);
    assert!(rows.iter().any(|row| row.label == "b.txt"));
    assert!(!rows.iter().any(|row| row.label == "a.txt"));
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(view.all_files().iter().any(|path| path.ends_with("b.txt")));
            assert!(!view.all_files().iter().any(|path| path.ends_with("a.txt")));
        });
    });
}

/// Late-arriving drop/create tasks initiated under root A must not pollute the sidebar state after switching to root B.
#[gpui::test]
fn in_flight_drop_and_create_from_root_a_do_not_mutate_root_b(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp_a = TempDir::new().expect("root a");
    let temp_b = TempDir::new().expect("root b");
    fs::write(temp_b.path().join("b.txt"), "b").expect("b");
    let source = TempDir::new().expect("source");
    let dropped = source.path().join("dropped.txt");
    fs::write(&dropped, "drop").expect("drop");
    let root_a = normalize_workspace_path(temp_a.path());
    let root_b = normalize_workspace_path(temp_b.path());
    let (sidebar, visual_cx) = sidebar_for_root(cx, temp_a.path());
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.handle_external_drop_into_target(vec![dropped.clone()], root_a.clone(), cx);
            view.set_root(root_b.clone(), cx);
        });
    });
    visual_cx.run_until_parked();
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, cx| {
            assert!(
                view.drop_copy_notice().is_none(),
                "stale drop notice rejected"
            );
            assert!(view.all_files().iter().all(|p| !p.ends_with("dropped.txt")));
            assert!(
                view.visible_rows(cx)
                    .iter()
                    .all(|r| r.label != "dropped.txt")
            );
            assert!(view.selected_path().is_none());
        });
    });

    let (sidebar2, visual_cx2) = sidebar_for_root(cx, temp_a.path());
    visual_cx2.update(|window, cx| {
        sidebar2.update(cx, |view, cx| {
            view.open_text_operation_dialog(
                WorkspaceOperationKind::NewFile,
                root_a.clone(),
                root_a.clone(),
                "created-in-a.txt".to_owned(),
                window,
                cx,
            );
            view.submit_operation_dialog(window, cx);
            view.set_root(root_b.clone(), cx);
        });
    });
    visual_cx2.run_until_parked();
    visual_cx2.update(|_window, cx| {
        sidebar2.read_with(cx, |view, cx| {
            let rows = view.visible_rows(cx);
            assert!(rows.iter().any(|row| row.label == "b.txt"));
            assert!(rows.iter().all(|row| row.label != "created-in-a.txt"));
            assert!(
                view.all_files()
                    .iter()
                    .all(|p| !p.ends_with("created-in-a.txt"))
            );
            assert!(view.selected_path().is_none());
            assert!(view.operation_error().is_none());
        });
    });
}

/// Revealing a missing or hidden file must reach a deterministic terminal state without keeping the pending reveal target.
#[gpui::test]
fn reveal_missing_or_hidden_file_reaches_terminal_state(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::write(root.join("visible.txt"), "visible").expect("visible");
    fs::write(root.join(".hidden.txt"), "hidden").expect("hidden");
    let (sidebar, visual_cx) = sidebar_for_root(cx, &root);
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.set_show_hidden_files(false, cx);
        });
    });
    visual_cx.run_until_parked();
    let missing = normalize_workspace_path(&root.join("missing.txt"));
    let hidden = normalize_workspace_path(&root.join(".hidden.txt"));
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.set_focused_file_path(Some(missing));
            assert!(view.reveal_active_file(cx));
            assert!(
                !view.has_pending_reveal_target(),
                "missing target must terminate reveal"
            );
            view.set_focused_file_path(Some(hidden));
            assert!(view.reveal_active_file(cx));
            assert!(
                !view.has_pending_reveal_target(),
                "hidden target must terminate reveal"
            );
        });
    });
}

/// A lazy-load failure in an unrelated directory must not clear a reveal target still pending in another subtree.
#[gpui::test]
fn unrelated_failed_lazy_load_preserves_active_reveal(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("target/deep")).expect("target deep");
    fs::write(root.join("target/deep/file.md"), "# file").expect("file");
    fs::create_dir_all(root.join("broken")).expect("broken");
    fs::write(root.join("broken/one.txt"), "one").expect("one");
    fs::write(root.join(".gitignore"), "target/\nbroken/\n").expect("gitignore");
    let (sidebar, visual_cx) = sidebar_for_root(cx, &root);
    let target_file = normalize_workspace_path(&root.join("target/deep/file.md"));
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            let rows = view.visible_rows(cx);
            assert!(
                rows.iter()
                    .any(|r| r.label == "broken" && !r.children_loaded)
            );
            view.start_scan(root.clone(), cx);
            view.set_focused_file_path(Some(target_file.clone()));
            assert!(view.reveal_active_file(cx));
            assert!(view.has_pending_reveal_target());
        });
    });
    // BUG-038: when the target directory is deleted while a scan is in flight, reveal targets that no longer exist after the new snapshot is applied must reach a deterministic terminal state,
    // instead of hanging forever waiting for unrelated lazy loads.
    fs::remove_dir_all(root.join("target")).expect("remove target");
    visual_cx.run_until_parked();
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(
                !view.has_pending_reveal_target(),
                "deleted target must terminate reveal once the scan snapshot settles"
            );
        });
    });

    // When the unrelated directory `broken/` fails to lazy-load, the reveal target in the still-existing `keep/` subtree must continue to completion.
    fs::create_dir_all(root.join("keep/deep")).expect("keep deep");
    fs::write(root.join("keep/deep/file.md"), "# keep").expect("keep file");
    fs::write(root.join(".gitignore"), "keep/\nbroken/\n").expect("gitignore keep");
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.start_scan(root.clone(), cx);
        });
    });
    visual_cx.run_until_parked();
    let keep_file = normalize_workspace_path(&root.join("keep/deep/file.md"));
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            let broken_row = view
                .visible_rows(cx)
                .into_iter()
                .find(|row| row.label == "broken")
                .expect("broken row");
            view.toggle_directory(&broken_row.id, cx);
            view.set_focused_file_path(Some(keep_file.clone()));
            assert!(view.reveal_active_file(cx));
            assert!(view.has_pending_reveal_target());
        });
    });
    fs::remove_dir_all(root.join("broken")).expect("remove broken");
    visual_cx.run_until_parked();
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(
                !view.has_pending_reveal_target(),
                "active reveal completes after unrelated lazy load fails"
            );
            assert_eq!(
                view.selected_path().map(normalize_workspace_path),
                Some(keep_file.clone()),
                "unrelated failed lazy load must not abort active reveal for keep/"
            );
        });
    });
}

/// Deleting a directory must clean up descendant expansion and truncation state; after deleting the only visible child of a truncated parent directory, the expandable arrow must still be preserved.
#[gpui::test]
fn delete_prunes_descendant_state_and_preserves_truncated_parent(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let trash = TempDir::new().expect("trash");
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("outer/child")).expect("outer child");
    fs::write(root.join("outer/child/a.txt"), "a").expect("a");
    fs::write(root.join("outer/child/b.txt"), "b").expect("b");
    fs::create_dir_all(root.join("truncated_parent")).expect("truncated parent");
    fs::write(root.join("truncated_parent/only.txt"), "only").expect("only");
    fs::write(root.join("truncated_parent/second.txt"), "second").expect("second");
    fs::write(root.join(".gitignore"), "outer/\ntruncated_parent/\n").expect("gitignore");
    let (sidebar, visual_cx) = sidebar_for_root(cx, &root);
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.set_trash_port(Arc::new(DirectoryTrashPort::new(
                trash.path().to_path_buf(),
            )));
            let rows = view.visible_rows(cx);
            let outer = rows.iter().find(|r| r.label == "outer").expect("outer");
            view.toggle_directory(&outer.id, cx);
        });
    });
    visual_cx.run_until_parked();
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.set_scan_max_entries(1);
            let rows = view.visible_rows(cx);
            let child = rows.iter().find(|r| r.label == "child").expect("child");
            view.toggle_directory(&child.id, cx);
            let parent = rows
                .iter()
                .find(|r| r.label == "truncated_parent")
                .expect("truncated parent");
            view.toggle_directory(&parent.id, cx);
        });
    });
    visual_cx.run_until_parked();
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(
                view.scan_truncated(),
                "truncated lazy dirs surface banner state"
            );
        });
    });

    let outer_path = normalize_workspace_path(&root.join("outer"));
    delete_via_dialog(visual_cx, &sidebar, &outer_path);
    let rows = visible_rows(visual_cx, &sidebar);
    assert!(
        rows.iter()
            .all(|row| row.label != "outer" && row.label != "child")
    );

    let parent_id = rows
        .iter()
        .find(|row| row.label == "truncated_parent")
        .expect("truncated parent row")
        .id
        .clone();
    let only_visible = rows
        .iter()
        .find(|row| row.parent_id.as_deref() == Some(parent_id.as_str()))
        .expect("visible truncated child");
    delete_via_dialog(visual_cx, &sidebar, &row_path(only_visible));
    let rows_after_child = visible_rows(visual_cx, &sidebar);
    let parent = rows_after_child
        .iter()
        .find(|row| row.label == "truncated_parent")
        .expect("truncated parent after child delete");
    assert!(
        parent.has_children,
        "lazy-truncated parent keeps expand affordance after removing last visible child"
    );
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(
                view.scan_truncated(),
                "truncated parent still has omitted siblings"
            );
        });
    });

    fs::create_dir_all(root.join("outer/child")).expect("recreate outer");
    fs::write(root.join("outer/child/new.txt"), "new").expect("new file");
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.set_scan_max_entries(20_000);
            view.scan_root_sync(root.clone(), cx).expect("rescan root");
        });
    });
    let rows_rescan = visible_rows(visual_cx, &sidebar);
    let outer_again = rows_rescan
        .iter()
        .find(|row| row.label == "outer")
        .expect("recreated outer");
    assert!(
        !outer_again.expanded && !outer_again.children_loaded,
        "deleted subtree expanded IDs were pruned before rescan"
    );
}

/// Renaming a directory must remap descendant expansion IDs; when collapsing hides the selection, the selection must fall back to the collapsed ancestor or the root.
#[gpui::test]
fn rename_remaps_expanded_descendants_and_collapse_moves_hidden_selection(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("docs/sub")).expect("docs sub");
    fs::write(root.join("docs/sub/note.md"), "# note").expect("note");
    let (sidebar, visual_cx) = sidebar_for_root(cx, &root);
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            // Preserve the non-compact multi-level rename/collapse regression scenario.
            view.set_compact_folders(false, cx);
            let rows = view.visible_rows(cx);
            let docs = rows.iter().find(|r| r.label == "docs").expect("docs");
            view.toggle_directory(&docs.id, cx);
            let rows = view.visible_rows(cx);
            let sub = rows.iter().find(|r| r.label == "sub").expect("sub");
            view.toggle_directory(&sub.id, cx);
        });
    });
    let docs_path = normalize_workspace_path(&root.join("docs"));
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            view.open_text_operation_dialog(
                WorkspaceOperationKind::Rename,
                docs_path,
                root.clone(),
                "notes".to_owned(),
                window,
                cx,
            );
            view.submit_operation_dialog(window, cx);
        });
    });
    visual_cx.run_until_parked();
    let rows = visible_rows(visual_cx, &sidebar);
    let notes = rows.iter().find(|r| r.label == "notes").expect("notes row");
    assert!(notes.expanded, "renamed directory remains expanded");
    let sub = rows.iter().find(|r| r.label == "sub").expect("sub row");
    assert!(sub.expanded, "descendant expanded state remapped");
    assert!(rows.iter().any(|r| r.label == "note.md"));

    let renamed_note = normalize_workspace_path(&root.join("notes/sub/note.md"));
    let notes_path = normalize_workspace_path(&root.join("notes"));
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.set_focused_file_path(Some(renamed_note));
            assert!(view.reveal_active_file(cx));
            let notes_row = view
                .visible_rows(cx)
                .into_iter()
                .find(|r| r.label == "notes")
                .expect("notes row");
            view.toggle_directory(&notes_row.id, cx);
            assert!(
                view.selected_path()
                    .is_some_and(|selected| path_identity_eq(selected, &notes_path)),
                "collapsing moves hidden selection to collapsed ancestor"
            );
            assert!(view.reveal_active_file(cx));
            view.collapse_all_folders(cx);
            let root_path = normalize_workspace_path(&root);
            assert!(
                view.selected_path()
                    .is_some_and(|selected| path_identity_eq(selected, &root_path)),
                "collapse all moves hidden selection to root"
            );
        });
    });
}

/// Delete confirmation must be single-flight: repeated Enter triggers the recycle bin only once, cancellation is blocked while executing, and completion still reconciles.
#[gpui::test]
fn delete_confirmation_is_single_flight_and_blocks_cancel_while_executing(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let trash = TempDir::new().expect("trash");
    let root = temp.path().to_path_buf();
    let doomed = root.join("doomed.txt");
    fs::write(&doomed, "doomed").expect("doomed");
    let (sidebar, visual_cx) = sidebar_for_root(cx, &root);
    let calls = Arc::new(AtomicUsize::new(0));
    let port = Arc::new(CountingTrashPort {
        inner: DirectoryTrashPort::new(trash.path().to_path_buf()),
        calls: Arc::clone(&calls),
    });
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, _| view.set_trash_port(port));
    });
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            view.open_delete_dialog(doomed.clone(), window, cx)
        });
    });
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        window.focus(&sidebar.read(cx).focus_handle(cx), cx);
        window.draw(cx).clear(cx);
    });
    visual_cx.simulate_keystrokes("enter enter enter");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "repeated Enter must trash exactly once"
    );
    assert!(!doomed.exists());
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, cx| {
            assert!(view.operation_dialog().is_none());
            assert!(
                view.visible_rows(cx)
                    .iter()
                    .all(|r| r.label != "doomed.txt")
            );
        });
    });

    let second = root.join("second.txt");
    fs::write(&second, "second").expect("second");
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.scan_root_sync(root.clone(), cx).expect("rescan");
        });
    });
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            view.open_delete_dialog(second.clone(), window, cx)
        });
    });
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            assert!(view.operation_dialog().is_some_and(|d| !d.executing));
            view.confirm_delete_operation(window, cx);
            assert!(view.operation_dialog().is_some_and(|d| d.executing));
            view.cancel_operation_dialog(window, cx);
            assert!(
                view.operation_dialog().is_some_and(|d| d.executing),
                "executing delete rejects cancellation"
            );
        });
    });
    visual_cx.run_until_parked();
    assert!(!second.exists());
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, cx| {
            assert!(
                view.operation_dialog().is_none(),
                "delete completion still applies after rejected cancel"
            );
            assert!(
                view.visible_rows(cx)
                    .iter()
                    .all(|r| r.label != "second.txt")
            );
        });
    });
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
