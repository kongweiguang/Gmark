// @author kongweiguang

//! Cross-line selection model, pure granularity/diff/autoscroll math, bounded chunked reading,
//! grapheme counting, and cross-line keyboard navigation/deletion for [`SourceSurfaceView`].

use std::ops::Range;

use gmark_document_core::SourceSelection;
use gmark_ui::text_editing::{
    SelectionGranularity, clamp_grapheme_boundary, extend_unit_selection, line_range_at,
    word_range_at,
};
use gpui::{App, Context, Focusable as _, Window};
use unicode_segmentation::UnicodeSegmentation;

use super::{SourceSurfaceEvent, SourceSurfaceView};

/// Chunk size used for bounded selection reads so large Paged documents never spike memory.
const SELECTION_READ_CHUNK_BYTES: u64 = 256 * 1024;
/// Maximum byte span counted synchronously for exact grapheme cluster status-bar stats.
const MAX_SELECTION_GRAPHEME_BYTES: u64 = 256 * 1024;
/// Edge distance in logical pixels inside the list viewport that triggers drag auto-scroll.
const AUTO_SCROLL_EDGE_PX: f32 = 28.0;
/// Minimum vertical scroll increment per auto-scroll tick.
const AUTO_SCROLL_MIN_STEP_PX: f32 = 6.0;
/// Maximum vertical scroll increment per auto-scroll tick (bounded to prevent jump/jitter).
const AUTO_SCROLL_MAX_STEP_PX: f32 = 28.0;

/// Logical `(line, byte_col)` coordinate aligned to a UTF-8 and extended-grapheme boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceTextPoint {
    /// Zero-based logical document line index.
    pub line: usize,
    /// UTF-8 byte offset within the line's visible content window.
    pub byte_col: usize,
}

impl SourceTextPoint {
    /// Constructs a new `(line, byte_col)` point.
    #[must_use]
    pub const fn new(line: usize, byte_col: usize) -> Self {
        Self { line, byte_col }
    }
}

/// Directed cross-line (or single-line) selection from `anchor` to `focus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceTextRange {
    /// Stationary selection start point captured when selection began.
    pub anchor: SourceTextPoint,
    /// Moving selection focus (caret) point.
    pub focus: SourceTextPoint,
}

impl SourceTextRange {
    /// Creates a directed selection from `anchor` to `focus`.
    #[must_use]
    pub const fn new(anchor: SourceTextPoint, focus: SourceTextPoint) -> Self {
        Self { anchor, focus }
    }

    /// Returns `(start, end)` ordered so `start <= end`.
    #[must_use]
    pub fn ordered(self) -> (SourceTextPoint, SourceTextPoint) {
        if self.focus < self.anchor {
            (self.focus, self.anchor)
        } else {
            (self.anchor, self.focus)
        }
    }

    /// Returns `true` when `focus` precedes `anchor`.
    #[must_use]
    pub fn is_reversed(self) -> bool {
        self.focus < self.anchor
    }

    /// Returns `true` when `anchor == focus`.
    #[must_use]
    pub fn is_empty(self) -> bool {
        self.anchor == self.focus
    }

    /// Returns `true` when `anchor` and `focus` lie on different logical lines.
    #[must_use]
    pub fn is_multi_line(self) -> bool {
        self.anchor.line != self.focus.line
    }

    /// Returns the half-open logical line range covered by this selection.
    #[must_use]
    pub fn line_span(self) -> Range<usize> {
        let (start, end) = self.ordered();
        start.line..end.line.saturating_add(1)
    }

    /// Projects this selection onto local UTF-8 byte bounds of logical `line` with length `line_len`.
    #[must_use]
    pub fn projected_range_for_line(self, line: usize, line_len: usize) -> Option<Range<usize>> {
        let (start, end) = self.ordered();
        if line < start.line || line > end.line {
            return None;
        }
        let range = if start.line == end.line {
            let s = start.byte_col.min(line_len);
            let e = end.byte_col.min(line_len);
            s..e
        } else if line == start.line {
            start.byte_col.min(line_len)..line_len
        } else if line == end.line {
            0..end.byte_col.min(line_len)
        } else {
            0..line_len
        };
        (!range.is_empty()).then_some(range)
    }
}

