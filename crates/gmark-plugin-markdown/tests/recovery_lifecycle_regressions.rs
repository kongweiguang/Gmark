// @author kongweiguang

//! End-to-end Markdown crash-recovery lifecycle regression tests:
//! 1. Edit untitled doc -> flush `.journal` -> simulate restart & rebind original journal ->
//!    verify `recovered_from_crash` auto-save guard -> Discard -> rescan finds 0 journals.
//! 2. Edit -> Undo back to clean -> close -> 0 leftover `.journal` files.
//! 3. Terminal `Discarded` state blocks any late snapshot writes.
//! 4. Transient lock fallback retires/suppresses journal so restart never ghost-replays.

use std::fs;

use gmark_application::{
    AutoSaveEligibility, AutoSaveScheduleInput, AutoSaveTriggerInput, OpenEntryPoint,
};
use gmark_config::AutoSavePreference;
use gmark_document_core::{FormatId, SourceSelection};
use gmark_infrastructure::recovery::{RecoveryJournal, load_recovery_documents};
use gmark_plugin_markdown::{
    MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView,
    MarkdownViewConfig, SharedMarkdownDocument, SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::{
    DiscardOutcome, DocumentCommand, DocumentOpenRequest, PaneItemHandle as _, PaneItemId,
};
use gpui::{App, AppContext as _, TestAppContext};
use tempfile::TempDir;

fn init_test_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

#[gpui::test]
fn untitled_edit_crash_recover_rebind_discard_never_resurrects(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let recovery_dir = dir.path().join("recovery");
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions {
        recovery_dir: Some(recovery_dir.clone()),
        ..MarkdownOpenOptions::default()
    });
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);

    // 1. Edit untitled Markdown document and flush recovery journal to disk.
    let original_journal_path = vcx.update(|_window, cx| {
        let handle = factory
            .create_markdown_handle(DocumentOpenRequest::new_untitled(FormatId::MARKDOWN), cx)
            .expect("create untitled");
        handle.markdown_view().update(cx, |view, cx| {
            view.document()
                .replace_range(0..0, "# Unsaved Draft\n\nImportant text.\n")
                .expect("edit untitled");
            let _ = view.sync_from_shared_document(cx);
            assert!(view.is_dirty());
            let written = view
                .flush_recovery_checkpoint_now(cx)
                .expect("flush recovery journal");
            assert!(written);
        });
        let path = handle
            .markdown_view()
            .read(cx)
            .document()
            .recovery_state()
            .journal_path()
            .expect("journal path created");
        assert!(
            path.exists(),
            "journal must exist on disk before simulated crash"
        );
        path
    });

    // 2. Simulate restart: scan `recovery_dir` and recover the unsaved draft.
    let recovered_docs = load_recovery_documents(&recovery_dir).expect("scan recovery dir");
    assert_eq!(recovered_docs.len(), 1);
    let recovered = recovered_docs
        .into_iter()
        .next()
        .expect("one recovered doc");
    assert_eq!(recovered.journal_path, original_journal_path);
    assert!(recovered.source.contains("Unsaved Draft"));

    // 3. Reopen recovered document and rebind the ORIGINAL `.journal` (just like `open.rs`).
    vcx.update(|_window, cx| {
        let (doc, probe) = SharedMarkdownDocument::new_untitled(&recovered.source).expect("doc");
        // Mark document dirty as `open_recovery` does and rebind original journal.
        doc.handle().lock().expect("lock").session_mut().dirty = true;
        let resumed = RecoveryJournal::resume(&recovered);
        doc.recovery_state()
            .attach_resumed_journal(resumed)
            .expect("rebind original journal");
        let doc_id = doc.document_id().expect("document id");
        gmark_plugin_source::recovery::register_recovered_session_guard(
            doc_id,
            doc.recovery_state().recovered_flag(),
        );
        assert!(gmark_plugin_source::recovery::is_recovered_session_active(
            doc_id
        ));

        let config = MarkdownViewConfig {
            item_id: PaneItemId::new(),
            recovery_dir: Some(recovery_dir.clone()),
            ..MarkdownViewConfig::default()
        };
        let view = cx.new(|cx| MarkdownView::new_from_shared(doc, probe, None, config, cx));

        // Verify `recovered_from_crash` is active and blocks auto-save.
        let is_recovered = view.read(cx).is_recovered_from_crash();
        assert!(
            is_recovered,
            "recovered document must set recovered_from_crash=true"
        );
        assert!(!AutoSaveEligibility::can_schedule(AutoSaveScheduleInput {
            preference: AutoSavePreference::AfterDelay,
            has_file_path: true,
            recovered_session: is_recovered,
            external_file_conflict: false,
            has_source_commit_error: false,
        }));
        assert!(!AutoSaveEligibility::can_trigger(AutoSaveTriggerInput {
            preference: AutoSavePreference::AfterDelay,
            is_document_dirty: true,
            has_file_path: true,
            recovered_session: is_recovered,
            external_file_conflict: false,
            pending_save: false,
            pending_save_as: false,
            save_in_flight: false,
            has_active_ime_composition: false,
            has_source_commit_error: false,
        }));
        assert_eq!(
            view.read(cx).document().recovery_state().journal_path(),
            Some(original_journal_path.clone()),
            "rebound view must own the original journal path"
        );

        // 4. User clicks Discard -> discard_unsaved + checkpoint_discarded_recovery.
        view.update(cx, |view, cx| {
            let outcome = view.discard_unsaved(1).expect("discard unsaved");
            assert!(matches!(outcome, DiscardOutcome::Discarded { .. }));
            view.checkpoint_discarded_recovery()
                .expect("checkpoint discarded recovery");
            assert!(view.document().recovery_state().is_discarded());
            assert!(!view.is_recovered_from_crash());
            assert!(!gmark_plugin_source::recovery::is_recovered_session_active(
                doc_id
            ));

            // 5. Late write attempts after Discard must be sealed off and write nothing.
            let late_written = view
                .document()
                .recovery_state()
                .record_dirty_snapshot(
                    &recovery_dir,
                    None,
                    "",
                    "late ghost edit",
                    SourceSelection::default(),
                    "live",
                )
                .expect("late record must not fail");
            assert!(
                !late_written,
                "Discarded terminal state must block late writes"
            );
            assert!(!view.flush_recovery_checkpoint_now(cx).expect("late flush"));
        });
    });

    // 6. Simulate second restart: scan `recovery_dir` -> MUST be 0 documents, NEVER resurrects!
    assert!(
        !original_journal_path.exists(),
        "original journal file must be deleted on disk after Discard"
    );
    let after_discard = load_recovery_documents(&recovery_dir).expect("rescan recovery dir");
    assert!(
        after_discard.is_empty(),
        "discarded recovered document must never resurrect on restart, found {}",
        after_discard.len()
    );
}

