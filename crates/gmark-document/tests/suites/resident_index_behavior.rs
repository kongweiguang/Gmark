// @author kongweiguang

//! SourceDocument 的行列查询、结构统计、dirty 快路径与历史参考等价回归。

use std::ops::Range;

use gmark_document::{ResidentSnapshot, ResidentTransaction, Revision, SourceDocument, TextEdit};

/// 按 LF 源码构造参考行范围，末尾恒有哨兵行以覆盖空文件与末尾换行。
fn reference_line_ranges(text: &str) -> Vec<Range<u64>> {
    let mut ranges = Vec::new();
    let mut start = 0_u64;
    for (offset, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            ranges.push(start..(offset as u64 + 1));
            start = offset as u64 + 1;
        }
    }
    ranges.push(start..text.len() as u64);
    ranges
}

/// 偏移的行号等于该偏移之前的换行数量，文件尾偏移落在最后一行。
fn reference_line_for_offset(text: &str, offset: u64) -> Option<u64> {
    let offset = usize::try_from(offset).ok()?;
    if offset > text.len() {
        return None;
    }
    Some(
        text.as_bytes()[..offset]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count() as u64,
    )
}

/// 参考实现直接扫描字节统计七类结构符号，作为增量计数的真值。
fn reference_structural_units(text: &str) -> u64 {
    text.bytes()
        .filter(|byte| matches!(*byte, b'|' | b',' | b'\t' | b'{' | b'}' | b'[' | b']'))
        .count() as u64
}

/// 逐项核对正文、结构统计、行范围与全部字节偏移的行号映射。
fn assert_document_matches_reference(document: &SourceDocument, expected: &str) {
    assert_eq!(document.text(), expected);
    assert_eq!(
        document.structural_units(),
        reference_structural_units(expected)
    );
    let ranges = reference_line_ranges(expected);
    assert_eq!(document.line_count(), ranges.len() as u64);
    for (line, range) in ranges.iter().enumerate() {
        assert_eq!(document.line_range(line as u64), Some(range.clone()));
    }
    assert_eq!(document.line_range(ranges.len() as u64), None);
    for offset in 0..=expected.len() as u64 + 1 {
        assert_eq!(
            document.line_for_offset(offset),
            reference_line_for_offset(expected, offset),
            "offset {offset} mismatch for {expected:?}"
        );
    }
}

/// 多编辑事务必须增删结构计数与行范围，撤销重做恢复同一快照令牌与内容。
#[test]
fn line_index_and_structural_units_follow_multi_edit_history() {
    let mut document = SourceDocument::new("甲🙂|,{}\t[]\r\na\n");
    let mut expected = String::from("甲🙂|,{}\t[]\na\n");
    let initial: ResidentSnapshot = document.snapshot();
    assert_document_matches_reference(&document, &expected);

    let transaction = ResidentTransaction::new(
        Revision::INITIAL,
        vec![
            TextEdit::new(0..3, "表[p]"),
            TextEdit::new(13..14, "\n尾,b\n"),
        ],
    );
    document
        .apply_transaction(transaction)
        .expect("multi edit transaction");
    expected.replace_range(13..14, "\n尾,b\n");
    expected.replace_range(0..3, "表[p]");
    assert_document_matches_reference(&document, &expected);
    assert!(!document.content_matches_snapshot(&initial));

    let edited: ResidentSnapshot = document.snapshot();
    assert!(document.undo().expect("undo").is_some());
    assert_document_matches_reference(&document, "甲🙂|,{}\t[]\na\n");
    assert!(document.content_matches_snapshot(&initial));
    assert!(document.redo().expect("redo").is_some());
    assert_document_matches_reference(&document, &expected);
    assert!(document.content_matches_snapshot(&edited));
}

/// 编辑分叉后重新收敛到基线内容时，状态令牌不同但轻量指标相同仍需精确比较。
#[test]
fn convergent_edit_matches_snapshot_through_exact_fallback() {
    let mut document = SourceDocument::new("alpha beta");
    let initial = document.snapshot();
    document
        .apply_transaction(ResidentTransaction::new(
            Revision::INITIAL,
            vec![TextEdit::new(0..5, "X")],
        ))
        .expect("diverge");
    assert!(!document.content_matches_snapshot(&initial));
    document
        .apply_transaction(ResidentTransaction::new(
            document.revision(),
            vec![TextEdit::new(0..1, "alpha")],
        ))
        .expect("converge");
    assert_eq!(document.text(), "alpha beta");
    assert!(document.content_matches_snapshot(&initial));
}

