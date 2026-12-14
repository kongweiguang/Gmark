// @author kongweiguang

//! Source recovery worker ordering, stale barriers, failure retry, close flush, and lag resubscribe.

mod common;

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

/// 未启动 worker 的 Flush 必须显式失败，不能在退出/保存屏障中返回假成功。
#[test]
fn unstarted_recovery_worker_reports_flush_failure() {
    let state = gmark_plugin_source::SharedRecoveryState::new();
    assert!(state.request_flush_async().is_err());
    assert!(state.flush_and_confirm(Duration::from_millis(10)).is_err());
}

/// 向共享恢复线程发送 Flush 屏障并等待确认，统一测试用的顺序规则。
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

/// 初始日志创建失败必须在 worker 上可见并保留命令，修复路径后允许显式重试。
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

/// 保存屏障后的陈旧 Paged 记录不可重建日志，陈旧检查点不可删除新日志。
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

/// Resident 连续编辑必须合并为最新快照而不是撑大共享邮箱；队列有界、零拒绝，
/// Flush 后恢复出的正文必须等于最后一次编辑。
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

/// Paged 队列满时必须明确拒绝新记录并锁存缺口，避免半截历史被后续事务污染；
/// 既有失败任务可重试，保存 checkpoint 重建基线后恢复正常接纳。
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

/// 已成功写入的 Paged 历史在后续追加失败后必须随新日志重建，不能因半帧尾或
/// 只重放最后一条记录而丢失前序事务。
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

/// 行尾规范化必须进入恢复队列，不能用旧正文/旧换行生成幽灵恢复内容。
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

/// Paged 写失败重试只重放未写记录，不重复应用历史；撤销重做后日志仍可重放。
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

/// 失败队列恰好满且未记录 Paged gap 时，Save/撤销/关闭的 Checkpoint 仍必须被接纳并清理旧日志，
/// 不能被容量准入挡住后让 Flush 重试重建陈旧历史。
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

/// 脏文档最后关闭必须 Flush 确认在途编辑，而不是直接丢弃/放行未确认写入。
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
    // GPUI 在下一帧效果刷新时才释放最后一个实体句柄并执行 SourceSurfaceView::drop。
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

/// Source 订阅滞后时自动原子重订阅并同步正文，后续编辑事件继续正常到达。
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