#[gpui::test]
fn markdown_edit_undo_back_to_clean_deletes_journal_and_leaves_zero_artifacts(
    cx: &mut TestAppContext,
) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let recovery_dir = dir.path().join("recovery");
    let md_path = dir.path().join("undo_clean.md");
    fs::write(&md_path, "# Original\n\nClean body.\n").expect("write md");

    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions {
        recovery_dir: Some(recovery_dir.clone()),
        ..MarkdownOpenOptions::default()
    });
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);

    let journal_path = vcx.update(|window, cx| {
        let handle = factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    md_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open md");

        // Edit document and persist journal.
        handle.markdown_view().update(cx, |view, cx| {
            view.document()
                .replace_range(0..10, "# Modified")
                .expect("edit md");
            let _ = view.sync_from_shared_document(cx);
            assert!(view.is_dirty());
            assert!(view.flush_recovery_checkpoint_now(cx).expect("flush"));
        });
        let journal = handle
            .markdown_view()
            .read(cx)
            .document()
            .recovery_state()
            .journal_path()
            .expect("journal path");
        assert!(
            journal.exists(),
            "journal must exist while document is dirty"
        );

        // Undo back to clean -> is_dirty() returns to false -> journal deleted immediately!
        handle.dispatch_command(DocumentCommand::Undo, window, cx);
        assert!(
            !handle.is_dirty(cx),
            "undo must return document to clean state"
        );
        assert!(
            !journal.exists(),
            "undoing back to clean state must immediately remove .journal"
        );
        journal
    });

    assert!(!journal_path.exists());
    let recovered = load_recovery_documents(&recovery_dir).expect("scan recovery");
    assert!(
        recovered.is_empty(),
        "clean closed document must leave 0 recovery journals"
    );
}

#[gpui::test]
fn markdown_checkpoint_retires_or_suppresses_when_direct_delete_blocked(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let recovery_dir = dir.path().join("recovery");

    let (doc, _probe) = SharedMarkdownDocument::new_untitled("initial").expect("doc");
    let state = doc.recovery_state();
    assert!(
        state
            .record_dirty_snapshot(
                &recovery_dir,
                None,
                "initial",
                "edited",
                SourceSelection::default(),
                "live",
            )
            .expect("record dirty")
    );
    let journal_path = state.journal_path().expect("journal path");
    assert!(journal_path.exists());

    // Simulate a path where `fs::remove_file` fails (non-empty directory at journal path)
    // so `checkpoint_and_clear` must engage `.retired` / `.suppressed` fallback.
    fs::remove_file(&journal_path).expect("remove original file");
    fs::create_dir(&journal_path).expect("replace with dir to block remove_file");
    fs::write(journal_path.join("lock"), b"busy").expect("write child");

    state
        .checkpoint_and_clear(1, None, "initial".to_owned())
        .expect("fallback retirement must succeed");

    // Startup scan must return 0 documents (never ghost-replay).
    let recovered = load_recovery_documents(&recovery_dir).expect("scan");
    assert!(recovered.is_empty());
}
