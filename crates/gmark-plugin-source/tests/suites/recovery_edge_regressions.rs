// @author kongweiguang

//! Edge-case regression tests for Source & Paged recovery worker integrity:
//! 1. Paged `edit -> undo-to-clean -> redo -> edit -> crash replay` preserves exact text and offsets.
//! 2. Paged `Save As` (`A` -> `B`) updates worker `source_path` so post-save undo + edit binds to `B`.
//! 3. Resident checkpoint failure retiring/suppressing the old journal resets `journal = None` so
//!    subsequent edits allocate a fresh UUID `.journal` and are recovered on startup.

use crate::common;

use std::fs;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_document_runtime::{ResidentRecoveryReadStatus, load_resident_recovery_documents};
use gmark_paged_document::{
    PagedRecoveryReadStatus, list_paged_recovery_journals, replay_paged_recovery,
};
use gmark_plugin_sdk::DocumentOpenRequest;
use gmark_plugin_source::recovery::RecoveryJob;
use gmark_plugin_source::{
    SourceOpenOptions, SourcePluginFactory, SourceSurfaceView, retired_recovery_journal_path,
    suppression_marker_path,
};
use gpui::{Entity, TestAppContext, VisualTestContext};
use tempfile::TempDir;
use uuid::Uuid;

/// The presence of the path only indicates that the log has been created. It waits for the queue barrier to read the previously edited content. A timeout can prevent work threads from crashing during testing.
fn flush_resident_edit(
    surface: &Entity<SourceSurfaceView>,
    visual: &VisualTestContext,
    expected_error: &Option<String>,
) -> PathBuf {
    let (ack, receiver) = mpsc::sync_channel(1);
    surface.read_with(visual, |view, _| {
        view.document()
            .recovery_state()
            .enqueue(RecoveryJob::Flush { ack })
            .expect("enqueue recovery flush");
    });
    receiver
        .recv_timeout(Duration::from_secs(3))
        .expect("timed out waiting for recovery flush")
        .expect("recovery flush failed");
    surface.read_with(visual, |view, _| {
        let recovery = view.document().recovery_state();
        assert_eq!(&recovery.last_error(), expected_error, "new recovery error");
        recovery.journal_path().expect("resident journal path")
    })
}

