// @author kongweiguang

//! Block text caret, selection geometry, and link/footnote matching tests.

use std::ops::Range;

use gpui::{Bounds, Pixels, Point, WrappedLine, px};

use super::*;
use crate::markdown::footnote::InlineFootnoteHit;
use crate::markdown::inline::InlineLinkHit;
pub fn position_for_offset(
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

pub fn cursor_bounds_for_offset(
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
    cursor_bounds_in_hard_line(
        layout,
        bounds,
        line_height,
        bounds.top() + wrapped_line_top(lines, line_height, line_idx),
        offset_in_line,
        align,
        cursor_width,
    )
}

/// Screen rendering and IME geometry share the same line wrap boundary and visual line alignment rules.
fn cursor_bounds_in_hard_line(
    layout: &WrappedLine,
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    line_top: Pixels,
    offset: usize,
    align: TextAlign,
    cursor_width: Pixels,
) -> Option<Bounds<Pixels>> {
    let offsets = wrapped_row_offsets(layout);
    let clamped = offset.min(layout.len());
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

pub fn range_bounds(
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

    // When there is a line wrap or a change in the number of lines, the focus/caret is anchored to the single visual line segment where it was located. This prevents the candidate box from jumping back to the beginning of the line due to multiple lines being combined into one.
    segments.last().copied()
}

struct HardLineSegmentLayout {
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    line_top: Pixels,
    align: TextAlign,
}

/// Reuse the row coordinates already used by the calling party, avoiding the need to recalculate the row height for each new selection.
fn extend_range_segments_for_hard_line(
    segments: &mut Vec<Bounds<Pixels>>,
    line: &WrappedLine,
    layout: HardLineSegmentLayout,
    range: Range<usize>,
    visual_rows: Range<usize>,
) {
    let HardLineSegmentLayout {
        bounds,
        line_height,
        line_top,
        align,
    } = layout;
    if range.is_empty() {
        return;
    }
    for row_idx in visual_rows {
        let row_start = if row_idx == 0 {
            0
        } else if let Some(offset) = wrap_boundary_offset(line, row_idx - 1) {
            offset
        } else {
            continue;
        };
        let row_end = wrap_boundary_offset(line, row_idx).unwrap_or_else(|| line.len());
        let seg_start = range.start.max(row_start).min(row_end);
        let seg_end = range.end.min(row_end).max(row_start);
        if seg_start >= seg_end {
            continue;
        }

        let row_start_x = line.unwrapped_layout.x_for_index(row_start);
        let start_x = line.unwrapped_layout.x_for_index(seg_start) - row_start_x;
        let end_x = line.unwrapped_layout.x_for_index(seg_end) - row_start_x;
        let origin_x = wrapped_row_origin_x(line, bounds, align, row_start, row_end);
        let y = line_top + line_height * row_idx as f32;
        segments.push(Bounds::from_corners(
            point(origin_x + start_x, y),
            point(origin_x + end_x, y + line_height),
        ));
    }
}

/// The caller such as input method can still obtain the complete geometry. Continuously hard-coding the cumulative row height can help control the overhead of large selections.
pub fn range_segment_bounds(
    lines: &[WrappedLine],
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    text: &str,
    range: Range<usize>,
    align: TextAlign,
) -> Vec<Bounds<Pixels>> {
    if range.start >= range.end || lines.is_empty() {
        return Vec::new();
    }

    let ranges = hard_line_ranges(text);
    let (start_line, start_offset) = line_index_for_offset(&ranges, range.start);
    let (end_line, end_offset) = line_index_for_offset(&ranges, range.end);
    let mut segments = Vec::new();
    let mut relative_top = wrapped_line_top(lines, line_height, start_line);

    for (line_idx, (line, hard_range)) in lines
        .iter()
        .zip(&ranges)
        .enumerate()
        .take(end_line + 1)
        .skip(start_line)
    {
        let line_start = if line_idx == start_line {
            start_offset
        } else {
            0
        };
        let line_end = if line_idx == end_line {
            end_offset
        } else {
            hard_range.len()
        };
        extend_range_segments_for_hard_line(
            &mut segments,
            line,
            HardLineSegmentLayout {
                bounds,
                line_height,
                line_top: bounds.top() + relative_top,
                align,
            },
            line_start..line_end,
            0..line.wrap_boundaries().len() + 1,
        );
        relative_top += wrapped_line_height(line, line_height);
    }

    segments
}

fn point_inside_bounds(bounds: Bounds<Pixels>, position: Point<Pixels>) -> bool {
    position.x >= bounds.left()
        && position.x < bounds.right()
        && position.y >= bounds.top()
        && position.y < bounds.bottom()
}

pub fn link_at_position<'a>(
    input: &'a Block,
    lines: &[WrappedLine],
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    position: Point<Pixels>,
) -> Option<&'a InlineLinkHit> {
    if input.is_source_raw_mode()
        || input.display_text().is_empty()
        || lines.is_empty()
        || position.y < bounds.top()
        || position.y >= bounds.bottom()
    {
        return None;
    }

    let text = input.display_text();
    let align = input.text_align();

    for span in input.inline_spans() {
        let Some(link) = span.link.as_ref() else {
            continue;
        };
        if span.range.is_empty() {
            continue;
        }

        for link_bounds in
            range_segment_bounds(lines, bounds, line_height, text, span.range.clone(), align)
        {
            if point_inside_bounds(link_bounds, position) {
                return Some(link);
            }
        }
    }

    None
}

pub fn footnote_at_position<'a>(
    input: &'a Block,
    lines: &[WrappedLine],
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    position: Point<Pixels>,
) -> Option<&'a InlineFootnoteHit> {
    if input.is_source_raw_mode()
        || input.display_text().is_empty()
        || lines.is_empty()
        || position.y < bounds.top()
        || position.y >= bounds.bottom()
    {
        return None;
    }

    let text = input.display_text();
    let align = input.text_align();

    for span in input.inline_spans() {
        let Some(footnote) = span.footnote.as_ref() else {
            continue;
        };
        if span.range.is_empty() {
            continue;
        }

        for footnote_bounds in
            range_segment_bounds(lines, bounds, line_height, text, span.range.clone(), align)
        {
            if point_inside_bounds(footnote_bounds, position) {
                return Some(footnote);
            }
        }
    }

    None
}
