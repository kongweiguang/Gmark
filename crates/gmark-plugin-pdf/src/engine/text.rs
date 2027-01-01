// @author kongweiguang

//! PDF page plain-text model: glyph line clustering, selection hit testing, merged highlight rectangles, and full-text search.
//!
//! This module depends on neither PDFium nor GPUI; all coordinates use page point coordinates (origin at the top-left, y axis downward),
//! so the engine's background extraction can share `Arc<PageText>` directly with the view layer and be unit-tested independently.

use std::ops::Range;

use super::MATCH_LIMIT;

/// Rectangle in page point coordinates (origin at the top-left, y axis downward).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl PageRect {
    /// Construct a page rectangle; field values are preserved as-is so valid and empty rectangles remain distinguishable.
    #[must_use]
    pub const fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self { x0, y0, x1, y1 }
    }
    /// Return the rectangle width (non-negative).
    #[must_use]
    pub fn width(&self) -> f32 {
        (self.x1 - self.x0).max(0.0)
    }
    /// Return the rectangle height (non-negative).
    #[must_use]
    pub fn height(&self) -> f32 {
        (self.y1 - self.y0).max(0.0)
    }
    /// Treated as an empty rectangle when width or height is not greater than 0.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
    /// Compute the minimum bounding rectangle with another rectangle; empty rectangles are automatically ignored to avoid skewing the anchor.
    #[must_use]
    pub fn union(&self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return *self;
        }
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }
    /// Determine whether the point `(x, y)` falls within the rectangle's closed interval.
    #[must_use]
    pub fn contains(&self, x: f32, y: f32) -> bool {
        !self.is_empty() && x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }
    /// Determine whether two non-empty rectangles have a positive-area intersection.
    #[must_use]
    pub fn intersects(&self, other: Self) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.x0 < other.x1
            && self.x1 > other.x0
            && self.y0 < other.y1
            && self.y1 > other.y0
    }
}

/// A single selectable character and its bounding box within the page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfGlyph {
    pub ch: char,
    pub rect: PageRect,
}

/// A clustered single-line text range plus the whole line's bounding rectangle.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfTextLine {
    pub glyphs: Range<u32>,
    pub rect: PageRect,
}

/// Jump target of a PDF page hyperlink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PdfLinkTarget {
    Page(u32),
    Uri(String),
}

/// Clickable link region of a PDF page and its target.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfLink {
    pub rect: PageRect,
    pub target: PdfLinkTarget,
}

/// Start and end anchors of a cross-page text selection (page number + in-page point coordinates).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextAnchor {
    pub page: u32,
    pub x: f32,
    pub y: f32,
}

/// Mouse interaction selection granularity: drag selects by character, double-click by word, triple-click by line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionGranularity {
    Char,
    Word,
    Line,
}

/// A single full-text search hit result.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchMatch {
    pub page: u32,
    pub start: u32,
    pub rects: Vec<PageRect>,
}

/// Read-only snapshot of a single page's text, line index, and hyperlinks.
#[derive(Debug, Clone, Default)]
pub struct PageText {
    pub glyphs: Vec<PdfGlyph>,
    pub lines: Vec<PdfTextLine>,
    pub links: Vec<PdfLink>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Word,
    Whitespace,
    Punct,
}

impl PageText {
    /// Build a `PageText` from glyphs and links arranged in reading order, aggregating into lines by vertical baseline overlap.
    #[must_use]
    pub fn from_glyphs(glyphs: Vec<PdfGlyph>, links: Vec<PdfLink>) -> Self {
        let mut lines = Vec::new();
        let mut line_start: Option<u32> = None;
        let mut line_rect = PageRect::new(0.0, 0.0, 0.0, 0.0);

        for (index, glyph) in glyphs.iter().enumerate() {
            let Ok(idx_u32) = u32::try_from(index) else {
                break;
            };
            let Some(start) = line_start else {
                line_start = Some(idx_u32);
                line_rect = glyph.rect;
                continue;
            };

            let force_break = matches!(glyph.ch, '\n' | '\r');
            let same_line = !force_break
                && (glyph.rect.is_empty()
                    || line_rect.is_empty()
                    || same_baseline_band(line_rect, glyph.rect));

            if same_line {
                line_rect = line_rect.union(glyph.rect);
            } else {
                lines.push(PdfTextLine {
                    glyphs: start..idx_u32,
                    rect: line_rect,
                });
                line_start = Some(idx_u32);
                line_rect = glyph.rect;
            }
        }

        if let Some(start) = line_start {
            let end = u32::try_from(glyphs.len()).unwrap_or(u32::MAX);
            if start < end {
                lines.push(PdfTextLine {
                    glyphs: start..end,
                    rect: line_rect,
                });
            }
        }

        Self {
            glyphs,
            lines,
            links,
        }
    }

