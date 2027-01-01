// @author kongweiguang

use std::fs;

use gmark_document_core::{
    DocumentFormat, DocumentProfile, DocumentRevision, LoadingPolicy, SourceEdit, TextEncoding,
    Transaction,
};
use gmark_document_runtime::{
    DocumentCommand, DocumentController, DocumentId, DocumentStore, DocumentViewInstanceId,
    FileIdentity, ResidentDocument, TransactionId,
};
use gmark_paged_document::{
    ExternalChange, FileSource, LineIndex, SearchCancellation, ViewportRequest, prepare_utf8_source,
};

const SNAPSHOT_CHUNK_BYTES: usize = 8 * 1024 * 1024;

/// Generates source text that exceeds the fixed 8 MiB snapshot chunk boundary; the test line template
/// guarantees byte 8388608 of the normalized text lands inside a multi-byte UTF-8 character, truly reproducing the conflict between chunked reads and character-boundary validation.
fn boundary_crossing_fixture(line_with_crlf: &str, count: usize, bom: bool) -> String {
    let mut text =
        String::with_capacity(line_with_crlf.len().saturating_mul(count) + usize::from(bom) * 3);
    if bom {
        text.push('\u{feff}');
    }
    for _ in 0..count {
        text.push_str(line_with_crlf);
    }
    text
}

