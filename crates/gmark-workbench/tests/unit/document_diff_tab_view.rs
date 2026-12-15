// @author kongweiguang

use super::*;
use crate::document_diff::{BlockChoice, DiffBlockKind};
use std::ops::Range;

/// 粘贴行尾归一必须把 CRLF/孤立 CR 都折成 LF，且不改变普通文本。
#[test]
fn normalize_pasted_newlines_folds_crlf_and_cr() {
    assert_eq!(normalize_pasted_newlines("a\r\nb\rc\nd"), "a\nb\nc\nd");
    assert_eq!(normalize_pasted_newlines("plain"), "plain");
}

/// 选区夹取必须落在合法 UTF-8 边界且保持起点不大于终点。
#[test]
fn clamp_selection_respects_utf8_boundaries() {
    let text = "你a";
    assert_eq!(clamp_selection(text, 1..2), 0..0);
    assert_eq!(clamp_selection(text, 0..4), 0..4);
    assert_eq!(clamp_caret(text, 2), 0);
}

/// 行切分保留中间空行、去掉末尾换行哨兵；截断始终落在字符边界。
#[test]
fn render_line_and_truncate_helpers_are_utf8_safe() {
    assert_eq!(split_render_lines("a\n\nb\n"), vec!["a", "", "b"]);
    assert_eq!(split_render_lines(""), vec![""]);
    let (cut, truncated) = truncate_preview("你好世界", 4);
    assert!(truncated);
    assert_eq!(cut, "你");
}

/// 宽窗源行切分必须保留末尾换行空行并与 `SourceLine` 行号一致；
/// 偏移到硬行映射需正确处理中文和末尾空行。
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

/// 磁盘行号映射按块行范围覆盖对应行，供宽窗左列显示 `-` 与语义色。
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
