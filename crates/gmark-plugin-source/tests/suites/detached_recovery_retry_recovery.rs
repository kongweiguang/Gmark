// @author kongweiguang

//! After the directory has been repaired, the failed recovery payloads that were retained during document closure must be able to successfully complete their tasks upon exit, and the log playback should also be restored properly.

use crate::common;

use std::fs;
use std::time::Duration;

use gmark_document::FormatId;
use gmark_plugin_source::{SourceOpenOptions, SourcePluginFactory};
use gmark_session::OpenEntryPoint;
use gmark_workbench::DocumentOpenRequest;
use gpui::TestAppContext;
use tempfile::TempDir;

/// After attempting to close Flush for the first time, an error occurred, and the corrupted data
/// remained intact. This issue was resolved by restoring the directory. When exiting again, the
/// write operation succeeds, allowing for a smooth exit. The recovery logs can now be cleared, and
/// the last set of data is restored properly.
#[gpui::test]
fn detached_recovery_retries_after_directory_repair_and_replays_final_snapshot(
    cx: &mut TestAppContext,
) {
    let _exit_barrier_guard = crate::lock_exit_barrier();
    common::init_test_app(cx);
    let directory = TempDir::new().expect("tempdir");
    let path = directory.path().join("detached-retry.txt");
    let recovery_dir = directory.path().join("blocked-recovery");
    fs::write(&path, "base\n").expect("write source");
    // Normal files occupy the recovery directory path, causing the "Flush" operation to fail, while retaining the previous recovery context.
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
    let recovered = gmark_session::load_resident_recovery_documents(&recovery_dir).expect("scan");
    assert_eq!(recovered.len(), 1);
    assert_eq!(
        recovered[0].source, "LAST\n",
        "retained final snapshot must be durably replayable after repair"
    );
}
