// @author kongweiguang

//! Wrapped-line geometry, hit-testing, horizontal panning, and incremental reshaping helpers for `SourceLine`.

use std::ops::Range;

use gpui::{
    Bounds, Pixels, Point, Result, SharedString, Size, TextAlign, TextRun, Window,
    WindowTextSystem, WrappedLine, point, px, size,
};

/// Returns the byte ranges of each `\n`-delimited hard line in `text`.
#[must_use]
pub(crate) fn hard_line_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut start = 0;
    for (idx, _) in text.match_indices('\n') {
        ranges.push(start..idx);
        start = idx + 1;
    }
    ranges.push(start..text.len());
    ranges
}

/// Maps a flat UTF-8 byte offset to `(hard_line_index, offset_within_line)`.
#[must_use]
pub(crate) fn line_index_for_offset(ranges: &[Range<usize>], offset: usize) -> (usize, usize) {
    let clamped = offset.min(ranges.last().map_or(0, |range| range.end));
    for (index, range) in ranges.iter().enumerate() {
        if clamped <= range.end {
            return (index, clamped.saturating_sub(range.start));
        }
    }
    let last = ranges.len().saturating_sub(1);
    (last, ranges.get(last).map_or(0, Range::len))
}

/// Computes the visual height of one `WrappedLine` given the active line height.
#[must_use]
pub(crate) fn wrapped_line_height(line: &WrappedLine, line_height: Pixels) -> Pixels {
    line.size(line_height).height
}

/// Computes the cumulative top Y offset of `line_idx` inside `lines`.
#[must_use]
pub(crate) fn wrapped_line_top(
    lines: &[WrappedLine],
    line_height: Pixels,
    line_idx: usize,
) -> Pixels {
    lines.iter().take(line_idx).fold(px(0.0), |height, line| {
        height + wrapped_line_height(line, line_height)
    })
}

/// Finds the hard-line index and line-local Y coordinate corresponding to `relative_y`.
#[must_use]
pub(crate) fn wrapped_line_for_y(
    lines: &[WrappedLine],
    line_height: Pixels,
    relative_y: Pixels,
) -> Option<(usize, Pixels)> {
    if lines.is_empty() {
        return None;
    }
    let mut top = px(0.0);
    for (line_idx, line) in lines.iter().enumerate() {
        let height = wrapped_line_height(line, line_height);
        if relative_y < top + height || line_idx + 1 == lines.len() {
            return Some((line_idx, (relative_y - top).max(px(0.0))));
        }
        top += height;
    }
    Some((lines.len() - 1, px(0.0)))
}

/// Resolves the byte offset of a soft-wrap boundary inside `line`.
pub(crate) fn wrap_boundary_offset(line: &WrappedLine, wrap_idx: usize) -> Option<usize> {
    let boundary = line.wrap_boundaries().get(wrap_idx)?;
    let run = line.unwrapped_layout.runs.get(boundary.run_ix)?;
    let glyph = run.glyphs.get(boundary.glyph_ix)?;
    Some(glyph.index)
}

/// Returns ordered visual-row start/end byte offsets inside one `WrappedLine`.
#[must_use]
pub(crate) fn wrapped_row_offsets(line: &WrappedLine) -> Vec<usize> {
    let mut offsets = Vec::with_capacity(line.wrap_boundaries().len() + 2);
    offsets.push(0);
    for wrap_idx in 0..line.wrap_boundaries().len() {
        if let Some(offset) = wrap_boundary_offset(line, wrap_idx) {
            offsets.push(offset.min(line.len()));
        }
    }
    offsets.push(line.len());
    offsets.dedup();
    offsets
}

/// Returns the aligned left origin X for `line` inside `bounds`.
#[must_use]
pub(crate) fn aligned_line_left(
    line: &WrappedLine,
    bounds: Bounds<Pixels>,
    align: TextAlign,
) -> Pixels {
    let slack = (bounds.size.width - line.width()).max(px(0.0));
    match align {
        TextAlign::Left => bounds.left(),
        TextAlign::Center => bounds.left() + slack / 2.0,
        TextAlign::Right => bounds.left() + slack,
    }
}

/// Returns the aligned left origin X for one visual row inside `line`.
#[must_use]
pub(crate) fn wrapped_row_origin_x(
    line: &WrappedLine,
    bounds: Bounds<Pixels>,
    align: TextAlign,
    row_start: usize,
    row_end: usize,
) -> Pixels {
    let row_width =
        line.unwrapped_layout.x_for_index(row_end) - line.unwrapped_layout.x_for_index(row_start);
    let slack = (line.width() - row_width).max(px(0.0));
    let line_left = aligned_line_left(line, bounds, align);
    match align {
        TextAlign::Left => line_left,
        TextAlign::Center => line_left + slack / 2.0,
        TextAlign::Right => line_left + slack,
    }
}

