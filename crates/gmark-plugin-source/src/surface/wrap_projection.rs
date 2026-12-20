// @author kongweiguang

//! Allocation-conscious logical-to-visual row projection for source soft wrap.
//!
//! Identity mode performs O(1) index math without per-line storage. Wrapped mode retains exact
//! UTF-8 byte slices so painting, hit-testing, search, and reading overlays never guess offsets.

use std::ops::Range;

use gpui::Context;

use crate::window::estimate_line_visual_columns;

use super::SourceSurfaceView;

/// One visual subrow backed by a logical source line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisualRow {
    pub logical_line: usize,
    pub subrow: usize,
    /// UTF-8 byte range within the logical line, excluding its line ending.
    pub byte_range: Range<usize>,
}

/// A logical byte range projected onto one visual subrow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisualRange {
    pub row: VisualRow,
    /// Intersection in logical-line UTF-8 coordinates.
    pub logical_range: Range<usize>,
    /// The same intersection in subrow-local UTF-8 coordinates.
    pub local_range: Range<usize>,
}

/// Logical rows in identity mode or exact wrapped subrows in soft-wrap mode.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum VisualRowProjection {
    /// O(1) identity lookup with no per-line allocation.
    #[default]
    Identity,
    /// Materialized only for visible logical lines that actually need wrap metadata.
    Wrapped { rows: Vec<VisualRow> },
}

impl VisualRowProjection {
    /// Creates identity mode without allocating a row vector.
    #[must_use]
    pub const fn identity() -> Self {
        Self::Identity
    }

    /// Creates a projection for visible `(logical_line, text)` pairs.
    #[must_use]
    pub fn for_lines<'a>(
        lines: impl IntoIterator<Item = (usize, &'a str)>,
        max_visual_columns: usize,
    ) -> Self {
        let mut rows = Vec::new();
        for (logical_line, text) in lines {
            rows.extend(wrap_logical_line(logical_line, text, max_visual_columns));
        }
        Self::Wrapped { rows }
    }

    /// Creates a single-line wrapped projection, including one empty row for empty text.
    #[must_use]
    pub fn for_line(logical_line: usize, text: &str, max_visual_columns: usize) -> Self {
        Self::for_lines([(logical_line, text)], max_visual_columns)
    }

    /// Returns the number of visual rows; identity mode only needs the logical count.
    #[must_use]
    pub fn len(&self, logical_line_count: usize) -> usize {
        match self {
            Self::Identity => logical_line_count,
            Self::Wrapped { rows } => rows.len(),
        }
    }

    /// Returns whether this projection contains no materialized visual rows.
    #[must_use]
    pub fn is_empty(&self, logical_line_count: usize) -> bool {
        self.len(logical_line_count) == 0
    }

    /// Returns materialized rows, or an empty slice in allocation-free identity mode.
    #[must_use]
    pub fn rows(&self) -> &[VisualRow] {
        match self {
            Self::Identity => &[],
            Self::Wrapped { rows } => rows,
        }
    }

    /// Resolves one visual index, supplying logical length only for identity mode.
    #[must_use]
    pub fn row(
        &self,
        index: usize,
        logical_line_count: usize,
        logical_line_len: impl FnOnce(usize) -> usize,
    ) -> Option<VisualRow> {
        match self {
            Self::Identity if index < logical_line_count => Some(VisualRow {
                logical_line: index,
                subrow: 0,
                byte_range: 0..logical_line_len(index),
            }),
            Self::Identity => None,
            Self::Wrapped { rows } => rows.get(index).cloned(),
        }
    }

    /// Projects a logical byte range onto every intersecting visual subrow.
    ///
    /// Input ranges must already be UTF-8 boundary aligned. Empty intersections are omitted;
    /// an empty logical range maps to the first subrow when it lies within that line.
    #[must_use]
    pub fn project_range(
        &self,
        logical_line: usize,
        range: Range<usize>,
        logical_line_len: impl FnOnce() -> usize,
    ) -> Vec<VisualRange> {
        match self {
            Self::Identity => {
                let line_len = logical_line_len();
                let start = range.start.min(line_len);
                let end = range.end.min(line_len).max(start);
                let row = VisualRow {
                    logical_line,
                    subrow: 0,
                    byte_range: 0..line_len,
                };
                vec![VisualRange {
                    row: row.clone(),
                    logical_range: start..end,
                    local_range: start..end,
                }]
            }
            Self::Wrapped { rows } => {
                if range.is_empty() {
                    let mut line_rows = rows.iter().filter(|row| row.logical_line == logical_line);
                    let selected = line_rows
                        .by_ref()
                        .find(|row| {
                            range.start >= row.byte_range.start && range.start < row.byte_range.end
                        })
                        .or_else(|| {
                            line_rows
                                .next_back()
                                .filter(|row| range.start == row.byte_range.end)
                        });
                    let Some(row) = selected else {
                        return Vec::new();
                    };
                    let local = range.start.saturating_sub(row.byte_range.start);
                    return vec![VisualRange {
                        row: row.clone(),
                        logical_range: range.clone(),
                        local_range: local..local,
                    }];
                }
                let mut output = Vec::new();
                for row in rows.iter().filter(|row| row.logical_line == logical_line) {
                    let start = range.start.max(row.byte_range.start);
                    let end = range.end.min(row.byte_range.end);
                    if start >= end {
                        continue;
                    }
                    output.push(VisualRange {
                        row: row.clone(),
                        logical_range: start..end,
                        local_range: start.saturating_sub(row.byte_range.start)
                            ..end.saturating_sub(row.byte_range.start),
                    });
                }
                output
            }
        }
    }