/// Mirrors the BOM stripping and line-ending normalization of SourceDocument, so the test can first prove the fixed chunk offset
/// really lands inside a multi-byte character instead of merely checking file length.
fn normalized_fixture(text: &str) -> String {
    text.strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

fn resident_session(
    path: &std::path::Path,
    text: &str,
    encoding: TextEncoding,
) -> gmark_document_runtime::DocumentSession {
    let source = FileSource::open(path).expect("open resident fixture");
    let identity = source.identity().expect("resident identity");
    let profile = DocumentProfile {
        len: text.len() as u64,
        format: DocumentFormat::PlainText,
        encoding: encoding.clone(),
        estimated_lines: 1,
        estimated_structural_units: 0,
    };
    gmark_document_runtime::DocumentSession::new(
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

fn paged_session(path: &std::path::Path, text: &str) -> gmark_document_runtime::DocumentSession {
    let source = FileSource::open(path).expect("open paged fixture");
    let identity = source.identity().expect("paged identity");
    let index = LineIndex::build(&source).expect("paged index");
    let document = gmark_paged_document::PagedDocument::new(
        gmark_paged_document::PieceDocument::open(source, index).expect("paged document"),
    );
    let profile = DocumentProfile {
        len: text.len() as u64,
        format: DocumentFormat::PlainText,
        encoding: TextEncoding::Utf8 { bom: false },
        estimated_lines: 1,
        estimated_structural_units: 0,
    };
    gmark_document_runtime::DocumentSession::new(
        profile.clone(),
        DocumentStore::Paged(Box::new(document)),
        LoadingPolicy {
            force_safe_source: true,
            ..LoadingPolicy::default()
        }
        .resolve(&profile),
        FileIdentity::from(&identity),
    )
    .expect("paged session")
}

#[test]
fn resident_snapshot_stream_preserves_large_multibyte_utf8_bom_crlf_and_save_as() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("mixed-large.md");
    let copy_path = directory.path().join("mixed-large-copy.md");
    let line = "a中🙂\r\n";
    let count = (SNAPSHOT_CHUNK_BYTES / 9) + 2;
    let original = boundary_crossing_fixture(line, count, true);
    let normalized = normalized_fixture(&original);
    assert_eq!(normalized.len(), count * 9);
    assert!(!normalized.is_char_boundary(SNAPSHOT_CHUNK_BYTES));
    drop(normalized);
    fs::write(&path, original.as_bytes()).expect("write fixture");

    let session = resident_session(&path, &original, TextEncoding::Utf8 { bom: true });
    let snapshot = DocumentController::new(DocumentId::new(), session).save_snapshot();
    snapshot
        .save_atomic_cancellable(&path, &SearchCancellation::default())
        .expect("stream large resident UTF-8 snapshot");
    assert_eq!(
        fs::read(&path).expect("read saved UTF-8 bytes"),
        original.as_bytes()
    );
    snapshot
        .save_as_atomic_cancellable(&copy_path, &SearchCancellation::default())
        .expect("save large resident UTF-8 snapshot as");
    assert_eq!(
        fs::read(&copy_path).expect("read Save As UTF-8 bytes"),
        original.as_bytes()
    );
}

#[test]
fn resident_snapshot_stream_encodes_large_multibyte_crlf_to_utf16() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("mixed-large-utf16.txt");
    let line = "a中🙂\r\n";
    let count = (SNAPSHOT_CHUNK_BYTES / 9) + 2;
    let original = boundary_crossing_fixture(line, count, false);
    let normalized = normalized_fixture(&original);
    assert_eq!(normalized.len(), count * 9);
    assert!(!normalized.is_char_boundary(SNAPSHOT_CHUNK_BYTES));
    drop(normalized);
    fs::write(&path, original.as_bytes()).expect("write fixture");

    let session = resident_session(&path, &original, TextEncoding::Utf16Le);
    let snapshot = DocumentController::new(DocumentId::new(), session).save_snapshot();
    snapshot
        .save_atomic_cancellable(&path, &SearchCancellation::default())
        .expect("stream large resident UTF-16 snapshot");
    let mut expected = vec![0xff, 0xfe];
    for unit in original.encode_utf16() {
        expected.extend_from_slice(&unit.to_le_bytes());
    }
    assert_eq!(fs::read(&path).expect("read saved UTF-16 bytes"), expected);
}

#[test]
fn resident_snapshot_stream_encodes_large_multibyte_crlf_to_legacy() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("mixed-large-legacy.txt");
    let line = "aéé\r\n";
    let count = (SNAPSHOT_CHUNK_BYTES / 6) + 2;
    let original = boundary_crossing_fixture(line, count, false);
    let normalized = normalized_fixture(&original);
    assert_eq!(normalized.len(), count * 6);
    assert!(!normalized.is_char_boundary(SNAPSHOT_CHUNK_BYTES));
    drop(normalized);
    fs::write(&path, original.as_bytes()).expect("write fixture");

    let session = resident_session(
        &path,
        &original,
        TextEncoding::Legacy("windows-1252".to_owned()),
    );
    let snapshot = DocumentController::new(DocumentId::new(), session).save_snapshot();
    snapshot
        .save_atomic_cancellable(&path, &SearchCancellation::default())
        .expect("stream large resident legacy snapshot");
    let mut expected = Vec::with_capacity(count * 5);
    for _ in 0..count {
        expected.extend_from_slice(&[b'a', 0xe9, 0xe9, b'\r', b'\n']);
    }
    assert_eq!(fs::read(&path).expect("read saved legacy bytes"), expected);
}

#[test]
fn resident_raw_range_and_viewport_handle_multibyte_splits_and_tail_line() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("resident-viewport.txt");
    let original = "a中🙂\r\n尾行中🙂";
    fs::write(&path, original.as_bytes()).expect("write fixture");
    let identity = FileSource::open(&path)
        .expect("open fixture")
        .identity()
        .expect("fixture identity");
    let document = ResidentDocument::new(original, TextEncoding::Utf8 { bom: false }, identity);
    let normalized = "a中🙂\n尾行中🙂";
    assert_eq!(
        document
            .read_range(2..6)
            .expect("raw range may split UTF-8"),
        &normalized.as_bytes()[2..6]
    );

    let viewport = document
        .read_viewport(&ViewportRequest {
            start_line: 0,
            rows: 2,
            overscan_rows: 0,
            column_start: 0,
            column_bytes: 64 * 1024,
            generation: 1,
        })
        .expect("viewport must read multibyte tail line without newline");
    assert_eq!(viewport.lines.len(), 2);
    assert_eq!(viewport.lines[0].text, "a中🙂");
    assert_eq!(viewport.lines[0].ending, "\n");
    assert_eq!(viewport.lines[1].text, "尾行中🙂");
    assert_eq!(viewport.lines[1].ending, "");

    let truncated = document
        .read_viewport(&ViewportRequest {
            start_line: 0,
            rows: 1,
            overscan_rows: 0,
            column_start: 0,
            column_bytes: 3,
            generation: 2,
        })
        .expect("viewport horizontal window may end inside a multibyte character");
    assert_eq!(truncated.lines[0].text, "a");
    assert!(truncated.lines[0].trailing_truncated);
}