/// Computes the visual `(x, y)` coordinates of `offset` within one `WrappedLine`.
#[must_use]
pub(crate) fn position_for_offset(
    line: &WrappedLine,
    offset: usize,
    line_height: Pixels,
    prefer_next_wrap_start: bool,
) -> Option<Point<Pixels>> {
    let offsets = wrapped_row_offsets(line);
    for row_idx in 0..offsets.len().saturating_sub(1) {
        let row_start = offsets[row_idx];
        let row_end = offsets[row_idx + 1];
        let is_start_of_wrapped_row = prefer_next_wrap_start && row_idx > 0 && offset == row_start;
        if is_start_of_wrapped_row || (offset >= row_start && offset < row_end) {
            let row_start_x = line.unwrapped_layout.x_for_index(row_start);
            let x = line.unwrapped_layout.x_for_index(offset) - row_start_x;
            return Some(point(x, line_height * row_idx as f32));
        }
    }
    line.position_for_index(offset, line_height)
}

/// Computes the cursor rectangle for `offset` inside multi-line shaped `lines`.
#[must_use]
pub(crate) fn cursor_bounds_for_offset(
    lines: &[WrappedLine],
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    text: &str,
    offset: usize,
    align: TextAlign,
    cursor_width: Pixels,
) -> Option<Bounds<Pixels>> {
    let ranges = hard_line_ranges(text);
    let (line_idx, offset_in_line) = line_index_for_offset(&ranges, offset);
    let layout = lines.get(line_idx)?;
    let line_top = bounds.top() + wrapped_line_top(lines, line_height, line_idx);
    let offsets = wrapped_row_offsets(layout);
    let clamped = offset_in_line.min(layout.len());
    for row_idx in 0..offsets.len().saturating_sub(1) {
        let row_start = offsets[row_idx];
        let row_end = offsets[row_idx + 1];
        let is_last_row = row_idx + 1 == offsets.len() - 1;
        let is_start_of_wrapped_row = row_idx > 0 && clamped == row_start;
        if is_start_of_wrapped_row
            || (clamped >= row_start && clamped < row_end)
            || (is_last_row && clamped == row_end)
        {
            let row_start_x = layout.unwrapped_layout.x_for_index(row_start);
            let x = layout.unwrapped_layout.x_for_index(clamped) - row_start_x;
            let origin_x = wrapped_row_origin_x(layout, bounds, align, row_start, row_end);
            return Some(Bounds::new(
                point(origin_x + x, line_top + line_height * row_idx as f32),
                size(cursor_width, line_height),
            ));
        }
    }
    let origin_x = aligned_line_left(layout, bounds, align);
    let cursor_pos = position_for_offset(layout, clamped, line_height, true)?;
    Some(Bounds::new(
        point(origin_x + cursor_pos.x, line_top + cursor_pos.y),
        size(cursor_width, line_height),
    ))
}

/// Splits a UTF-8 byte range into per-visual-row highlight rectangles.
#[must_use]
pub(crate) fn range_segment_bounds(
    lines: &[WrappedLine],
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    text: &str,
    range: Range<usize>,
    align: TextAlign,
) -> Vec<Bounds<Pixels>> {
    if range.is_empty() || lines.is_empty() {
        return Vec::new();
    }
    let ranges = hard_line_ranges(text);
    let mut segments = Vec::new();
    let mut top = bounds.top();
    for (line_idx, line) in lines.iter().enumerate() {
        let Some(hard_range) = ranges.get(line_idx) else {
            break;
        };
        let overlap_start = range.start.max(hard_range.start);
        let overlap_end = range.end.min(hard_range.end);
        if overlap_start < overlap_end {
            let local = (overlap_start - hard_range.start)..(overlap_end - hard_range.start);
            let offsets = wrapped_row_offsets(line);
            for row_idx in 0..offsets.len().saturating_sub(1) {
                let row_start = offsets[row_idx];
                let row_end = offsets[row_idx + 1];
                let seg_start = local.start.max(row_start);
                let seg_end = local.end.min(row_end);
                if seg_start >= seg_end {
                    continue;
                }
                let row_start_x = line.unwrapped_layout.x_for_index(row_start);
                let origin_x = wrapped_row_origin_x(line, bounds, align, row_start, row_end);
                let left = origin_x + (line.unwrapped_layout.x_for_index(seg_start) - row_start_x);
                let right = origin_x + (line.unwrapped_layout.x_for_index(seg_end) - row_start_x);
                let row_top = top + line_height * row_idx as f32;
                segments.push(Bounds::from_corners(
                    point(left, row_top),
                    point(right.max(left + px(1.0)), row_top + line_height),
                ));
            }
        }
        top += wrapped_line_height(line, line_height);
    }
    segments
}

