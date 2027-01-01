// @author kongweiguang

//! Regression coverage for large Resident snapshots feeding the crash-recovery journal.

use std::fs;

use gmark_document_core::{
    DocumentFormat, DocumentProfile, DocumentRevision, DocumentViewId, LoadingPolicy,
    RecoveryAction, RecoveryRecord, SourceEdit, TextEncoding, Transaction,
};
use gmark_document_runtime::{
    DocumentCommand, DocumentController, DocumentId, DocumentSession, DocumentStore, FileIdentity,
    ResidentDocument, TransactionId, replay_resident_recovery_journal,
};
use gmark_paged_document::FileSource;
use gmark_plugin_source::SourceRecoveryJournal;
use tempfile::TempDir;

const SNAPSHOT_CHUNK_BYTES: usize = 8 * 1024 * 1024;

/// Construct a mixed text that exceeds 8 MiB and crosses the fixed block boundaries. Preserve BOM,
/// CRLF, Chinese characters, and Emoji. Ensure that the recovery log fully consumes the bytes of
/// this snapshot, rather than only verifying the small document paths.
fn boundary_crossing_markdown() -> String {
    let count = (SNAPSHOT_CHUNK_BYTES / 9) + 2;
    let mut text = String::with_capacity(3 + count * 10);
    text.push('\u{feff}');
    for _ in 0..count {
        text.push_str("a中🙂\r\n");
    }
    text
}

/// Construct a session using the actual ResidentDocument to avoid testing around the actual wiring of snapshots and encoding metadata.
fn resident_session(path: &std::path::Path, text: &str, encoding: TextEncoding) -> DocumentSession {
    let source = FileSource::open(path).expect("open resident fixture");
    let identity = source.identity().expect("resident identity");
    let profile = DocumentProfile {
        len: text.len() as u64,
        format: DocumentFormat::Markdown,
        encoding: encoding.clone(),
        estimated_lines: 1,
        estimated_structural_units: 0,
    };
    DocumentSession::new(
        profile.clone(),
        DocumentStore::Resident(Box::new(ResidentDocument::new(
            text,
            profile.encoding.clone(),
            identity.clone(),
        ))),
        LoadingPolicy::default().resolve(&profile),
        FileIdentity::from(&identity),
    )
    .expect("resident session")
}

#[test]
fn resident_large_multibyte_recovery_round_trip_preserves_original_bytes() {
    let directory = TempDir::new().expect("tempdir");
    let path = directory.path().join("mixed-large-recovery.md");
    let recovery_dir = directory.path().join("recovery");
    let original = boundary_crossing_markdown();
    let normalized = original
        .strip_prefix('\u{feff}')
        .expect("fixture starts with BOM")
        .replace("\r\n", "\n");
    assert!(normalized.len() > SNAPSHOT_CHUNK_BYTES);
    assert!(!normalized.is_char_boundary(SNAPSHOT_CHUNK_BYTES));
    let original_len = normalized.len() as u64;
    drop(normalized);
    fs::write(&path, original.as_bytes()).expect("write fixture");

    let session = resident_session(&path, &original, TextEncoding::Utf8 { bom: true });
    let mut controller = DocumentController::new(DocumentId::new(), session);
    let initial_snapshot = controller.save_snapshot();
    let mut journal = SourceRecoveryJournal::create_from_snapshot_with_format(
        recovery_dir.as_path(),
        Some(path.as_path()),
        &initial_snapshot,
        Some("markdown"),
    )
    .expect("create resident recovery journal from large snapshot");

    controller
        .dispatch(DocumentCommand::ApplyTransaction {
            view_id: gmark_document_runtime::DocumentViewInstanceId::new(),
            transaction_id: TransactionId(1),
            transaction: Transaction::new(
                DocumentRevision(0),
                vec![SourceEdit::new(original_len..original_len, "尾")],
            ),
            selection_before: Default::default(),
            selection_after: Default::default(),
        })
        .expect("append marker");
    let edited_snapshot = controller.save_snapshot();
    let record = RecoveryRecord {
        action: RecoveryAction::Transaction(Transaction::new(
            DocumentRevision(1),
            vec![SourceEdit::new(original_len..original_len, "尾")],
        )),
        selection: None,
        view_id: DocumentViewId::source(),
    };
    journal
        .record_snapshot(&edited_snapshot, &record)
        .expect("record large resident snapshot");

    let recovered = replay_resident_recovery_journal(journal.path())
        .expect("replay large resident recovery journal");
    let restored = gmark_document::SourceDocument::from_normalized(
        &recovered.source,
        recovered.source_format,
        gmark_document::SourceDocument::DEFAULT_HISTORY_LIMIT,
    )
    .expect("restore source format");
    let mut expected = original;
    expected.push('尾');
    assert_eq!(restored.serialized_bytes(), expected.as_bytes());

    journal
        .checkpoint_snapshot(&edited_snapshot)
        .expect("checkpoint large resident snapshot");
    assert!(!journal.path().exists(), "checkpoint must remove journal");
}

#[test]
fn resident_large_snapshot_range_reads_use_bounded_raw_chunks() {
    let directory = TempDir::new().expect("tempdir");
    let path = directory.path().join("mixed-large-range.md");
    let original = boundary_crossing_markdown();
    fs::write(&path, original.as_bytes()).expect("write fixture");
    let session = resident_session(&path, &original, TextEncoding::Utf8 { bom: true });
    let snapshot = DocumentController::new(DocumentId::new(), session).save_snapshot();
    let boundary = SNAPSHOT_CHUNK_BYTES as u64;
    let normalized = original
        .strip_prefix('\u{feff}')
        .expect("fixture starts with BOM")
        .replace("\r\n", "\n");
    let expected = &normalized.as_bytes()[boundary as usize - 2..boundary as usize + 2];
    let bytes = snapshot
        .read_range(boundary - 2..boundary + 2)
        .expect("raw snapshot range may split a multibyte code point");
    assert_eq!(bytes, expected);

    let identity = FileSource::open(&path)
        .expect("open fixture")
        .identity()
        .expect("fixture identity");
    let document = ResidentDocument::new(&original, TextEncoding::Utf8 { bom: true }, identity);
    assert_eq!(
        document
            .read_range(boundary - 2..boundary + 2)
            .expect("resident raw range may split multibyte"),
        expected
    );
}
