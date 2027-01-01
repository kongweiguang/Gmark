// @author kongweiguang

//! Reference-implementation regression for Resident line indexing, structural statistics, the dirty fast path, and history.

use std::ops::Range;
use std::path::PathBuf;

use gmark_document::DocumentSnapshot;
use gmark_document_core::{DocumentRevision, SourceEdit, TextEncoding, Transaction, TypingGroupId};
use gmark_document_runtime::ResidentDocument;
use gmark_paged_document::{FileIdentity, FileSource};

/// Builds a stable file identity for reference tests that never touch disk.
fn source_identity(text: &str) -> FileIdentity {
    FileIdentity {
        path: PathBuf::from("resident-reference.txt"),
        len: text.len() as u64,
        modified_nanos: None,
        os_file_id: None,
    }
}

/// Computes reference line ranges over the LF-normalized source text, keeping the sentinel lines for empty files and trailing newlines.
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

/// The line number after an offset equals the newline count before that offset; the end-of-file offset belongs to the last line.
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

/// The reference implementation counts the seven structural symbol kinds per byte as ground truth for incremental counting.
fn reference_structural_units(text: &str) -> u64 {
    text.bytes()
        .filter(|byte| matches!(*byte, b'|' | b',' | b'\t' | b'{' | b'}' | b'[' | b']'))
        .count() as u64
}

/// Uniformly compares the Resident text, metrics, line ranges, line numbers for all offsets, and whole-range reads.
fn assert_matches_reference(document: &ResidentDocument, expected: &str) {
    assert_eq!(document.source_document().text(), expected);
    assert_eq!(document.len(), expected.len() as u64);
    assert_eq!(document.is_empty(), expected.is_empty());
    assert_eq!(
        document.structural_units(),
        reference_structural_units(expected)
    );
    let ranges = reference_line_ranges(expected);
    assert_eq!(document.line_count(), ranges.len() as u64);
    for (line, range) in ranges.iter().enumerate() {
        assert_eq!(
            document.line_range(line as u64),
            Some(range.clone()),
            "line range mismatch at line {line} for {expected:?}"
        );
    }
    assert_eq!(document.line_range(ranges.len() as u64), None);
    for offset in 0..=expected.len() as u64 + 1 {
        assert_eq!(
            document.line_for_offset(offset),
            reference_line_for_offset(expected, offset),
            "line for offset mismatch at {offset} for {expected:?}"
        );
    }
    assert_eq!(
        document
            .read_range(0..document.len())
            .expect("read full range"),
        expected.as_bytes()
    );
}

/// Deterministic xorshift, avoiding external randomness dependencies in tests and keeping failures reproducible.
struct TestRng(u64);

impl TestRng {
    /// xorshift64 produces a deterministic pseudo-random sequence, keeping randomized regression reproducible.
    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }

    /// Maps a bounded random number into `[0, upper)`; an empty set returns 0 to avoid division by zero.
    fn index(&mut self, upper: usize) -> usize {
        if upper == 0 {
            0
        } else {
            (self.next() as usize) % upper
        }
    }
}

/// Collects UTF-8 character boundaries including the end of file, so generated transaction ranges are valid.
fn char_boundaries(text: &str) -> Vec<usize> {
    let mut boundaries: Vec<usize> = text.char_indices().map(|(index, _)| index).collect();
    boundaries.push(text.len());
    boundaries
}

/// Updates the reference text using the library's reverse-order application rule, and syncs the reference undo/redo stacks.
fn push_reference_edit(
    expected: &mut String,
    undo: &mut Vec<String>,
    redo: &mut Vec<String>,
    edits: Vec<SourceEdit>,
) {
    undo.push(expected.clone());
    redo.clear();
    for edit in edits.iter().rev() {
        let start = usize::try_from(edit.range.start).expect("start fits usize");
        let end = usize::try_from(edit.range.end).expect("end fits usize");
        expected.replace_range(start..end, edit.replacement.as_ref());
    }
}