#[test]
fn resident_snapshot_stream_preserves_mixed_endings_and_utf16_bom() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("mixed.txt");
    fs::write(&path, b"a\r\nb\nc").expect("write fixture");
    let session = resident_session(&path, "a\r\nb\nc", TextEncoding::Utf16Le);
    let snapshot = DocumentController::new(DocumentId::new(), session).save_snapshot();
    let cancellation = SearchCancellation::default();
    snapshot
        .save_atomic_cancellable(&path, &cancellation)
        .expect("stream resident UTF16");
    assert_eq!(
        fs::read(&path).expect("read UTF16 output"),
        [
            0xff, 0xfe, b'a', 0, b'\r', 0, b'\n', 0, b'b', 0, b'\n', 0, b'c', 0
        ]
    );
}

#[test]
fn resident_snapshot_stream_honors_utf8_bom_metadata() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("utf8-bom.txt");
    fs::write(&path, b"a\r\n").expect("write fixture");
    let session = resident_session(&path, "a\r\n", TextEncoding::Utf8 { bom: true });
    let snapshot = DocumentController::new(DocumentId::new(), session).save_snapshot();
    snapshot
        .save_atomic_cancellable(&path, &SearchCancellation::default())
        .expect("stream UTF8 BOM");
    assert_eq!(
        fs::read(&path).expect("read UTF8 output"),
        [0xef, 0xbb, 0xbf, b'a', b'\r', b'\n']
    );
}

#[test]
fn resident_snapshot_stream_supports_legacy_and_save_as() {
    let directory = tempfile::tempdir().expect("tempdir");
    let source_path = directory.path().join("legacy.txt");
    let target_path = directory.path().join("legacy-copy.txt");
    fs::write(&source_path, "café\r\n".as_bytes()).expect("write fixture");
    let session = resident_session(
        &source_path,
        "café\r\n",
        TextEncoding::Legacy("windows-1252".to_owned()),
    );
    let snapshot = DocumentController::new(DocumentId::new(), session).save_snapshot();
    snapshot
        .save_as_atomic_cancellable(&target_path, &SearchCancellation::default())
        .expect("stream legacy Save As");
    assert_eq!(
        fs::read(&target_path).expect("read legacy output"),
        [0x63, 0x61, 0x66, 0xe9, 0x0d, 0x0a]
    );

    fs::write(&target_path, b"keep").expect("reset Save As target");
    let cancellation = SearchCancellation::default();
    cancellation.cancel();
    assert!(
        snapshot
            .save_as_atomic_cancellable(&target_path, &cancellation)
            .is_err()
    );
    assert_eq!(
        fs::read(target_path).expect("read cancelled target"),
        b"keep"
    );
}

