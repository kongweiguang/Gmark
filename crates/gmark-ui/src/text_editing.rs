// @author kongweiguang

//! Extended-grapheme, classified-word, and logical-line boundary helpers for UI text inputs.

use std::ops::Range;

use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// Character classification used to align double-click word selection with Zed and `gpui-kit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WordCharClass {
    /// Non-CJK alphanumeric characters and `_` (`snake_case`, `camelCase`, `foo_bar_123`).
    Identifier,
    /// Han/Kana/Hangul CJK ideographs and syllabaries segmented via Unicode word boundaries.
    CjkWord,
    /// Horizontal whitespace (`' '`, `'\t'`, and non-newline Unicode whitespace).
    Whitespace,
    /// Punctuation, operators, and symbols (`==`, `::`, `->`, `&&`, etc.).
    Punctuation,
}

/// Selection unit granularity captured when a pointer drag starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionGranularity {
    /// Standard single-click grapheme/character drag.
    Character,
    /// Double-click word-unit drag.
    Word,
    /// Triple-click logical-line drag.
    Line,
}

/// Anchor unit and granularity preserved while dragging after a multi-click.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultiClickDragState {
    /// Initial selected unit (`word_range_at` or `line_range_at`) captured on mouse-down.
    pub anchor_unit: Range<usize>,
    /// Granularity applied on every subsequent pointer move until release.
    pub granularity: SelectionGranularity,
}

/// Clamp a platform supplied byte offset before it is used to slice Rust text.
fn char_boundary_before(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// Returns `true` for Han, Kana, Hangul, and CJK radical/bopomofo script characters
/// while excluding CJK punctuation and whitespace blocks so punctuation groups separately.
fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x1100..=0x11FF
            | 0x2E80..=0x2FFF
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x3100..=0x312F
            | 0x3130..=0x318F
            | 0x31A0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7AF
            | 0xD7B0..=0xD7FF
            | 0xF900..=0xFAFF
            | 0xFF66..=0xFF9F
            | 0x20000..=0x323AF
    )
}

/// Returns `true` for LF, CR, and CRLF line-break graphemes so whitespace/punctuation runs
/// never spill across line boundaries.
fn is_newline_grapheme(grapheme: &str) -> bool {
    matches!(grapheme, "\n" | "\r" | "\r\n")
}

/// Returns `true` for emoji and pictograph grapheme clusters so they select as one atomic
/// grapheme instead of absorbing neighboring ASCII punctuation like `!` or `?`.
fn is_emoji_grapheme(grapheme: &str) -> bool {
    if grapheme.contains('\u{200D}')
        || grapheme.contains('\u{FE0F}')
        || grapheme.contains('\u{20E3}')
    {
        return true;
    }
    grapheme.chars().any(|ch| {
        matches!(
            ch as u32,
            0x23E9..=0x23FA | 0x2600..=0x27BF | 0x2B50 | 0x2B55 | 0x1F000..=0x1FAFF
        )
    })
}

/// Classifies a Unicode scalar into the four Zed/`gpui-kit`-aligned double-click word classes.
#[must_use]
pub fn classify_word_char(ch: char) -> WordCharClass {
    if ch.is_whitespace() {
        WordCharClass::Whitespace
    } else if ch.is_alphanumeric() && is_cjk_char(ch) {
        WordCharClass::CjkWord
    } else if ch.is_alphanumeric() || ch == '_' {
        WordCharClass::Identifier
    } else {
        WordCharClass::Punctuation
    }
}

/// Classifies an extended grapheme cluster for grouping; returns `None` for atomic
/// newline or emoji graphemes that must not merge with neighbors.
fn groupable_grapheme_class(grapheme: &str) -> Option<WordCharClass> {
    if is_newline_grapheme(grapheme) || is_emoji_grapheme(grapheme) {
        return None;
    }
    grapheme.chars().next().map(classify_word_char)
}

