// @author kongweiguang

//! `TextInput` and `SourceLine` share the same logic for calculating pure selection areas, analyzing deletion intervals, restoring IME settings, and constructing preedit runs.
//!
//! Concentrate and converge the duplicate branches that were originally maintained separately by
//! both sides, to avoid further behavioral drift in the handling of UTF-8 boundary constraints,
//! reverse selection expansion, and IME pre-edited underline styles.

use std::ops::Range;

use gpui::{Hsla, TextRun, UnderlineStyle, px};

use super::ime::{ImeOriginalSelection, clamp_ime_range};
use crate::text_editing::{
    next_grapheme_boundary, next_word_boundary, previous_grapheme_boundary, previous_word_boundary,
};

/// The direction and granularity of the text deletion operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeleteDirection {
    BackwardGrapheme,
    ForwardGrapheme,
    BackwardWord,
    ForwardWord,
}

/// Calculate the range of UTF-8 bytes that need to be deleted based on the current selection and direction (deleting the entire selection is preferred if there is a non-empty selection).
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

/// Calculate the `(normalized_range, reversed)` after the caret moves or the selection expands (always aligned with the boundary of the safe character/glyph cluster).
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

/// After canceling the IME, the originally saved selection is safely constrained back to the current text boundary.
#[must_use]
pub(super) fn restore_ime_selection(
    text: &str,
    original: ImeOriginalSelection,
) -> (Range<usize>, bool) {
    let range = clamp_ime_range(text, original.range);
    let reversed = original.reversed && !range.is_empty();
    (range, reversed)
}

/// Split the base `TextRun` into a list of items with soft backgrounds and underlines, using the optional IME `marked_range`.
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
