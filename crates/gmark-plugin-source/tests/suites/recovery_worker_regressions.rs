// @author kongweiguang

//! Source recovery worker ordering, stale barriers, failure retry, close flush, and lag resubscribe.

use crate::common;

use std::fs;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gmark_application::OpenEntryPoint;
use gmark_document::LineEnding;
use gmark_document_core::{
    DocumentRevision, DocumentViewId, FormatId, RecoveryAction, RecoveryRecord, SourceEdit,
    SourceSelection, Transaction,
};
use gmark_document_runtime::{DocumentCommand as RuntimeCommand, DocumentViewInstanceId};
use gmark_paged_document::{
    PagedRecoveryReadStatus, list_paged_recovery_journals, replay_paged_recovery,
};
use gmark_plugin_sdk::DocumentOpenRequest;
use gmark_plugin_source::{
    RecoveryJob, SourceOpenOptions, SourcePluginFactory, SourceSurfaceConfig, SourceSurfaceView,
};
use gpui::{Entity, TestAppContext, VisualTestContext};
use tempfile::TempDir;

/// Flushes that are not initiated by the worker must fail explicitly; false successes cannot be returned during exit/save operations.
#[test]
fn unstarted_recovery_worker_reports_flush_failure() {
    let state = gmark_plugin_source::SharedRecoveryState::new();
    assert!(state.request_flush_async().is_err());
    assert!(state.flush_and_confirm(Duration::from_millis(10)).is_err());
}

/// Send a Flush barrier to the shared recovery thread and wait for confirmation. This serves as a unified testing mechanism for maintaining the correct order of operations.
fn flush_worker(
    surface: &Entity<SourceSurfaceView>,
    visual: &VisualTestContext,
) -> Result<(), String> {
    let (ack, receiver) = mpsc::sync_channel(1);
    surface.read_with(visual, |view, _| {
        view.document()
            .recovery_state()
            .enqueue(RecoveryJob::Flush { ack })
    })?;
    receiver
        .recv_timeout(Duration::from_secs(3))
        .map_err(|error| format!("timed out waiting for recovery flush: {error}"))?
}

/// The failure to create initial logs must be visible on the worker, and the command should be retained. After the issue is resolved, explicit retries are allowed.
#[gpui::test]
fn resident_worker_creation_failure_is_visible_and_retryable(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let directory = TempDir::new().expect("tempdir");
    let path = directory.path().join("retry.txt");
    let recovery_dir = directory.path().join("blocked-recovery");
    fs::write(&path, "alpha\n").expect("write source");
    // A regular file at recovery_dir makes worker journal creation fail through real IO.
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
            .expect("open resident")
    });
    let surface = handle.surface().clone();

    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(0..5, "EDIT", cx));
        });
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let failed = surface.read_with(visual, |view, _| {
            let recovery = view.document().recovery_state();
            recovery.has_failed_commands() && recovery.last_error().is_some()
        });
        if failed {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "failed worker write must become visible"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        flush_worker(&surface, visual).is_err(),
        "flush must report an unresolved failed recovery command"
    );
    assert!(surface.read_with(visual, |view, _| {
        view.document().recovery_state().has_failed_commands()
    }));
    assert!(
        list_paged_recovery_journals(&recovery_dir)
            .unwrap_or_default()
            .is_empty()
    );

    fs::remove_file(&recovery_dir).expect("remove blocker");
    fs::create_dir_all(&recovery_dir).expect("create recovery directory");
    surface
        .read_with(visual, |view, _| {
            view.document()
                .recovery_state()
                .retry_failed(Duration::from_secs(2))
        })
        .expect("retry failed record");
    assert!(!surface.read_with(visual, |view, _| {
        view.document().recovery_state().has_failed_commands()
    }));
    assert!(surface.read_with(visual, |view, _| {
        view.document().recovery_state().journal_path().is_some()
    }));
    let recovered =
        gmark_document_runtime::load_resident_recovery_documents(&recovery_dir).expect("scan");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].source, "EDIT\n");

    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(0..4, "NEXT", cx));
        });
    });
    flush_worker(&surface, visual).expect("flush subsequent edit");
    let recovered =
        gmark_document_runtime::load_resident_recovery_documents(&recovery_dir).expect("rescan");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].source, "NEXT\n");
}

