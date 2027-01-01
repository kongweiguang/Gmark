// @author kongweiguang

//! 3.3 Retrospective Regression: Canonicalization of Markdown merges conflicts that arise after
//! binding to disk, as well as clears up discrepancies between preview/encoding lock/unactivated
//! IME settings. This process also involves merging edits related to gate operations.

use std::time::Duration;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_paged_document::SearchCancellation;
use gmark_plugin_markdown::{
    MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, MarkdownViewMode,
    SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::document_diff::{
    BlockChoice, DEFAULT_DIFF_BUDGET, DiffCancellation, DiffOutcome, DiffSnapshot,
    build_merge_draft, compute_diff, normalize_diff_text,
};
use gmark_workbench::{DocumentEditBlock, DocumentOpenRequest, PaneItemHandle as _};
use gpui::{App, EntityInputHandler as _, TestAppContext};
use tempfile::TempDir;

/// Initialize the themes, language packs, editor settings, and rendering resources required for testing the Markdown plugin.
fn init_test_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

/// The canonical LF merge editing must only modify the change blocks, and the original BOM and CRLF line endings should be restored during persist to disk.
#[gpui::test]
fn normalized_crlf_bom_merge_preserves_original_file_format(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("bom-crlf.md");
    std::fs::write(&path, b"\xEF\xBB\xBFalpha\r\nbeta\r\n").expect("write fixture");

    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);
    let handle = vcx.update(|_window, cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown")
    });
    let view = handle.markdown_view().clone();

    let local = vcx.read(|cx| view.read(cx).document().text());
    assert_eq!(local, "alpha\nbeta\n");
    let incoming_raw = "\u{feff}alpha\r\nBETA\r\n";
    let incoming = normalize_diff_text(incoming_raw).into_owned();
    assert_eq!(incoming, "alpha\nBETA\n");
    let cancellation = DiffCancellation::new();
    let outcome = compute_diff(
        &DiffSnapshot::plain(local.as_str()),
        &DiffSnapshot::plain(incoming.as_str()),
        &DEFAULT_DIFF_BUDGET,
        &cancellation,
    )
    .expect("compute normalized diff");
    let result = match outcome {
        DiffOutcome::Complete(result) => result,
        DiffOutcome::Degraded(degraded) => {
            panic!("unexpected degraded diff: {:?}", degraded.reason())
        }
    };
    assert_eq!(result.blocks().len(), 1);
    let draft = build_merge_draft(&result, &[BlockChoice::KeepIncoming]).expect("merge draft");
    assert_eq!(draft.merged_text, "alpha\nBETA\n");
    assert!(
        draft
            .edits
            .iter()
            .all(|edit| !edit.replacement.contains('\r') && !edit.replacement.contains('\u{feff}'))
    );

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            for edit in draft.edits.iter().rev() {
                view.document()
                    .replace_range(edit.range.clone(), edit.replacement.to_string())
                    .expect("apply normalized edit");
            }
            let _ = view.sync_from_shared_document(cx);
            view.execute_save(&path, false, cx).expect("save document");
        });
    });

    let saved = std::fs::read(&path).expect("read saved bytes");
    assert_eq!(
        saved, b"\xEF\xBB\xBFalpha\r\nBETA\r\n",
        "merge must keep original UTF-8 BOM and CRLF without duplicating CR or BOM"
    );
}

/// After the conventional method of saving data is bypassed, the post-processing hooks and the "Saved" polling mechanism must be coordinated properly. Any conflicts or duplicate counts in the logs must be resolved accordingly.
#[gpui::test]
fn bound_save_completion_clears_conflict_and_recovery_journal(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("recovery-save.md");
    std::fs::write(&path, "old\n").expect("write fixture");
    let recovery_dir = dir.path().join("recovery");

    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions {
        recovery_dir: Some(recovery_dir),
        ..MarkdownOpenOptions::default()
    });
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);
    let handle = vcx.update(|_window, cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown")
    });
    let view = handle.markdown_view().clone();

    let journal = vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.document()
                .replace_range(0..3, "new")
                .expect("edit document");
            let _ = view.sync_from_shared_document(cx);
            assert!(view.is_dirty());
            assert!(
                view.flush_recovery_checkpoint_now(cx)
                    .expect("flush recovery journal")
            );
            view.set_external_conflict(true, cx);
        });
        let doc = view.read(cx).document().clone();
        let journal = doc
            .recovery_state()
            .journal_path()
            .expect("journal path should be active");
        assert!(journal.exists());
        let snapshot = doc
            .request_save_snapshot()
            .expect("request snapshot")
            .expect("snapshot available");
        let saved_identity = snapshot
            .save_as_atomic_cancellable(&path, &SearchCancellation::default())
            .expect("write snapshot without view save helper");
        doc.complete_save(snapshot.revision, saved_identity)
            .expect("complete bound save");
        assert!(
            view.read(cx).has_external_conflict(),
            "Saved event has not been consumed yet"
        );

        handle.acknowledge_bound_save(&path, snapshot.revision, cx);
        assert_eq!(
            doc.recovery_state().checkpoint_count(),
            1,
            "bound-save hook must clear recovery exactly once"
        );
        view.update(cx, |view, cx| {
            assert!(!view.has_external_conflict());
            assert!(!view.is_dirty());
            cx.notify();
        });
        assert!(
            !journal.exists(),
            "bound-save hook must remove active recovery journal"
        );
        journal
    });

    vcx.executor().advance_clock(Duration::from_millis(60));
    vcx.run_until_parked();
    vcx.read(|cx| {
        let doc = view.read(cx).document();
        assert_eq!(
            doc.recovery_state().checkpoint_count(),
            1,
            "late Saved polling must not duplicate checkpoint cleanup"
        );
        assert!(!view.read(cx).has_external_conflict());
        assert!(!journal.exists());
    });
}