#[test]
fn paged_snapshot_stream_uses_shadow_plan_without_materializing_current_session() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("paged-utf16.txt");
    let text = "αbeta\n".repeat(1_500_000);
    let mut bytes = vec![0xff, 0xfe];
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    fs::write(&path, &bytes).expect("write UTF16 fixture");
    let source = FileSource::open(&path).expect("open paged fixture");
    let prepared = prepare_utf8_source(source, TextEncoding::Utf16Le).expect("prepare shadow");
    let shadow = prepared.source().clone();
    let index = LineIndex::build(&shadow).expect("shadow index");
    let document = gmark_paged_document::PagedDocument::from_prepared(prepared, index)
        .expect("paged document");
    let profile = DocumentProfile {
        len: bytes.len() as u64,
        format: DocumentFormat::PlainText,
        encoding: TextEncoding::Utf16Le,
        estimated_lines: 1,
        estimated_structural_units: 0,
    };
    let identity = FileSource::open(&path)
        .expect("reopen fixture")
        .identity()
        .expect("fixture identity");
    let session = gmark_document_runtime::DocumentSession::new(
        profile,
        DocumentStore::Paged(Box::new(document)),
        LoadingPolicy {
            force_safe_source: true,
            ..LoadingPolicy::default()
        }
        .resolve(&DocumentProfile {
            len: bytes.len() as u64,
            format: DocumentFormat::PlainText,
            encoding: TextEncoding::Utf16Le,
            estimated_lines: 1,
            estimated_structural_units: 0,
        }),
        FileIdentity::from(&identity),
    )
    .expect("paged session");
    let mut controller = DocumentController::new(DocumentId::new(), session);
    let snapshot = controller
        .request_save_snapshot()
        .expect("request paged save")
        .expect("paged save request");
    assert!(snapshot.paged_save_plan.is_some());
    snapshot
        .save_atomic_cancellable(&path, &SearchCancellation::default())
        .expect("stream paged UTF16");
    assert_eq!(fs::read(&path).expect("read paged output"), bytes);

    let target = directory.path().join("paged-copy.txt");
    let promoted = controller
        .complete_save(
            snapshot.revision,
            snapshot
                .save_as_atomic_cancellable(&target, &SearchCancellation::default())
                .expect("stream paged Save As"),
        )
        .expect("complete paged Save As");
    assert!(promoted.is_none());
    let target_identity = FileSource::open(&target)
        .expect("open paged target")
        .identity()
        .expect("target identity");
    let retained_plan = controller
        .save_snapshot()
        .paged_save_plan
        .expect("retained plan");
    assert_eq!(retained_plan.original_identity(), &target_identity);
}

#[test]
fn paged_plan_save_uses_confirmed_identity_and_rejects_later_source_change() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("paged-confirmed-utf16.txt");
    let encode_utf16 = |text: &str| {
        let mut encoded = vec![0xff, 0xfe];
        for unit in text.encode_utf16() {
            encoded.extend_from_slice(&unit.to_le_bytes());
        }
        encoded
    };
    let original = encode_utf16("alpha\n");
    fs::write(&path, &original).expect("write UTF16 fixture");
    let source = FileSource::open(&path).expect("open paged fixture");
    let prepared = prepare_utf8_source(source, TextEncoding::Utf16Le).expect("prepare shadow");
    let index = LineIndex::build(prepared.source()).expect("shadow index");
    let document = gmark_paged_document::PagedDocument::from_prepared(prepared, index)
        .expect("paged document");
    let profile = DocumentProfile {
        len: original.len() as u64,
        format: DocumentFormat::PlainText,
        encoding: TextEncoding::Utf16Le,
        estimated_lines: 2,
        estimated_structural_units: 0,
    };
    let identity = FileSource::open(&path)
        .expect("reopen fixture")
        .identity()
        .expect("fixture identity");
    let session = gmark_document_runtime::DocumentSession::new(
        profile.clone(),
        DocumentStore::Paged(Box::new(document)),
        LoadingPolicy {
            force_safe_source: true,
            ..LoadingPolicy::default()
        }
        .resolve(&profile),
        FileIdentity::from(&identity),
    )
    .expect("paged session");
    let mut controller = DocumentController::new(DocumentId::new(), session);
    let mut snapshot = controller
        .request_save_snapshot()
        .expect("request paged save")
        .expect("paged save request");
    assert!(snapshot.paged_save_plan.is_some());

    // Unconfirmed external change must be rejected and preserved.
    let external = encode_utf16("changed\n");
    fs::write(&path, &external).expect("write external change");
    assert!(matches!(
        snapshot.save_atomic_cancellable(&path, &SearchCancellation::default()),
        Err(gmark_paged_document::PagedDocumentError::SourceChanged)
    ));
    assert_eq!(fs::read(&path).expect("read external"), external);

    // A confirmed merge/overwrite adopts the observed disk identity for the
    // encoded plan, so UTF-16 paged saves no longer fail on the opening identity.
    let observed = FileSource::open(&path)
        .expect("reopen changed fixture")
        .identity()
        .expect("changed identity");
    snapshot.identity = FileIdentity::from(&observed);
    snapshot
        .save_atomic_cancellable(&path, &SearchCancellation::default())
        .expect("confirmed encoded paged overwrite");
    assert_eq!(
        fs::read(&path).expect("read confirmed output"),
        original,
        "confirmed overwrite must stream the immutable snapshot in original encoding"
    );

    // Any later source change after confirmation is still rejected before replace.
    let later = encode_utf16("later\n");
    fs::write(&path, &later).expect("write later change");
    assert!(matches!(
        snapshot.save_atomic_cancellable(&path, &SearchCancellation::default()),
        Err(gmark_paged_document::PagedDocumentError::SourceChanged)
    ));
    assert_eq!(fs::read(&path).expect("read later"), later);
}