fn wait_for_journal_with_min_len(
    surface: &Entity<SourceSurfaceView>,
    visual: &VisualTestContext,
    min_len: u64,
) -> PathBuf {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let state = surface.read_with(visual, |view, _| {
            let recovery = view.document().recovery_state();
            (recovery.journal_path(), recovery.last_error())
        });
        assert!(
            state.1.is_none(),
            "recovery worker error unexpected: {:?}",
            state.1
        );
        if let Some(path) = state.0
            && fs::metadata(&path).is_ok_and(|meta| meta.len() >= min_len)
        {
            return path;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for journal write"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[gpui::test]
fn paged_edit_undo_to_clean_redo_edit_replays_exact_content(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("undo-redo-paged.txt");
    let recovery_dir = dir.path().join("recovery");
    fs::write(&path, "alpha beta\ngamma delta\n").expect("write base");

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
            .expect("open paged")
    });
    let surface = handle.surface().clone();

    // 1. Two edits -> undo both back to clean (`.large-journal` deleted).
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(0..5, "ONE_1", cx));
            assert!(view.replace_document_range(6..10, "TWO2", cx));
        });
    });
    let first_journal = wait_for_journal_with_min_len(&surface, visual, 1);
    assert!(first_journal.exists());

    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.perform_undo(cx));
            assert!(view.is_dirty());
            assert!(view.perform_undo(cx));
            assert!(!view.is_dirty());
        });
    });
    assert!(
        !first_journal.exists(),
        "clean undo must delete original .large-journal"
    );
    assert!(
        list_paged_recovery_journals(&recovery_dir)
            .expect("list")
            .is_empty()
    );

    // 2. Keep the durable first redo available while subsequent redos are recorded.
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.perform_redo(cx));
            assert!(view.is_dirty());
        });
    });
    let rebuilt_journal = flush_resident_edit(&surface, visual, &None);
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.perform_redo(cx));
            assert!(view.replace_document_range(11..16, "THREE", cx));
        });
    });
    let latest_journal = flush_resident_edit(&surface, visual, &None);
    assert_eq!(
        rebuilt_journal, latest_journal,
        "recording a later redo must preserve the last durable recovery journal"
    );
    let expected_text = surface.read_with(visual, |view, _| {
        let len = view.document().len();
        String::from_utf8(view.document().read_range(0..len).expect("read")).expect("utf8")
    });
    assert_eq!(expected_text, "ONE_1 TWO2\nTHREE delta\n");

    // Wait briefly for the third edit frame to flush on worker thread.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut replayed_text = String::new();
    while Instant::now() < deadline {
        if let Ok(recovered) = replay_paged_recovery(&rebuilt_journal) {
            assert_eq!(recovered.read_status, PagedRecoveryReadStatus::Complete);
            let len = recovered.document.len();
            replayed_text = String::from_utf8(recovered.document.read_range(0..len).expect("read"))
                .expect("utf8");
            if replayed_text == expected_text {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        replayed_text, expected_text,
        "edit -> undo-to-clean -> redo -> edit must replay bit-identically after crash"
    );

    // Multiple outstanding Undo records must retain their matching Redo frames.
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.perform_undo(cx));
            assert!(view.perform_undo(cx));
            assert!(view.perform_redo(cx));
            assert!(view.perform_redo(cx));
        });
    });
    assert_eq!(
        flush_resident_edit(&surface, visual, &None),
        rebuilt_journal
    );
    let mut recovered = replay_paged_recovery(&rebuilt_journal).expect("replay history");
    assert_eq!(
        recovered
            .document
            .read_range(0..recovered.document.len())
            .expect("read latest"),
        expected_text.as_bytes()
    );
    assert!(recovered.document.undo());
    assert_eq!(
        recovered
            .document
            .read_range(0..recovered.document.len())
            .expect("read undo"),
        b"ONE_1 TWO2\ngamma delta\n"
    );
    assert!(recovered.document.redo());
    assert_eq!(
        recovered
            .document
            .read_range(0..recovered.document.len())
            .expect("read redo"),
        expected_text.as_bytes()
    );
}

