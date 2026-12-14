// @author kongweiguang

//! F7 regressions: Paged normal open/edit/save keeps raw bytes and existing
//! recovery protocol; diff merges map only local raw source ranges.

use std::fs;

use gmark_document_core::TextEncoding;
use gmark_paged_document::{
    FileSource, LineIndex, PagedDocument, PagedDocumentError, PagedRecoveryJournal,
    SearchCancellation, prepare_utf8_source, replay_paged_recovery,
};
use tempfile::TempDir;

/// Paged normal path opens CRLF directly without LF normalization or a second
/// scan, and unchanged saving preserves original bytes byte-for-byte.
#[test]
fn paged_open_preserves_raw_crlf_bytes_without_normalization() {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("raw-crlf.txt");
    let original = b"a\r\nb\r\nc\n";
    fs::write(&path, original).expect("write fixture");
    let source = FileSource::open(&path).expect("open source");
    let prepared =
        prepare_utf8_source(source, TextEncoding::Utf8 { bom: false }).expect("prepare source");
    let index = LineIndex::build(prepared.source()).expect("single index build");
    let mut document = PagedDocument::from_prepared(prepared, index).expect("paged document");

    assert_eq!(
        document
            .read_range(0..document.len())
            .expect("raw snapshot"),
        original,
        "Paged read snapshot must retain original CRLF bytes"
    );
    document.replace_text(3..4, "B").expect("edit one byte");
    assert_eq!(
        document.read_range(0..document.len()).expect("edited raw"),
        b"a\r\nB\r\nc\n"
    );
    document
        .save_prepared_atomic_cancellable(&path, &SearchCancellation::default())
        .expect("save paged document");
    assert_eq!(fs::read(&path).expect("read saved"), b"a\r\nB\r\nc\n");
}

/// UTF-16 BOM and CRLF raw bytes survive Paged open/save without format drift.
#[test]
fn paged_utf16_bom_and_utf8_bom_roundtrip_preserve_original_bytes() {
    let dir = TempDir::new().expect("tempdir");
    let utf16_path = dir.path().join("utf16-crlf.txt");
    let mut utf16 = vec![0xff, 0xfe];
    for unit in "a\r\nb\r\n".encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    fs::write(&utf16_path, &utf16).expect("write utf16 fixture");
    let source = FileSource::open(&utf16_path).expect("open utf16");
    let prepared = prepare_utf8_source(source, TextEncoding::Utf16Le).expect("prepare utf16");
    let index = LineIndex::build(prepared.source()).expect("index utf16");
    let mut utf16_doc = PagedDocument::from_prepared(prepared, index).expect("paged utf16");
    assert_eq!(
        utf16_doc
            .read_range(0..utf16_doc.len())
            .expect("utf16 shadow"),
        b"a\r\nb\r\n"
    );
    utf16_doc
        .save_prepared_atomic_cancellable(&utf16_path, &SearchCancellation::default())
        .expect("save utf16");
    assert_eq!(fs::read(&utf16_path).expect("read utf16"), utf16);

    let bom_path = dir.path().join("utf8-bom.txt");
    let bom = b"\xef\xbb\xbfa\r\nb\r\n";
    fs::write(&bom_path, bom).expect("write bom fixture");
    let source = FileSource::open(&bom_path).expect("open bom");
    let prepared =
        prepare_utf8_source(source, TextEncoding::Utf8 { bom: true }).expect("prepare bom");
    let index = LineIndex::build(prepared.source()).expect("index bom");
    let mut bom_doc = PagedDocument::from_prepared(prepared, index).expect("paged bom");
    assert_eq!(
        bom_doc.read_range(0..bom_doc.len()).expect("bom shadow"),
        b"a\r\nb\r\n"
    );
    bom_doc
        .save_prepared_atomic_cancellable(&bom_path, &SearchCancellation::default())
        .expect("save bom");
    assert_eq!(fs::read(&bom_path).expect("read bom"), bom);
}

/// Recovery uses the original raw-byte protocol: verified replay keeps CRLF,
/// and a changed base fails with SourceChanged while preserving journal bytes.
#[test]
fn paged_recovery_keeps_raw_protocol_and_preserves_journal_on_base_change() {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("large.txt");
    let recovery_dir = dir.path().join("recovery");
    fs::write(&path, b"first\r\nsecond\r\n").expect("write fixture");
    let source = FileSource::open(&path).expect("open source");
    let mut journal =
        PagedRecoveryJournal::create(&recovery_dir, &source, TextEncoding::Utf8 { bom: false })
            .expect("create journal");
    journal
        .record_replace(0..5, "edited", None, "source")
        .expect("record replace");
    let journal_path = journal.path().to_path_buf();
    let original_journal = fs::read(&journal_path).expect("read journal");

    let recovered = replay_paged_recovery(&journal_path).expect("replay verified base");
    assert_eq!(
        recovered
            .document
            .read_range(0..recovered.document.len())
            .expect("raw recovered"),
        b"edited\r\nsecond\r\n",
        "recovery replay must keep original raw CRLF coordinates and bytes"
    );

    fs::write(&path, b"changed outside\r\n").expect("mutate base");
    let error = match replay_paged_recovery(&journal_path) {
        Err(error) => error,
        Ok(_) => panic!("base mismatch must fail"),
    };
    assert!(matches!(error, PagedDocumentError::SourceChanged));
    assert_eq!(
        fs::read(&journal_path).expect("journal remains"),
        original_journal,
        "base mismatch must preserve the recovery journal byte-for-byte"
    );
}
