// @author kongweiguang

//! End-to-end Source & Paged crash-recovery lifecycle regression tests:
//! 1. Paged read-only open creates 0 `.large-journal` files until first edit.
//! 2. Paged edit -> `.large-journal` -> simulated crash replay -> rebind original journal ->
//!    Discard -> rescan finds 0 `.large-journal` files and blocks late writes.
//! 3. Resident Source edit -> Undo back to clean -> close -> 0 leftover `.journal` files.
//! 4. Paged edit -> Undo back to clean -> `.large-journal` removed immediately -> re-edit recreates cleanly.

use crate::common;

use std::fs;
use std::time::{Duration, Instant};

use gmark_application::OpenEntryPoint;
use gmark_document_core::{
    DocumentRevision, DocumentViewId, FormatId, LoadingPolicy, OpenPolicyResolver, RecoveryAction,
    RecoveryRecord, SourceEdit, Transaction,
};
use gmark_document_runtime::{
    DocumentController, DocumentHandle, DocumentId, DocumentSession, DocumentStore,
    DocumentViewInstanceId, FileIdentity,
};
use gmark_paged_document::{
    OpenProbe, PagedDocument, PagedRecoveryReadStatus, ProbeOptions, list_paged_recovery_journals,
    probe_file, replay_paged_recovery,
};
use gmark_plugin_sdk::{DiscardOutcome, DocumentOpenRequest, PaneItemId};
use gmark_plugin_source::{
    RecoveryJob, SharedSourceDocument, SourceOpenOptions, SourcePluginFactory,
    SourceRecoveryJournal, SourceSurfaceConfig, SourceSurfaceView,
};
use gpui::{AppContext as _, TestAppContext};
use tempfile::TempDir;

