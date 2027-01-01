// @author kongweiguang

use super::*;
use crate::document_diff::{BlockChoice, DiffBlockKind};
use std::ops::Range;

/// Paste line-ending normalization must fold both CRLF and lone CR into LF without changing ordinary text.
#[test]
fn normalize_pasted_newlines_folds_crlf_and_cr() {
    assert_eq!(normalize_pasted_newlines("a\r\nb\rc\nd"), "a\nb\nc\nd");
    assert_eq!(normalize_pasted_newlines("plain"), "plain");
}

/// Selection clamping must land on valid UTF-8 boundaries and keep the start no greater than the end.
#[test]
fn clamp_selection_respects_utf8_boundaries() {
    let text = "你a";
    assert_eq!(clamp_selection(text, 1..2), 0..0);
    assert_eq!(clamp_selection(text, 0..4), 0..4);
    assert_eq!(clamp_caret(text, 2), 0);
}

/// Line splitting preserves interior empty lines and drops the trailing newline sentinel; truncation always lands on character boundaries.
#[test]
fn render_line_and_truncate_helpers_are_utf8_safe() {
    assert_eq!(split_render_lines("a\n\nb\n"), vec!["a", "", "b"]);
    assert_eq!(split_render_lines(""), vec![""]);
    let (cut, truncated) = truncate_preview("你好世界", 4);
    assert!(truncated);
    assert_eq!(cut, "你");
}

/// Wide-pane source line splitting must preserve trailing-newline empty lines and stay consistent with `SourceLine` line numbers;
/// offset-to-hard-line mapping must handle CJK text and trailing empty lines correctly.
#[test]
fn display_lines_match_source_line_ranges_and_offsets() {
    assert_eq!(display_source_lines("a\n\nb\n"), vec!["a", "", "b", ""]);
    assert_eq!(display_source_lines(""), vec![""]);
    assert_eq!(display_line_starts("a\nb\n"), vec![0, 2, 4]);
    assert_eq!(line_index_at_offset("a\nb\n", 0), 0);
    assert_eq!(line_index_at_offset("a\nb\n", 2), 1);
    assert_eq!(line_index_at_offset("你\n好", 4), 1);
    assert_eq!(line_index_at_offset("short", 99), 0);
    assert!(diff_row_height(12.0) >= 20.0);
}

/// Disk line-number mapping covers the rows in each block's line range, feeding the wide-pane left column with `-` and semantic colors.
#[test]
fn disk_line_map_covers_block_line_ranges() {
    let block = |index: usize, lines: Range<usize>| ConflictDiffBlockState {
        index,
        kind: DiffBlockKind::Modified,
        old_range: 0..0,
        new_range: 0..0,
        old_lines: lines.clone(),
        new_lines: lines,
        old_text: String::new(),
        disk_text: String::new(),
        draft_range: Some(0..0),
        choice: Some(BlockChoice::KeepLocal),
        manually_edited: false,
    };
    let blocks = vec![block(0, 1..2), block(1, 4..6)];
    let map = disk_line_block_map(&blocks);
    assert_eq!(map.get(&1), Some(&0));
    assert!(!map.contains_key(&2));
    assert_eq!(map.get(&4), Some(&1));
    assert_eq!(map.get(&5), Some(&1));
}