#[test]
fn old_revision_snapshot_writes_old_body_and_completion_keeps_newer_dirty() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("race.txt");
    fs::write(&path, b"one").expect("write fixture");
    let handle = gmark_document_runtime::DocumentHandle::new(DocumentController::new(
        DocumentId::new(),
        resident_session(&path, "one", TextEncoding::Utf8 { bom: false }),
    ));
    let view = DocumentViewInstanceId::new();
    handle
        .lock()
        .expect("lock edit")
        .dispatch(DocumentCommand::ApplyTransaction {
            view_id: view,
            transaction_id: gmark_document_runtime::TransactionId(1),
            transaction: Transaction::new(DocumentRevision(0), vec![SourceEdit::new(0..1, "t")]),
            selection_before: Default::default(),
            selection_after: Default::default(),
        })
        .expect("first edit");
    let first = handle
        .request_save_snapshot()
        .expect("request first")
        .expect("first in flight");
    handle
        .lock()
        .expect("lock second edit")
        .dispatch(DocumentCommand::ApplyTransaction {
            view_id: view,
            transaction_id: gmark_document_runtime::TransactionId(2),
            transaction: Transaction::new(DocumentRevision(1), vec![SourceEdit::new(1..2, "w")]),
            selection_before: Default::default(),
            selection_after: Default::default(),
        })
        .expect("second edit");
    assert_eq!(
        handle.save_in_flight_revision().expect("in flight status"),
        Some(DocumentRevision(1))
    );
    let identity = first
        .save_atomic_cancellable(&path, &SearchCancellation::default())
        .expect("write old snapshot");
    assert_eq!(fs::read(&path).expect("read old output"), b"tne");
    handle
        .complete_save(DocumentRevision(1), identity)
        .expect("complete old snapshot");
    assert!(handle.lock().expect("lock dirty").session().dirty);
}

