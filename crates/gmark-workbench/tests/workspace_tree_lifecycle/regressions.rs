// @author kongweiguang

//! 并发扫描修订合并、隐藏文件新建防悬空、删除失败原位重试、惰性加载索引同步与替换计划失效回归测试。

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Result, bail};
use gmark_workbench::workspace::{
    DirectoryTrashPort, WorkspaceOperationKind, WorkspaceTrashPort, normalize_workspace_path,
};
use gpui::TestAppContext;
use tempfile::TempDir;

use super::{init_sidebar_test, sidebar_for_root, visible_rows};

/// 首轮失败、次轮放行的测试回收站端口，用于验证删除失败保留 `pending_delete` 原位重试。
struct FlakyTrashPort {
    inner: DirectoryTrashPort,
    fail_once: AtomicBool,
}

impl WorkspaceTrashPort for FlakyTrashPort {
    fn move_to_trash(&self, path: &Path) -> Result<()> {
        if self.fail_once.swap(false, Ordering::SeqCst) {
            bail!("simulated transient trash failure");
        }
        self.inner.move_to_trash(path)
    }
}

/// 异步全量扫描在途时发生新建变更，扫描完成后不得覆盖掉新建文件行或索引。
#[gpui::test]
fn concurrent_scan_and_create_mutation_does_not_drop_created_file(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::write(root.join("existing.md"), "existing").expect("existing");
    let (sidebar, visual_cx) = sidebar_for_root(cx, &root);
    let root_norm = normalize_workspace_path(&root);

    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            view.start_scan(root.clone(), cx);
            view.open_text_operation_dialog(
                WorkspaceOperationKind::NewFile,
                root_norm.clone(),
                root_norm.clone(),
                "mid-scan.md".to_owned(),
                window,
                cx,
            );
            view.submit_operation_dialog(window, cx);
        });
    });
    visual_cx.run_until_parked();

    assert!(root.join("mid-scan.md").is_file());
    let rows = visible_rows(visual_cx, &sidebar);
    assert!(
        rows.iter().any(|row| row.label == "mid-scan.md"),
        "created file must survive concurrent in-flight scan"
    );
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(
                view.all_files()
                    .iter()
                    .any(|path| path.ends_with("mid-scan.md")),
                "created file must remain in all_files after scan coalescing"
            );
        });
    });
}

/// `show_hidden_files == false` 时新建隐藏文件应落盘但不插入可见树节点或悬空选中项。
#[gpui::test]
fn hidden_file_creation_when_hidden_files_hidden_does_not_insert_dangling_node(
    cx: &mut TestAppContext,
) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::write(root.join("visible.md"), "visible").expect("visible");
    let (sidebar, visual_cx) = sidebar_for_root(cx, &root);
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.set_show_hidden_files(false, cx);
        });
    });
    visual_cx.run_until_parked();
    let root_norm = normalize_workspace_path(&root);

    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            view.open_text_operation_dialog(
                WorkspaceOperationKind::NewFile,
                root_norm.clone(),
                root_norm.clone(),
                ".secret.md".to_owned(),
                window,
                cx,
            );
            view.submit_operation_dialog(window, cx);
        });
    });
    visual_cx.run_until_parked();

    assert!(root.join(".secret.md").is_file());
    let rows = visible_rows(visual_cx, &sidebar);
    assert!(
        rows.iter().all(|row| row.label != ".secret.md"),
        "hidden file must not be inserted into visible tree when hidden files are off"
    );
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(
                view.selected_path()
                    .is_none_or(|path| !path.ends_with(".secret.md")),
                "hidden file must not leave a dangling selected_path"
            );
        });
    });
}