/// Computes the directed [`SourceTextRange`] for a drag from `(anchor_line, anchor_unit)` to
/// `(target_line, target_col)` under `granularity`, snapping all offsets to grapheme boundaries.
///
/// Guarantees the initial `anchor_unit` is never shrunk during Word/Line drags in either direction.
#[must_use]
pub fn compute_cross_line_drag_range(
    anchor_line: usize,
    anchor_unit: Range<usize>,
    target_line: usize,
    target_col: usize,
    granularity: SelectionGranularity,
    anchor_text: &str,
    target_text: &str,
) -> SourceTextRange {
    let a_start = clamp_grapheme_boundary(anchor_text, anchor_unit.start, false);
    let a_end = clamp_grapheme_boundary(anchor_text, anchor_unit.end, true).max(a_start);
    let clamped_target = clamp_grapheme_boundary(target_text, target_col, false);

    if target_line == anchor_line {
        let (range, reversed) =
            extend_unit_selection(anchor_text, a_start..a_end, clamped_target, granularity);
        return if reversed {
            SourceTextRange::new(
                SourceTextPoint::new(anchor_line, range.end),
                SourceTextPoint::new(anchor_line, range.start),
            )
        } else {
            SourceTextRange::new(
                SourceTextPoint::new(anchor_line, range.start),
                SourceTextPoint::new(anchor_line, range.end),
            )
        };
    }

    let dragging_down = target_line > anchor_line;
    let focus_col = match granularity {
        SelectionGranularity::Character => clamped_target,
        SelectionGranularity::Word => {
            let word = word_range_at(target_text, clamped_target);
            if dragging_down { word.end } else { word.start }
        }
        SelectionGranularity::Line => {
            let line = line_range_at(target_text, clamped_target);
            if dragging_down { line.end } else { line.start }
        }
    };

    if dragging_down {
        SourceTextRange::new(
            SourceTextPoint::new(anchor_line, a_start),
            SourceTextPoint::new(target_line, focus_col),
        )
    } else {
        SourceTextRange::new(
            SourceTextPoint::new(anchor_line, a_end),
            SourceTextPoint::new(target_line, focus_col),
        )
    }
}

/// Computes signed vertical scroll offset delta (`+` scrolls toward line 0, `-` scrolls toward EOF)
/// when `pointer_y` enters the top or bottom auto-scroll edge band of the viewport.
#[must_use]
pub fn compute_edge_autoscroll_delta(
    pointer_y: f32,
    viewport_top: f32,
    viewport_bottom: f32,
) -> Option<f32> {
    if !pointer_y.is_finite()
        || !viewport_top.is_finite()
        || !viewport_bottom.is_finite()
        || viewport_bottom <= viewport_top + 2.0
    {
        return None;
    }
    let edge = AUTO_SCROLL_EDGE_PX.min((viewport_bottom - viewport_top) * 0.25);
    let top_zone = viewport_top + edge;
    let bottom_zone = viewport_bottom - edge;
    if pointer_y < top_zone {
        let depth = (top_zone - pointer_y).max(0.0);
        let ratio = (depth / AUTO_SCROLL_EDGE_PX).clamp(0.0, 2.0);
        let step = (AUTO_SCROLL_MIN_STEP_PX
            + (AUTO_SCROLL_MAX_STEP_PX - AUTO_SCROLL_MIN_STEP_PX) * (ratio * 0.5))
            .clamp(AUTO_SCROLL_MIN_STEP_PX, AUTO_SCROLL_MAX_STEP_PX);
        Some(step)
    } else if pointer_y > bottom_zone {
        let depth = (pointer_y - bottom_zone).max(0.0);
        let ratio = (depth / AUTO_SCROLL_EDGE_PX).clamp(0.0, 2.0);
        let step = (AUTO_SCROLL_MIN_STEP_PX
            + (AUTO_SCROLL_MAX_STEP_PX - AUTO_SCROLL_MIN_STEP_PX) * (ratio * 0.5))
            .clamp(AUTO_SCROLL_MIN_STEP_PX, AUTO_SCROLL_MAX_STEP_PX);
        Some(-step)
    } else {
        None
    }
}