    /// Hit test the first page hyperlink containing `(x, y)`.
    #[must_use]
    pub fn hit_link(&self, x: f32, y: f32) -> Option<&PdfLink> {
        self.links.iter().find(|link| link.rect.contains(x, y))
    }

    /// Compute the glyph half-open interval `start..end` from the start/end in-page coordinates and the selection granularity.
    ///
    /// - `Char`: positions using character midline boundaries; returns `None` when start and end coincide;
    /// - `Word`: after hitting the nearest character, expands to both sides within the same line over same-class characters (word/whitespace/punctuation);
    /// - `Line`: hits the lines containing start and end and selects all characters between those two lines.
    #[must_use]
    pub fn selection_range(
        &self,
        from: (f32, f32),
        to: (f32, f32),
        granularity: SelectionGranularity,
    ) -> Option<Range<usize>> {
        if self.glyphs.is_empty() || self.lines.is_empty() {
            return None;
        }

        match granularity {
            SelectionGranularity::Char => {
                let a = self.hit_caret(from.0, from.1)?;
                let b = self.hit_caret(to.0, to.1)?;
                if a == b {
                    None
                } else {
                    Some(a.min(b)..a.max(b))
                }
            }
            SelectionGranularity::Word => {
                let a = self.hit_word_range(from.0, from.1)?;
                let b = self.hit_word_range(to.0, to.1)?;
                let start = a.start.min(b.start);
                let end = a.end.max(b.end);
                (start < end).then_some(start..end)
            }
            SelectionGranularity::Line => {
                let la = self.nearest_line_index(from.0, from.1)?;
                let lb = self.nearest_line_index(to.0, to.1)?;
                let first = self.lines.get(la.min(lb))?;
                let last = self.lines.get(la.max(lb))?;
                let start = first.glyphs.start as usize;
                let end = (last.glyphs.end as usize).min(self.glyphs.len());
                (start < end).then_some(start..end)
            }
        }
    }

    /// Merge a glyph interval into a list of contiguous highlight rectangles line by line, avoiding per-character fragment rectangles.
    #[must_use]
    pub fn range_rects(&self, range: Range<usize>) -> Vec<PageRect> {
        let len = self.glyphs.len();
        let start = range.start.min(len);
        let end = range.end.min(len);
        if start >= end {
            return Vec::new();
        }

        let mut rects = Vec::new();
        for line in &self.lines {
            let line_start = (line.glyphs.start as usize).min(len);
            let line_end = (line.glyphs.end as usize).min(len);
            let seg_start = start.max(line_start);
            let seg_end = end.min(line_end);
            if seg_start >= seg_end {
                continue;
            }
            let mut merged = PageRect::new(0.0, 0.0, 0.0, 0.0);
            for glyph in &self.glyphs[seg_start..seg_end] {
                if !glyph.rect.is_empty() {
                    merged = merged.union(glyph.rect);
                }
            }
            if !merged.is_empty() {
                rects.push(merged);
            }
        }
        rects
    }

    /// Extract the readable text corresponding to a glyph interval, automatically inserting `\n` at line-break boundaries.
    #[must_use]
    pub fn range_text(&self, range: Range<usize>) -> String {
        let len = self.glyphs.len();
        let start = range.start.min(len);
        let end = range.end.min(len);
        if start >= end {
            return String::new();
        }

        if self.lines.is_empty() {
            return self.glyphs[start..end].iter().map(|g| g.ch).collect();
        }

        let mut out = String::with_capacity(end - start);
        let mut emitted_line = false;
        for line in &self.lines {
            let line_start = (line.glyphs.start as usize).min(len);
            let line_end = (line.glyphs.end as usize).min(len);
            let seg_start = start.max(line_start);
            let seg_end = end.min(line_end);
            if seg_start >= seg_end {
                continue;
            }
            if emitted_line {
                out.push('\n');
            }
            for glyph in &self.glyphs[seg_start..seg_end] {
                if !matches!(glyph.ch, '\r' | '\n') {
                    out.push(glyph.ch);
                }
            }
            emitted_line = true;
        }
        out
    }

