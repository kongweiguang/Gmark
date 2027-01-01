// @author kongweiguang

use super::*;

/// The successfully written Paged history records must be recreated with the new log data after any
/// subsequent attempts at adding more records fail. It's important to avoid losing previous
/// transactions due to incomplete recording or simply replaying only the last record in the chain.
#[gpui::test]
fn paged_write_failure_retry_rebuilds_durable_history(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let directory = TempDir::new().expect("tempdir");
    let path = directory.path().join("paged-write-failure.txt");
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
    let first_journal = surface
        .read_with(visual, |view, _| {
            view.document().recovery_state().journal_path()
        })
        .expect("first paged journal");

    // Force the next append to fail after a durable first transaction.
    fs::remove_file(&first_journal).expect("remove journal file");
    fs::create_dir(&first_journal).expect("replace journal with directory");
    fs::write(first_journal.join("busy"), b"lock").expect("write child");
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(0..3, "TWO", cx));
        });
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let failed = surface.read_with(visual, |view, _| {
            view.document().recovery_state().has_failed_commands()
        });
        if failed {
            break;
        }
        assert!(Instant::now() < deadline, "paged write failure not visible");
        std::thread::sleep(Duration::from_millis(10));
    }

    surface
        .read_with(visual, |view, _| {
            view.document()
                .recovery_state()
                .retry_failed(Duration::from_secs(2))
        })
        .expect("retry rebuilds full durable history");
    let rebuilt = surface.read_with(visual, |view, _| {
        let recovery = view.document().recovery_state();
        assert!(!recovery.has_failed_commands());
        recovery.journal_path().expect("rebuilt journal path")
    });
    let recovered = replay_paged_recovery(&rebuilt).expect("replay rebuilt paged journal");
    assert_eq!(recovered.read_status, PagedRecoveryReadStatus::Complete);
    let len = recovered.document.len();
    let text = String::from_utf8(
        recovered
            .document
            .read_range(0..len)
            .expect("read rebuilt paged"),
    )
    .expect("utf8");
    assert_eq!(text, "TWO beta\n");
}

/// Line wrap canonicals must be placed in the recovery queue. It is not allowed to use old text/old line wrap to generate ghost recovery content.
#[gpui::test]
fn resident_line_ending_change_is_recovered_with_new_format(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let directory = TempDir::new().expect("tempdir");
    let path = directory.path().join("line-endings.txt");
    let recovery_dir = directory.path().join("recovery");
    fs::write(&path, "alpha\nbeta\n").expect("write source");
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
            view.normalize_line_endings_by_name("crlf", cx);
        });
    });
    flush_worker(&surface, visual).expect("flush normalized line endings");
    let recovered =
        gmark_document_runtime::load_resident_recovery_documents(&recovery_dir).expect("scan");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].source, "alpha\nbeta\n");
    assert!(
        recovered[0]
            .source_format
            .endings
            .iter()
            .all(|ending| *ending == LineEnding::CrLf)
    );
}

/// The undo operation only replays the records that were not written, without reapplying historical data. After undoing and redoing, the logs can still be replayed.
#[gpui::test]
fn paged_worker_retry_keeps_history_single_and_replays_after_undo_redo(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let directory = TempDir::new().expect("tempdir");
    let path = directory.path().join("paged-retry.txt");
    let recovery_dir = directory.path().join("blocked-recovery");
    fs::write(&path, "alpha beta\n").expect("write source");
    fs::write(&recovery_dir, "blocker").expect("write blocker");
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
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let failed = surface.read_with(visual, |view, _| {
            view.document().recovery_state().has_failed_commands()
        });
        if failed {
            break;
        }
        assert!(Instant::now() < deadline, "paged write failure not visible");
        std::thread::sleep(Duration::from_millis(10));
    }
    fs::remove_file(&recovery_dir).expect("remove blocker");
    fs::create_dir_all(&recovery_dir).expect("create recovery dir");
    surface
        .read_with(visual, |view, _| {
            view.document()
                .recovery_state()
                .retry_failed(Duration::from_secs(2))
        })
        .expect("retry paged failed record");
    let journal_path = surface
        .read_with(visual, |view, _| {
            view.document().recovery_state().journal_path()
        })
        .expect("retried paged journal");
    let recovered = replay_paged_recovery(&journal_path).expect("replay retried paged");
    let len = recovered.document.len();
    let text = String::from_utf8(
        recovered
            .document
            .read_range(0..len)
            .expect("read retried paged"),
    )
    .expect("utf8");
    assert_eq!(text, "ONE beta\n");

    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.perform_undo(cx));
            assert!(!view.is_dirty());
        });
    });
    assert!(!journal_path.exists());
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.perform_redo(cx));
            assert!(view.is_dirty());
        });
    });
    flush_worker(&surface, visual).expect("flush paged redo");
    let rebuilt = surface
        .read_with(visual, |view, _| {
            view.document().recovery_state().journal_path()
        })
        .expect("rebuilt paged journal");
    let recovered = replay_paged_recovery(&rebuilt).expect("replay rebuilt paged");
    let len = recovered.document.len();
    let text = String::from_utf8(
        recovered
            .document
            .read_range(0..len)
            .expect("read rebuilt paged"),
    )
    .expect("utf8");
    assert_eq!(text, "ONE beta\n");
}