    /// Maps a subrow-local byte offset back to its exact logical-line byte column.
    #[must_use]
    pub fn logical_offset(row: &VisualRow, local_byte: usize) -> usize {
        row.byte_range
            .start
            .saturating_add(local_byte)
            .min(row.byte_range.end)
    }
}

/// Converts a measured viewport width and monospace advance into a safe column budget.
#[must_use]
pub fn visual_columns_for_width(viewport_text_w: f32, char_advance_px: f32) -> usize {
    if !viewport_text_w.is_finite()
        || !char_advance_px.is_finite()
        || viewport_text_w <= 0.0
        || char_advance_px <= 0.0
    {
        return 1;
    }
    (viewport_text_w / char_advance_px).floor().max(1.0) as usize
}

/// Wraps one logical line on Unicode word boundaries, splitting overlong words by UTF-8 char.
///
/// Width accounting exactly reuses the editor's tab/wide-CJK estimate. Every output range is
/// contiguous with the next, no bytes are dropped, and only subrow zero owns the logical gutter.
#[must_use]
pub fn wrap_logical_line(
    logical_line: usize,
    text: &str,
    max_visual_columns: usize,
) -> Vec<VisualRow> {
    let max_columns = max_visual_columns.max(1);
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut row_start = 0usize;
    let mut row_width = 0usize;
    let mut last_word_break = None;

    for (index, character) in text.char_indices() {
        let width = char_visual_columns(character);
        // Trailing whitespace stays with the preceding word instead of forming a blank subrow.
        if row_width > 0
            && row_width.saturating_add(width) > max_columns
            && !character.is_whitespace()
        {
            if let Some(break_at) =
                last_word_break.filter(|break_at| *break_at > row_start && *break_at <= index)
            {
                ranges.push(row_start..break_at);
                row_start = break_at;
                row_width = text
                    .get(row_start..index)
                    .map(estimate_line_visual_columns)
                    .unwrap_or(0);
                last_word_break = None;
            }
            if row_width > 0 && row_width.saturating_add(width) > max_columns {
                ranges.push(row_start..index);
                row_start = index;
                row_width = 0;
                last_word_break = None;
            }
        }
        // A wide char in a one-column viewport still forms one non-empty row.
        row_width = row_width.saturating_add(width);
        if character.is_whitespace() {
            last_word_break = Some(index.saturating_add(character.len_utf8()));
        }
    }
    if row_start < text.len() || ranges.is_empty() {
        ranges.push(row_start..text.len());
    }

    ranges
        .into_iter()
        .enumerate()
        .map(|(subrow, byte_range)| VisualRow {
            logical_line,
            subrow,
            byte_range,
        })
        .collect()
}

/// Reuses the host's width table for one char without allocating a temporary string.
fn char_visual_columns(character: char) -> usize {
    let mut buffer = [0u8; 4];
    estimate_line_visual_columns(character.encode_utf8(&mut buffer))
}

impl SourceSurfaceView {
    /// Updates effective soft-wrap state and all mounted lines without changing document bytes.
    ///
    /// Paged mode always remains unwrapped. The latest visible real line is carried across the
    /// list-mode switch and applied after the destination list resets, preserving the reading
    /// position while horizontal state and paint overlays are invalidated.
    pub fn set_soft_wrap(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let effective = enabled && !self.is_paged();
        if self.soft_wrap == effective {
            return;
        }
        let anchor = self
            .pending_soft_wrap_anchor
            .unwrap_or_else(|| self.visible_top_line());
        self.pending_soft_wrap_anchor = Some(anchor);
        self.soft_wrap = effective;
        self.horizontal_scroll_px = 0.0;
        self.h_width_cache_key = None;
        self.reading_aids_key = None;
        if effective {
            self.max_content_width_px = 0.0;
        }
        for entity in self.row_lines.values() {
            entity.update(cx, |line, cx| line.set_soft_wrap(effective, cx));
        }
        cx.notify();
    }

    /// Builds wrap metadata for one visible line using measured viewport metrics.
    ///
    /// Identity mode is returned whenever soft wrap is inactive or the document is Paged.
    #[must_use]
    pub fn visual_row_projection(
        &self,
        logical_line: usize,
        text: &str,
        viewport_text_w: f32,
        char_advance_px: f32,
    ) -> VisualRowProjection {
        if !self.soft_wrap_enabled() {
            return VisualRowProjection::identity();
        }
        VisualRowProjection::for_line(
            logical_line,
            text,
            visual_columns_for_width(viewport_text_w, char_advance_px),
        )
    }
}
