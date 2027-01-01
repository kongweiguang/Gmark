// @author kongweiguang

//! 已关闭文档的恢复 Flush 失败必须在重复退出检查中保持粘滞，不能在首次读取后静默放行。

use crate::common;

use std::fs;
use std::time::Duration;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_source::{SourceOpenOptions, SourcePluginFactory};
use gmark_workbench::DocumentOpenRequest;
use gpui::TestAppContext;
use tempfile::TempDir;

/// 关闭脏文档时 Flush 失败会留下粘滞退出错误；连续两次退出屏障都必须返回失败，
/// 不能因首次 take() 读取错误而让第二次退出误放行。
#[gpui::test]
fn detached_recovery_flush_failure_stays_sticky_across_exit_checks(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let directory = TempDir::new().expect("tempdir");
    let path = directory.path().join("detached-failure.txt");
    let recovery_dir = directory.path().join("blocked-recovery");
    fs::write(&path, "base\n").expect("write source");
    // 普通文件占住恢复目录路径，使 worker 创建日志与重试 Flush 都真实失败。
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
    // GPUI 延迟到效果刷新才回收最后一个实体句柄并执行 SourceSurfaceView::drop。
    visual.update(|_window, _cx| {});

    let first = gmark_plugin_source::flush_recovery_workers(Duration::from_secs(5));
    assert!(
        first.is_err(),
        "first exit barrier must report failed detached flush"
    );
    let second = gmark_plugin_source::flush_recovery_workers(Duration::from_secs(1));
    assert!(
        second.is_err(),
        "failed detached recovery flush must stay sticky across repeated exit checks"
    );
    let third = gmark_plugin_source::flush_recovery_workers(Duration::from_secs(1));
    assert!(
        third.is_err(),
        "detached recovery failure must remain sticky on every later exit check"
    );
    assert_eq!(second, third);
}
