// @author kongweiguang

//! The "Discard" operation for documents that have been closed failed. It's necessary to keep those commands that can be retried. After the directory is repaired, exit the process; the retry will succeed, and the old logs will no longer exist.

use crate::common;

use std::fs;
use std::time::Duration;

use gmark_document::FormatId;
use gmark_plugin_sdk::DocumentOpenRequest;
use gmark_plugin_source::{
    SourceOpenOptions, SourcePluginFactory, retired_recovery_journal_path, suppression_marker_path,
};
use gmark_session::{OpenEntryPoint, load_resident_recovery_documents};
use gpui::TestAppContext;
use tempfile::TempDir;

#[gpui::test]
fn detached_discard_cleanup_failure_retries_after_repair_without_resurrection(
    cx: &mut TestAppContext,
) {
    let _exit_barrier_guard = crate::lock_exit_barrier();
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("detached-discard.txt");
    let recovery_dir = dir.path().join("recovery");
    fs::write(&path, "alpha\n").expect("write source");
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
            assert!(view.replace_document_range(0..5, "ONE", cx));
            let (ack, rx) = std::sync::mpsc::sync_channel(1);
            view.document()
                .recovery_state()
                .enqueue(gmark_plugin_source::recovery::RecoveryJob::Flush { ack })
                .expect("flush edit");
            rx.recv_timeout(Duration::from_secs(3))
                .expect("flush ack")
                .expect("flush result");
        });
    });
    let old_journal = surface
        .read_with(visual, |view, _| {
            view.document().recovery_state().journal_path()
        })
        .expect("journal path");
    let journal_bytes = fs::read(&old_journal).expect("journal bytes");
    fs::remove_file(&old_journal).expect("remove journal");
    fs::create_dir(&old_journal).expect("journal dir blocker");
    fs::write(old_journal.join("busy"), b"lock").expect("journal child");
    let retired = retired_recovery_journal_path(&old_journal);
    fs::create_dir_all(&retired).expect("retired dir blocker");
    fs::write(retired.join("busy"), b"lock").expect("retired child");
    let marker = suppression_marker_path(&old_journal);
    fs::write(&marker, b"invalid suppression marker").expect("marker blocker");

    visual.update(|_window, cx| {
        surface.update(cx, |view, _| {
            let outcome = view.discard_unsaved(1).expect("discard session");
            assert!(matches!(
                outcome,
                gmark_plugin_sdk::DiscardOutcome::Discarded { .. }
            ));
            assert!(
                view.checkpoint_discarded_recovery().is_err(),
                "blocked discard cleanup must fail"
            );
            assert!(!view.document().recovery_state().is_discarded());
        });
    });
    drop(surface);
    drop(handle);
    visual.update(|_window, _cx| {});
    assert!(
        gmark_plugin_source::flush_recovery_workers(Duration::from_secs(5)).is_err(),
        "blocked detached discard cleanup must fail exit"
    );

    let _ = fs::remove_dir_all(&old_journal);
    fs::write(&old_journal, journal_bytes).expect("restore real journal");
    let _ = fs::remove_dir_all(&retired);
    let _ = fs::remove_file(&marker);
    gmark_plugin_source::flush_recovery_workers(Duration::from_secs(5))
        .expect("repaired directory must let retained discard cleanup succeed");
    assert!(
        !old_journal.exists(),
        "retried discard must delete restored log"
    );
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan recovery")
            .is_empty(),
        "retried discard must not resurrect old content"
    );
}
