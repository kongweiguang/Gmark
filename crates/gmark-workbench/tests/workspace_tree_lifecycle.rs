// @author kongweiguang

//! 工作区侧栏状态生命周期、根切换隔离、受控删除、可取消揭示与键盘/视觉回归测试。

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
use gpui::{Focusable, TestAppContext, VisualTestContext, point, px, size};
use tempfile::TempDir;

/// 初始化侧栏测试所需的全局主题、视觉偏好与动作。
fn init_sidebar_test(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
}

/// 创建挂载指定工作区根并完成初始同步扫描的真实窗口侧栏。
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

/// 读取当前扁平可见文件树行快照。
fn visible_rows(
    visual_cx: &mut VisualTestContext,
    sidebar: &gpui::Entity<WorkspaceSidebarView>,
) -> Vec<VisibleTreeRow> {
    visual_cx.update(|_window, cx| sidebar.read_with(cx, |view, cx| view.visible_rows(cx)))
}

/// 提取可见行对应的磁盘路径。
fn row_path(row: &VisibleTreeRow) -> PathBuf {
    match &row.kind {
        WorkspaceTreeKind::Directory(path) | WorkspaceTreeKind::File(path) => path.clone(),
    }
}

/// 经公开删除弹窗完成规划并确认，等待异步回收站任务落定。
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

/// 记录调用次数的隔离回收站端口。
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

/// 刷新进入惰性延迟态后，已展开目录必须自动重载而不能停留在空展开态。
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

/// 在未加载的忽略目录中新建文件必须加载兄弟项、标记忽略并排除出索引。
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

/// 切换根目录必须同步立即清空旧工作区行、树与文件索引。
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

/// 根 A 发起但迟到的拖放/新建任务不得污染已切换到的根 B 侧栏状态。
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

/// 揭示缺失或隐藏文件必须进入确定终止态，不再保留待揭示目标。
#[gpui::test]
fn reveal_missing_or_hidden_file_reaches_terminal_state(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::write(root.join("visible.txt"), "visible").expect("visible");
    fs::write(root.join(".hidden.txt"), "hidden").expect("hidden");
    let (sidebar, visual_cx) = sidebar_for_root(cx, &root);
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

/// 无关目录的惰性加载失败不得清除另一个子树中仍在等待的揭示目标。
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
    // 扫描在途时删除目标目录：新快照不含目标节点，待揭示目标仍保持待决。
    fs::remove_dir_all(root.join("target")).expect("remove target");
    visual_cx.run_until_parked();
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            assert!(
                view.has_pending_reveal_target(),
                "absent target keeps reveal pending until a lazy load settles"
            );
            let broken_row = view
                .visible_rows(cx)
                .into_iter()
                .find(|row| row.label == "broken")
                .expect("broken row");
            view.toggle_directory(&broken_row.id, cx);
        });
    });
    fs::remove_dir_all(root.join("broken")).expect("remove broken");
    visual_cx.run_until_parked();
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(
                view.has_pending_reveal_target(),
                "unrelated failed lazy load must not clear active reveal"
            );
        });
    });
}

/// 删除目录必须清理后代展开与截断状态；删除截断父目录唯一可见子项后仍需保留可展开箭头。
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

/// 重命名目录必须重映射后代展开 ID；折叠隐藏选中项时选中必须回退到折叠祖先或根。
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

/// 删除确认必须单飞：重复 Enter 只触发一次回收站，执行中取消被阻止且完成仍对账。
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

