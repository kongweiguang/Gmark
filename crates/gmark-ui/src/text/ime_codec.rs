// @author kongweiguang

//! UTF-8 / UTF-16 offset conversion and extended-grapheme range clamping for native IME bridges.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

/// Replaces CRLF, CR, and LF line breaks with single spaces for single-line inputs.
#[must_use]
pub fn sanitize_single_line_text(text: &str) -> String {
    text.replace("\r\n", " ").replace(['\r', '\n'], " ")
}

/// Converts a UTF-8 byte offset inside `text` to its UTF-16 code-unit offset.
#[must_use]
pub fn utf8_to_utf16(text: &str, offset: usize) -> usize {
    let clamped = floor_char_boundary(text, offset);
    text[..clamped].encode_utf16().count()
}

/// Converts a UTF-16 code-unit offset inside `text` to a valid UTF-8 byte offset.
#[must_use]
pub fn utf16_to_utf8(text: &str, offset_utf16: usize) -> usize {
    let mut utf16_count = 0;
    for (byte_index, ch) in text.char_indices() {
        if utf16_count >= offset_utf16 {
            return byte_index;
        }
        utf16_count += ch.len_utf16();
    }
    text.len()
}

/// Converts a UTF-8 byte range inside `text` into a UTF-16 code-unit range.
#[must_use]
pub fn utf8_range_to_utf16(text: &str, range: &Range<usize>) -> Range<usize> {
    utf8_to_utf16(text, range.start)..utf8_to_utf16(text, range.end)
}

/// Converts a UTF-16 code-unit range inside `text` into a normalized UTF-8 byte range.
#[must_use]
pub fn utf16_range_to_utf8(text: &str, range_utf16: &Range<usize>) -> Range<usize> {
    let start = utf16_to_utf8(text, range_utf16.start);
    let end = utf16_to_utf8(text, range_utf16.end);
    start.min(end)..start.max(end)
}

/// Normalizes an incoming UTF-8 range onto extended-grapheme boundaries (`start <= end`).
#[must_use]
pub fn clamp_ime_range(text: &str, range: Range<usize>) -> Range<usize> {
    let start = range.start.min(range.end);
    let end = range.start.max(range.end);
    if start == end {
        let offset = floor_ime_grapheme_boundary(text, start);
        return offset..offset;
    }
    floor_ime_grapheme_boundary(text, start)..ceil_ime_grapheme_boundary(text, end)
}

/// Clamps endpoints onto extended-grapheme boundaries while preserving selection direction.
#[must_use]
pub fn clamp_ime_range_preserving_direction(text: &str, range: Range<usize>) -> Range<usize> {
    if range.start == range.end {
        let offset = floor_ime_grapheme_boundary(text, range.start);
        return offset..offset;
    }
    if range.start <= range.end {
        floor_ime_grapheme_boundary(text, range.start)..ceil_ime_grapheme_boundary(text, range.end)
    } else {
        ceil_ime_grapheme_boundary(text, range.start)..floor_ime_grapheme_boundary(text, range.end)
    }
}

fn floor_char_boundary(text: &str, offset: usize) -> usize {
    let mut clamped = offset.min(text.len());
    while clamped > 0 && !text.is_char_boundary(clamped) {
        clamped -= 1;
    }
    clamped
}

fn floor_ime_grapheme_boundary(text: &str, offset: usize) -> usize {
    let offset = offset.min(text.len());
    let mut boundary = 0;
    for (start, grapheme) in text.grapheme_indices(true) {
        if start >= offset {
            return start;
        }
        let end = start + grapheme.len();
        if offset < end {
            return start;
        }
        boundary = end;
    }
    boundary
}

fn ceil_ime_grapheme_boundary(text: &str, offset: usize) -> usize {
    let offset = offset.min(text.len());
    for (start, grapheme) in text.grapheme_indices(true) {
        let end = start + grapheme.len();
        if offset <= start {
            return start;
        }
        if offset < end {
            return end;
        }
    }
    text.len()
}
