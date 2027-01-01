// @author kongweiguang

//! `TextInput` 与 `SourceLine` 共享的纯选区计算、删除区间解析、IME 恢复与 preedit run 构建逻辑。
//!
//! 集中收敛两边原本各自维护的重复分支，避免两套编辑原语在 UTF-8 边界钳制、反向选区延展与
//! IME 预编辑下划线样式上再次发生行为漂移。

use std::ops::Range;

use gpui::{Hsla, TextRun, UnderlineStyle, px};

use super::ime::{ImeOriginalSelection, clamp_ime_range};
use crate::text_editing::{
    next_grapheme_boundary, next_word_boundary, previous_grapheme_boundary, previous_word_boundary,
};

/// 文本删除动作的方向与粒度。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeleteDirection {
    BackwardGrapheme,
    ForwardGrapheme,
    BackwardWord,
    ForwardWord,
}

/// 根据当前选区与方向计算需要删除的 UTF-8 字节区间（非空选区优先删除选区本身）。
#[must_use]
pub(super) fn resolve_delete_range(
    text: &str,
    selected_range: &Range<usize>,
    cursor_offset: usize,
    direction: DeleteDirection,
) -> Range<usize> {
    if !selected_range.is_empty() {
        return selected_range.clone();
    }
    match direction {
        DeleteDirection::BackwardGrapheme => {
            previous_grapheme_boundary(text, cursor_offset)..cursor_offset
        }
        DeleteDirection::ForwardGrapheme => {
            cursor_offset..next_grapheme_boundary(text, cursor_offset)
        }
        DeleteDirection::BackwardWord => previous_word_boundary(text, cursor_offset)..cursor_offset,
        DeleteDirection::ForwardWord => cursor_offset..next_word_boundary(text, cursor_offset),
    }
}

/// 计算光标移动或扩展选区后的 `(normalized_range, reversed)`（始终对齐安全字符/字形簇边界）。
#[must_use]
pub(super) fn compute_cursor_move(
    text: &str,
    current_range: &Range<usize>,
    current_reversed: bool,
    offset: usize,
    extend: bool,
) -> (Range<usize>, bool) {
    let target = clamp_ime_range(text, offset..offset).start;
    if !extend {
        return (target..target, false);
    }
    let anchor = if current_reversed {
        current_range.end
    } else {
        current_range.start
    };
    if target < anchor {
        (target..anchor, true)
    } else {
        (anchor..target, false)
    }
}

/// 将 IME 取消后保存的原始选区安全钳制回当前文本边界。
#[must_use]
pub(super) fn restore_ime_selection(
    text: &str,
    original: ImeOriginalSelection,
) -> (Range<usize>, bool) {
    let range = clamp_ime_range(text, original.range);
    let reversed = original.reversed && !range.is_empty();
    (range, reversed)
}

/// 将基础 `TextRun` 按可选的 IME `marked_range` 拆分为带柔和底纹与下划线的 run 列表。
#[must_use]
pub(super) fn build_ime_marked_runs(
    display_len: usize,
    base_run: TextRun,
    marked_range: Option<Range<usize>>,
    preedit_accent: Hsla,
) -> Vec<TextRun> {
    let Some(marked) = marked_range else {
        return vec![base_run];
    };
    let start = marked.start.min(display_len);
    let end = marked.end.min(display_len);
    if start >= end {
        return vec![base_run];
    }
    let mut runs = Vec::with_capacity(3);
    if start > 0 {
        runs.push(TextRun {
            len: start,
            ..base_run.clone()
        });
    }
    runs.push(TextRun {
        len: end - start,
        background_color: Some(preedit_accent.opacity(0.10)),
        underline: Some(UnderlineStyle {
            color: Some(preedit_accent),
            thickness: px(1.5),
            wavy: false,
        }),
        ..base_run.clone()
    });
    if display_len > end {
        runs.push(TextRun {
            len: display_len - end,
            ..base_run
        });
    }
    runs
}