/// Extracts the exact inserted/committed string when a focused `SourceLine` emits `Edited`
/// while a cross-line selection was projected onto `projected_range` of `old_line_text`.
#[must_use]
pub fn extract_cross_line_edit_replacement(
    old_line_text: &str,
    projected_range: Range<usize>,
    new_line_text: &str,
) -> String {
    let start = clamp_grapheme_boundary(old_line_text, projected_range.start, false);
    let end = clamp_grapheme_boundary(old_line_text, projected_range.end, true).max(start);
    let prefix = &old_line_text[..start];
    let suffix = &old_line_text[end..];
    if new_line_text.starts_with(prefix)
        && new_line_text.ends_with(suffix)
        && new_line_text.len() >= prefix.len().saturating_add(suffix.len())
    {
        let ins_end = new_line_text.len() - suffix.len();
        return new_line_text[prefix.len()..ins_end].to_owned();
    }
    let common_prefix = old_line_text
        .bytes()
        .zip(new_line_text.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let prefix_len = clamp_grapheme_boundary(new_line_text, common_prefix, false);
    let old_rem = &old_line_text[prefix_len.min(old_line_text.len())..];
    let new_rem = &new_line_text[prefix_len..];
    let common_suffix = old_rem
        .bytes()
        .rev()
        .zip(new_rem.bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let ins_end =
        clamp_grapheme_boundary(new_rem, new_rem.len().saturating_sub(common_suffix), false);
    new_rem[..ins_end].to_owned()
}

impl SourceSurfaceView {
    /// Returns the active cross-line (or pointer-drag) selection range, if any.
    #[must_use]
    pub const fn cross_line_selection(&self) -> Option<SourceTextRange> {
        self.cross_line_selection
    }

    /// Returns `true` when the active selection spans multiple logical lines.
    #[must_use]
    pub fn has_cross_line_selection(&self) -> bool {
        if let Some(cross) = self.cross_line_selection
            && cross.is_multi_line()
            && !cross.is_empty()
        {
            return true;
        }
        let range = self.document.selection().range();
        !range.is_empty()
            && self.document.line_for_offset(range.start)
                != self.document.line_for_offset(range.end)
    }

    /// Returns `true` when either a cross-line selection is active or any mounted `SourceLine`
    /// currently displays a host-projected selection (such as `Ctrl+A` or gutter line selection).
    #[must_use]
    pub(super) fn has_projected_or_cross_line_selection(&self, cx: &App) -> bool {
        if self.has_cross_line_selection() {
            return true;
        }
        !self.document.selection().range().is_empty()
            && self
                .row_lines
                .values()
                .any(|entity| entity.read(cx).projected_selection().is_some())
    }

    /// Counts extended grapheme clusters in the active selection (0 when collapsed).
    ///
    /// Reads in bounded chunks up to [`MAX_SELECTION_GRAPHEME_BYTES`] so huge Paged selections
    /// never stall rendering; falls back to byte length beyond the threshold.
    #[must_use]
    pub fn selected_text_chars(&self) -> usize {
        self.selection_grapheme_count().unwrap_or(0)
    }

    /// Computes optional status-bar grapheme count (`None` when selection is empty).
    #[must_use]
    pub(super) fn selection_grapheme_count(&self) -> Option<usize> {
        let sel_range = self.document.selection().range();
        if sel_range.is_empty() {
            return None;
        }
        let byte_len = sel_range.end.saturating_sub(sel_range.start);
        if byte_len <= MAX_SELECTION_GRAPHEME_BYTES
            && let Some(text) =
                self.read_bounded_selection_text(sel_range, MAX_SELECTION_GRAPHEME_BYTES)
        {
            return Some(text.graphemes(true).count());
        }
        Some(byte_len.min(usize::MAX as u64) as usize)
    }

    /// Reads `range` from Resident or Paged storage in bounded 256 KiB chunks capped at `max_bytes`.
    ///
    /// Aligns chunk endpoints backward by up to 3 bytes when `read_range` rejects a mid-UTF-8
    /// boundary (required by `ResidentDocument`), ensuring multi-byte CJK/emoji selections across
    /// 256 KiB chunk boundaries or `max_bytes` caps never fail silently.
    #[must_use]
    pub(super) fn read_bounded_selection_text(
        &self,
        range: Range<u64>,
        max_bytes: u64,
    ) -> Option<String> {
        let doc_len = self.document.len();
        let start = range.start.min(doc_len);
        let raw_end = range.end.min(doc_len);
        if start >= raw_end || max_bytes == 0 {
            return None;
        }
        let clamped_len = raw_end.saturating_sub(start).min(max_bytes);
        let end = start.saturating_add(clamped_len);
        let truncated_by_cap = end < raw_end;
        let capacity = usize::try_from(clamped_len).unwrap_or(usize::MAX);
        let mut buffer = Vec::with_capacity(capacity.min(1024 * 1024));
        let mut cursor = start;
        while cursor < end {
            let chunk_end = cursor.saturating_add(SELECTION_READ_CHUNK_BYTES).min(end);
            let mut read_chunk = None;
            for backoff in 0_u64..=3 {
                let candidate = chunk_end.saturating_sub(backoff);
                if candidate <= cursor {
                    break;
                }
                if let Ok(bytes) = self.document.read_range(cursor..candidate) {
                    read_chunk = Some((candidate, backoff, bytes));
                    break;
                }
            }
            let Some((next_cursor, backoff, bytes)) = read_chunk else {
                if truncated_by_cap && end.saturating_sub(cursor) <= 3 && !buffer.is_empty() {
                    break;
                }
                return None;
            };
            if bytes.is_empty() {
                break;
            }
            buffer.extend_from_slice(&bytes);
            cursor = next_cursor;
            if chunk_end == end && backoff > 0 {
                break;
            }
        }
        if buffer.is_empty() {
            return None;
        }
        if truncated_by_cap
            && let Err(err) = std::str::from_utf8(&buffer)
            && err.error_len().is_none()
        {
            buffer.truncate(err.valid_up_to());
        }
        Some(match String::from_utf8(buffer) {
            Ok(text) => text,
            Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
        })
    }

    /// Reads the complete `range` without silent truncation or lossy UTF-8 replacement.
    ///
    /// Rejects spans exceeding `max_bytes` before allocating so `$SELECTION` snippet expansion
    /// fails safely with the original buffer and selection untouched.
    pub fn read_selection_exact(
        &self,
        range: Range<u64>,
        max_bytes: usize,
    ) -> Result<String, crate::SelectionReadError> {
        use crate::SelectionReadError;
        let doc_len = self.document.len();
        let start = range.start.min(doc_len);
        let end = range.end.min(doc_len);
        if start >= end {
            return Ok(String::new());
        }
        let required = end.saturating_sub(start);
        let max_u64 = max_bytes as u64;
        if required > max_u64 {
            return Err(SelectionReadError::BudgetExceeded {
                required,
                max: max_u64,
            });
        }
        let capacity =
            usize::try_from(required).map_err(|_| SelectionReadError::BudgetExceeded {
                required,
                max: max_u64,
            })?;
        let mut buffer = Vec::with_capacity(capacity.min(1024 * 1024));
        let mut cursor = start;
        while cursor < end {
            let chunk_end = cursor.saturating_add(SELECTION_READ_CHUNK_BYTES).min(end);
            let mut read_chunk = None;
            for backoff in 0_u64..=3 {
                let candidate = chunk_end.saturating_sub(backoff);
                if candidate <= cursor {
                    break;
                }
                if let Ok(bytes) = self.document.read_range(cursor..candidate) {
                    read_chunk = Some((candidate, backoff, bytes));
                    break;
                }
            }
            let Some((next_cursor, backoff, bytes)) = read_chunk else {
                return Err(SelectionReadError::ReadFailed);
            };
            if bytes.is_empty() {
                return Err(SelectionReadError::ReadFailed);
            }
            if chunk_end == end && backoff > 0 {
                return Err(SelectionReadError::InvalidUtf8);
            }
            buffer.extend_from_slice(&bytes);
            cursor = next_cursor;
        }
        String::from_utf8(buffer).map_err(|_| SelectionReadError::InvalidUtf8)
    }

    /// Returns `true` when Find, Replace, or Go-To-Line overlay input currently owns keyboard focus.
    #[must_use]
    pub(super) fn is_overlay_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
            || self
                .replace_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .go_to_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
    }

    /// Converts a logical [`SourceTextPoint`] to an exact UTF-8 byte offset in `self.document`.
    pub(super) fn doc_offset_for_point(&mut self, pt: SourceTextPoint) -> u64 {
        let clamped_line = pt.line.min(self.line_count().saturating_sub(1));
        if let Some(row_win) = self.ensure_row_window(clamped_line) {
            let col = clamp_grapheme_boundary(row_win.text.as_ref(), pt.byte_col, false);
            return row_win
                .content_range
                .start
                .saturating_add(col as u64)
                .min(row_win.content_range.end);
        }
        self.document
            .line_range(clamped_line as u64)
            .map(|r| r.start.saturating_add(pt.byte_col as u64).min(r.end))
            .unwrap_or(0)
    }

    /// Maps a document byte offset back to a grapheme-safe [`SourceTextPoint`].
    pub(super) fn point_for_doc_offset(&mut self, offset: u64) -> SourceTextPoint {
        let clamped = offset.min(self.document.len());
        let line = self
            .document
            .line_for_offset(clamped)
            .unwrap_or(0)
            .min(usize::MAX as u64) as usize;
        let col = if let Some(row_win) = self.ensure_row_window(line) {
            let raw = clamped
                .saturating_sub(row_win.content_range.start)
                .min(row_win.text.len() as u64) as usize;
            clamp_grapheme_boundary(row_win.text.as_ref(), raw, false)
        } else {
            0
        };
        SourceTextPoint::new(line, col)
    }

    /// Returns the current selection anchor as a [`SourceTextPoint`].
    pub(super) fn current_selection_anchor_point(&mut self) -> SourceTextPoint {
        if let Some(cross) = self.cross_line_selection {
            return cross.anchor;
        }
        let sel = self.document.selection();
        self.point_for_doc_offset(sel.anchor.byte_offset)
    }

    /// Clears cross-line selection state and removes stale highlights from mounted `SourceLine` rows.
    pub(super) fn clear_cross_line_selection(
        &mut self,
        keep_active_line: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        self.cross_line_selection = None;
        self.suppress_line_edit_sync = true;
        for (&line, entity) in &self.row_lines {
            let collapse_local = keep_active_line != Some(line);
            entity.update(cx, |source_line, cx| {
                source_line.set_projected_selection(None, false, cx);
                if collapse_local && !source_line.selected_range().is_empty() {
                    let caret = source_line.cursor_offset();
                    source_line.move_to_with_preferred_x(caret, None, cx);
                }
            });
        }
        self.suppress_line_edit_sync = false;
    }

    /// Commits a directed [`SourceTextRange`] to the shared document, projected rows, and events.
    pub(super) fn apply_text_range_selection(
        &mut self,
        range: SourceTextRange,
        cx: &mut Context<Self>,
    ) {
        let (start_pt, end_pt) = range.ordered();
        let reversed = range.is_reversed();
        let start_byte = self.doc_offset_for_point(start_pt);
        let end_byte = self.doc_offset_for_point(end_pt).max(start_byte);
        let doc_sel = SourceSelection::from_range(start_byte..end_byte, reversed);
        let _ = self.document.set_selection(doc_sel);
        self.active_line = range.focus.line;
        self.selection_anchor_line = Some(range.anchor.line);
        self.selected_lines = Some(range.line_span());
        self.cross_line_selection = (!range.is_empty()).then_some(range);
        self.sync_projected_selections(cx);
        cx.emit(SourceSurfaceEvent::SelectionChanged(doc_sel));
        cx.notify();
    }
}