#[gpui::test]
fn paged_save_as_updates_worker_source_path_for_subsequent_lazy_recovery(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path_a = dir.path().join("original-a.txt");
    let path_b = dir.path().join("saved-as-b.txt");
    let recovery_dir = dir.path().join("recovery");
    fs::write(&path_a, "content from A\n").expect("write A");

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
                    path_a.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open A")
    });
    let surface = handle.surface().clone();

    // Edit A and Save As to B -> deletes A's journal and updates worker `source_path` to B.
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(0..7, "SAVED_B", cx));
        });
    });
    let _ = wait_for_journal_with_min_len(&surface, visual, 1);

    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            view.execute_save(&path_b, false, cx).expect("save as B");
        });
    });
    assert!(path_b.exists());
    assert!(
        list_paged_recovery_journals(&recovery_dir)
            .expect("list")
            .is_empty()
    );

    // Edit B, undo to clean, then edit B again -> lazy journal must bind to B (not A!).
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(0..7, "TEMP_B1", cx));
        });
    });
    let _ = wait_for_journal_with_min_len(&surface, visual, 1);
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.perform_undo(cx));
            assert!(!view.is_dirty());
            assert!(view.replace_document_range(0..7, "FINAL_B", cx));
        });
    });
    let journal_b = wait_for_journal_with_min_len(&surface, visual, 1);

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Ok(recovered) = replay_paged_recovery(&journal_b) {
            let len = recovered.document.len();
            let text = String::from_utf8(recovered.document.read_range(0..len).expect("read"))
                .expect("utf8");
            if text == "FINAL_B from A\n" {
                assert_eq!(
                    fs::canonicalize(&recovered.base.path).expect("canon recovered"),
                    fs::canonicalize(&path_b).expect("canon B")
                );
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out replaying Save As B journal"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Both edits wait for the worker barrier to ensure that logs that contain only Base data are not mistakenly identified as complete recovery results.
#[gpui::test]
fn resident_retired_journal_resets_worker_slot_so_subsequent_edits_recover(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("resident-retire.txt");
    let recovery_dir = dir.path().join("recovery");
    fs::write(&path, "clean v1\n").expect("write");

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
            .expect("open resident")
    });
    let surface = handle.surface().clone();

    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(0..5, "EDIT1", cx));
        });
    });
    let old_journal = flush_resident_edit(&surface, visual, &None);
    let old_id = Uuid::parse_str(old_journal.file_stem().unwrap().to_str().unwrap())
        .expect("old journal UUID");

    // Block direct removal of `old_journal` so save checkpoint must retire/suppress it.
    fs::remove_file(&old_journal).expect("remove file");
    fs::create_dir(&old_journal).expect("replace with dir");
    fs::write(old_journal.join("busy"), b"lock").expect("child");

    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            view.execute_save(&path, false, cx)
                .expect("save despite locked journal");
        });
    });
    // Worker must have cleared `journal_path` instead of reusing the retired/suppressed path.
    assert!(
        surface
            .read_with(visual, |view, _| view
                .document()
                .recovery_state()
                .journal_path())
            .is_none(),
        "retired resident journal slot must be cleared to None"
    );
    assert_eq!(
        fs::read_to_string(&path).expect("saved source"),
        "EDIT1 v1\n"
    );
    let retired_error = surface.read_with(visual, |view, _| {
        view.document().recovery_state().last_error()
    });

    // Next edit must allocate a brand-new UUID `.journal` and be recovered on startup scan!
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(0..5, "AFTER", cx));
        });
    });
    let new_journal = flush_resident_edit(&surface, visual, &retired_error);
    let new_id = Uuid::parse_str(new_journal.file_stem().unwrap().to_str().unwrap())
        .expect("new journal UUID");
    assert_ne!(new_journal, old_journal);
    assert_ne!(new_id, old_id);

    let recovered = load_resident_recovery_documents(&recovery_dir).expect("scan");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].journal_path, new_journal);
    assert_eq!(
        recovered[0].read_status,
        ResidentRecoveryReadStatus::Complete
    );
    assert_eq!(recovered[0].source, "AFTER v1\n");
}

fn add_cleanup_blockers(journal: &std::path::Path) -> (Vec<u8>, PathBuf, PathBuf) {
    let bytes = fs::read(journal).expect("read real journal bytes");
    fs::remove_file(journal).expect("remove journal file");
    fs::create_dir(journal).expect("replace journal with non-empty directory");
    fs::write(journal.join("busy"), b"lock").expect("write journal dir child");
    let retired = retired_recovery_journal_path(journal);
    fs::create_dir_all(&retired).expect("create retired blocker dir");
    fs::write(retired.join("busy"), b"lock").expect("write retired blocker child");
    let marker = suppression_marker_path(journal);
    fs::write(&marker, b"invalid suppression marker").expect("write invalid marker blocker");
    (bytes, retired, marker)
}

fn restore_cleanup_blockers(
    journal: &std::path::Path,
    bytes: Vec<u8>,
    retired: &std::path::Path,
    marker: &std::path::Path,
) {
    let _ = fs::remove_dir_all(journal);
    fs::write(journal, bytes).expect("restore real journal file");
    let _ = fs::remove_dir_all(retired);
    let _ = fs::remove_file(marker);
}

