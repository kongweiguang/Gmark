// @author kongweiguang

//! Recovery of closed documents failed. The flush operation failed. The document must remain stuck during the re-examination process; it cannot be silently allowed after the first read.

use crate::common;

use std::fs;
use std::time::Duration;

use gmark_document::FormatId;
use gmark_plugin_source::{SourceOpenOptions, SourcePluginFactory};
use gmark_session::OpenEntryPoint;
use gmark_workbench::DocumentOpenRequest;
use gpui::TestAppContext;
use tempfile::TempDir;

/// When flushing dirty documents, if the attempt fails, a sticky exit error will be retained. Both
/// attempts to break the barrier must fail. The first attempt's read operation cannot be used as a
/// reason to allow the second attempt to succeed despite any errors.
#[gpui::test]
fn detached_recovery_flush_failure_stays_sticky_across_exit_checks(cx: &mut TestAppContext) {
    let _exit_barrier_guard = crate::lock_exit_barrier();
    common::init_test_app(cx);
    let directory = TempDir::new().expect("tempdir");
    let path = directory.path().join("detached-failure.txt");
    let recovery_dir = directory.path().join("blocked-recovery");
    fs::write(&path, "base\n").expect("write source");
    // Normal files occupy the recovery directory path, causing both the worker's attempts to create logs and retries to flush data to fail.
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
    // The GPUI delays the reclaim of the last entity handle until after the effect is refreshed, and then executes SourceSurfaceView::drop.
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

    fs::remove_file(&recovery_dir).expect("remove blocker during teardown");
    fs::create_dir_all(&recovery_dir).expect("create recovery dir during teardown");
    gmark_plugin_source::flush_recovery_workers(Duration::from_secs(5))
        .expect("teardown must clear detached recovery state for subsequent tests");
}