/// Generates up to three ascending, non-overlapping random UTF-8 edits, covering empty insertions and deletions.
fn apply_random_edit(
    rng: &mut TestRng,
    expected: &mut String,
    undo: &mut Vec<String>,
    redo: &mut Vec<String>,
) -> Vec<SourceEdit> {
    const REPLACEMENTS: &[&str] = &[
        "",
        "x",
        "中",
        "🙂",
        "e\u{0301}",
        "\n",
        "|,{}\t[]",
        "a\nb",
        "🙂中\n",
        "|",
        " ",
    ];
    let boundaries = char_boundaries(expected);
    let edit_count = 1 + rng.index(3);
    let mut edits = Vec::new();
    let mut minimum_index = 0_usize;
    for _ in 0..edit_count {
        if minimum_index >= boundaries.len() {
            break;
        }
        let start_index = minimum_index + rng.index(boundaries.len().saturating_sub(minimum_index));
        let end_index = start_index + rng.index(boundaries.len().saturating_sub(start_index));
        let replacement = REPLACEMENTS[rng.index(REPLACEMENTS.len())];
        edits.push(SourceEdit::new(
            boundaries[start_index] as u64..boundaries[end_index] as u64,
            replacement,
        ));
        minimum_index = if end_index == start_index {
            end_index.saturating_add(1)
        } else {
            end_index
        };
    }
    if edits.is_empty() {
        edits.push(SourceEdit::new(0..0, "x"));
    }
    push_reference_edit(expected, undo, redo, edits.clone());
    edits
}

/// Empty files, trailing newlines, CRLF normalization, Chinese, combining characters, and Emoji must all match the reference implementation.
#[test]
fn edge_case_lines_and_offsets_match_reference() {
    let cases = [
        "",
        "\n",
        "a",
        "a\n",
        "a\r\nb\rc\n",
        "甲🙂e\u{0301}\n|,{}\t[]\n",
        "\n\n尾\n",
    ];
    for case in cases {
        let normalized = gmark_document::SourceDocument::new(case).text();
        let document = ResidentDocument::new(
            case,
            TextEncoding::Utf8 { bom: false },
            source_identity(case),
        );
        assert_eq!(document.source_document().text(), normalized);
        assert_matches_reference(&document, &normalized);
        assert!(document.is_pristine());
    }
}

/// Pins the legacy API boundary: offsets inside UTF-8 characters still count by newline, and the trailing-newline offset belongs to the final empty line.
#[test]
fn line_offsets_cover_inside_utf8_chars_and_trailing_empty_line() {
    let mut document = ResidentDocument::new(
        "甲🙂\n",
        TextEncoding::Utf8 { bom: false },
        source_identity("甲🙂\n"),
    );
    assert_eq!(document.line_count(), 2);
    assert_eq!(document.line_range(0), Some(0..8));
    assert_eq!(document.line_range(1), Some(8..8));
    for offset in [0, 1, 2, 3, 4, 5, 6, 7] {
        assert_eq!(document.line_for_offset(offset), Some(0));
    }
    assert_eq!(document.line_for_offset(8), Some(1));
    assert_eq!(document.line_for_offset(9), None);
    assert!(!document.undo());

    document
        .replace_text(8..8, "尾")
        .expect("append after trailing newline");
    assert_eq!(document.line_count(), 2);
    assert_eq!(document.line_for_offset(11), Some(1));
    assert_eq!(document.line_range(1), Some(8..11));
    assert!(document.undo());
    assert_eq!(document.line_count(), 2);
    assert_eq!(document.line_range(1), Some(8..8));
    assert_eq!(document.line_for_offset(8), Some(1));

    let empty = ResidentDocument::new("", TextEncoding::Utf8 { bom: false }, source_identity(""));
    assert_eq!(empty.line_count(), 1);
    assert_eq!(empty.line_range(0), Some(0..0));
    assert_eq!(empty.line_for_offset(0), Some(0));
    assert_eq!(empty.line_for_offset(1), None);
}