    /// Return the full readable text of the whole page concatenated.
    #[must_use]
    pub fn full_text(&self) -> String {
        self.range_text(0..self.glyphs.len())
    }

    /// Perform case-insensitive substring search within this page, automatically merging per-line highlight rectangles, protected by `MATCH_LIMIT`.
    ///
    /// Inject a virtual space into the match buffer when neither the end of a line nor the start of the next is whitespace, so phrases wrapped across lines can still match.
    #[must_use]
    pub fn search(&self, page: u32, query: &str) -> Vec<SearchMatch> {
        let needle = query.to_lowercase();
        self.search_lowercase(page, &needle)
    }

    /// Search within the page using the caller's pre-lowercased `needle_lower`, avoiding repeated per-page allocation and lowercasing when searching across hundreds of pages.
    #[must_use]
    pub fn search_lowercase(&self, page: u32, needle_lower: &str) -> Vec<SearchMatch> {
        if needle_lower.is_empty() || self.glyphs.is_empty() {
            return Vec::new();
        }

        let (haystack, char_bytes, char_glyphs) = self.build_search_haystack();
        if haystack.is_empty() {
            return Vec::new();
        }

        let mut matches = Vec::new();
        let mut cursor = 0_usize;

        while cursor <= haystack.len() && matches.len() < MATCH_LIMIT {
            let Some(rel) = haystack[cursor..].find(needle_lower) else {
                break;
            };
            let match_start = cursor + rel;
            let match_end = match_start + needle_lower.len();

            if let Some(glyph_range) =
                map_byte_range_to_glyphs(&char_bytes, &char_glyphs, match_start, match_end)
            {
                let start = u32::try_from(glyph_range.start).unwrap_or(u32::MAX);
                let rects = self.range_rects(glyph_range);
                matches.push(SearchMatch { page, start, rects });
            }

            cursor = match_start + needle_lower.len().max(1);
        }

        matches
    }

    /// Construct the lowercased search text buffer plus a mapping table from each character's starting byte offset back to the original glyph index.
    fn build_search_haystack(&self) -> (String, Vec<usize>, Vec<Option<usize>>) {
        let len = self.glyphs.len();
        let mut haystack = String::with_capacity(len);
        let mut char_bytes = Vec::with_capacity(len);
        let mut char_glyphs = Vec::with_capacity(len);
        let mut prev_ended_whitespace = true;

        for (line_idx, line) in self.lines.iter().enumerate() {
            let line_start = (line.glyphs.start as usize).min(len);
            let line_end = (line.glyphs.end as usize).min(len);
            if line_start >= line_end {
                continue;
            }

            let first_is_ws = self.glyphs[line_start].ch.is_whitespace();
            if line_idx > 0 && !prev_ended_whitespace && !first_is_ws {
                char_bytes.push(haystack.len());
                char_glyphs.push(None);
                haystack.push(' ');
            }

            for (gi, glyph) in self
                .glyphs
                .iter()
                .enumerate()
                .take(line_end)
                .skip(line_start)
            {
                let ch = glyph.ch;
                for lc in ch.to_lowercase() {
                    char_bytes.push(haystack.len());
                    char_glyphs.push(Some(gi));
                    haystack.push(lc);
                }
            }

            prev_ended_whitespace = self.glyphs[line_end - 1].ch.is_whitespace();
        }

        (haystack, char_bytes, char_glyphs)
    }

    /// Locate the line index nearest to `(x, y)`, preferring lines containing `y`, then comparing vertical and horizontal distances.
    fn nearest_line_index(&self, x: f32, y: f32) -> Option<usize> {
        let mut best: Option<(usize, f32, f32)> = None;
        for (idx, line) in self.lines.iter().enumerate() {
            let dy = axis_distance(y, line.rect.y0, line.rect.y1);
            let dx = axis_distance(x, line.rect.x0, line.rect.x1);
            let is_better = match best {
                None => true,
                Some((_, best_dy, best_dx)) => {
                    dy < best_dy - 1e-3 || ((dy - best_dy).abs() <= 1e-3 && dx < best_dx)
                }
            };
            if is_better {
                best = Some((idx, dy, dx));
            }
        }
        best.map(|(idx, _, _)| idx)
    }