/// 键盘 Right/Left/Home/End 导航与右键菜单键盘隔离必须按树语义工作。
#[gpui::test]
fn keyboard_tree_navigation_and_context_menu_isolate_keys(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("a/sub")).expect("a sub");
    fs::write(root.join("a/sub/inner.txt"), "inner").expect("inner");
    fs::write(root.join("a/child.txt"), "child").expect("child");
    fs::create_dir_all(root.join("b")).expect("b");
    fs::write(root.join("z.txt"), "z").expect("z");
    let (sidebar, visual_cx) = sidebar_for_root(cx, &root);
    let a_path = normalize_workspace_path(&root.join("a"));
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            window.focus(&view.focus_handle(cx), cx);
            view.set_focused_file_path(Some(a_path.clone()));
            assert!(view.reveal_active_file(cx));
            assert!(
                view.selected_path()
                    .is_some_and(|p| path_identity_eq(p, &a_path))
            );
        });
        window.draw(cx).clear(cx);
    });
    visual_cx.simulate_keystrokes("right");
    let rows = visible_rows(visual_cx, &sidebar);
    assert!(rows.iter().find(|r| r.label == "a").expect("a").expanded);
    visual_cx.simulate_keystrokes("right");
    let first_child = visible_rows(visual_cx, &sidebar)
        .into_iter()
        .find(|r| r.label == "sub")
        .expect("sub row");
    let first_child_path = row_path(&first_child);
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(
                view.selected_path()
                    .is_some_and(|p| path_identity_eq(p, &first_child_path))
            );
        });
    });
    visual_cx.simulate_keystrokes("left");
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(
                view.selected_path()
                    .is_some_and(|p| path_identity_eq(p, &a_path))
            );
        });
    });
    visual_cx.simulate_keystrokes("left");
    let collapsed = visible_rows(visual_cx, &sidebar);
    assert!(
        !collapsed
            .iter()
            .find(|r| r.label == "a")
            .expect("a")
            .expanded
    );
    assert!(collapsed.iter().all(|r| r.label != "sub"));
    let last_path = row_path(collapsed.last().expect("last row"));
    visual_cx.simulate_keystrokes("end");
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(
                view.selected_path()
                    .is_some_and(|p| path_identity_eq(p, &last_path))
            );
        });
    });
    let root_path = normalize_workspace_path(&root);
    visual_cx.simulate_keystrokes("home");
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(
                view.selected_path()
                    .is_some_and(|p| path_identity_eq(p, &root_path))
            );
        });
    });

    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.reveal_active_file(cx);
            view.open_node_context_menu(a_path.clone(), true, point(px(10.0), px(10.0)), cx);
        });
    });
    let a_before = visible_rows(visual_cx, &sidebar)
        .into_iter()
        .find(|r| r.label == "a")
        .expect("a before");
    visual_cx.simulate_keystrokes("down enter down");
    let a_after = visible_rows(visual_cx, &sidebar)
        .into_iter()
        .find(|r| r.label == "a")
        .expect("a after");
    assert_eq!(
        a_after.expanded, a_before.expanded,
        "Enter must not toggle tree behind context menu"
    );
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(view.context_menu().is_some());
            assert!(
                view.selected_path()
                    .is_some_and(|p| path_identity_eq(p, &a_path))
            );
        });
    });
    visual_cx.simulate_keystrokes("escape");
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| assert!(view.context_menu().is_none()));
    });
}

/// 请求 180px 时必须被最小宽度钳制到 200px，且根行五按钮完整落在侧栏内。
#[gpui::test]
fn root_toolbar_min_width_clamps_to_200px_and_fits(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::write(root.join("readme.md"), "# readme").expect("readme");
    let (sidebar, visual_cx) = sidebar_for_root(cx, &root);
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| view.set_width(180.0, cx));
    });
    visual_cx.simulate_resize(size(px(1280.0), px(800.0)));
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));
    let sidebar_bounds = visual_cx
        .debug_bounds("wb-workspace-sidebar")
        .expect("sidebar bounds");
    assert!((f32::from(sidebar_bounds.size.width) - 200.0).abs() <= 1.0);
    let toolbar_bounds = visual_cx
        .debug_bounds("wb-workspace-root-toolbar")
        .expect("toolbar bounds");
    assert!(
        toolbar_bounds.right() <= sidebar_bounds.right(),
        "toolbar must fit inside minimum sidebar width: toolbar={toolbar_bounds:?} sidebar={sidebar_bounds:?}"
    );
    for id in [
        "wb-root-toolbar-new-file",
        "wb-root-toolbar-new-folder",
        "wb-root-toolbar-refresh",
        "wb-root-toolbar-collapse-all",
        "wb-root-toolbar-locate",
    ] {
        let bounds = visual_cx.debug_bounds(id).expect("toolbar button bounds");
        assert!(
            bounds.left() >= sidebar_bounds.left() && bounds.right() <= sidebar_bounds.right(),
            "toolbar button {id} must render inside minimum sidebar: button={bounds:?} sidebar={sidebar_bounds:?}"
        );
    }
}

/// 200px 窄侧栏下根行五个工具栏按钮必须完整落在侧栏右边界以内。
#[gpui::test]
fn root_toolbar_fits_inside_200px_sidebar(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::write(root.join("readme.md"), "# readme").expect("readme");
    let (sidebar, visual_cx) = sidebar_for_root(cx, &root);
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| view.set_width(200.0, cx));
    });
    visual_cx.simulate_resize(size(px(1280.0), px(800.0)));
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));
    let sidebar_bounds = visual_cx
        .debug_bounds("wb-workspace-sidebar")
        .expect("sidebar bounds");
    assert!((f32::from(sidebar_bounds.size.width) - 200.0).abs() <= 1.0);
    let toolbar_bounds = visual_cx
        .debug_bounds("wb-workspace-root-toolbar")
        .expect("toolbar bounds");
    assert!(
        toolbar_bounds.right() <= sidebar_bounds.right(),
        "toolbar must fit inside 200px sidebar"
    );
    for id in [
        "wb-root-toolbar-new-file",
        "wb-root-toolbar-new-folder",
        "wb-root-toolbar-refresh",
        "wb-root-toolbar-collapse-all",
        "wb-root-toolbar-locate",
    ] {
        let bounds = visual_cx.debug_bounds(id).expect("toolbar button bounds");
        assert!(
            bounds.left() >= sidebar_bounds.left() && bounds.right() <= sidebar_bounds.right(),
            "toolbar button {id} must render inside sidebar"
        );
    }
}