/// A replacement with no actual byte change preserves pristine semantics, and undo/redo does not corrupt the baseline state token either.
#[test]
fn no_op_edit_keeps_dirty_history_and_baseline_consistent() {
    let mut document = ResidentDocument::new(
        "a|b",
        TextEncoding::Utf8 { bom: false },
        source_identity("a|b"),
    );
    let baseline = document.source_document().snapshot();
    document.replace_text(0..1, "a").expect("no-op replacement");
    assert!(document.is_pristine());
    assert!(
        document
            .source_document()
            .content_matches_snapshot(&baseline)
    );
    assert!(document.undo());
    assert!(document.is_pristine());
    assert!(
        document
            .source_document()
            .content_matches_snapshot(&baseline)
    );
    assert!(document.redo());
    assert!(document.is_pristine());
    assert!(
        document
            .source_document()
            .content_matches_snapshot(&baseline)
    );

    document
        .replace_text(0..3, "b|a")
        .expect("same metrics but different bytes");
    assert!(!document.is_pristine());
    assert!(
        !document
            .source_document()
            .content_matches_snapshot(&baseline)
    );
    assert!(document.undo());
    assert!(document.is_pristine());
}

/// After editing very long lines and multi-byte characters, Rope row/column and structural statistics remain exact.
#[test]
fn long_line_and_emoji_edits_keep_index_and_statistics_exact() {
    let mut original = "p".repeat(40_000);
    original.push_str("|,{}\t[]");
    original.push_str(&"q".repeat(40_000));
    original.push('\n');
    original.push_str("尾🙂e\u{0301}");
    let mut document = ResidentDocument::new(
        &original,
        TextEncoding::Utf8 { bom: false },
        source_identity(&original),
    );
    assert_matches_reference(&document, &original);
    let insert_at = 40_000_u64;
    document
        .replace_text(insert_at..insert_at, "\n表中")
        .expect("middle line edit");
    let expected = {
        let mut expected = original.clone();
        expected.replace_range(insert_at as usize..insert_at as usize, "\n表中");
        expected
    };
    assert_eq!(document.line_count(), 3);
    assert_matches_reference(&document, &expected);
    assert!(!document.is_pristine());
    assert!(document.undo());
    assert_matches_reference(&document, &original);
    assert!(document.is_pristine());
    assert!(document.redo());
    assert_matches_reference(&document, &expected);
}

/// A continuous typing group forms a single undo; undo/redo restores both the line index and structural counts.
#[test]
fn typing_group_metrics_and_single_undo_redo() {
    let mut document = ResidentDocument::new(
        "a|b",
        TextEncoding::Utf8 { bom: false },
        source_identity("a|b"),
    );
    let group_id = TypingGroupId::new();
    document
        .apply_typing_transaction(
            &Transaction::new(DocumentRevision(0), vec![SourceEdit::new(0..1, "甲")]),
            group_id,
        )
        .expect("replace selection");
    document
        .apply_typing_transaction(
            &Transaction::new(DocumentRevision(1), vec![SourceEdit::new(3..3, "🙂")]),
            group_id,
        )
        .expect("adjacent typing");
    assert_matches_reference(&document, "甲🙂|b");
    assert!(document.undo());
    assert_matches_reference(&document, "a|b");
    assert!(document.is_pristine());
    assert!(document.redo());
    assert_matches_reference(&document, "甲🙂|b");
}

/// The saved snapshot baseline keeps exact dirty semantics under undo-to-clean, redo-to-dirty, and reconvergent edits.
#[test]
fn dirty_fast_path_tracks_snapshot_undo_redo_and_reconvergent_edits() {
    let mut document = ResidentDocument::new(
        "alpha",
        TextEncoding::Utf8 { bom: false },
        source_identity("alpha"),
    );
    let initial_snapshot: DocumentSnapshot = document.source_document().snapshot();
    document.mark_persisted_snapshot(initial_snapshot.clone());
    assert!(document.is_pristine());

    document.replace_text(5..5, " beta").expect("first insert");
    assert!(!document.is_pristine());
    assert!(document.undo());
    assert!(document.is_pristine());
    assert!(document.redo());
    assert!(!document.is_pristine());

    document.mark_persisted();
    assert!(document.is_pristine());
    let saved_snapshot: DocumentSnapshot = document.source_document().snapshot();
    document.replace_text(0..5, "X").expect("replace prefix");
    assert!(!document.is_pristine());
    assert!(document.undo());
    assert!(document.is_pristine());
    assert!(document.redo());
    assert!(!document.is_pristine());

    document
        .replace_text(0..1, "alpha")
        .expect("reconvergent edit");
    assert_eq!(document.source_document().text(), "alpha beta");
    assert!(document.is_pristine());

    document.mark_persisted_snapshot(saved_snapshot);
    document
        .replace_text(10..10, " gamma")
        .expect("second insert");
    assert!(!document.is_pristine());
    document.mark_persisted_text("alpha beta");
    assert!(!document.is_pristine());
    assert!(document.undo());
    assert!(document.is_pristine());

    document
        .apply_transaction(&Transaction::new(
            DocumentRevision(document.revision()),
            vec![SourceEdit::new(0..1, "Ω")],
        ))
        .expect("replace first char");
    assert!(!document.is_pristine());
    assert!(document.undo());
    assert!(document.is_pristine());
}