    /// Map in-page point coordinates to a character insertion boundary (`0..=glyphs.len()`), for use by drag selections.
    fn hit_caret(&self, x: f32, y: f32) -> Option<usize> {
        let line_idx = self.nearest_line_index(x, y)?;
        let line = self.lines.get(line_idx)?;
        let start = (line.glyphs.start as usize).min(self.glyphs.len());
        let end = (line.glyphs.end as usize).min(self.glyphs.len());
        if start >= end {
            return Some(start);
        }

        let mut best_glyph: Option<(usize, f32)> = None;
        for (gi, glyph) in self.glyphs.iter().enumerate().take(end).skip(start) {
            let rect = glyph.rect;
            if rect.is_empty() {
                continue;
            }
            let dist = axis_distance(x, rect.x0, rect.x1);
            if best_glyph.is_none_or(|(_, best_d)| dist < best_d) {
                best_glyph = Some((gi, dist));
            }
        }

        let Some((gi, _)) = best_glyph else {
            return Some(start);
        };
        let rect = self.glyphs[gi].rect;
        let mid = 0.5 * (rect.x0 + rect.x1);
        if x < mid { Some(gi) } else { Some(gi + 1) }
    }

    /// Locate the nearest glyph hit by `(x, y)` and expand it within the same line into a complete word (or whitespace/punctuation) interval.
    fn hit_word_range(&self, x: f32, y: f32) -> Option<Range<usize>> {
        let line_idx = self.nearest_line_index(x, y)?;
        let line = self.lines.get(line_idx)?;
        let line_start = (line.glyphs.start as usize).min(self.glyphs.len());
        let line_end = (line.glyphs.end as usize).min(self.glyphs.len());
        if line_start >= line_end {
            return None;
        }

        let mut best_glyph = line_start;
        let mut best_dist = f32::INFINITY;
        for (gi, glyph) in self
            .glyphs
            .iter()
            .enumerate()
            .take(line_end)
            .skip(line_start)
        {
            let rect = glyph.rect;
            if rect.is_empty() {
                continue;
            }
            let dist = axis_distance(x, rect.x0, rect.x1);
            if dist < best_dist {
                best_dist = dist;
                best_glyph = gi;
            }
        }

        let target_class = classify_char(self.glyphs[best_glyph].ch);
        let mut start = best_glyph;
        while start > line_start && classify_char(self.glyphs[start - 1].ch) == target_class {
            start -= 1;
        }
        let mut end = best_glyph + 1;
        while end < line_end && classify_char(self.glyphs[end].ch) == target_class {
            end += 1;
        }
        Some(start..end)
    }
}

/// Determine whether two non-empty glyph rectangles belong to the same line vertically (overlap ratio >= 35% or center inside the line band).
fn same_baseline_band(line: PageRect, glyph: PageRect) -> bool {
    let overlap = line.y1.min(glyph.y1) - line.y0.max(glyph.y0);
    let min_height = line.height().min(glyph.height()).max(1.0);
    if overlap >= min_height * 0.35 {
        return true;
    }
    let glyph_center_y = 0.5 * (glyph.y0 + glyph.y1);
    glyph_center_y >= line.y0 && glyph_center_y <= line.y1
}

/// Compute the shortest distance from scalar `value` to the closed interval `[lo, hi]` (0 when inside the interval).
fn axis_distance(value: f32, lo: f32, hi: f32) -> f32 {
    if value < lo {
        lo - value
    } else if value > hi {
        value - hi
    } else {
        0.0
    }
}

/// Classify a character as word character, whitespace, or punctuation, used for double-click word-selection boundary expansion.
fn classify_char(ch: char) -> CharClass {
    if ch.is_whitespace() {
        CharClass::Whitespace
    } else if ch.is_alphanumeric() || ch == '_' {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}

/// Map a byte interval in the lowercased search buffer back to the half-open glyph index interval of the original `PageText::glyphs`.
fn map_byte_range_to_glyphs(
    char_bytes: &[usize],
    char_glyphs: &[Option<usize>],
    start_byte: usize,
    end_byte: usize,
) -> Option<Range<usize>> {
    let first_idx = char_bytes.partition_point(|&b| b < start_byte);
    let last_excl = char_bytes.partition_point(|&b| b < end_byte);
    if first_idx >= last_excl || last_excl > char_glyphs.len() {
        return None;
    }
    let slice = &char_glyphs[first_idx..last_excl];
    let first_glyph = slice.iter().copied().flatten().next()?;
    let last_glyph = slice.iter().rev().copied().flatten().next()?;
    Some(first_glyph..last_glyph + 1)
}
