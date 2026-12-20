// @author kongweiguang

//! Bounded, paint-only bracket, occurrence, and indent-guide overlays for source rows.

use std::ops::Range;

use gmark_source_tools::{
    SourceLanguage, find_identifier_occurrences, find_matching_bracket, indent_guide_columns,
};
use gpui::Context;

use super::SourceSurfaceView;

const READING_AID_WINDOW_BYTES: u64 = 256 * 1024;
const MAX_OCCURRENCE_HITS: usize = 256;
const INDENT_TAB_WIDTH: usize = 4;

/// Cache identity for reading-aid scans; paint setters themselves remain zero-reshape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ReadingAidsKey {
    revision: u64,
    selection_start: u64,
    selection_end: u64,
    selection_head: u64,
    selection_reversed: bool,
    language: SourceLanguage,
    visible: Range<usize>,
    mounted: Vec<usize>,
    source_window_start: u64,
}

/// Projects absolute document ranges into one mounted row's local UTF-8 coordinates.
///
/// Invalid, reversed, truncated, or non-boundary intersections are discarded rather than
/// clamped into a different token. This helper is independent of GPUI for focused regression tests.
#[must_use]
pub fn project_reading_ranges(
    row_text: &str,
    row_content_range: Range<u64>,
    absolute_ranges: &[Range<u64>],
) -> Vec<Range<usize>> {
    if row_content_range.start >= row_content_range.end {
        return Vec::new();
    }
    absolute_ranges
        .iter()
        .filter_map(|range| {
            if range.start < row_content_range.start
                || range.end > row_content_range.end
                || range.start >= range.end
            {
                return None;
            }
            let local = usize::try_from(range.start - row_content_range.start).ok()?
                ..usize::try_from(range.end - row_content_range.start).ok()?;
            row_text.get(local.clone())?;
            Some(local)
        })
        .collect()
}

impl SourceSurfaceView {
    /// Refreshes code-reading overlays only when caret, revision, language, or mounted rows change.
    ///
    /// Bracket and occurrence scans share one caret-centered 256 KiB snapshot. Every mounted row
    /// is written on each refresh, including empty ranges, so stale paint never survives caret motion.
    pub fn refresh_reading_aids(&mut self, cx: &mut Context<Self>) {
        let selection = self.document.selection();
        let key = ReadingAidsKey {
            revision: self.document.revision(),
            selection_start: selection.range().start,
            selection_end: selection.range().end,
            selection_head: selection.head.byte_offset,
            selection_reversed: selection.reversed(),
            language: self.source_language,
            visible: self.last_visible_lines.clone(),
            mounted: self.row_lines.keys().copied().collect(),
            source_window_start: self.source_window_start,
        };
        if self.reading_aids_key.as_ref() == Some(&key) {
            return;
        }
        self.reading_aids_key = Some(key);

        let snapshot = if self.source_language != SourceLanguage::PlainText {
            self.reading_aid_snapshot(selection.head.byte_offset)
        } else {
            None
        };
        let cross_line = self
            .document
            .line_for_offset(selection.range().start)
            .zip(self.document.line_for_offset(selection.range().end))
            .is_some_and(|(start, end)| start != end);
        let single_word_selection = selection.range().is_empty() || {
            let range = selection.range();
            let byte_len = range.end.saturating_sub(range.start);
            byte_len <= 64
                && self
                    .document
                    .read_range(range)
                    .ok()
                    .and_then(|bytes| std::str::from_utf8(&bytes).ok().map(str::to_owned))
                    .is_some_and(|text| {
                        !text.is_empty()
                            && text
                                .chars()
                                .all(|character| character == '_' || character.is_alphanumeric())
                    })
        };
        let (brackets, occurrences) = snapshot.map_or_else(
            || (Vec::new(), Vec::new()),
            |(source, byte_base)| {
                let caret = selection
                    .head
                    .byte_offset
                    .saturating_sub(byte_base)
                    .min(source.len() as u64) as usize;
                let brackets = find_matching_bracket(&source, caret, self.source_language)
                    .map(|(open, close)| {
                        vec![
                            byte_base.saturating_add(open as u64)
                                ..byte_base.saturating_add(open as u64 + 1),
                            byte_base.saturating_add(close as u64)
                                ..byte_base.saturating_add(close as u64 + 1),
                        ]
                    })
                    .unwrap_or_default();
                let occurrences = if cross_line || !single_word_selection {
                    Vec::new()
                } else {
                    find_identifier_occurrences(
                        &source,
                        caret,
                        self.source_language,
                        MAX_OCCURRENCE_HITS,
                    )
                    .into_iter()
                    .map(|range| {
                        byte_base.saturating_add(range.start as u64)
                            ..byte_base.saturating_add(range.end as u64)
                    })
                    .collect()
                };
                (brackets, occurrences)
            },
        );

        for (&line, entity) in &self.row_lines {
            let Some(row) = self.row_cache.get(&line).cloned() else {
                continue;
            };
            let bracket_ranges =
                project_reading_ranges(row.text.as_ref(), row.content_range.clone(), &brackets);
            let occurrence_ranges =
                project_reading_ranges(row.text.as_ref(), row.content_range.clone(), &occurrences);
            let guides = if self.source_language != SourceLanguage::PlainText {
                indent_guide_columns(row.text.as_ref(), INDENT_TAB_WIDTH)
            } else {
                Vec::new()
            };
            entity.update(cx, |source_line, cx| {
                source_line.set_bracket_highlights(bracket_ranges, cx);
                source_line.set_occurrence_highlights(occurrence_ranges, cx);
                source_line.set_indent_guide_columns(guides, cx);
            });
        }
    }

    /// Reads one UTF-8-boundary-safe, caret-centered snapshot for both semantic scans.
    fn reading_aid_snapshot(&self, caret: u64) -> Option<(String, u64)> {
        let len = self.document.len();
        let caret = caret.min(len);
        let half = READING_AID_WINDOW_BYTES / 2;
        let mut start = caret.saturating_sub(half);
        let mut end = caret.saturating_add(half).min(len);
        start = self.align_utf8_start(start);
        end = self.align_utf8_end(end, start);
        if start >= end {
            return None;
        }
        let bytes = self.document.read_range(start..end).ok()?;
        let source = std::str::from_utf8(&bytes).ok()?.to_owned();
        Some((source, start))
    }

    /// Moves a window start back to its UTF-8 leading byte with at most three tiny reads.
    fn align_utf8_start(&self, mut offset: u64) -> u64 {
        while offset > 0
            && self
                .document
                .read_range(offset..offset.saturating_add(1))
                .ok()
                .and_then(|bytes| bytes.first().copied())
                .is_some_and(|byte| byte & 0b1100_0000 == 0b1000_0000)
        {
            offset = offset.saturating_sub(1);
        }
        offset
    }

    /// Moves an exclusive window end back before any partially included UTF-8 character.
    fn align_utf8_end(&self, mut offset: u64, start: u64) -> u64 {
        while offset > start
            && self
                .document
                .read_range(offset..offset.saturating_add(1))
                .ok()
                .and_then(|bytes| bytes.first().copied())
                .is_some_and(|byte| byte & 0b1100_0000 == 0b1000_0000)
        {
            offset = offset.saturating_sub(1);
        }
        offset
    }
}