/// Computes the single visual-row bounding box anchored at the range focus/end (or caret box if empty)
/// for IME candidate placement without jumping back to column 0 across soft wraps.
#[must_use]
pub(crate) fn range_bounds(
    lines: &[WrappedLine],
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    text: &str,
    range: Range<usize>,
    align: TextAlign,
) -> Option<Bounds<Pixels>> {
    let segments = range_segment_bounds(lines, bounds, line_height, text, range.clone(), align);
    if segments.is_empty() {
        return cursor_bounds_for_offset(
            lines,
            bounds,
            line_height,
            text,
            range.end,
            align,
            px(1.0),
        );
    }
    segments.last().copied()
}

/// Computes total bounding size of shaped hard lines plus any leading line-number gutter.
#[must_use]
pub(crate) fn measured_text_size(
    lines: &[WrappedLine],
    line_height: Pixels,
    gutter_width: Pixels,
) -> Size<Pixels> {
    let mut total_size: Size<Pixels> = Size::default();
    for line in lines {
        let line_size = line.size(line_height);
        total_size.height += line_size.height;
        total_size.width = total_size.width.max(line_size.width);
    }
    if total_size.height <= px(0.0) {
        total_size.height = line_height;
    }
    total_size.width += gutter_width;
    total_size
}

/// Parameters controlling horizontal viewport panning for unwrapped long source lines.
pub(crate) struct HorizontalPanContext {
    pub(crate) soft_wrap: bool,
    pub(crate) focused: bool,
    pub(crate) is_selecting: bool,
    pub(crate) previous_offset: Pixels,
    pub(crate) cursor: usize,
    pub(crate) line_height: Pixels,
}

/// Computes horizontal viewport translation for unwrapped long source lines so the caret stays visible.
///
/// Preserves the current offset during pointer drag selection so anchor geometry does not drift mid-gesture.
#[must_use]
pub(crate) fn horizontal_pan_bounds(
    params: HorizontalPanContext,
    lines: &[WrappedLine],
    bounds: Bounds<Pixels>,
    window: &Window,
) -> (Bounds<Pixels>, Pixels) {
    if params.soft_wrap {
        return (bounds, px(0.0));
    }
    let mask = window.content_mask().bounds;
    if bounds.left() < mask.left() - px(0.5) || bounds.right() > mask.right() + px(0.5) {
        return (bounds, px(0.0));
    }
    let right = bounds
        .right()
        .min(mask.right())
        .min(window.viewport_size().width);
    let width = (right - bounds.left()).max(px(1.0));
    let margin = px(8.0).min(width / 4.0);
    let text_width = lines
        .first()
        .map_or(px(0.0), |line| line.size(params.line_height).width);
    let maximum = (text_width - width + margin).max(px(0.0));
    let mut offset = params.previous_offset.max(px(0.0)).min(maximum);
    if params.focused
        && !params.is_selecting
        && let Some(position) = lines
            .first()
            .and_then(|line| line.position_for_index(params.cursor, params.line_height))
    {
        if position.x - offset < margin {
            offset = (position.x - margin).max(px(0.0));
        } else if position.x - offset > width - margin {
            offset = (position.x - width + margin).min(maximum);
        }
    }
    let mut translated = bounds;
    translated.origin.x -= offset;
    (translated, offset)
}

/// Incrementally reshapes only modified middle hard lines, reusing unchanged prefix and suffix lines.
pub(crate) fn reshape_plain_source(
    text_system: &WindowTextSystem,
    previous: &[WrappedLine],
    text: &str,
    line_count: usize,
    run: &TextRun,
    font_size: Pixels,
    wrap_width: Option<Pixels>,
) -> Result<Vec<WrappedLine>> {
    let prefix = previous
        .iter()
        .zip(text.split('\n'))
        .take_while(|(line, next)| line.text.as_ref() == *next)
        .count();
    let suffix = previous[prefix..]
        .iter()
        .rev()
        .zip(text.rsplit('\n'))
        .take(line_count.saturating_sub(prefix))
        .take_while(|(line, next)| line.text.as_ref() == *next)
        .count();
    let mut result = Vec::with_capacity(line_count);
    result.extend_from_slice(&previous[..prefix]);
    if prefix + suffix < line_count {
        let start = previous[..prefix]
            .iter()
            .map(|line| line.text.len() + 1)
            .sum::<usize>();
        let tail = previous[previous.len() - suffix..]
            .iter()
            .map(|line| line.text.len() + 1)
            .sum::<usize>();
        let changed: SharedString = text[start..text.len() - tail].to_owned().into();
        let mut changed_run = run.clone();
        changed_run.len = changed.len();
        result.extend(text_system.shape_text(
            changed,
            font_size,
            &[changed_run],
            wrap_width,
            None,
        )?);
    }
    result.extend_from_slice(&previous[previous.len() - suffix..]);
    Ok(result)
}
