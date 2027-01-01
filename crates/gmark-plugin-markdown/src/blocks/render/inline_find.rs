// @author kongweiguang

//! Highlighting and analyzing the segmentation of visual elements within the inline context, as well as their relationship with the theme color.
//!
//! When a block is blurred and contains mixed visual elements such as superscripts, subscripts, and
//! inline formulas, the render process uses `render_mixed_inline_visual_runs` instead of
//! `BlockTextElement`. This module is responsible for finding the intersection between each text
//! segment's original UTF-8 byte offset and `Block::find_match_ranges`, ensuring that both regular
//! hits and currently active hits can consume the theme semantic color rendering.

use std::ops::Range;

/// The highlight level for the search on the inline segments.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MixedInlineFindHighlight {
    /// No search intervals were found.
    #[default]
    None,
    /// Normal search succeeded (corresponding to `ThemeColors::find_match_bg`).
    Match,
    /// The search activation has been successful (corresponding to `ThemeColors::find_match_active_bg`).
    ActiveMatch,
}

impl MixedInlineFindHighlight {
    #[must_use]
    fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::ActiveMatch, _) | (_, Self::ActiveMatch) => Self::ActiveMatch,
            (Self::Match, _) | (_, Self::Match) => Self::Match,
            (Self::None, Self::None) => Self::None,
        }
    }
}

/// Separate the individual inline text segments that match the search criteria.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MixedInlineTextPiece<'a> {
    pub text: &'a str,
    pub range: Range<usize>,
    pub highlight: MixedInlineFindHighlight,
}

/// Calculate the highest priority hit level for the specified UTF-8 byte range and `find_matches`, for use in inline formulas and other atomic visual segments.
#[must_use]
pub fn inline_range_find_highlight(
    range: &Range<usize>,
    find_matches: &[(Range<usize>, bool)],
) -> MixedInlineFindHighlight {
    if range.is_empty() || find_matches.is_empty() {
        return MixedInlineFindHighlight::None;
    }
    let mut highlight = MixedInlineFindHighlight::None;
    for (match_range, is_active) in find_matches {
        if match_range.is_empty() {
            continue;
        }
        if match_range.start < range.end && match_range.end > range.start {
            let level = if *is_active {
                MixedInlineFindHighlight::ActiveMatch
            } else {
                MixedInlineFindHighlight::Match
            };
            highlight = highlight.merge(level);
            if highlight == MixedInlineFindHighlight::ActiveMatch {
                break;
            }
        }
    }
    highlight
}

/// Find the intersection of `text` and `find_matches`, then divide the resulting string into non-overlapping UTF-8-encoded segments. This operation is performed using `base_offset`.
///
/// Even if the matching boundaries provided by the caller fall between multi-byte characters, they will still be safely aligned to the character boundaries without causing a panic.
#[must_use]
pub fn split_inline_text_for_find_matches<'a>(
    text: &'a str,
    base_offset: usize,
    find_matches: &[(Range<usize>, bool)],
) -> Vec<MixedInlineTextPiece<'a>> {
    if text.is_empty() {
        return Vec::new();
    }
    let seg_end = base_offset.saturating_add(text.len());
    if find_matches.is_empty() {
        return vec![MixedInlineTextPiece {
            text,
            range: base_offset..seg_end,
            highlight: MixedInlineFindHighlight::None,
        }];
    }

    let mut overlaps: Vec<(Range<usize>, MixedInlineFindHighlight)> = Vec::new();
    let mut boundaries: Vec<usize> = vec![0, text.len()];

    for (match_range, is_active) in find_matches {
        if match_range.is_empty() {
            continue;
        }
        let overlap_start = match_range.start.max(base_offset);
        let overlap_end = match_range.end.min(seg_end);
        if overlap_start >= overlap_end {
            continue;
        }
        let rel_start = snap_char_boundary_floor(text, overlap_start - base_offset);
        let rel_end = snap_char_boundary_ceil(text, overlap_end - base_offset);
        if rel_start >= rel_end {
            continue;
        }
        let level = if *is_active {
            MixedInlineFindHighlight::ActiveMatch
        } else {
            MixedInlineFindHighlight::Match
        };
        overlaps.push((rel_start..rel_end, level));
        boundaries.push(rel_start);
        boundaries.push(rel_end);
    }

    if overlaps.is_empty() {
        return vec![MixedInlineTextPiece {
            text,
            range: base_offset..seg_end,
            highlight: MixedInlineFindHighlight::None,
        }];
    }

    boundaries.sort_unstable();
    boundaries.dedup();

    let mut pieces: Vec<MixedInlineTextPiece<'a>> = Vec::with_capacity(boundaries.len());
    for pair in boundaries.windows(2) {
        let start = pair[0];
        let end = pair[1];
        if start >= end {
            continue;
        }
        let mut highlight = MixedInlineFindHighlight::None;
        for (range, level) in &overlaps {
            if range.start <= start && range.end >= end {
                highlight = highlight.merge(*level);
            }
        }
        let abs_start = base_offset + start;
        let abs_end = base_offset + end;
        if let Some(last) = pieces.last_mut()
            && last.highlight == highlight
            && last.range.end == abs_start
        {
            let combined_start = last.range.start - base_offset;
            last.text = &text[combined_start..end];
            last.range.end = abs_end;
        } else {
            pieces.push(MixedInlineTextPiece {
                text: &text[start..end],
                range: abs_start..abs_end,
                highlight,
            });
        }
    }
    pieces
}

fn snap_char_boundary_floor(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn snap_char_boundary_ceil(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}