/// When the failure queue is fully occupied and no Paged gap has been recorded, the Save/undo/close
/// Checkpoints must still be accepted, and old logs must be cleared. The system should not prevent
/// flush attempts from rebuilding the outdated history due to capacity limitations.
#[gpui::test]
fn full_failed_paged_queue_still_accepts_cleanup_checkpoint(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let directory = TempDir::new().expect("tempdir");
    let path = directory.path().join("paged-full-checkpoint.txt");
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
    let recovery = surface.read_with(visual, |view, _| view.document().recovery_state());
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if recovery.failed_command_count() >= 1 {
            break;
        }
        assert!(Instant::now() < deadline, "paged write failure not visible");
        std::thread::sleep(Duration::from_millis(5));
    }
    let snapshot = surface
        .read_with(visual, |view, _| view.document().save_snapshot())
        .expect("capture paged snapshot");
    let capacity = recovery.queue_capacity();
    let base_revision = snapshot.revision.0;
    let mut last_revision = base_revision;
    for offset in 1..capacity {
        let revision = DocumentRevision(base_revision + 10_000 + offset as u64);
        last_revision = revision.0;
        let record = RecoveryRecord {
            action: RecoveryAction::Transaction(Transaction::new(
                DocumentRevision(revision.0.saturating_sub(1)),
                vec![SourceEdit::new(0..0, "x")],
            )),
            selection: Some(SourceSelection::default()),
            view_id: DocumentViewId::source(),
        };
        recovery
            .enqueue(RecoveryJob::Record {
                revision,
                snapshot: snapshot.clone(),
                record,
            })
            .expect("records must be accepted until the retained failure queue is exactly full");
        let expected = offset + 1;
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if recovery.failed_command_count() >= expected {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "failed queue did not reach {expected} entries"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert_eq!(recovery.failed_command_count(), capacity);
    assert!(
        !recovery.has_paged_history_gap(),
        "filling exactly to capacity must not latch a rejected-history gap"
    );

    let _ = fs::remove_dir_all(&journal_path);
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
        .expect("full failed queue must not block cleanup checkpoint");
    assert!(!recovery.has_failed_commands());
    assert!(!recovery.has_paged_history_gap());
    assert!(
        recovery.journal_path().is_none(),
        "cleanup checkpoint must clear stale paged journal"
    );
    flush_worker(&surface, visual).expect("flush after cleanup checkpoint stays clean");
}

/// For dirty documents, it is essential to ensure that any ongoing edits are completed by flushing the document before discarding or allowing unverified changes to proceed.
#[gpui::test]
fn dirty_close_confirms_pending_recovery_flush_before_drop(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let directory = TempDir::new().expect("tempdir");
    let path = directory.path().join("close.txt");
    let recovery_dir = directory.path().join("recovery");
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
            .expect("open resident")
    });
    let surface = handle.surface().clone();
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(0..5, "LAST", cx));
        });
    });
    let recovery = surface.read_with(visual, |view, _| view.document().recovery_state());
    let completed_before = recovery.completed_flushes();
    // Drop is non-blocking: it enqueues the async Flush barrier, while the exit gate/state
    // remains queryable for confirmation of pending edits.
    drop(surface);
    drop(handle);
    // The GPUI will only release the last entity handle and execute SourceSurfaceView::drop when the effect is refreshed in the next frame.
    visual.update(|_window, _cx| {});
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if recovery.pending_flushes() == 0 && recovery.completed_flushes() > completed_before {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "close Flush barrier never confirmed"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(recovery.last_error().is_none());
    let recovered =
        gmark_document_runtime::load_resident_recovery_documents(&recovery_dir).expect("scan");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].source, "LAST\n");
}

/// When the source subscription is delayed, the system automatically performs a re-subscription process, ensuring that the text content is synchronized properly. Subsequent editing events will continue to be processed normally.
#[gpui::test]
fn source_lag_auto_resubscribes_and_keeps_syncing_latest_body(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let (view, visual) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            "alpha",
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("create source")
    });
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert_eq!(
            view.read(cx)
                .mounted_line(0)
                .expect("line 0")
                .read(cx)
                .text(),
            "alpha"
        );
    });

    let document = visual.update(|_window, cx| view.read(cx).document().clone());
    let runtime_handle = document.handle();
    let identity = document.identity().expect("identity");
    for _ in 0..4_200 {
        runtime_handle
            .lock()
            .expect("lock controller")
            .dispatch(RuntimeCommand::ExternalConflict {
                identity: identity.clone(),
            })
            .expect("dispatch conflict");
    }
    let peer_view = DocumentViewInstanceId::new();
    let transaction_id = runtime_handle
        .next_transaction_id()
        .expect("transaction id");
    runtime_handle
        .lock()
        .expect("lock peer edit")
        .dispatch(RuntimeCommand::ApplyTransaction {
            view_id: peer_view,
            transaction_id,
            transaction: Transaction::new(DocumentRevision(0), vec![SourceEdit::new(0..5, "beta")]),
            selection_before: SourceSelection::default(),
            selection_after: SourceSelection::default(),
        })
        .expect("peer edit");
    visual.executor().advance_clock(Duration::from_millis(200));
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert_eq!(
            view.read(cx)
                .mounted_line(0)
                .expect("line 0")
                .read(cx)
                .text(),
            "beta",
            "lagging subscription must resubscribe and sync latest body"
        );
    });

    let transaction_id = runtime_handle
        .next_transaction_id()
        .expect("second transaction id");
    runtime_handle
        .lock()
        .expect("lock second peer edit")
        .dispatch(RuntimeCommand::ApplyTransaction {
            view_id: peer_view,
            transaction_id,
            transaction: Transaction::new(
                DocumentRevision(1),
                vec![SourceEdit::new(0..4, "gamma")],
            ),
            selection_before: SourceSelection::default(),
            selection_after: SourceSelection::default(),
        })
        .expect("second peer edit");
    visual.executor().advance_clock(Duration::from_millis(200));
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert_eq!(
            view.read(cx)
                .mounted_line(0)
                .expect("line 0")
                .read(cx)
                .text(),
            "gamma",
            "resubscribed event poller must continue delivering later edits"
        );
    });
}