/// The old Paged records saved as barriers cannot be restored to their original state. Additionally, old checkpoints cannot be used to overwrite new logs.
#[gpui::test]
fn paged_stale_record_and_checkpoint_respect_barrier_without_losing_history(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let directory = TempDir::new().expect("tempdir");
    let path = directory.path().join("paged.txt");
    let recovery_dir = directory.path().join("recovery");
    fs::write(&path, "alpha beta\n").expect("write source");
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

    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(0..5, "ONE", cx));
        });
    });
    flush_worker(&surface, visual).expect("flush first edit");
    let snapshot1 = surface
        .read_with(visual, |view, _| view.document().save_snapshot())
        .expect("capture first snapshot");

    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            view.execute_save(&path, false, cx).expect("save paged");
        });
    });
    assert!(surface.read_with(visual, |view, _| {
        view.document().recovery_state().journal_path().is_none()
    }));
    assert!(
        list_paged_recovery_journals(&recovery_dir)
            .expect("list")
            .is_empty()
    );

    // A delayed old record queued after the save barrier must not recreate the journal.
    let stale_record = RecoveryRecord {
        action: RecoveryAction::Transaction(Transaction::new(
            DocumentRevision(0),
            vec![SourceEdit::new(0..5, "STALE")],
        )),
        selection: Some(SourceSelection::default()),
        view_id: DocumentViewId::source(),
    };
    surface
        .read_with(visual, |view, _| {
            view.document()
                .recovery_state()
                .enqueue(RecoveryJob::Record {
                    revision: DocumentRevision(1),
                    snapshot: snapshot1.clone(),
                    record: stale_record,
                })
        })
        .expect("enqueue stale record");
    flush_worker(&surface, visual).expect("flush stale record");
    assert!(surface.read_with(visual, |view, _| {
        view.document().recovery_state().journal_path().is_none()
    }));
    assert!(
        list_paged_recovery_journals(&recovery_dir)
            .expect("list")
            .is_empty(),
        "stale record after save barrier must not recreate paged journal"
    );

    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(0..3, "TWO", cx));
        });
    });
    flush_worker(&surface, visual).expect("flush post-save edit");
    let journal_path = surface
        .read_with(visual, |view, _| {
            view.document().recovery_state().journal_path()
        })
        .expect("fresh journal path");
    let recovered = replay_paged_recovery(&journal_path).expect("replay post-save edit");
    assert_eq!(recovered.read_status, PagedRecoveryReadStatus::Complete);
    let len = recovered.document.len();
    let text = String::from_utf8(
        recovered
            .document
            .read_range(0..len)
            .expect("read paged recovered"),
    )
    .expect("utf8");
    assert_eq!(text, "TWO beta\n");

    // A stale checkpoint older than the newer record must not remove its journal.
    surface
        .read_with(visual, |view, _| {
            view.document().recovery_state().checkpoint_and_flush(
                DocumentRevision(1),
                snapshot1,
                None,
                Some(Duration::from_secs(2)),
            )
        })
        .expect("stale checkpoint safely ignored");
    assert!(
        journal_path.exists(),
        "stale checkpoint must not delete newer paged journal"
    );
    let recovered = replay_paged_recovery(&journal_path).expect("replay retained journal");
    let len = recovered.document.len();
    let text = String::from_utf8(
        recovered
            .document
            .read_range(0..len)
            .expect("read retained journal"),
    )
    .expect("utf8");
    assert_eq!(text, "TWO beta\n");
}

/// Continuous editing of snapshots must be merged into the latest snapshot, rather than expanding
/// the shared mailbox. The queue is bounded, with zero rejections. The text recovered after
/// flushing must be equal to the last edited version.
#[gpui::test]
fn resident_recovery_queue_coalesces_burst_and_recovers_latest_snapshot(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let directory = TempDir::new().expect("tempdir");
    let path = directory.path().join("burst.txt");
    let recovery_dir = directory.path().join("recovery");
    fs::write(&path, "base\n").expect("write source");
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
    let recovery = surface.read_with(visual, |view, _| view.document().recovery_state());
    let capacity = recovery.queue_capacity();
    for index in 0..300_u32 {
        let text = format!("line-{index:03}\n");
        visual.update(|_window, cx| {
            surface.update(cx, |view, cx| {
                let len = view.document().len();
                assert!(view.replace_document_range(0..len, &text, cx));
            });
        });
        assert!(recovery.queued_jobs() <= capacity);
        assert!(recovery.queued_bytes() <= recovery.queue_byte_limit());
    }
    assert_eq!(
        recovery.rejected_jobs(),
        0,
        "Resident snapshots should coalesce instead of being rejected"
    );
    flush_worker(&surface, visual).expect("flush resident burst");
    let recovered =
        gmark_document_runtime::load_resident_recovery_documents(&recovery_dir).expect("scan");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].source, "line-299\n");
}