/// Stale and overlapping transactions must fail atomically without polluting metrics, dirty state, or undoable history.
#[test]
fn invalid_and_stale_transactions_leave_metrics_and_history_untouched() {
    let mut document = ResidentDocument::new(
        "a|b\nc,d",
        TextEncoding::Utf8 { bom: false },
        source_identity("a|b\nc,d"),
    );
    let before = document.source_document().text();
    let before_lines = document.line_count();
    let before_units = document.structural_units();
    assert!(
        document
            .apply_transaction(&Transaction::new(
                DocumentRevision(99),
                vec![SourceEdit::new(0..1, "x")],
            ))
            .is_err()
    );
    assert_eq!(document.source_document().text(), before);
    assert_eq!(document.line_count(), before_lines);
    assert_eq!(document.structural_units(), before_units);
    assert!(document.is_pristine());

    assert!(
        document
            .apply_transaction(&Transaction::new(
                DocumentRevision(document.revision()),
                vec![SourceEdit::new(2..5, "x"), SourceEdit::new(4..6, "y")],
            ))
            .is_err()
    );
    assert_eq!(document.source_document().text(), before);
    assert_eq!(document.line_count(), before_lines);
    assert_eq!(document.structural_units(), before_units);
    assert!(!document.undo());
}

/// An external append reload rebuilds metrics and the baseline from the new authoritative text, and clears the old session history.
#[test]
fn external_append_rebuilds_from_authoritative_text_and_resets_history() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("append.txt");
    std::fs::write(&path, "a|b\r\nc").expect("write initial");
    let initial_source = FileSource::open(&path).expect("open initial");
    let initial_identity = initial_source.identity().expect("initial identity");
    let mut document = ResidentDocument::new(
        "a|b\r\nc",
        TextEncoding::Utf8 { bom: false },
        initial_identity,
    );
    document
        .replace_text(0..1, "X")
        .expect("dirty before append");
    assert!(!document.is_pristine());

    std::fs::write(&path, "a|b\r\nc,d[e]\r\n").expect("write appended");
    let appended_source = FileSource::open(&path).expect("open appended");
    document
        .accept_external_append(appended_source)
        .expect("accept append");
    assert_matches_reference(&document, "a|b\nc,d[e]\n");
    assert!(document.is_pristine());
    assert!(!document.undo());
    assert_eq!(
        document.encoded_bytes().expect("encoded bytes"),
        b"a|b\r\nc,d[e]\r\n"
    );
}

