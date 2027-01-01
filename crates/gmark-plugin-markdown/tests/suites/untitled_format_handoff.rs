// @author kongweiguang

//! Regression tests for untitled Markdown document cross-plugin shared-lease takeover, debounce cancellation, and format round-trip rebinding.

use std::fs;
use std::time::Duration;

use gmark_document::LineEnding;
use gmark_document_core::{
    DocumentFormat, DocumentProfile, FormatId, LoadingPolicy, OpenPolicyResolver, SourceAffinity,
    SourceAnchor, SourceSelection, TextEncoding,
};
use gmark_document_runtime::{
    DocumentController, DocumentHandle, DocumentId, DocumentSession, FileIdentity,
    ResidentDocument, load_resident_recovery_documents,
};
use gmark_plugin_markdown::{
    MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, SharedMarkdownViewState,
    SharedRenderAssetManager,
};
use gmark_plugin_sdk::{DocumentOpenRequest, DocumentPluginFactory as _, PaneItemHandle as _};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::{App, TestAppContext};
use tempfile::TempDir;

fn init_test_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

fn build_utf8_bom_crlf_handle(text: &str) -> DocumentHandle {
    let encoding = TextEncoding::Utf8 { bom: true };
    let line_count = text.bytes().filter(|byte| *byte == b'\n').count() as u64 + 1;
    let profile = DocumentProfile {
        len: text.len() as u64,
        format: DocumentFormat::PlainText,
        encoding: encoding.clone(),
        estimated_lines: line_count,
        estimated_structural_units: 0,
    };
    let plan = OpenPolicyResolver.resolve(LoadingPolicy::default(), &profile);
    let paged_identity = gmark_paged_document::FileIdentity {
        path: std::path::PathBuf::new(),
        len: text.len() as u64,
        modified_nanos: None,
        os_file_id: None,
    };
    let resident = ResidentDocument::new(text, encoding, paged_identity.clone());
    let session = DocumentSession::new(
        profile,
        gmark_document_runtime::DocumentStore::Resident(Box::new(resident)),
        plan,
        FileIdentity::from(&paged_identity),
    )
    .expect("session");
    DocumentHandle::new(DocumentController::new(DocumentId::new(), session))
}

#[gpui::test]
fn supports_shared_lease_and_preserves_document_identity_history_encoding_and_selection(
    cx: &mut TestAppContext,
) {
    cx.update(init_test_globals);
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());

    assert!(factory.supports_shared_lease(&FormatId::MARKDOWN));
    assert!(!factory.supports_shared_lease(&FormatId::PLAIN_TEXT));
    assert!(!factory.supports_shared_lease(&FormatId::JSON));
    assert!(!factory.supports_shared_lease(&FormatId::TYPST));
    assert!(!factory.supports_shared_lease(&FormatId::SVG));

    let source_handle = build_utf8_bom_crlf_handle("# Title\r\nLine 2\r\n");
    let expected_doc_id = source_handle.lock().expect("lock").document_id();
    // Apply an edit before handoff so dirty state and undo stack must survive the transition.
    let edit_doc = gmark_plugin_markdown::SharedMarkdownDocument::from_handle(
        source_handle.clone(),
        source_handle.lease(),
        gmark_document_runtime::DocumentViewInstanceId::new(),
    )
    .expect("shared doc");
    let end = edit_doc.len();
    edit_doc
        .replace_range(end..end, "Added\r\n")
        .expect("append edit");
    let expected_text = edit_doc.text();
    assert!(edit_doc.is_dirty());

    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);

    // Reject non-markdown target format explicitly.
    vcx.update(|window, cx| {
        let err = factory.create_item_from_shared_lease(
            DocumentOpenRequest::new_untitled(FormatId::JSON),
            source_handle.lease(),
            window,
            cx,
        );
        assert!(err.is_err(), "non-markdown shared lease handoff must fail");
    });

    // Adopt shared lease into MarkdownPluginFactory without touching disk.
    let adopted = vcx.update(|window, cx| {
        factory
            .create_item_from_shared_lease(
                DocumentOpenRequest::new_untitled(FormatId::MARKDOWN),
                source_handle.lease(),
                window,
                cx,
            )
            .expect("create markdown from shared lease")
    });

    vcx.update(|_window, cx| {
        assert_eq!(adopted.shared_document_id(cx), Some(expected_doc_id));
        assert!(adopted.is_dirty(cx));
        assert!(!adopted.has_pending_inline_edit(cx));
        assert!(!adopted.is_recovery_forced_save_as(cx));
        assert_eq!(adopted.encoding(cx), TextEncoding::Utf8 { bom: true });

        let shared = adopted.shared_text_handle(cx).expect("shared handle");
        let ctrl = shared.lock().expect("lock");
        assert_eq!(ctrl.document_id(), expected_doc_id);
        let fmt = ctrl
            .session()
            .source_format_snapshot()
            .expect("source format snapshot");
        assert_eq!(fmt.dominant, LineEnding::CrLf);
        let current_text = ctrl
            .session()
            .resident_snapshot()
            .expect("resident snapshot")
            .text();
        assert_eq!(current_text, expected_text);
        drop(ctrl);

        // Selection restore clamps safely and preserves affinities.
        let overflow = SourceSelection {
            anchor: SourceAnchor::new(2, SourceAffinity::Before),
            head: SourceAnchor::new(99_999, SourceAffinity::After),
        };
        adopted.restore_source_selection(overflow, cx);
        let restored = adopted.current_source_selection(cx).expect("selection");
        assert_eq!(restored.anchor.byte_offset, 2);
        assert_eq!(restored.anchor.affinity, SourceAffinity::Before);
        assert_eq!(restored.head.byte_offset, expected_text.len() as u64);
        assert_eq!(restored.head.affinity, SourceAffinity::After);

        // Undo history survives handoff and returns document to clean state.
        assert!(edit_doc.undo().expect("undo preserved edit"));
        assert!(!adopted.is_dirty(cx));
    });
}