/// When attempts to delete old logs and degrade suppression fail, Checkpoint must retain the
/// accurate commands without advancing the barrier. Repeated errors during reading remain
/// persistent until directory repairs are completed, and revisions can be retried to clean up old
/// logs without causing recurrence.
#[gpui::test]
fn checkpoint_cleanup_failure_retains_command_until_same_revision_retry_succeeds(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("resident-checkpoint-failure.txt");
    let recovery_dir = dir.path().join("recovery");
    fs::write(&path, "clean v1\n").expect("write");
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
            .expect("open resident")
    });
    let surface = handle.surface().clone();
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(0..5, "EDIT1", cx));
        });
    });
    let old_journal = flush_resident_edit(&surface, visual, &None);
    let snapshot = surface
        .read_with(visual, |view, _| view.document().save_snapshot())
        .expect("checkpoint snapshot");
    let recovery = surface.read_with(visual, |view, _| view.document().recovery_state());
    let (journal_bytes, retired, marker) = add_cleanup_blockers(&old_journal);

    assert!(
        recovery
            .checkpoint_and_flush(
                snapshot.revision,
                snapshot.clone(),
                None,
                Some(Duration::from_secs(2)),
            )
            .is_err(),
        "blocked cleanup must report failure"
    );
    assert!(recovery.has_failed_commands());
    assert!(
        old_journal.exists(),
        "failed checkpoint must keep old journal"
    );
    assert!(
        recovery.retry_failed(Duration::from_secs(2)).is_err(),
        "sticky failure must not be forgotten after first read"
    );
    assert!(
        recovery.retry_failed(Duration::from_secs(2)).is_err(),
        "sticky failure must persist until cleanup actually succeeds"
    );
    assert!(old_journal.exists());

    restore_cleanup_blockers(&old_journal, journal_bytes, &retired, &marker);
    recovery
        .checkpoint_and_flush(
            snapshot.revision,
            snapshot.clone(),
            None,
            Some(Duration::from_secs(2)),
        )
        .expect("same-revision checkpoint retry after repair");
    assert!(!recovery.has_failed_commands());
    assert!(
        !old_journal.exists(),
        "retried checkpoint must delete old journal"
    );
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan after repair")
            .is_empty(),
        "retried checkpoint must not resurrect old log"
    );
}

/// When both deletion and suppression fail, the command should not be marked as "Discarded" or
/// ignored. After the directory is cleaned up through the existing retry mechanism, a subsequent
/// Discard operation will successfully complete the idempotence.
#[gpui::test]
fn discard_cleanup_failure_keeps_command_retryable_until_repaired(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("resident-discard-failure.txt");
    let recovery_dir = dir.path().join("recovery");
    fs::write(&path, "alpha\n").expect("write");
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
            .expect("open resident")
    });
    let surface = handle.surface().clone();
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(0..5, "ONE", cx));
        });
    });
    let old_journal = flush_resident_edit(&surface, visual, &None);
    let recovery = surface.read_with(visual, |view, _| view.document().recovery_state());
    let (journal_bytes, retired, marker) = add_cleanup_blockers(&old_journal);

    visual.update(|_window, cx| {
        surface.update(cx, |view, _| {
            let outcome = view.discard_unsaved(1).expect("discard unsaved session");
            assert!(matches!(
                outcome,
                gmark_plugin_sdk::DiscardOutcome::Discarded { .. }
            ));
            assert!(
                view.checkpoint_discarded_recovery().is_err(),
                "failed cleanup must not be reported as discarded"
            );
            assert!(!view.document().recovery_state().is_discarded());
            assert!(view.document().recovery_state().has_failed_commands());
            assert!(
                view.checkpoint_discarded_recovery().is_err(),
                "repeating discard while still blocked must fail, not silently succeed"
            );
            assert!(!view.document().recovery_state().is_discarded());
        });
    });
    assert!(old_journal.exists());

    restore_cleanup_blockers(&old_journal, journal_bytes, &retired, &marker);
    recovery
        .retry_failed(Duration::from_secs(2))
        .expect("retained discard command must clean after repair");
    assert!(recovery.is_discarded());
    assert!(!recovery.has_failed_commands());
    assert!(recovery.journal_path().is_none());
    assert!(
        !old_journal.exists(),
        "retried discard must delete old journal"
    );
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan after repair")
            .is_empty(),
        "retried discard must not resurrect discarded content"
    );
    visual.update(|_window, cx| {
        surface.update(cx, |view, _| {
            view.checkpoint_discarded_recovery()
                .expect("discard after confirmed cleanup must be idempotent");
        });
    });
}