#[test]
fn paged_save_completion_acknowledges_current_tree_but_not_stale_edits() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("paged-save.txt");
    let target = directory.path().join("paged-save-target.txt");
    let stale_target = directory.path().join("paged-save-stale.txt");
    let promoted_target = directory.path().join("paged-save-promoted.txt");
    fs::write(&path, b"one").expect("write fixture");
    let handle = gmark_document_runtime::DocumentHandle::new(DocumentController::new(
        DocumentId::new(),
        paged_session(&path, "one"),
    ));
    let view = DocumentViewInstanceId::new();

    handle
        .lock()
        .expect("lock first edit")
        .dispatch(DocumentCommand::ApplyTransaction {
            view_id: view,
            transaction_id: TransactionId(1),
            transaction: Transaction::new(DocumentRevision(0), vec![SourceEdit::new(0..3, "two")]),
            selection_before: Default::default(),
            selection_after: Default::default(),
        })
        .expect("first edit");
    let first = handle
        .request_save_snapshot()
        .expect("request first paged save")
        .expect("first paged save");
    let first_identity = first
        .save_as_atomic_cancellable(&target, &SearchCancellation::default())
        .expect("write first paged save");
    handle
        .complete_save(first.revision, first_identity)
        .expect("complete first paged save");
    {
        let controller = handle.lock().expect("lock clean paged session");
        assert!(!controller.session().dirty);
        assert!(controller.session().is_pristine());
    }

    handle
        .lock()
        .expect("lock second edit")
        .dispatch(DocumentCommand::ApplyTransaction {
            view_id: view,
            transaction_id: TransactionId(2),
            transaction: Transaction::new(first.revision, vec![SourceEdit::new(0..3, "three")]),
            selection_before: Default::default(),
            selection_after: Default::default(),
        })
        .expect("second edit");
    let stale = handle
        .request_save_snapshot()
        .expect("request stale paged save")
        .expect("stale paged save");
    handle
        .lock()
        .expect("lock newer edit")
        .dispatch(DocumentCommand::ApplyTransaction {
            view_id: view,
            transaction_id: TransactionId(3),
            transaction: Transaction::new(stale.revision, vec![SourceEdit::new(0..5, "four")]),
            selection_before: Default::default(),
            selection_after: Default::default(),
        })
        .expect("newer edit");
    let _ = handle
        .request_save_snapshot()
        .expect("queue newer paged save");

    let stale_identity = stale
        .save_as_atomic_cancellable(&stale_target, &SearchCancellation::default())
        .expect("write stale paged save");
    let promoted = handle
        .complete_save(stale.revision, stale_identity)
        .expect("complete stale paged save")
        .expect("promote newer paged save");
    assert!(handle.lock().expect("lock stale dirty").session().dirty);

    let promoted_identity = promoted
        .save_as_atomic_cancellable(&promoted_target, &SearchCancellation::default())
        .expect("write promoted paged save");
    handle
        .complete_save(promoted.revision, promoted_identity)
        .expect("complete promoted paged save");
    let controller = handle.lock().expect("lock final paged session");
    assert!(!controller.session().dirty);
    assert!(controller.session().is_pristine());
}

#[test]
fn paged_snapshot_replaces_open_source_path_and_clears_dirty() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("paged-same-path.txt");
    fs::write(&path, b"one").expect("write fixture");
    let handle = gmark_document_runtime::DocumentHandle::new(DocumentController::new(
        DocumentId::new(),
        paged_session(&path, "one"),
    ));
    let view = DocumentViewInstanceId::new();

    handle
        .lock()
        .expect("lock edit")
        .dispatch(DocumentCommand::ApplyTransaction {
            view_id: view,
            transaction_id: TransactionId(1),
            transaction: Transaction::new(DocumentRevision(0), vec![SourceEdit::new(0..3, "two")]),
            selection_before: Default::default(),
            selection_after: Default::default(),
        })
        .expect("edit source");
    let snapshot = handle
        .request_save_snapshot()
        .expect("request same-path save")
        .expect("same-path save snapshot");

    // The controller, PieceDocument and immutable save snapshot all retain a
    // live FileSource for the original path.  The replacement must therefore
    // use the source's delete-sharing handle rather than relying on the test
    // to close the document before saving.
    let identity = snapshot
        .save_atomic_cancellable(&path, &SearchCancellation::default())
        .expect("replace source while it remains open");
    handle
        .complete_save(snapshot.revision, identity)
        .expect("complete same-path save");

    assert_eq!(fs::read(&path).expect("read replaced source"), b"two");
    let controller = handle.lock().expect("lock clean session");
    assert!(!controller.session().dirty);
    assert!(controller.session().is_pristine());
    assert_eq!(
        controller
            .session()
            .external_change()
            .expect("check persisted source baseline"),
        ExternalChange::Unchanged
    );
}