/// Expands `grapheme` left and right across adjacent graphemes sharing `class` using local
/// [`GraphemeCursor`] steps so double-clicking in long lines stays O(word length).
fn expand_grapheme_class_run(
    text: &str,
    grapheme: Range<usize>,
    class: WordCharClass,
) -> Range<usize> {
    let mut start = grapheme.start;
    let mut left_cursor = GraphemeCursor::new(start, text.len(), true);
    while let Ok(Some(prev)) = left_cursor.prev_boundary(text, 0) {
        let Some(slice) = text.get(prev..start) else {
            break;
        };
        if groupable_grapheme_class(slice) == Some(class) {
            start = prev;
        } else {
            break;
        }
    }

    let mut end = grapheme.end;
    let mut right_cursor = GraphemeCursor::new(end, text.len(), true);
    while let Ok(Some(next)) = right_cursor.next_boundary(text, 0) {
        let Some(slice) = text.get(end..next) else {
            break;
        };
        if groupable_grapheme_class(slice) == Some(class) {
            end = next;
        } else {
            break;
        }
    }

    start..end
}

/// Retain the legal boundary, and expand the areas that hit the boundary or have internal offsets provided by the platform towards the outside of the selection; local cursors avoid scanning entire paragraphs of text.
pub fn clamp_grapheme_boundary(text: &str, offset: usize, toward_end: bool) -> usize {
    let requested = offset.min(text.len());
    let offset = char_boundary_before(text, requested);
    let mut cursor = GraphemeCursor::new(offset, text.len(), true);
    let is_boundary = cursor.is_boundary(text, 0).unwrap_or(false);
    if is_boundary && (requested == offset || !toward_end) {
        return offset;
    }
    if toward_end {
        cursor
            .next_boundary(text, 0)
            .ok()
            .flatten()
            .unwrap_or(text.len())
    } else {
        cursor.prev_boundary(text, 0).ok().flatten().unwrap_or(0)
    }
}

/// Return the complete grapheme under a byte offset, treating end-of-text as
/// the preceding grapheme so a double click at the end remains useful.
pub fn grapheme_range_at(text: &str, offset: usize) -> Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    let offset = char_boundary_before(text, offset);
    if offset >= text.len() {
        let start = previous_grapheme_boundary(text, text.len());
        return start..text.len();
    }
    let start = clamp_grapheme_boundary(text, offset, false);
    let end = next_grapheme_boundary(text, start);
    start..end
}

/// Find the previous extended-grapheme boundary; carets must never split a
/// combined accent, flag, or joined emoji sequence.
pub fn previous_grapheme_boundary(text: &str, offset: usize) -> usize {
    let offset = char_boundary_before(text, offset);
    let mut cursor = GraphemeCursor::new(offset, text.len(), true);
    cursor.prev_boundary(text, 0).ok().flatten().unwrap_or(0)
}

/// Find the next extended-grapheme boundary while keeping invalid offsets
/// inside their containing cluster instead of indexing into UTF-8 bytes.
pub fn next_grapheme_boundary(text: &str, offset: usize) -> usize {
    let offset = char_boundary_before(text, offset);
    let mut cursor = GraphemeCursor::new(offset, text.len(), true);
    cursor
        .next_boundary(text, 0)
        .ok()
        .flatten()
        .unwrap_or(text.len())
}

/// Selects the classified word, CJK Unicode word, horizontal whitespace run, or operator
/// punctuation group at `offset` while keeping UTF-8 and extended-grapheme boundaries safe.
///
/// Identifiers (`alphanumeric` + `_`) group `snake_case`/`camelCase`/`foo_bar_123`;
/// CJK runs delegate to `unicode_word_indices` bounded to the CJK run so mixed Latin and
/// punctuation never bleed across boundaries; emoji and line breaks stay atomic graphemes.
#[must_use]
pub fn word_range_at(text: &str, offset: usize) -> Range<usize> {
    let grapheme = grapheme_range_at(text, offset);
    if grapheme.is_empty() {
        return grapheme;
    }
    let Some(slice) = text.get(grapheme.clone()) else {
        return grapheme;
    };
    let Some(class) = groupable_grapheme_class(slice) else {
        return grapheme;
    };

    match class {
        WordCharClass::Identifier | WordCharClass::Whitespace | WordCharClass::Punctuation => {
            expand_grapheme_class_run(text, grapheme, class)
        }
        WordCharClass::CjkWord => {
            let cjk_run = expand_grapheme_class_run(text, grapheme.clone(), WordCharClass::CjkWord);
            let Some(run_slice) = text.get(cjk_run.clone()) else {
                return grapheme;
            };
            let local_start = grapheme.start.saturating_sub(cjk_run.start);
            run_slice
                .unicode_word_indices()
                .find_map(|(start, word)| {
                    let end = start + word.len();
                    (start <= local_start && local_start < end)
                        .then_some((cjk_run.start + start)..(cjk_run.start + end))
                })
                .unwrap_or(grapheme)
        }
    }
}