/// T06: editing Markdown then immediately rebinding to JSON before the 250ms debounce fires
/// must cancel the old debounce and write the latest body with `format_id = Some("json")`.
#[gpui::test]
fn t06_rebind_before_debounce_persists_latest_text_and_target_format(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let recovery_dir = dir.path().join("recovery");
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions {
        recovery_dir: Some(recovery_dir.clone()),
        ..MarkdownOpenOptions::default()
    });
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);

    let handle = vcx.update(|_window, cx| {
        factory
            .create_markdown_handle(DocumentOpenRequest::new_untitled(FormatId::MARKDOWN), cx)
            .expect("create untitled markdown")
    });

    let last_text = "{\"latest\": true}\n";
    let selection = SourceSelection {
        anchor: SourceAnchor::new(1, SourceAffinity::Before),
        head: SourceAnchor::new(8, SourceAffinity::After),
    };
    let recovery = vcx.update(|_window, cx| {
        handle.markdown_view().update(cx, |view, cx| {
            view.document()
                .replace_range(0..0, "# Old Draft\n")
                .expect("first edit");
            let _ = view.sync_from_shared_document(cx);
            let len = view.document().len();
            view.document()
                .replace_range(0..len, last_text)
                .expect("second edit");
            let _ = view.sync_from_shared_document(cx);
            view.restore_source_selection(selection, cx);
            view.document().recovery_state()
        })
    });

    // Immediately rebind BEFORE the 250ms debounce fires.
    vcx.update(|_window, cx| {
        handle
            .commit_recovery_format_rebind(&FormatId::JSON, Some("json"), "source", cx)
            .expect("commit rebind to json");
    });
    recovery
        .flush_and_confirm(Duration::from_secs(2))
        .expect("flush rebound journal");

    let docs = load_resident_recovery_documents(&recovery_dir).expect("scan recovery");
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].source, last_text);
    assert_eq!(docs[0].format_id.as_deref(), Some("json"));
    assert_eq!(docs[0].source_language.as_deref(), Some("json"));
    assert_eq!(docs[0].view_mode, "source");
    assert_eq!(docs[0].selection, selection);
}