fn wait_for_journal_file(
    surface: &gpui::Entity<SourceSurfaceView>,
    visual: &gpui::VisualTestContext,
) -> std::path::PathBuf {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let path = surface.read_with(visual, |view, _| {
            view.document().recovery_state().journal_path()
        });
        if let Some(path) = path
            && path.exists()
        {
            return path;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for journal file"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[gpui::test]
fn paged_read_only_open_creates_no_journal_until_first_edit(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("readonly-paged.txt");
    let recovery_dir = dir.path().join("recovery");
    fs::write(&path, "alpha\nbeta\ngamma\n").expect("write file");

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

    // Read-only open must NOT create any `.large-journal` on disk.
    assert!(
        list_paged_recovery_journals(&recovery_dir)
            .expect("list")
            .is_empty(),
        "read-only paged open must not write any .large-journal file"
    );
    assert!(
        handle
            .surface()
            .read_with(visual, |view, _| view
                .document()
                .recovery_state()
                .journal_path())
            .is_none()
    );

    // First edit lazily creates `.large-journal`.
    visual.update(|_window, cx| {
        handle.surface().update(cx, |view, cx| {
            assert!(view.replace_document_range(0..5, "ALPHA", cx));
        });
    });
    let journal_path = wait_for_journal_file(handle.surface(), visual);
    assert!(journal_path.exists());
    assert_eq!(
        list_paged_recovery_journals(&recovery_dir)
            .expect("list")
            .len(),
        1
    );
}

#[gpui::test]
fn paged_recovery_rebind_and_discard_removes_original_journal_without_resurrection(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("paged-crash.txt");
    let recovery_dir = dir.path().join("recovery");
    fs::write(&path, "hello world\nsecond line\n").expect("write");

    let factory = SourcePluginFactory::new(SourceOpenOptions {
        recovery_dir: Some(recovery_dir.clone()),
        ..SourceOpenOptions::default()
    });
    let (_, visual) = cx.add_window_view(|_, _| gpui::EmptyView);

    // 1. Open paged file, edit, wait for `.large-journal` to hit disk.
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
    visual.update(|_window, cx| {
        handle.surface().update(cx, |view, cx| {
            assert!(view.replace_document_range(0..5, "CRASH", cx));
        });
    });
    let original_journal = wait_for_journal_file(handle.surface(), visual);
    let recovery = handle
        .surface()
        .read_with(visual, |view, _| view.document().recovery_state());
    let completed_before = recovery.completed_flushes();
    // Drop while dirty schedules the async close Flush barrier without blocking Drop;
    // wait on the queryable exit-gate state before replaying the journal.
    drop(handle);
    // When the effect is refreshed, GPUI reclaims the last entity slot and calls SourceSurfaceView::drop.
    visual.update(|_window, _cx| {});
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if recovery.pending_flushes() == 0 && recovery.completed_flushes() > completed_before {
            break;
        }
        assert!(Instant::now() < deadline, "close barrier not confirmed");
        std::thread::sleep(Duration::from_millis(10));
    }

    // 2. Simulate startup replay and rebind original `recovered.journal`.
    let journals = list_paged_recovery_journals(&recovery_dir).expect("list journals");
    assert_eq!(journals, vec![original_journal.clone()]);
    let recovered = replay_paged_recovery(&original_journal).expect("replay paged");
    assert_eq!(recovered.read_status, PagedRecoveryReadStatus::Complete);

    let probe: OpenProbe = probe_file(&path, ProbeOptions::default()).expect("probe");
    let paged_doc = PagedDocument::new(recovered.document);
    let policy = LoadingPolicy {
        force_safe_source: true,
        ..LoadingPolicy::default()
    };
    let profile = probe.profile();
    let plan = OpenPolicyResolver.resolve(policy, &profile);
    let mut session = DocumentSession::new(
        profile,
        DocumentStore::Paged(Box::new(paged_doc)),
        plan,
        FileIdentity::from(&probe.identity),
    )
    .expect("session");
    session.dirty = true;
    let doc_handle = DocumentHandle::new(DocumentController::new(DocumentId::new(), session));
    let lease = doc_handle.lease();
    let shared_doc = SharedSourceDocument::from_handle(
        doc_handle,
        lease,
        DocumentViewInstanceId::new(),
        FormatId::PLAIN_TEXT,
    )
    .expect("shared doc");
    shared_doc
        .recovery_state()
        .attach_resumed_journal(
            Some(recovery_dir.clone()),
            Some(path.clone()),
            SourceRecoveryJournal::Paged(recovered.journal),
        )
        .expect("rebind paged journal");

    visual.update(|_window, cx| {
        let config = SourceSurfaceConfig {
            item_id: PaneItemId::new(),
            recovery_dir: Some(recovery_dir.clone()),
            ..SourceSurfaceConfig::default()
        };
        let surface = cx.new(|cx| {
            SourceSurfaceView::new_from_shared(
                shared_doc,
                probe,
                FormatId::PLAIN_TEXT,
                Some(path.clone()),
                config,
                cx,
            )
        });

        assert!(surface.read(cx).is_recovered_from_crash());
        assert_eq!(
            surface.read(cx).document().recovery_state().journal_path(),
            Some(original_journal.clone()),
            "resumed surface must bind the original .large-journal without duplicating it"
        );
        assert_eq!(
            list_paged_recovery_journals(&recovery_dir)
                .expect("list")
                .len(),
            1
        );

        // 3. Discard unsaved changes -> synchronously deletes original `.large-journal` and seals worker.
        surface.update(cx, |view, _| {
            let outcome = view.discard_unsaved(1).expect("discard");
            assert!(matches!(outcome, DiscardOutcome::Discarded { .. }));
            view.checkpoint_discarded_recovery()
                .expect("checkpoint discard");
            assert!(!view.is_recovered_from_crash());
            assert!(view.document().recovery_state().is_discarded());

            // Late enqueue after Discard must be ignored.
            let snapshot = view.document().save_snapshot().expect("snapshot");
            view.document()
                .recovery_state()
                .enqueue(RecoveryJob::Record {
                    revision: snapshot.revision,
                    snapshot,
                    record: RecoveryRecord {
                        action: RecoveryAction::Transaction(Transaction::new(
                            DocumentRevision(0),
                            vec![SourceEdit::new(0..1, "Z")],
                        )),
                        selection: None,
                        view_id: DocumentViewId::source(),
                    },
                })
                .expect("late enqueue ignored");
        });
    });

    assert!(
        !original_journal.exists(),
        "original .large-journal must be deleted after Discard"
    );
    assert!(
        list_paged_recovery_journals(&recovery_dir)
            .expect("rescan")
            .is_empty(),
        "discarded paged recovery must never resurrect"
    );
}

#[gpui::test]
fn source_edit_undo_back_to_clean_clears_resident_and_paged_journals(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let resident_path = dir.path().join("resident-undo.txt");
    let paged_path = dir.path().join("paged-undo.txt");
    let resident_recovery = dir.path().join("rec-resident");
    let paged_recovery = dir.path().join("rec-paged");
    fs::write(&resident_path, "base text\n").expect("write resident");
    fs::write(&paged_path, "paged base\n").expect("write paged");

    let (_, visual) = cx.add_window_view(|_, _| gpui::EmptyView);

    // 1. Resident Source: edit -> flush -> undo back to clean -> 0 journals.
    let res_factory = SourcePluginFactory::new(SourceOpenOptions {
        recovery_dir: Some(resident_recovery.clone()),
        ..SourceOpenOptions::default()
    });
    let res_handle = visual.update(|_window, cx| {
        res_factory
            .create_source_handle(
                DocumentOpenRequest::for_path(
                    FormatId::PLAIN_TEXT,
                    resident_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open resident")
    });
    visual.update(|_window, cx| {
        res_handle.surface().update(cx, |view, cx| {
            assert!(view.replace_document_range(0..4, "EDIT", cx));
        });
    });
    let res_journal = wait_for_journal_file(res_handle.surface(), visual);
    assert!(res_journal.exists());

    visual.update(|_window, cx| {
        res_handle.surface().update(cx, |view, cx| {
            assert!(view.perform_undo(cx));
            assert!(!view.is_dirty());
        });
    });
    assert!(
        !res_journal.exists(),
        "resident source journal must be removed immediately when undo returns to clean"
    );
    assert!(
        gmark_document_runtime::load_resident_recovery_documents(&resident_recovery)
            .expect("scan resident")
            .is_empty()
    );

    // 2. Paged Source: edit -> undo back to clean -> `.large-journal` removed immediately -> re-edit works.
    let paged_factory = SourcePluginFactory::new(SourceOpenOptions {
        recovery_dir: Some(paged_recovery.clone()),
        ..SourceOpenOptions::default()
    });
    let paged_handle = visual.update(|_window, cx| {
        paged_factory
            .create_paged_fallback_item(
                DocumentOpenRequest::for_path(
                    FormatId::PLAIN_TEXT,
                    paged_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open paged")
    });
    visual.update(|_window, cx| {
        paged_handle.surface().update(cx, |view, cx| {
            assert!(view.replace_document_range(0..5, "PAGED", cx));
        });
    });
    let paged_journal = wait_for_journal_file(paged_handle.surface(), visual);
    assert!(paged_journal.exists());

    visual.update(|_window, cx| {
        paged_handle.surface().update(cx, |view, cx| {
            assert!(view.perform_undo(cx));
            assert!(!view.is_dirty());
        });
    });
    assert!(
        !paged_journal.exists(),
        "paged .large-journal must be removed immediately when undo returns to clean"
    );
    assert!(
        list_paged_recovery_journals(&paged_recovery)
            .expect("list paged")
            .is_empty()
    );

    // Subsequent edit after clean undo must re-create a valid `.large-journal`.
    visual.update(|_window, cx| {
        paged_handle.surface().update(cx, |view, cx| {
            assert!(view.replace_document_range(0..5, "AGAIN", cx));
        });
    });
    let fresh_journal = wait_for_journal_file(paged_handle.surface(), visual);
    assert!(fresh_journal.exists());
    let replayed = replay_paged_recovery(&fresh_journal).expect("replay fresh");
    let len = replayed.document.len();
    let text =
        String::from_utf8(replayed.document.read_range(0..len).expect("read")).expect("utf8");
    assert_eq!(text, "AGAIN base\n");
}
