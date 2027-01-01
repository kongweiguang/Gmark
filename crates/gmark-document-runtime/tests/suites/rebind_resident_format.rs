// @author kongweiguang

use std::fs;
use std::path::PathBuf;

use gmark_document_core::{
    DocumentFormat, DocumentProfile, DocumentRevision, DocumentViewId, DocumentViewInstanceId,
    FormatId, LoadingPolicy, SourceAffinity, SourceEdit, SourceSelection, TextEncoding,
    Transaction, TypingGroupId,
};
use gmark_document_runtime::{
    ControllerError, DocumentCommand, DocumentController, DocumentHandle, DocumentId,
    DocumentSession, DocumentStore, FileIdentity, ResidentDocument, SaveFailureCode,
};
use gmark_paged_document::{FileSource, LineIndex, PagedDocument, PieceDocument};

fn profile(format: DocumentFormat, len: u64, encoding: TextEncoding) -> DocumentProfile {
    DocumentProfile {
        len,
        format,
        encoding,
        estimated_lines: 1,
        estimated_structural_units: 0,
    }
}

fn file_identity(path: PathBuf, len: u64) -> FileIdentity {
    FileIdentity {
        canonical_path: path,
        len,
        modified_nanos: None,
        platform_id: None,
    }
}

fn resident_session_with_bytes(
    bytes: &[u8],
    text: &str,
    format: DocumentFormat,
    encoding: TextEncoding,
) -> (tempfile::TempDir, DocumentSession) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("doc.txt");
    fs::write(&path, bytes).unwrap();
    let source_identity = FileSource::open(&path).unwrap().identity().unwrap();
    let doc_profile = profile(format, bytes.len() as u64, encoding.clone());
    let plan = LoadingPolicy::default().resolve(&doc_profile);
    let session = DocumentSession::new(
        doc_profile,
        DocumentStore::Resident(Box::new(ResidentDocument::new(
            text,
            encoding,
            source_identity,
        ))),
        plan,
        file_identity(path, bytes.len() as u64),
    )
    .unwrap();
    (dir, session)
}

fn paged_session(text: &str, format: DocumentFormat) -> (tempfile::TempDir, DocumentSession) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large.csv");
    fs::write(&path, text).unwrap();
    let source = FileSource::open(&path).unwrap();
    let index = LineIndex::build(&source).unwrap();
    let document = PagedDocument::new(PieceDocument::open(source, index).unwrap());
    let doc_profile = profile(format, text.len() as u64, TextEncoding::Utf8 { bom: false });
    let plan = LoadingPolicy {
        force_safe_source: true,
        ..LoadingPolicy::default()
    }
    .resolve(&doc_profile);
    let session = DocumentSession::new(
        doc_profile,
        DocumentStore::Paged(Box::new(document)),
        plan,
        file_identity(path, text.len() as u64),
    )
    .unwrap();
    (dir, session)
}