/// Those late-saved revisions can only be cleared. Any newly saved logs that are entered after the save operation should not be accidentally deleted.
#[gpui::test]
fn late_saved_revision_preserves_newer_markdown_recovery_journal(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("late-save.md");
    std::fs::write(&path, "old\n").expect("write fixture");
    let recovery_dir = dir.path().join("recovery");

    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions {
        recovery_dir: Some(recovery_dir),
        ..MarkdownOpenOptions::default()
    });
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);
    let handle = vcx.update(|_window, cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown")
    });
    let view = handle.markdown_view().clone();

    let (journal, saved_revision) = vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.document()
                .replace_range(0..3, "one")
                .expect("first edit");
            let _ = view.sync_from_shared_document(cx);
            assert!(
                view.flush_recovery_checkpoint_now(cx)
                    .expect("flush first recovery")
            );
        });
        let doc = view.read(cx).document().clone();
        let journal = doc.recovery_state().journal_path().expect("journal path");
        assert!(journal.exists());
        let snapshot = doc
            .request_save_snapshot()
            .expect("request snapshot")
            .expect("snapshot available");
        let saved_identity = snapshot
            .save_as_atomic_cancellable(&path, &SearchCancellation::default())
            .expect("write snapshot");
        doc.complete_save(snapshot.revision, saved_identity)
            .expect("complete save");
        // Simulate the next keystroke arriving before the poller observes Saved.
        doc.replace_range(0..3, "two").expect("second edit");
        view.update(cx, |view, cx| {
            let _ = view.sync_from_shared_document(cx);
            assert!(
                view.flush_recovery_checkpoint_now(cx)
                    .expect("flush newer recovery")
            );
        });
        handle.acknowledge_bound_save(&path, snapshot.revision, cx);
        (journal, snapshot.revision)
    });

    assert!(
        journal.exists(),
        "late Saved for {saved_revision:?} must keep recovery journal for newer edit"
    );
    vcx.executor().advance_clock(Duration::from_millis(300));
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert!(
            journal.exists(),
            "recovery debounce must keep newer edit after late Saved"
        );
        assert!(view.read(cx).is_dirty());
    });
}

/// The Markdown plugin must accurately report the differences between preview mode being read-only, non-UTF-8 encoding, locked state, and active IME.
#[gpui::test]
fn markdown_edit_block_reports_preview_encoding_and_active_ime(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let gbk_path = dir.path().join("legacy_gbk.md");
    let (encoded, _, _) = encoding_rs::GBK.encode("# 中文标题\n\n非 UTF-8 正文。\n");
    std::fs::write(&gbk_path, encoded.as_ref()).expect("write gbk fixture");

    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);
    vcx.update(|window, cx| {
        let legacy = factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    gbk_path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open legacy markdown");
        assert_eq!(
            legacy.edit_block(cx),
            Some(DocumentEditBlock::EncodingLocked)
        );

        let editable = factory
            .create_markdown_handle(DocumentOpenRequest::new_untitled(FormatId::MARKDOWN), cx)
            .expect("open untitled markdown");
        assert_eq!(editable.edit_block(cx), None);
        editable.markdown_view().update(cx, |view, cx| {
            view.set_view_mode(MarkdownViewMode::Preview, cx)
        });
        assert_eq!(editable.edit_block(cx), Some(DocumentEditBlock::ReadOnly));
        editable.markdown_view().update(cx, |view, cx| {
            view.set_view_mode(MarkdownViewMode::Source, cx)
        });

        let query_input = editable
            .markdown_view()
            .read(cx)
            .find_state()
            .query_input
            .clone();
        query_input.update(cx, |input, cx| {
            let focus = gpui::Focusable::focus_handle(input, cx);
            window.focus(&focus, cx);
            input.composition_started(window, cx);
            input.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
        });
        assert_eq!(editable.edit_block(cx), Some(DocumentEditBlock::ActiveIme));
        query_input.update(cx, |input, cx| {
            input.composition_ended(gpui::CompositionEnd::Cancelled, window, cx);
        });
        assert_eq!(editable.edit_block(cx), None);
    });
}
