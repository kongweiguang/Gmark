// @author kongweiguang

//! 目录修复后，已关闭文档保留的失败恢复载荷必须能在退出时有界重试成功并恢复日志重放。

use crate::common;

use std::fs;
use std::time::Duration;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_source::{SourceOpenOptions, SourcePluginFactory};
use gmark_workbench::DocumentOpenRequest;
use gpui::TestAppContext;
use tempfile::TempDir;

/// 首次关闭 Flush 失败后错误保持粘滞且保留最终恢复载荷；修复恢复目录后下一次退出
/// 重试实际写盘成功，才放行退出且恢复日志可重放出最后一次正文。
#[gpui::test]
fn detached_recovery_retries_after_directory_repair_and_replays_final_snapshot(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let directory = TempDir::new().expect("tempdir");
    let path = directory.path().join("detached-retry.txt");
    let recovery_dir = directory.path().join("blocked-recovery");
    fs::write(&path, "base\n").expect("write source");
    // 普通文件占住恢复目录路径，使关闭 Flush 真实失败并保留恢复上下文。
    fs::write(&recovery_dir, "blocker").expect("write blocker");
    let factory = SourcePluginFactory::new(SourceOpenOptions {
        recovery_dir: Some(recovery_dir.clone()),
        ..SourceOpenOptions::default()
    });
    let (_, visual) = cx.add_window_view(|_, _| gpui::EmptyView);
    let handle = visual.update(|_window, cx| {
        factory
            .create_source_handle(
                DocumentOpenRequest::for_path(
                    FormatId::PLAIN_TEXT,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open source")
    });
    let surface = handle.surface().clone();
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(0..4, "LAST", cx));
        });
    });
    drop(surface);
    drop(handle);
    visual.update(|_window, _cx| {});

    assert!(
        gmark_plugin_source::flush_recovery_workers(Duration::from_secs(5)).is_err(),
        "blocked recovery directory must fail the first close exit barrier"
    );
    assert!(
        gmark_plugin_source::flush_recovery_workers(Duration::from_secs(2)).is_err(),
        "failure must stay sticky while the directory is still blocked"
    );

    fs::remove_file(&recovery_dir).expect("remove blocker");
    fs::create_dir_all(&recovery_dir).expect("create recovery directory");
    gmark_plugin_source::flush_recovery_workers(Duration::from_secs(5))
        .expect("repaired directory must let bounded exit retry succeed");
    gmark_plugin_source::flush_recovery_workers(Duration::from_secs(2))
        .expect("confirmed success clears the detached exit error");
    let recovered =
        gmark_document_runtime::load_resident_recovery_documents(&recovery_dir).expect("scan");
    assert_eq!(recovered.len(), 1);
    assert_eq!(
        recovered[0].source, "LAST\n",
        "retained final snapshot must be durably replayable after repair"
    );
}