#[test]
fn rebind_resident_format_preserves_state_and_updates_profile_and_views() {
    let original = "\u{feff}line1\r\nline2\r\n";
    let (_dir, session) = resident_session_with_bytes(
        original.as_bytes(),
        original,
        DocumentFormat::PlainText,
        TextEncoding::Utf8 { bom: true },
    );
    assert!(session.is_resident());
    assert_eq!(session.format_id(), &FormatId::PLAIN_TEXT);

    let mut controller = DocumentController::new(DocumentId::new(), session);
    let view_id = DocumentViewInstanceId::new();
    let tx_id = controller.next_transaction_id();
    let edit_tx = Transaction::new(DocumentRevision(0), vec![SourceEdit::new(5..5, "!")]);
    controller
        .dispatch(DocumentCommand::ApplyTransaction {
            view_id,
            transaction_id: tx_id,
            transaction: edit_tx,
            selection_before: SourceSelection::collapsed(5, SourceAffinity::After),
            selection_after: SourceSelection::collapsed(6, SourceAffinity::After),
        })
        .unwrap();

    let expected_revision = controller.session().revision();
    let expected_dirty = controller.session().dirty;
    let expected_encoding = controller.session().encoding().clone();
    let expected_format = controller.session().source_format_snapshot();
    let expected_identity = controller.session().file_identity.clone();
    let expected_baseline_digest = controller.session().baseline_digest();
    let expected_baseline_trusted = controller.session().baseline_trusted();
    let expected_bytes = controller.session().serialized_bytes().unwrap();

    assert!(expected_dirty);
    assert_eq!(expected_revision, 1);

    // Switch to Typst: the legacy profile falls back to PlainText, but format_id and allowed_views update exactly.
    controller.rebind_resident_format(FormatId::TYPST).unwrap();
    assert_eq!(controller.session().format_id(), &FormatId::TYPST);
    assert_eq!(
        controller.session().profile.format,
        DocumentFormat::PlainText
    );
    assert_eq!(
        controller.session().allowed_views(),
        &[
            DocumentViewId::source(),
            DocumentViewId::split(),
            DocumentViewId::typst_preview(),
        ]
    );
    assert_eq!(controller.session().revision(), expected_revision);
    assert_eq!(controller.session().dirty, expected_dirty);
    assert_eq!(controller.session().encoding(), &expected_encoding);
    assert_eq!(
        controller.session().source_format_snapshot(),
        expected_format
    );
    assert_eq!(controller.session().file_identity, expected_identity);
    assert_eq!(
        controller.session().baseline_digest(),
        expected_baseline_digest
    );
    assert_eq!(
        controller.session().baseline_trusted(),
        expected_baseline_trusted
    );
    assert_eq!(
        controller.session().serialized_bytes().unwrap(),
        expected_bytes
    );

    // Switch to SVG: the legacy profile likewise falls back to PlainText, and allowed_views uses the SVG definition.
    controller.rebind_resident_format(FormatId::SVG).unwrap();
    assert_eq!(controller.session().format_id(), &FormatId::SVG);
    assert_eq!(
        controller.session().profile.format,
        DocumentFormat::PlainText
    );
    assert_eq!(
        controller.session().allowed_views(),
        &[
            DocumentViewId::source(),
            DocumentViewId::svg_preview(),
            DocumentViewId::split(),
        ]
    );

    // Switch to an unknown custom format: the legacy profile falls back to PlainText, and allowed_views safely converges to source.
    let custom = FormatId::from_owned("custom_dsl".to_owned());
    controller.rebind_resident_format(custom.clone()).unwrap();
    assert_eq!(controller.session().format_id(), &custom);
    assert_eq!(
        controller.session().profile.format,
        DocumentFormat::PlainText
    );
    assert_eq!(
        controller.session().allowed_views(),
        &[DocumentViewId::source()]
    );

    // Switch to the JSON format, which has a legacy mapping.
    controller.rebind_resident_format(FormatId::JSON).unwrap();
    assert_eq!(controller.session().format_id(), &FormatId::JSON);
    assert_eq!(controller.session().profile.format, DocumentFormat::Json);
    assert!(
        controller
            .session()
            .allowed_views()
            .contains(&DocumentViewId::json_graph())
    );

    // Undo returns to clean, and redo still preserves the original edit along with CRLF/BOM.
    let undo_tx = controller.next_transaction_id();
    controller
        .dispatch(DocumentCommand::Undo {
            view_id,
            transaction_id: undo_tx,
        })
        .unwrap();
    assert!(!controller.session().dirty);
    assert_eq!(
        controller.session().serialized_bytes().unwrap(),
        original.as_bytes()
    );

    let redo_tx = controller.next_transaction_id();
    controller
        .dispatch(DocumentCommand::Redo {
            view_id,
            transaction_id: redo_tx,
        })
        .unwrap();
    assert!(controller.session().dirty);
    assert_eq!(
        controller.session().serialized_bytes().unwrap(),
        expected_bytes
    );
}

#[test]
fn rebind_resident_format_breaks_active_typing_group() {
    let (_dir, session) = resident_session_with_bytes(
        b"",
        "",
        DocumentFormat::PlainText,
        TextEncoding::Utf8 { bom: false },
    );
    let mut controller = DocumentController::new(DocumentId::new(), session);
    let view_id = DocumentViewInstanceId::new();
    let group_id = TypingGroupId::new();

    let tx1 = controller.next_transaction_id();
    controller
        .dispatch(DocumentCommand::ApplyTypingTransaction {
            view_id,
            transaction_id: tx1,
            transaction: Transaction::new(DocumentRevision(0), vec![SourceEdit::new(0..0, "a")]),
            selection_before: SourceSelection::collapsed(0, SourceAffinity::After),
            selection_after: SourceSelection::collapsed(1, SourceAffinity::After),
            group_id,
        })
        .unwrap();

    controller
        .rebind_resident_format(FormatId::MARKDOWN)
        .unwrap();

    let tx2 = controller.next_transaction_id();
    controller
        .dispatch(DocumentCommand::ApplyTypingTransaction {
            view_id,
            transaction_id: tx2,
            transaction: Transaction::new(DocumentRevision(1), vec![SourceEdit::new(1..1, "b")]),
            selection_before: SourceSelection::collapsed(1, SourceAffinity::After),
            selection_after: SourceSelection::collapsed(2, SourceAffinity::After),
            group_id,
        })
        .unwrap();

    let undo1 = controller.next_transaction_id();
    controller
        .dispatch(DocumentCommand::Undo {
            view_id,
            transaction_id: undo1,
        })
        .unwrap();
    assert_eq!(controller.session().read_range(0..1).unwrap(), b"a");
    assert_eq!(controller.session().len(), 1);

    let undo2 = controller.next_transaction_id();
    controller
        .dispatch(DocumentCommand::Undo {
            view_id,
            transaction_id: undo2,
        })
        .unwrap();
    assert_eq!(controller.session().len(), 0);
    assert!(!controller.session().dirty);
}

