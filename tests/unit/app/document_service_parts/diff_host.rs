// @author kongweiguang

use super::*;
use gmark_document_core::SourceEdit;
use std::fs;

/// 流式行计数必须跨块正确处理 CRLF 并统计末尾无换行行。
#[test]
fn line_stream_state_matches_mixed_line_endings_across_chunks() {
    let mut state = LineStreamState::default();
    state.push(b"a\r");
    state.push(b"\nb\nc\rd");
    assert_eq!(state.finish(), 4);
    let mut empty = LineStreamState::default();
    empty.push(b"");
    assert_eq!(empty.finish(), 0);
}

/// 超限摘要截断必须保持 UTF-8 字符边界且不超过字节上限。
#[test]
fn truncate_utf8_respects_character_boundaries() {
    let text = "你好世界";
    assert_eq!(truncate_utf8(text, 4), "你");
    assert_eq!(truncate_utf8(text, 6), "你好");
    assert_eq!(truncate_utf8(text, 12), text);
    assert!(truncate_utf8(text, 5).len() <= 5);
}

/// 差异入口必须把带 BOM/CRLF 的解码文本归一，避免误判整篇差异或写入原始行尾。
#[test]
fn diff_input_normalization_strips_bom_and_crlf() {
    let bytes = b"\xef\xbb\xbfalpha\r\nBETA\r\n";
    let decoded = match decode_disk_text(bytes) {
        Ok(text) => text,
        Err(error) => panic!("decode failed: {error}"),
    };
    let normalized = normalize_diff_text(&decoded);
    assert_eq!(&*normalized, "alpha\nBETA\n");
    assert!(!normalized.contains('\r'));
    assert!(!normalized.contains('\u{feff}'));
}

/// 磁盘快照必须复用现有 UTF-16 解码器而不是拒绝非 UTF-8 文本。
#[test]
fn disk_text_decode_uses_existing_encoding_detector() {
    let mut bytes = vec![0xff, 0xfe];
    for unit in "A\r\nB".encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    match decode_disk_text(&bytes) {
        Ok(text) => assert_eq!(text, "A\r\nB"),
        Err(error) => panic!("decode failed: {error}"),
    }
    let (excerpt, truncated) = bounded_excerpt(&bytes, bytes.len() as u64);
    assert_eq!(excerpt, "A\r\nB");
    assert!(truncated);
}

/// 保存/丢弃/关闭后必须同时删除恢复种子与共享路由，避免同一文档重新挂载重复探测。
#[test]
fn forgetting_document_clears_recovery_seed_and_route() {
    let state = DiffHostState::default();
    let id = DocumentId::new();
    state
        .record_recovery(id, PathBuf::from("recovery.md"))
        .expect("record recovery");
    state
        .record_route(id, DocumentRegistryKey::Untitled(id))
        .expect("record route");
    assert!(state.has_recovery_seed(id));
    assert!(state.route(id).is_some());
    state.forget(id).expect("forget document");
    assert!(!state.has_recovery_seed(id));
    assert!(state.route(id).is_none());
}

/// Paged 局部映射必须保留 BOM、混合行尾与未触及原始字节，只替换对齐后范围。
#[test]
fn paged_raw_map_preserves_bom_mixed_endings_and_untouched_ranges() {
    let raw = "\u{feff}a\r\nb\nc\rd";
    let normalized = normalize_diff_text(raw);
    assert_eq!(&*normalized, "a\nb\nc\nd");
    let mapping = PagedRawSourceMap::new(raw);
    assert_eq!(mapping.raw_range(&(2..4)).expect("raw range"), 6..8);
    assert_eq!(
        mapping
            .raw_replacement(&(2..4), "B\nX\n")
            .expect("replacement"),
        "B\nX\n"
    );
    let transaction = Transaction::new(DocumentRevision(1), vec![SourceEdit::new(2..4, "B\nX\n")]);
    let mapped = mapping.map_transaction(&transaction).expect("mapped");
    assert_eq!(mapped.edits.len(), 1);
    assert_eq!(mapped.edits[0].range, 6..8);
    let start = usize::try_from(mapped.edits[0].range.start).expect("start");
    let end = usize::try_from(mapped.edits[0].range.end).expect("end");
    let mut applied = String::new();
    applied.push_str(&raw[..start]);
    applied.push_str(&mapped.edits[0].replacement);
    applied.push_str(&raw[end..]);
    assert_eq!(applied, "\u{feff}a\r\nB\nX\nc\rd");

    let crlf_edit = mapping
        .map_transaction(&Transaction::new(
            DocumentRevision(1),
            vec![SourceEdit::new(0..2, "A\n")],
        ))
        .expect("crlf mapped");
    assert_eq!(crlf_edit.edits[0].range, 3..6);
    assert_eq!(crlf_edit.edits[0].replacement.as_ref(), "A\r\n");
}