/// 状态令牌不同但长度、结构计数与轻量校验和碰巧相同时，仍必须逐字节确认不相等。
#[test]
fn lightweight_metrics_collision_falls_back_to_exact_comparison() {
    let mut document = SourceDocument::new("ab");
    let initial = document.snapshot();
    document
        .apply_transaction(ResidentTransaction::new(
            Revision::INITIAL,
            vec![TextEdit::new(0..2, "ba")],
        ))
        .expect("permutation edit");
    assert_eq!(document.structural_units(), 0);
    assert!(!document.content_matches_snapshot(&initial));
    document
        .apply_transaction(ResidentTransaction::new(
            document.revision(),
            vec![TextEdit::new(0..2, "ab")],
        ))
        .expect("restore content");
    assert!(document.content_matches_snapshot(&initial));
}

/// 格式事务只改变换行映射，不应改变行范围、结构计数或正文快照相等性。
#[test]
fn format_transactions_preserve_line_metrics_and_content_snapshot() {
    let mut document = SourceDocument::new("\u{feff}a\r\nb\r\n");
    let initial = document.snapshot();
    let format = document.source_format();
    assert_document_matches_reference(&document, "a\nb\n");

    assert!(
        document
            .restore_source_format_transaction(format)
            .expect("same format")
            .is_none()
    );
    let normalized = document
        .normalize_line_endings(gmark_document::LineEnding::Lf)
        .expect("normalize")
        .expect("changed");
    assert_eq!(normalized.revision().get(), 1);
    assert_eq!(document.serialized_bytes(), b"\xef\xbb\xbfa\nb\n");
    assert_document_matches_reference(&document, "a\nb\n");
    assert!(document.content_matches_snapshot(&initial));

    assert!(document.undo().expect("undo normalize").is_some());
    assert_eq!(document.serialized_bytes(), b"\xef\xbb\xbfa\r\nb\r\n");
    assert_document_matches_reference(&document, "a\nb\n");
    assert!(document.redo().expect("redo normalize").is_some());
    assert_eq!(document.serialized_bytes(), b"\xef\xbb\xbfa\nb\n");
}

/// 确定性随机编辑对照独立字符串模型，同时覆盖历史分支与指标重算。
#[test]
fn randomized_source_edits_match_reference_line_and_metrics_model() {
    const ALPHABET: &[&str] = &[
        "",
        "x",
        "中",
        "🙂",
        "e\u{0301}",
        "\n",
        "|,{}\t[]",
        "a\nb",
        " ",
    ];
    let mut state = 0x6a09_e667_f3bc_c908_u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut document = SourceDocument::new("alpha|beta\n中🙂\n");
    let mut expected = document.text();
    let mut undo = Vec::new();
    let mut redo = Vec::new();
    assert_document_matches_reference(&document, &expected);

    for _ in 0..80 {
        let operation = (next() as usize) % 10;
        if operation < 6 {
            let mut boundaries: Vec<usize> =
                expected.char_indices().map(|(index, _)| index).collect();
            boundaries.push(expected.len());
            let start_index = (next() as usize) % boundaries.len();
            let end_index = start_index + (next() as usize) % (boundaries.len() - start_index);
            let replacement = ALPHABET[(next() as usize) % ALPHABET.len()];
            let start = boundaries[start_index];
            let end = boundaries[end_index];
            let transaction = ResidentTransaction::new(
                document.revision(),
                vec![TextEdit::new(start..end, replacement)],
            );
            document
                .apply_transaction(transaction)
                .expect("random source edit");
            undo.push(expected.clone());
            redo.clear();
            expected.replace_range(start..end, replacement);
        } else if operation < 8 {
            if let Some(previous) = undo.pop() {
                redo.push(std::mem::replace(&mut expected, previous));
                assert!(document.undo().expect("random undo").is_some());
            } else {
                assert!(document.undo().expect("empty undo").is_none());
            }
        } else if let Some(next_text) = redo.pop() {
            undo.push(std::mem::replace(&mut expected, next_text));
            assert!(document.redo().expect("random redo").is_some());
        } else {
            assert!(document.redo().expect("empty redo").is_none());
        }
        assert_document_matches_reference(&document, &expected);
    }
}