/// T07: `Markdown -> JSON -> Markdown` round-trips on the same revision number,
/// must reuse the single worker and single `.journal`, and aborted candidate construction must not pollute the current format.
#[gpui::test]
fn t07_markdown_json_markdown_same_revision_reuses_single_worker_and_journal(
    cx: &mut TestAppContext,
) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let recovery_dir = dir.path().join("recovery");
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions {
        recovery_dir: Some(recovery_dir.clone()),
        ..MarkdownOpenOptions::default()
    });
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);

    // 1. Create untitled Markdown, edit, and flush initial journal.
    let md_first = vcx.update(|_window, cx| {
        factory
            .create_markdown_handle(DocumentOpenRequest::new_untitled(FormatId::MARKDOWN), cx)
            .expect("create markdown")
    });
    let (original_journal, rev_after_edit, recovery, shared_handle) = vcx.update(|_window, cx| {
        md_first.markdown_view().update(cx, |view, cx| {
            view.document()
                .replace_range(0..0, "# Round Trip\n\n{\"k\":1}\n")
                .expect("edit");
            let _ = view.sync_from_shared_document(cx);
            assert!(view.flush_recovery_checkpoint_now(cx).expect("flush"));
            let state = view.document().recovery_state();
            (
                state.journal_path().expect("initial journal path"),
                view.document().revision(),
                state,
                view.document().handle(),
            )
        })
    });
    assert!(recovery.has_active_worker());
    assert!(original_journal.exists());

    // 2. Rebind Markdown -> JSON at same revision.
    vcx.update(|_window, cx| {
        md_first
            .commit_recovery_format_rebind(&FormatId::JSON, Some("json"), "source", cx)
            .expect("rebind to json");
    });
    recovery
        .flush_and_confirm(Duration::from_secs(2))
        .expect("flush json rebind");
    let after_json = load_resident_recovery_documents(&recovery_dir).expect("scan json");
    assert_eq!(after_json.len(), 1);
    assert_eq!(after_json[0].format_id.as_deref(), Some("json"));
    assert_eq!(after_json[0].journal_path, original_journal);

    // 3. Construct a Markdown candidate and drop it without committing -> must keep JSON format!
    let aborted_candidate = vcx.update(|window, cx| {
        factory
            .create_item_from_shared_lease(
                DocumentOpenRequest::new_untitled(FormatId::MARKDOWN),
                shared_handle.lease(),
                window,
                cx,
            )
            .expect("build candidate")
    });
    drop(aborted_candidate);
    recovery
        .flush_and_confirm(Duration::from_secs(2))
        .expect("flush after abort");
    let after_abort = load_resident_recovery_documents(&recovery_dir).expect("scan after abort");
    assert_eq!(after_abort.len(), 1);
    assert_eq!(after_abort[0].format_id.as_deref(), Some("json"));
    assert_eq!(after_abort[0].journal_path, original_journal);

    // 4. Construct Markdown again and commit JSON -> Markdown at the exact same revision.
    let md_second = vcx.update(|window, cx| {
        factory
            .create_item_from_shared_lease(
                DocumentOpenRequest::new_untitled(FormatId::MARKDOWN),
                shared_handle.lease(),
                window,
                cx,
            )
            .expect("recreate markdown")
    });
    vcx.update(|_window, cx| {
        md_second
            .commit_recovery_format_rebind(&FormatId::MARKDOWN, None, "live", cx)
            .expect("rebind back to markdown");
    });
    recovery
        .flush_and_confirm(Duration::from_secs(2))
        .expect("flush markdown rebind");

    let rev_final = shared_handle.lock().expect("lock").session().revision();
    assert_eq!(rev_final, rev_after_edit);
    assert!(recovery.has_active_worker());
    assert_eq!(recovery.journal_path(), Some(original_journal.clone()));

    let journal_entries: Vec<_> = fs::read_dir(&recovery_dir)
        .expect("read recovery dir")
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "journal"))
        .collect();
    assert_eq!(journal_entries.len(), 1, "must keep exactly one journal");

    let final_docs = load_resident_recovery_documents(&recovery_dir).expect("scan final");
    assert_eq!(final_docs.len(), 1);
    assert_eq!(final_docs[0].format_id.as_deref(), Some("markdown"));
    assert_eq!(final_docs[0].source_language, None);
    assert_eq!(final_docs[0].view_mode, "live");
    assert_eq!(final_docs[0].source, "# Round Trip\n\n{\"k\":1}\n");

    // 5. Verify recovered untitled Markdown enforces Save As via `is_recovery_forced_save_as`.
    vcx.update(|_window, cx| {
        let resumed = gmark_infrastructure::recovery::RecoveryJournal::resume(
            &gmark_infrastructure::recovery::load_recovery_documents(&recovery_dir)
                .expect("scan legacy wrapper")
                .into_iter()
                .next()
                .expect("one doc"),
        );
        recovery
            .attach_resumed_journal(resumed)
            .expect("attach resumed");
        assert!(md_second.is_recovery_forced_save_as(cx));
    });
}

/// When an obsolete recovery session rejects `commit_recovery_format_rebind` it must return an explicit error, never swallowing it silently.
#[gpui::test]
fn rejected_rebind_returns_error_when_recovery_session_is_discarded(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let recovery_dir = dir.path().join("recovery");
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions {
        recovery_dir: Some(recovery_dir),
        ..MarkdownOpenOptions::default()
    });
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);

    let handle = vcx.update(|_window, cx| {
        factory
            .create_markdown_handle(DocumentOpenRequest::new_untitled(FormatId::MARKDOWN), cx)
            .expect("create untitled markdown")
    });

    vcx.update(|_window, cx| {
        let recovery = handle.markdown_view().read(cx).document().recovery_state();
        handle.markdown_view().update(cx, |view, cx| {
            view.document()
                .replace_range(0..0, "keep me safe\n")
                .expect("edit");
            let _ = view.sync_from_shared_document(cx);
        });
        let rev = handle.markdown_view().read(cx).document().revision();
        recovery
            .discard_and_clear(rev, None, String::new())
            .expect("discard recovery");
        let err = handle.commit_recovery_format_rebind(&FormatId::JSON, Some("json"), "source", cx);
        assert!(
            err.is_err(),
            "rebind must reject a discarded recovery session"
        );
    });
}
