// @author kongweiguang

//! 块文本光标、选区几何与链接/脚注命中测试。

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

/// 视口外的光标无须绘制，复用硬行的字节与纵坐标避免每次闪烁重扫全文。
pub(super) fn visible_cursor_bounds(
    lines: &[WrappedLine],
    visible: &[VisibleHardLine],
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    offset: usize,
    align: TextAlign,
    cursor_width: Pixels,
) -> Option<Bounds<Pixels>> {
    for row in visible {
        let layout = lines.get(row.index)?;
        if let Some(local) = offset.checked_sub(row.byte_start)
            && local <= layout.text.len()
        {
            return cursor_bounds_in_hard_line(
                layout,
                bounds,
                line_height,
                row.top,
                local,
                align,
                cursor_width,
            );
        }
    }
    None
}

/// 屏幕绘制与 IME 几何共用软换行边界和对齐规则。
fn cursor_bounds_in_hard_line(
    layout: &WrappedLine,
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    line_top: Pixels,
    offset: usize,
    align: TextAlign,
    cursor_width: Pixels,
) -> Option<Bounds<Pixels>> {
    let origin_x = aligned_line_left(layout, bounds, align);
    let cursor_pos = position_for_offset(layout, offset, line_height, true)?;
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
            range.start,
            align,
            px(1.0),
        );
    }

    let mut union = segments[0];
    for segment in segments.iter().skip(1) {
        union = Bounds::from_corners(
            point(
                union.left().min(segment.left()),
                union.top().min(segment.top()),
            ),
            point(
                union.right().max(segment.right()),
                union.bottom().max(segment.bottom()),
            ),
        );
    }
    Some(union)
}

struct HardLineSegmentLayout {
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    line_top: Pixels,
    align: TextAlign,
}

/// 复用调用方已有的行坐标，避免长选区为每行重新累计前面的行高。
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

/// 描绘选区只需要当前视口，保留完整字节选区供编辑、复制与辅助功能读取。
pub(super) fn visible_selection_bounds(
    lines: &[WrappedLine],
    visible: &[VisibleHardLine],
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    range: Range<usize>,
    align: TextAlign,
    viewport: Range<Pixels>,
) -> Vec<Bounds<Pixels>> {
    if visible.is_empty() || range.is_empty() {
        return Vec::new();
    }

    let mut segments = Vec::new();
    for row in visible {
        let Some(line) = lines.get(row.index) else {
            break;
        };
        let start = range.start.max(row.byte_start);
        let end = range.end.min(row.byte_start + line.text.len());
        if start < end {
            let start_row = ((viewport.start - row.top) / line_height).floor().max(0.0) as usize;
            let end_row = (((viewport.end - row.top) / line_height).ceil().max(0.0) as usize)
                .min(line.wrap_boundaries().len() + 1);
            extend_range_segments_for_hard_line(
                &mut segments,
                line,
                HardLineSegmentLayout {
                    bounds,
                    line_height,
                    line_top: row.top,
                    align,
                },
                start - row.byte_start..end - row.byte_start,
                start_row..end_row,
            );
        }
    }
    segments
}

/// 输入法等调用方仍可取得完整几何，连续硬行共用累计行高以控制大选区开销。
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