/// 映射到 Paged 原始范围的事务可撤销回原始混合行尾字节，再次变化也保留未变区。
#[test]
fn paged_raw_mapped_transaction_undo_restores_original_bytes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("paged-undo.txt");
    fs::write(&path, b"a\r\nb\r\n").expect("write fixture");
    let source = gmark_paged_document::FileSource::open(&path).expect("open source");
    let prepared = gmark_paged_document::prepare_utf8_source(
        source,
        gmark_document_core::TextEncoding::Utf8 { bom: false },
    )
    .expect("prepare");
    let index = gmark_paged_document::LineIndex::build(prepared.source()).expect("index");
    let mut document =
        gmark_paged_document::PagedDocument::from_prepared(prepared, index).expect("paged");
    let raw = String::from_utf8(
        document
            .read_range(0..document.len())
            .expect("raw snapshot"),
    )
    .expect("utf8");
    let mapping = PagedRawSourceMap::new(&raw);
    let normalized = normalize_diff_text(&raw);
    assert_eq!(&*normalized, "a\nb\n");
    let base = DocumentRevision(document.revision());
    let mapped = mapping
        .map_transaction(&Transaction::new(base, vec![SourceEdit::new(2..4, "B\n")]))
        .expect("mapped");
    document.apply_transaction(&mapped).expect("apply mapped");
    assert_eq!(
        document.read_range(0..document.len()).expect("edited raw"),
        b"a\r\nB\r\n"
    );
    assert!(document.undo(), "mapped raw transaction remains undoable");
    assert_eq!(
        document.read_range(0..document.len()).expect("undo raw"),
        b"a\r\nb\r\n",
        "undo must restore exact original CRLF bytes"
    );
    let raw_after_undo = String::from_utf8(
        document
            .read_range(0..document.len())
            .expect("raw after undo"),
    )
    .expect("utf8");
    let mapping_again = PagedRawSourceMap::new(&raw_after_undo);
    let second = mapping_again
        .map_transaction(&Transaction::new(
            DocumentRevision(document.revision()),
            vec![SourceEdit::new(2..4, "C\nD\n")],
        ))
        .expect("second mapped");
    document
        .apply_transaction(&second)
        .expect("apply second change");
    assert_eq!(
        document.read_range(0..document.len()).expect("second raw"),
        b"a\r\nC\r\nD\r\n",
        "a second change must still keep untouched first-line bytes"
    );
}

/// 磁盘 UTF-16/UTF-8 BOM 解码后差异键统一 LF，不把编码 BOM 误判为差异。
#[test]
fn diff_keys_normalize_utf16_and_bom_disk_bytes() {
    let mut utf16 = vec![0xff, 0xfe];
    for unit in "A\r\nB".encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    let decoded = decode_disk_text(&utf16).expect("decode utf16");
    assert_eq!(&*normalize_diff_text(&decoded), "A\nB");
    let decoded_bom = decode_disk_text(b"\xef\xbb\xbfA\r\nB").expect("decode bom");
    assert_eq!(&*normalize_diff_text(&decoded_bom), "A\nB");
}

/// 恢复种子登记后必须可被工作台探测并保留原文件路径。
#[test]
fn recovery_seed_records_and_queries_by_document_id() {
    let state = DiffHostState::default();
    let id = DocumentId::new();
    assert!(!state.has_recovery_seed(id));
    assert!(
        state
            .record_recovery(id, PathBuf::from("recovery.md"))
            .is_ok()
    );
    assert!(state.has_recovery_seed(id));
    let seed = match state.recovery_seed(id) {
        Some(seed) => seed,
        None => panic!("missing recovery seed"),
    };
    assert_eq!(seed.file_path, PathBuf::from("recovery.md"));
}