/// Randomly mixes transactions, replacements, undo/redo, and baseline switches, comparing every state against the reference implementation.
#[test]
fn randomized_edits_history_lines_and_dirty_match_reference() {
    let initial_cases = ["alpha\nbeta\n", "甲🙂|b\n尾", "", "a|b,c\td\r\n{e}[f]\n"];
    for (case_index, initial_raw) in initial_cases.into_iter().enumerate() {
        let mut rng = TestRng(0x9e37_79b9_7f4a_7c15 ^ (case_index as u64 + 1));
        let mut document = ResidentDocument::new(
            initial_raw,
            TextEncoding::Utf8 { bom: false },
            source_identity(initial_raw),
        );
        let mut expected = document.source_document().text();
        let mut persisted = expected.clone();
        let mut undo: Vec<String> = Vec::new();
        let mut redo: Vec<String> = Vec::new();
        let mut baseline_snapshots: Vec<(String, DocumentSnapshot)> =
            vec![(expected.clone(), document.source_document().snapshot())];

        assert!(document.is_pristine());
        assert_matches_reference(&document, &expected);

        for step in 0..120 {
            let operation = rng.index(12);
            match operation {
                0..=5 => {
                    let edits = apply_random_edit(&mut rng, &mut expected, &mut undo, &mut redo);
                    let transaction =
                        Transaction::new(DocumentRevision(document.revision()), edits);
                    document
                        .apply_transaction(&transaction)
                        .expect("random transaction");
                }
                6 => {
                    let expected_undo = undo.pop();
                    if let Some(previous) = expected_undo {
                        redo.push(std::mem::replace(&mut expected, previous));
                        assert!(document.undo());
                    } else {
                        assert!(!document.undo());
                    }
                }
                7 => {
                    let expected_redo = redo.pop();
                    if let Some(next) = expected_redo {
                        undo.push(std::mem::replace(&mut expected, next));
                        assert!(document.redo());
                    } else {
                        assert!(!document.redo());
                    }
                }
                8 => {
                    let boundaries = char_boundaries(&expected);
                    let start_index = rng.index(boundaries.len());
                    let end_index =
                        start_index + rng.index(boundaries.len().saturating_sub(start_index));
                    let replacement = if rng.index(2) == 0 { "" } else { "表|\n" };
                    let start = boundaries[start_index];
                    let end = boundaries[end_index];
                    let edit = SourceEdit::new(start as u64..end as u64, replacement);
                    push_reference_edit(&mut expected, &mut undo, &mut redo, vec![edit]);
                    document
                        .replace_text(start as u64..end as u64, replacement)
                        .expect("random replace_text");
                }
                9 => {
                    document.mark_persisted();
                    persisted = expected.clone();
                    baseline_snapshots
                        .push((expected.clone(), document.source_document().snapshot()));
                    if baseline_snapshots.len() > 6 {
                        baseline_snapshots.remove(0);
                    }
                }
                10 => {
                    let baseline_index = rng.index(baseline_snapshots.len());
                    let (baseline_text, snapshot) = &baseline_snapshots[baseline_index];
                    document.mark_persisted_snapshot(snapshot.clone());
                    persisted = baseline_text.clone();
                }
                _ => {
                    let candidate = match rng.index(4) {
                        0 => expected.clone(),
                        1 => persisted.clone(),
                        2 => undo.last().cloned().unwrap_or_else(|| expected.clone()),
                        _ => "not-the-document-🙂".to_owned(),
                    };
                    document.mark_persisted_text(candidate.as_str());
                    persisted = candidate;
                }
            }

            assert_matches_reference(&document, &expected);
            assert_eq!(
                document.is_pristine(),
                expected == persisted,
                "pristine mismatch at case {case_index} step {step}"
            );
        }
    }
}

/// The continuous paragraph-input path verifies that line count, structural counts, and end-of-file line numbers stay stable, without a full line rebuild.
#[test]
fn rapid_paragraph_input_keeps_small_constant_line_and_unit_deltas() {
    let mut document = ResidentDocument::new(
        "head\n",
        TextEncoding::Utf8 { bom: false },
        source_identity("head\n"),
    );
    let mut expected = String::from("head\n");
    let mut special_steps = 0_u64;
    for step in 0..2_000_u64 {
        let revision = document.revision();
        let insertion = if step % 17 == 0 {
            special_steps += 1;
            "|\n"
        } else {
            "a"
        };
        let end = document.len();
        document
            .apply_transaction(&Transaction::new(
                DocumentRevision(revision),
                vec![SourceEdit::new(end..end, insertion)],
            ))
            .expect("append paragraph input");
        expected.push_str(insertion);
    }
    assert_eq!(special_steps, 118);
    assert_matches_reference(&document, &expected);
    assert!(!document.is_pristine());
    assert_eq!(document.line_count(), 120);
    assert_eq!(document.structural_units(), special_steps);
    let end = document.len();
    assert_eq!(
        document.line_for_offset(end),
        Some(document.line_count() - 1)
    );
    assert_eq!(
        document.line_range(document.line_count() - 1),
        reference_line_ranges(&expected).last().cloned()
    );
}
