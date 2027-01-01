// @author kongweiguang

//! Paged source document crash recovery regression testing: 1) After saving for the first time
//! (`checkpoint`), if the old `.large-journal` is deleted, the log must be rebuilt using the new
//! disk baseline to ensure that continued editing after saving can still be fully replayed, and no
//! errors occur during recovery. 2) In the case of Paged documents with `replace_all` multiple edit
//! transactions, the log can be fully written back, allowing accurate crash replay.

use crate::common;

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

    // 1. First edit: Creates the first.large-journal file.
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.is_paged());
            assert!(view.replace_document_range(0..6, "SAVED0", cx));
        });
    });
    let first_journal = wait_for_recovery_path_with_edits(&surface, visual, 1);

    // 2. First save: The old.large-journal file should be cleared, and no 0-edited logs should be created immediately (these logs will be generated as a result of subsequent dirty edits).
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            view.execute_save(&path, false, cx)
                .expect("save paged document");
        });
    });
    surface.read_with(visual, |view, _| {
        let recovery = view.document().recovery_state();
        assert_eq!(recovery.last_error(), None);
        assert!(
            recovery.journal_path().is_none(),
            "saving a Paged document must not eagerly create an empty 0-edit .large-journal"
        );
    });
    assert!(
        !first_journal.exists(),
        "old journal must be removed on checkpoint"
    );

    // 3. After saving, continue editing: This time, a new.large-journal will be created, and the process can be fully crashed and replayed.
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(7..15, "POSTSAVE", cx));
        });
    });
    let second_journal = wait_for_recovery_path_with_edits(&surface, visual, 1);
    assert_ne!(
        first_journal, second_journal,
        "post-save edit must allocate a fresh .large-journal"
    );

    let recovered = replay_paged_recovery(&second_journal).expect("replay post-save journal");
    assert_eq!(recovered.read_status, PagedRecoveryReadStatus::Complete);
    let len = recovered.document.len();
    let text =
        String::from_utf8(recovered.document.read_range(0..len).expect("read")).expect("utf8");
    assert_eq!(text, "SAVED0 POSTSAVE\nline-1 stable\n");
}