#[test]
fn rebind_resident_format_rejects_paged_and_active_save_states() {
    let (_paged_dir, paged) =
        paged_session("a,b\n1,2\n", DocumentFormat::Delimited { delimiter: b',' });
    assert!(!paged.is_resident());
    let paged_handle = DocumentHandle::new(DocumentController::new(DocumentId::new(), paged));
    assert!(!paged_handle.is_resident());
    let err = paged_handle
        .rebind_resident_format(FormatId::MARKDOWN)
        .unwrap_err();
    assert!(err.to_string().contains("resident backend"));
    assert_eq!(
        paged_handle.lock().unwrap().session().format_id(),
        &FormatId::CSV
    );

    let (_dir, resident) = resident_session_with_bytes(
        b"hello",
        "hello",
        DocumentFormat::PlainText,
        TextEncoding::Utf8 { bom: false },
    );
    let handle = DocumentHandle::new(DocumentController::new(DocumentId::new(), resident));
    assert!(handle.is_resident());

    // The save-blocked gate rejects a format rebind.
    handle
        .set_save_blocked_reason(Some("pending recovery".to_owned()))
        .unwrap();
    let blocked_err = handle.rebind_resident_format(FormatId::JSON).unwrap_err();
    assert!(matches!(blocked_err, ControllerError::SaveBlocked(_)));
    handle.set_save_blocked_reason(None).unwrap();

    // Both in-flight and pending saves reject a format rebind.
    let in_flight = handle.request_save_snapshot().unwrap().unwrap();
    let in_flight_err = handle.rebind_resident_format(FormatId::JSON).unwrap_err();
    assert!(in_flight_err.to_string().contains("in flight"));

    // Advancing the revision and re-queueing produces a pending save.
    {
        let mut controller = handle.lock().unwrap();
        let view_id = DocumentViewInstanceId::new();
        let tx_id = controller.next_transaction_id();
        controller
            .dispatch(DocumentCommand::ApplyTransaction {
                view_id,
                transaction_id: tx_id,
                transaction: Transaction::new(
                    DocumentRevision(0),
                    vec![SourceEdit::new(5..5, "!")],
                ),
                selection_before: SourceSelection::collapsed(5, SourceAffinity::After),
                selection_after: SourceSelection::collapsed(6, SourceAffinity::After),
            })
            .unwrap();
    }
    assert!(handle.request_save_snapshot().unwrap().is_none());
    assert!(handle.save_pending_revision().unwrap().is_some());
    let pending_err = handle.rebind_resident_format(FormatId::JSON).unwrap_err();
    assert!(pending_err.to_string().contains("in flight"));

    // Failing ends the in-flight save but keeps the pending one, which must still be rejected.
    handle
        .fail_save(in_flight.revision, SaveFailureCode::Other)
        .unwrap();
    assert!(handle.save_in_flight_revision().unwrap().is_none());
    assert!(handle.save_pending_revision().unwrap().is_some());
    let pending_only_err = handle.rebind_resident_format(FormatId::JSON).unwrap_err();
    assert!(pending_only_err.to_string().contains("pending"));

    // Completing the retried save clears pending, restoring permission to rebind.
    let pending = handle.request_save_snapshot().unwrap().unwrap();
    let identity = pending.identity.clone();
    assert!(
        handle
            .complete_save(pending.revision, identity)
            .unwrap()
            .is_none()
    );
    assert!(handle.save_in_flight_revision().unwrap().is_none());
    assert!(handle.save_pending_revision().unwrap().is_none());
    handle.rebind_resident_format(FormatId::JSON).unwrap();
    assert_eq!(
        handle.lock().unwrap().session().format_id(),
        &FormatId::JSON
    );
}
