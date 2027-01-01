// @author kongweiguang

//! Lifecycle safety tests for `SourcePaneItemHandle`:
//! - `can_detach` blocks under `Saving`, `Reloading`, and `ActiveIme` (on `SourceLine`);
//! - `fork_view` shares `DocumentController` with a fresh `DocumentLease` & `DocumentViewInstanceId`
//!   and synchronizes edits across panes;
//! - `discard_unsaved` enforces lease-count safety and `checkpoint_discarded_recovery` clears
//!   background recovery journals, with `.retired`/`.suppressed` ghost-replay prevention.

use crate::common;

use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_source::{
    SourceOpenOptions, SourcePluginFactory, SourceRecoveryJournal, retired_recovery_journal_path,
    retry_retired_recovery_artifacts, suppression_marker_path,
};
use gmark_workbench::{
    CloseRequestOutcome, DetachGuard, DiscardOutcome, DocumentOpenRequest, PaneItemHandle as _,
    PaneSplitDirection, PluginFactoryRegistry, Workbench,
};
use gpui::{CompositionEnd, EntityInputHandler as _, Focusable as _, TestAppContext};
use tempfile::TempDir;

use common::init_test_app;

#[gpui::test]
fn can_detach_blocks_saving_reloading_and_active_ime_on_source_line(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("guarded.txt");
    std::fs::write(&path, "hello world\nsecond line\n").expect("write");

    let factory = SourcePluginFactory::new(SourceOpenOptions::default());
    let mut registry = PluginFactoryRegistry::new();
    registry
        .register(Arc::new(SourcePluginFactory::new(
            SourceOpenOptions::default(),
        )))
        .expect("register");
    let (workbench, visual_cx) =
        cx.add_window_view(|_window, cx| Workbench::with_factories(Arc::new(registry), cx));

    let (pane_id, tab_id, handle) = visual_cx.update(|_window, cx| {
        let handle = factory
            .create_source_handle(
                DocumentOpenRequest::for_path(
                    FormatId::PLAIN_TEXT,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("create handle");
        let (pane_id, tab_id) = workbench.update(cx, |wb, cx| {
            let pane_id = wb.focused_pane_id();
            let tab_id = wb
                .open_item_in_pane(pane_id, handle.clone().into_any(), true, cx)
                .expect("open tab");
            (pane_id, tab_id)
        });
        (pane_id, tab_id, handle)
    });

    // Initially detachable.
    visual_cx.update(|_window, cx| {
        assert_eq!(handle.can_detach(cx), DetachGuard::Allowed);
    });

    // Saving guard blocks close.
    visual_cx.update(|window, cx| {
        handle
            .surface()
            .update(cx, |view, cx| view.set_saving(true, cx));
        assert_eq!(handle.can_detach(cx), DetachGuard::Saving);
        let outcome = workbench.update(cx, |wb, cx| {
            wb.request_close_tab(pane_id, tab_id, window, cx)
        });
        assert_eq!(outcome, CloseRequestOutcome::Blocked(DetachGuard::Saving));
        handle
            .surface()
            .update(cx, |view, cx| view.set_saving(false, cx));
    });

    // Reloading guard blocks close.
    visual_cx.update(|window, cx| {
        handle
            .surface()
            .update(cx, |view, cx| view.set_reloading(true, cx));
        assert_eq!(handle.can_detach(cx), DetachGuard::Reloading);
        let outcome = workbench.update(cx, |wb, cx| {
            wb.request_close_tab(pane_id, tab_id, window, cx)
        });
        assert_eq!(
            outcome,
            CloseRequestOutcome::Blocked(DetachGuard::Reloading)
        );
        handle
            .surface()
            .update(cx, |view, cx| view.set_reloading(false, cx));
    });

    // Active IME composition on mounted SourceLine blocks close until composition_ended.
    visual_cx.update(|window, cx| {
        let line0 = handle
            .surface()
            .read(cx)
            .mounted_line(0)
            .expect("mounted line 0");
        let line_focus = line0.read(cx).focus_handle(cx);
        window.focus(&line_focus, cx);
        line0.update(cx, |line, cx| {
            line.composition_started(window, cx);
            line.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
        });
        assert_eq!(handle.can_detach(cx), DetachGuard::ActiveIme);
        let outcome = workbench.update(cx, |wb, cx| {
            wb.request_close_tab(pane_id, tab_id, window, cx)
        });
        assert_eq!(
            outcome,
            CloseRequestOutcome::Blocked(DetachGuard::ActiveIme)
        );

        line0.update(cx, |line, cx| {
            line.composition_ended(CompositionEnd::Cancelled, window, cx);
        });
        assert_eq!(handle.can_detach(cx), DetachGuard::Allowed);
    });
}

#[gpui::test]
fn fork_view_shares_controller_syncs_edits_and_checkpoints_discarded_recovery(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let recovery_dir = dir.path().join("recovery");
    let path = dir.path().join("shared.txt");
    std::fs::write(&path, "line one\nline two\n").expect("write");

    let options = SourceOpenOptions {
        recovery_dir: Some(recovery_dir.clone()),
        ..SourceOpenOptions::default()
    };
    let factory = SourcePluginFactory::new(options.clone());
    let mut registry = PluginFactoryRegistry::new();
    registry
        .register(Arc::new(SourcePluginFactory::new(options)))
        .expect("register");
    let (workbench, visual_cx) =
        cx.add_window_view(|_window, cx| Workbench::with_factories(Arc::new(registry), cx));

    let (orig_handle, forked_item) = visual_cx.update(|window, cx| {
        let orig = factory
            .create_source_handle(
                DocumentOpenRequest::for_path(
                    FormatId::PLAIN_TEXT,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open original");
        let forked = workbench.update(cx, |wb, cx| {
            let left = wb.focused_pane_id();
            wb.open_item_in_pane(left, orig.clone().into_any(), true, cx)
                .expect("open orig");
            let (_right, _) = wb
                .split_focused(PaneSplitDirection::Right, true, None, window, cx)
                .expect("fork split");
            wb.focused_item().expect("forked item")
        });
        (orig, forked)
    });

    // Forked view shares DocumentId, gets a distinct PaneItemId, and increments lease_count to 2.
    visual_cx.update(|_window, cx| {
        assert_ne!(orig_handle.item_id(), forked_item.item_id());
        assert_eq!(
            orig_handle.shared_document_id(cx),
            forked_item.shared_document_id(cx)
        );
        assert_eq!(orig_handle.surface().read(cx).document().lease_count(), 2);

        // Detach state preserves shared_document_id without dropping the lease.
        let detached = orig_handle.detach_state(cx);
        assert_eq!(
            detached.shared_document_id,
            orig_handle.shared_document_id(cx)
        );
        assert_eq!(orig_handle.surface().read(cx).document().lease_count(), 2);

        // Edit in original view -> immediately visible on shared controller & forked view.
        orig_handle.surface().update(cx, |view, cx| {
            assert!(view.replace_document_range(0..8, "LINE ONE", cx));
        });
        assert!(orig_handle.is_dirty(cx));
        assert!(forked_item.is_dirty(cx));
        assert_eq!(
            orig_handle
                .surface()
                .read(cx)
                .document()
                .read_range(0..8)
                .expect("read"),
            b"LINE ONE"
        );

        // Discarding with only 1 owned lease must be rejected while 2 views hold leases.
        assert_eq!(
            orig_handle.discard_unsaved(1, cx).expect("discard check"),
            DiscardOutcome::LeaseMismatch {
                expected_owned_leases: 1,
                actual_total_leases: 2,
            }
        );
        assert!(orig_handle.is_dirty(cx));

        // Discarding with all 2 owned leases succeeds and checkpoints recovery cleanly.
        assert!(matches!(
            orig_handle.discard_unsaved(2, cx).expect("discard all"),
            DiscardOutcome::Discarded {
                discarded_dirty: true,
                ..
            }
        ));
        assert!(!orig_handle.is_dirty(cx));
        orig_handle
            .checkpoint_discarded_recovery(cx)
            .expect("checkpoint recovery");
        // When the second shared view is closed, the same document has already been marked as "Discarded". Any repeated cleanup efforts must be idempotent to be successful.
        forked_item
            .checkpoint_discarded_recovery(cx)
            .expect("second view discard must be idempotent");
        assert!(
            orig_handle
                .surface()
                .read(cx)
                .document()
                .recovery_state()
                .checkpoint_count()
                >= 1
        );
    });

    // Verify `.retired` and `.suppressed` ghost-replay prevention helpers directly.
    let journal_path = recovery_dir.join("ghost-test.journal");
    std::fs::create_dir_all(&recovery_dir).expect("mkdir");
    std::fs::write(&journal_path, b"stale").expect("write stale journal");
    let retired = retired_recovery_journal_path(&journal_path);
    assert!(retired.to_string_lossy().ends_with(".journal.retired"));
    std::fs::rename(&journal_path, &retired).expect("rename retired");
    assert!(retired.exists());

    let suppressed_journal = recovery_dir.join("suppressed-test.journal");
    let marker = suppression_marker_path(&suppressed_journal);
    assert!(marker.to_string_lossy().ends_with(".journal.suppressed"));
    std::fs::write(&suppressed_journal, b"stale").expect("write suppressed journal");
    std::fs::write(&marker, b"gmark-recovery-suppressed-v1\n").expect("write marker");

    retry_retired_recovery_artifacts(&recovery_dir).expect("sweep artifacts");
    assert!(!retired.exists());
    assert!(!suppressed_journal.exists());
    assert!(!marker.exists());

    // Confirm SourceRecoveryJournal::create_from_snapshot + retire_for_cleanup works cleanly.
    visual_cx.update(|_window, cx| {
        let snapshot = orig_handle
            .surface()
            .read(cx)
            .document()
            .save_snapshot()
            .expect("snapshot");
        let journal =
            SourceRecoveryJournal::create_from_snapshot(&recovery_dir, Some(&path), &snapshot)
                .expect("create journal");
        let (retired_handle, err) = journal.retire_for_cleanup();
        assert!(err.is_none());
        retired_handle.retry_cleanup().expect("cleanup retired");
        assert!(!retired_handle.journal_path.exists());
    });
}
