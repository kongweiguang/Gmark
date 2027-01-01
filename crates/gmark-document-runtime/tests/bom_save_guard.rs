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

fn make_bom_session(text: &str, path: &std::path::Path) -> DocumentSession {
    let source = FileSource::open(path).expect("open source");
    let identity = source.identity().expect("identity");
    let profile = DocumentProfile {
        len: text.len() as u64,
        format: DocumentFormat::PlainText,
        encoding: TextEncoding::Utf8 { bom: true },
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
    .expect("session")
}

#[test]
fn utf8_bom_encoding_switches_honor_target_encoding_as_single_bom_authority() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("switch_bom.txt");
    let out_path = dir.path().join("switch_out.txt");
    fs::write(&path, "\u{feff}hello\n").expect("write initial");

    // 1. UTF-8 BOM -> UTF-8 (no BOM): neither encoded_bytes nor snapshot may emit BOM.
    let mut session = make_bom_session("\u{feff}hello\n", &path);
    session
        .set_encoding(TextEncoding::Utf8 { bom: false })
        .expect("switch to utf8 no bom");
    assert_eq!(session.serialized_bytes().expect("utf8 no bom"), b"hello\n");
    DocumentController::new(DocumentId::new(), session.clone())
        .save_snapshot()
        .save_as_atomic_cancellable(&out_path, &SearchCancellation::default())
        .expect("save utf8 no bom");
    assert_eq!(fs::read(&out_path).expect("read utf8 no bom"), b"hello\n");

    // 2. UTF-8 BOM -> UTF-16LE: must emit a single FF FE BOM, never FF FE FF FE.
    session
        .set_encoding(TextEncoding::Utf16Le)
        .expect("switch to utf16le");
    let expected_le: Vec<u8> = [0xFF, 0xFE]
        .into_iter()
        .chain("hello\n".encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    assert_eq!(session.serialized_bytes().expect("utf16le"), expected_le);
    DocumentController::new(DocumentId::new(), session.clone())
        .save_snapshot()
        .save_as_atomic_cancellable(&out_path, &SearchCancellation::default())
        .expect("save utf16le");
    assert_eq!(fs::read(&out_path).expect("read utf16le"), expected_le);

    // 3. UTF-8 BOM -> UTF-16BE: must emit a single FE FF BOM, never FE FF FE FF.
    session
        .set_encoding(TextEncoding::Utf16Be)
        .expect("switch to utf16be");
    let expected_be: Vec<u8> = [0xFE, 0xFF]
        .into_iter()
        .chain("hello\n".encode_utf16().flat_map(u16::to_be_bytes))
        .collect();
    assert_eq!(session.serialized_bytes().expect("utf16be"), expected_be);
    DocumentController::new(DocumentId::new(), session.clone())
        .save_snapshot()
        .save_as_atomic_cancellable(&out_path, &SearchCancellation::default())
        .expect("save utf16be");
    assert_eq!(fs::read(&out_path).expect("read utf16be"), expected_be);

    // 4. UTF-8 BOM -> Legacy (windows-1252 & gbk): must succeed without U+FEFF failure.
    for label in ["windows-1252", "gbk"] {
        session
            .set_encoding(TextEncoding::Legacy(label.to_owned()))
            .expect("switch to legacy");
        assert_eq!(
            session.serialized_bytes().expect("legacy encoded"),
            b"hello\n"
        );
        DocumentController::new(DocumentId::new(), session.clone())
            .save_snapshot()
            .save_as_atomic_cancellable(&out_path, &SearchCancellation::default())
            .expect("save legacy");
        assert_eq!(fs::read(&out_path).expect("read legacy"), b"hello\n");
    }
}

#[test]
fn utf8_body_starting_with_feff_is_stripped_across_encodings() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("double_bom.txt");
    let out_path = dir.path().join("double_bom_out.txt");
    fs::write(&path, "\u{feff}\u{feff}ok\n").expect("write initial");

    let mut session = make_bom_session("\u{feff}\u{feff}ok\n", &path);
    session
        .set_encoding(TextEncoding::Utf8 { bom: true })
        .expect("keep utf8 bom");
    assert_eq!(
        session.serialized_bytes().expect("single bom"),
        b"\xef\xbb\xbfok\n"
    );
    DocumentController::new(DocumentId::new(), session.clone())
        .save_snapshot()
        .save_as_atomic_cancellable(&out_path, &SearchCancellation::default())
        .expect("save single bom");
    assert_eq!(
        fs::read(&out_path).expect("read single bom"),
        b"\xef\xbb\xbfok\n"
    );

    session
        .set_encoding(TextEncoding::Legacy("gbk".to_owned()))
        .expect("switch to gbk");
    assert_eq!(session.serialized_bytes().expect("gbk body"), b"ok\n");
    DocumentController::new(DocumentId::new(), session)
        .save_snapshot()
        .save_as_atomic_cancellable(&out_path, &SearchCancellation::default())
        .expect("save gbk body");
    assert_eq!(fs::read(&out_path).expect("read gbk body"), b"ok\n");
}
