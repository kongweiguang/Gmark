// @author kongweiguang

use std::fs;

use gmark_document_core::{DocumentFormat, DocumentProfile, LoadingPolicy, TextEncoding};
use gmark_document_runtime::{
    DocumentController, DocumentId, DocumentSession, DocumentStore, FileIdentity, ResidentDocument,
};
use gmark_paged_document::{FileSource, SearchCancellation};

#[test]
fn resident_utf8_bom_save_never_duplicates_leading_bom_bytes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("resident_bom.txt");
    let mut initial = vec![0xEF, 0xBB, 0xBF];
    initial.extend_from_slice(b"hello\n");
    fs::write(&path, &initial).expect("write initial");

    let source = FileSource::open(&path).expect("open source");
    let identity = source.identity().expect("identity");
    // Simulate a resident buffer that already begins with '\u{feff}' while encoding is Utf8 { bom: true }.
    let text = "\u{feff}hello world\n";
    let profile = DocumentProfile {
        len: text.len() as u64,
        format: DocumentFormat::PlainText,
        encoding: TextEncoding::Utf8 { bom: true },
        estimated_lines: 1,
        estimated_structural_units: 0,
    };
    let session = DocumentSession::new(
        profile.clone(),
        DocumentStore::Resident(Box::new(ResidentDocument::new(
            text,
            profile.encoding.clone(),
            identity.clone(),
        ))),
        LoadingPolicy::default().resolve(&profile),
        FileIdentity::from(&identity),
    )
    .expect("session");
    let snapshot = DocumentController::new(DocumentId::new(), session).save_snapshot();

    snapshot
        .save_as_atomic_cancellable(&path, &SearchCancellation::default())
        .expect("save resident bom");

    let saved = fs::read(&path).expect("read saved");
    assert!(
        saved.starts_with(&[0xEF, 0xBB, 0xBF]),
        "saved file must start with single UTF-8 BOM"
    );
    assert!(
        !saved.starts_with(&[0xEF, 0xBB, 0xBF, 0xEF, 0xBB, 0xBF]),
        "saved file must never prepend a duplicate UTF-8 BOM"
    );
    assert_eq!(&saved[3..], b"hello world\n");
}