/// Find the previous Unicode word start using the editor's existing movement
/// rule: skip separators and stop at the preceding word segment.
pub fn previous_word_boundary(text: &str, offset: usize) -> usize {
    let offset = char_boundary_before(text, offset);
    text.unicode_word_indices()
        .map(|(start, _)| start)
        .take_while(|start| *start < offset)
        .last()
        .unwrap_or(0)
}

/// Find the next Unicode word start using the editor's existing movement rule.
pub fn next_word_boundary(text: &str, offset: usize) -> usize {
    let offset = char_boundary_before(text, offset);
    text.unicode_word_indices()
        .map(|(start, _)| start)
        .find(|start| *start > offset)
        .unwrap_or(text.len())
}

/// Return a logical line's content range, excluding CR/LF terminators so
/// selecting or replacing a line does not accidentally consume its separator.
pub fn logical_line_range_at(text: &str, offset: usize) -> Range<usize> {
    let offset = char_boundary_before(text, offset);
    let start = logical_line_start(text, offset);
    let mut end = text[offset..]
        .find('\n')
        .map_or(text.len(), |relative| offset + relative);
    if end > start && text.as_bytes().get(end - 1) == Some(&b'\r') {
        end -= 1;
    }
    start..end
}

/// Alias for [`logical_line_range_at`] shared across pointer selection and multi-line surfaces.
#[must_use]
pub fn line_range_at(text: &str, offset: usize) -> Range<usize> {
    logical_line_range_at(text, offset)
}

/// Extends a selection from `anchor_unit` to `focus_offset` using `granularity`, returning
/// `(normalized_range, selection_reversed)`.
///
/// The anchor unit is never shrunk during multi-click drags, and both forward and reverse
/// drags keep valid UTF-8 and extended-grapheme boundaries without panicking on out-of-range offsets.
#[must_use]
pub fn extend_unit_selection(
    text: &str,
    anchor_unit: Range<usize>,
    focus_offset: usize,
    granularity: SelectionGranularity,
) -> (Range<usize>, bool) {
    let anchor_start = char_boundary_before(text, anchor_unit.start);
    let anchor_end = char_boundary_before(text, anchor_unit.end).max(anchor_start);
    let anchor = anchor_start..anchor_end;
    let focus = clamp_grapheme_boundary(text, focus_offset, false);

    match granularity {
        SelectionGranularity::Character => {
            if focus < anchor.start {
                (focus..anchor.end, true)
            } else if focus > anchor.end {
                (anchor.start..focus, false)
            } else {
                (anchor, false)
            }
        }
        SelectionGranularity::Word => {
            extend_resolved_unit(anchor, focus, word_range_at(text, focus))
        }
        SelectionGranularity::Line => {
            extend_resolved_unit(anchor, focus, line_range_at(text, focus))
        }
    }
}

/// Combines `anchor` with a resolved word/line `focus_unit` while keeping `anchor` intact.
fn extend_resolved_unit(
    anchor: Range<usize>,
    focus: usize,
    focus_unit: Range<usize>,
) -> (Range<usize>, bool) {
    if focus < anchor.start {
        let start = focus_unit.start.min(anchor.start);
        (start..anchor.end, start < anchor.end)
    } else if focus >= anchor.end && focus_unit.end > anchor.end {
        (anchor.start..focus_unit.end, false)
    } else {
        (anchor, false)
    }
}

/// Return the start of the logical line containing a UTF-8 byte offset.
pub fn logical_line_start(text: &str, offset: usize) -> usize {
    let offset = char_boundary_before(text, offset);
    text[..offset].rfind('\n').map_or(0, |newline| newline + 1)
}

/// Return the content end of the logical line containing a UTF-8 byte offset.
pub fn logical_line_end(text: &str, offset: usize) -> usize {
    logical_line_range_at(text, offset).end
}