/// When the paged queue becomes full, it is necessary to explicitly reject any new records and lock
/// out the remaining data to prevent incomplete historical information from being corrupted by
/// subsequent transactions. Existing failed tasks can be retried, and after restoring the baseline
/// through a checkpoint, normal processing can resume.
#[gpui::test]
fn paged_recovery_rejects_new_records_when_bounded_and_resets_on_save(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let directory = TempDir::new().expect("tempdir");
    let path = directory.path().join("paged-bounded.txt");
    let recovery_dir = directory.path().join("recovery");
    fs::write(&path, "alpha beta\n").expect("write source");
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
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(0..5, "ONE", cx));
        });
    });
    flush_worker(&surface, visual).expect("flush first paged edit");
    let journal_path = surface
        .read_with(visual, |view, _| {
            view.document().recovery_state().journal_path()
        })
        .expect("first paged journal");
    fs::remove_file(&journal_path).expect("remove journal file");
    fs::create_dir(&journal_path).expect("replace journal with directory");
    fs::write(journal_path.join("busy"), b"lock").expect("write child");
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(0..3, "TWO", cx));
        });
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if surface.read_with(visual, |view, _| {
            view.document().recovery_state().has_failed_commands()
        }) {
            break;
        }
        assert!(Instant::now() < deadline, "paged write failure not visible");
        std::thread::sleep(Duration::from_millis(10));
    }

    let recovery = surface.read_with(visual, |view, _| view.document().recovery_state());
    let snapshot = surface
        .read_with(visual, |view, _| view.document().save_snapshot())
        .expect("capture paged snapshot");
    let capacity = recovery.queue_capacity();
    let base_revision = snapshot.revision.0;
    let mut rejected = 0_usize;
    let mut last_revision = base_revision;
    for offset in 1..=(capacity as u64 + 16) {
        let revision = DocumentRevision(base_revision + 1_000 + offset);
        last_revision = revision.0;
        let record = RecoveryRecord {
            action: RecoveryAction::Transaction(Transaction::new(
                DocumentRevision(revision.0.saturating_sub(1)),
                vec![SourceEdit::new(0..0, "x")],
            )),
            selection: Some(SourceSelection::default()),
            view_id: DocumentViewId::source(),
        };
        if recovery
            .enqueue(RecoveryJob::Record {
                revision,
                snapshot: snapshot.clone(),
                record,
            })
            .is_err()
        {
            rejected += 1;
        }
    }
    assert!(
        rejected > 0,
        "bounded mailbox must reject new Paged records instead of growing unbounded"
    );
    assert!(
        recovery.queued_jobs() + recovery.failed_command_count() <= capacity + 1,
        "queued plus failed Paged records must stay bounded"
    );
    assert!(
        recovery.has_paged_history_gap(),
        "rejected Paged history must latch a gap until a checkpoint resets the base"
    );

    let _ = fs::remove_dir_all(&journal_path);
    surface
        .read_with(visual, |view, _| {
            view.document()
                .recovery_state()
                .retry_failed(Duration::from_secs(2))
        })
        .expect("retry accepted paged records");
    assert!(!recovery.has_failed_commands());
    assert!(
        recovery.has_paged_history_gap(),
        "retry alone cannot repair rejected history; a checkpoint must reset the base"
    );

    let reset_snapshot = surface
        .read_with(visual, |view, _| view.document().save_snapshot())
        .expect("capture reset snapshot");
    recovery
        .checkpoint_and_flush(
            DocumentRevision(last_revision + 1),
            reset_snapshot,
            None,
            Some(Duration::from_secs(2)),
        )
        .expect("save checkpoint resets gapped paged base");
    assert!(!recovery.has_failed_commands());
    assert!(!recovery.has_paged_history_gap());
    assert!(
        recovery.journal_path().is_none(),
        "checkpoint must clear the gapped paged journal"
    );
}

#[path = "recovery_worker_regressions/paged_recovery.rs"]
mod paged_recovery;