/// 删除失败时必须保留 `pending_delete` 与操作错误提示，支持用户原位直接重试。
#[gpui::test]
fn failed_delete_keeps_pending_delete_for_retry(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let trash = TempDir::new().expect("trash");
    let root = temp.path().to_path_buf();
    let victim = root.join("victim.md");
    fs::write(&victim, "victim").expect("victim");
    let (sidebar, visual_cx) = sidebar_for_root(cx, &root);
    let port = Arc::new(FlakyTrashPort {
        inner: DirectoryTrashPort::new(trash.path().to_path_buf()),
        fail_once: AtomicBool::new(true),
    });

    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            view.set_trash_port(port);
            view.open_delete_dialog(victim.clone(), window, cx);
        });
    });
    visual_cx.run_until_parked();

    // 首次确认：回收站模拟失败 -> 错误可见，弹窗及 pending_delete 仍保留。
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| view.confirm_delete_operation(window, cx));
    });
    visual_cx.run_until_parked();
    assert!(victim.exists(), "file must remain after failed trash");
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            let dialog = view
                .operation_dialog()
                .expect("dialog must stay open for retry");
            assert!(
                dialog.error.is_some(),
                "failure must surface error inside open dialog"
            );
            assert!(!dialog.executing);
            assert!(
                dialog.pending_delete.is_some(),
                "pending_delete must be restored for in-place retry"
            );
        });
    });

    // 第二次确认：无需重新规划，直接原位重试成功。
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| view.confirm_delete_operation(window, cx));
    });
    visual_cx.run_until_parked();
    assert!(!victim.exists(), "retry must delete the file");
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, cx| {
            assert!(view.operation_dialog().is_none());
            assert!(
                view.visible_rows(cx)
                    .iter()
                    .all(|row| row.label != "victim.md")
            );
        });
    });
}

/// 非忽略目录因扫描上限延迟加载后，展开完成必须把新加载的非忽略文件补入 `all_files`。
#[gpui::test]
fn lazy_loaded_non_ignored_file_is_added_to_all_files(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("notes")).expect("notes");
    fs::write(root.join("notes/lazy.md"), "# lazy").expect("lazy");
    fs::write(root.join("root.md"), "# root").expect("root");
    let (sidebar, visual_cx) = sidebar_for_root(cx, &root);

    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.set_scan_max_entries(1);
            view.trigger_refresh_tree(cx);
        });
    });
    visual_cx.run_until_parked();

    let notes_row = visible_rows(visual_cx, &sidebar)
        .into_iter()
        .find(|row| row.label == "notes")
        .expect("notes dir");
    if !notes_row.children_loaded {
        visual_cx.update(|_window, cx| {
            sidebar.update(cx, |view, cx| view.toggle_directory(&notes_row.id, cx));
        });
        visual_cx.run_until_parked();
    }

    let rows = visible_rows(visual_cx, &sidebar);
    assert!(rows.iter().any(|row| row.label == "lazy.md"));
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(
                view.all_files()
                    .iter()
                    .any(|path| path.ends_with("lazy.md")),
                "lazy-loaded non-ignored file must be indexed in all_files"
            );
        });
    });
}

/// 搜索关键词变化必须立即使待确认替换计划失效，防止用旧查询范围覆盖新意图。
#[gpui::test]
fn search_query_edit_invalidates_pending_replace_plan(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::write(root.join("sample.md"), "alpha beta").expect("sample");
    let (sidebar, visual_cx) = sidebar_for_root(cx, &root);

    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.search_input()
                .update(cx, |input, cx| input.set_text("alpha", cx));
        });
    });
    visual_cx.run_until_parked();

    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            assert!(!view.search_groups().is_empty());
            view.request_replace_all(cx);
        });
    });
    visual_cx.run_until_parked();

    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            assert!(
                view.pending_replace_plan().is_some(),
                "replace plan should be ready before query change"
            );
        });
    });

    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.search_input()
                .update(cx, |input, cx| input.set_text("beta", cx));
        });
    });
    visual_cx.read(|cx| {
        assert!(
            sidebar.read(cx).pending_replace_plan().is_none(),
            "editing search query must invalidate pending replace plan"
        );
    });
}
