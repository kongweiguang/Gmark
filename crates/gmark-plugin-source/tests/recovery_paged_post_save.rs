// @author kongweiguang

//! Paged 源码文档崩溃恢复回归测试：
//! 1) 首次保存（`checkpoint`）删除旧 `.large-journal` 后必须按新磁盘基线重建替换日志，
//!    保证保存后的继续编辑仍可完整重放且恢复线程零错误；
//! 2) Paged 文档 `replace_all` 多 edit 事务完整写入恢复日志并可准确崩溃重放。

mod common;

use std::time::{Duration, Instant};

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_paged_document::{PagedRecoveryReadStatus, replay_paged_recovery};
use gmark_plugin_sdk::DocumentOpenRequest;
use gmark_plugin_source::{SourceOpenOptions, SourcePluginFactory};
use gpui::TestAppContext;
use tempfile::TempDir;

fn wait_for_recovery_path_with_edits(
    surface: &gpui::Entity<gmark_plugin_source::SourceSurfaceView>,
    cx: &gpui::VisualTestContext,
    expected_min_len: u64,
) -> std::path::PathBuf {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let state = surface.read_with(cx, |view, _| {
            let recovery = view.document().recovery_state();
            (recovery.journal_path(), recovery.last_error())
        });
        assert!(
            state.1.is_none(),
            "recovery worker must stay error-free, got {:?}",
            state.1
        );
        if let Some(path) = state.0
            && std::fs::metadata(&path).is_ok_and(|meta| meta.len() >= expected_min_len)
        {
            return path;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for paged recovery journal write"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[gpui::test]
fn paged_save_recreates_replacement_journal_for_subsequent_edits(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("paged-save-recovery.txt");
    let recovery_dir = dir.path().join("recovery");
    std::fs::write(&path, "line-0 original\nline-1 stable\n").expect("write source");

    let factory = SourcePluginFactory::new(SourceOpenOptions {
        recovery_dir: Some(recovery_dir.clone()),
        ..SourceOpenOptions::default()
    });
    let (_, visual) = cx.add_window_view(|_, _| gpui::EmptyView);

    let handle = visual.update(|_window, cx| {
        factory
            .create_paged_fallback_item(
                DocumentOpenRequest::for_path(
                    FormatId::PLAIN_TEXT,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open paged fallback item")
    });
    let surface = handle.surface().clone();

    // 1. 首次编辑：生成首个 .large-journal。
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.is_paged());
            assert!(view.replace_document_range(0..6, "SAVED0", cx));
        });
    });
    let first_journal = wait_for_recovery_path_with_edits(&surface, visual, 1);

    // 2. 首次保存：旧 .large-journal 应被清理，同时应重建一个新的替换 .large-journal。
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            view.execute_save(&path, false, cx)
                .expect("save paged document");
        });
    });
    let second_journal = surface.read_with(visual, |view, _| {
        let recovery = view.document().recovery_state();
        assert_eq!(recovery.last_error(), None);
        recovery
            .journal_path()
            .expect("replacement journal path after save")
    });
    assert_ne!(
        first_journal, second_journal,
        "saving a Paged document must install a fresh replacement journal"
    );
    assert!(
        !first_journal.exists(),
        "old journal must be removed on checkpoint"
    );
    assert!(
        second_journal.exists(),
        "fresh replacement journal must exist on disk for post-save edits"
    );
    let base_len = std::fs::metadata(&second_journal).expect("base len").len();

    // 3. 保存后继续编辑：新编辑必须写入替换日志且可完整崩溃重放。
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(7..15, "POSTSAVE", cx));
        });
    });
    let active_journal = wait_for_recovery_path_with_edits(&surface, visual, base_len + 1);
    assert_eq!(active_journal, second_journal);

    let recovered = replay_paged_recovery(&second_journal).expect("replay post-save journal");
    assert_eq!(recovered.read_status, PagedRecoveryReadStatus::Complete);
    let len = recovered.document.len();
    let text = String::from_utf8(recovered.document.read_range(0..len).expect("read"))
        .expect("utf8");
    assert_eq!(text, "SAVED0 POSTSAVE\nline-1 stable\n");
}
