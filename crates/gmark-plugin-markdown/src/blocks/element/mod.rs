// @author kongweiguang

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::*;
use smallvec::SmallVec;

use super::{
    Block, BlockImeCompositionOwner, SourceLayoutCacheKey, SourceLayoutMeasurement,
    code_highlight_color,
};
use crate::markdown::html::HtmlCssColor;
use gmark_ui::theme::{ThemeColors, ThemeManager};

const SOURCE_LINE_NUMBER_MIN_DIGITS: usize = 2;
const SOURCE_LINE_NUMBER_GAP: f32 = 12.0;
const SOURCE_LINE_NUMBER_DIGIT_WIDTH_RATIO: f32 = 0.62;

/// 仅构造当前可见硬行的绘制片段，避免高亮更新导致全文重新排版。
pub(super) fn source_line_decorations(
    line_range: Range<usize>,
    spans: &[(Range<usize>, Hsla)],
    base: Hsla,
    marked_range: Option<&Range<usize>>,
    underline_thickness: Pixels,
) -> SmallVec<[DecorationRun; 8]> {
    let mut runs = SmallVec::<[DecorationRun; 8]>::new();
    let mut start = line_range.start;
    let mut push = |range: Range<usize>, color| {
        let mut boundaries = [range.start, range.end, range.end, range.end];
        if let Some(marked) = marked_range {
            boundaries[1] = marked.start.clamp(range.start, range.end);
            boundaries[2] = marked.end.clamp(range.start, range.end);
            boundaries.sort_unstable();
        }
        for pair in boundaries.windows(2).filter(|pair| pair[0] < pair[1]) {
            let is_marked =
                marked_range.is_some_and(|marked| pair[0] < marked.end && marked.start < pair[1]);
            runs.push(DecorationRun {
                len: (pair[1] - pair[0]) as u32,
                color,
                background_color: None,
                underline: is_marked.then_some(UnderlineStyle {
                    color: Some(color),
                    thickness: underline_thickness,
                    wavy: false,
                }),
                strikethrough: None,
            });
        }
    };
    for (span, color) in spans {
        let span_start = start.max(span.start);
        let span_end = line_range.end.min(span.end);
        if span_end > span_start {
            push(start..span_start, base);
            push(span_start..span_end, *color);
            start = span_end;
        }
    }
    push(start..line_range.end, base);
    runs
}

/// 单行源码语法着色与 IME 候选下划线装饰参数。
pub(super) struct SourceLineDecorationStyle<'a> {
    pub(super) base: Hsla,
    pub(super) colors: &'a ThemeColors,
    pub(super) marked_range: Option<&'a Range<usize>>,
    pub(super) underline_thickness: Pixels,
}

/// 语法颜色与候选下划线仅覆盖可见硬行；候选替换后的偏移沿用输入法的源码映射。
pub(super) fn decorate_source_line(
    line: &WrappedLine,
    byte_start: usize,
    highlight: &super::CodeHighlightResult,
    input: &Block,
    style: &SourceLineDecorationStyle<'_>,
) -> Option<WrappedLine> {
    let base = style.base;
    let colors = style.colors;
    let marked_range = style.marked_range;
    let underline_thickness = style.underline_thickness;
    let end = byte_start + line.text.len();
    let first = highlight.spans.partition_point(|span| {
        input
            .ime_visible_range(&BlockImeCompositionOwner::BlockText, span.range.clone())
            .end
            <= byte_start
    });
    let mut spans = SmallVec::<[(Range<usize>, Hsla); 8]>::new();
    for span in &highlight.spans[first..] {
        let range =
            input.ime_visible_range(&BlockImeCompositionOwner::BlockText, span.range.clone());
        if range.start >= end {
            break;
        }
        if range.end > byte_start && !range.is_empty() {
            spans.push((range, code_highlight_color(colors, span.class)));
        }
    }
    if spans.is_empty() {
        return None;
    }
    let runs = source_line_decorations(
        byte_start..end,
        &spans,
        base,
        marked_range,
        underline_thickness,
    );
    Some(line.with_decoration_runs(runs))
}

pub(super) fn source_line_count(text: &str) -> usize {
    text.split('\n').count().max(1)
}

/// 按全文件最大行号预留数字宽度，边距由各源码表面独立决定。
pub fn source_line_number_digits_width(line_count: usize, font_size: Pixels) -> Pixels {
    let digits = (line_count.max(1).ilog10() as usize + 1).max(SOURCE_LINE_NUMBER_MIN_DIGITS);
    px(digits as f32 * f32::from(font_size) * SOURCE_LINE_NUMBER_DIGIT_WIDTH_RATIO)
}

/// Block 内的正文测量与绘制共用同一行号槽位和文本间距。
pub(super) fn source_line_number_gutter_width(line_count: usize, font_size: Pixels) -> Pixels {
    source_line_number_digits_width(line_count, font_size) + px(SOURCE_LINE_NUMBER_GAP)
}

pub(super) fn source_text_bounds(bounds: Bounds<Pixels>, gutter_width: Pixels) -> Bounds<Pixels> {
    if gutter_width <= px(0.0) {
        return bounds;
    }

    let max_gutter = (f32::from(bounds.size.width) - 1.0).max(0.0);
    let gutter_width = px(f32::from(gutter_width).min(max_gutter));
    Bounds::new(
        point(bounds.origin.x + gutter_width, bounds.origin.y),
        size(
            (bounds.size.width - gutter_width).max(px(1.0)),
            bounds.size.height,
        ),
    )
}

pub(super) struct VisibleHardLine {
    index: usize,
    top: Pixels,
    byte_start: usize,
    number_visible: bool,
}

/// 按真实裁剪范围保留相交硬行；软换行续行露出时不重复显示行号。
pub(super) fn visible_hard_lines(
    lines: &[WrappedLine],
    line_height: Pixels,
    origin: Pixels,
    clip_top: Pixels,
    clip_bottom: Pixels,
) -> SmallVec<[VisibleHardLine; 4]> {
    let mut visible = SmallVec::new();
    if clip_top >= clip_bottom {
        return visible;
    }
    let mut relative_top = px(0.0);
    let mut byte_start = 0;
    for (index, line) in lines.iter().enumerate() {
        let top = origin + relative_top;
        let next_relative_top = relative_top + wrapped_line_height(line, line_height);
        let bottom = origin + next_relative_top;
        if top >= clip_bottom {
            break;
        }
        if bottom > clip_top {
            visible.push(VisibleHardLine {
                index,
                top,
                byte_start,
                number_visible: top + line_height > clip_top,
            });
        }
        relative_top = next_relative_top;
        byte_start += line.text.len() + 1;
    }
    visible
}

use text_styles::{build_code_text_runs, build_text_runs};

/// Compute byte ranges of each hard-line (`\n`-separated) segment in the
/// visible text.  Index `i` in the returned Vec corresponds to the `i`-th
/// WrappedLine produced by `shape_text`.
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

/// Map a flat visible-text offset to `(line_index, offset_within_line)`.
pub(crate) fn line_index_for_offset(ranges: &[Range<usize>], offset: usize) -> (usize, usize) {
    let clamped = offset.min(ranges.last().map(|r| r.end).unwrap_or(0));
    for (i, range) in ranges.iter().enumerate() {
        if clamped <= range.end {
            return (i, clamped.saturating_sub(range.start));
        }
    }
    let last = ranges.len() - 1;
    (last, ranges[last].len())
}

pub fn aligned_line_left(line: &WrappedLine, bounds: Bounds<Pixels>, align: TextAlign) -> Pixels {
    let slack = (bounds.size.width - line.width()).max(px(0.0));
    match align {
        TextAlign::Left => bounds.left(),
        TextAlign::Center => bounds.left() + slack / 2.0,
        TextAlign::Right => bounds.left() + slack,
    }
}

pub(crate) fn wrapped_line_height(line: &WrappedLine, line_height: Pixels) -> Pixels {
    line.size(line_height).height
}

pub(crate) fn wrapped_line_top(
    lines: &[WrappedLine],
    line_height: Pixels,
    line_idx: usize,
) -> Pixels {
    lines.iter().take(line_idx).fold(px(0.0), |height, line| {
        height + wrapped_line_height(line, line_height)
    })
}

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

pub(super) fn wrap_boundary_offset(line: &WrappedLine, wrap_idx: usize) -> Option<usize> {
    let boundary = line.wrap_boundaries().get(wrap_idx)?;
    let run = line.unwrapped_layout.runs.get(boundary.run_ix)?;
    let glyph = run.glyphs.get(boundary.glyph_ix)?;
    Some(glyph.index)
}

pub(super) fn wrapped_row_offsets(line: &WrappedLine) -> Vec<usize> {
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

/// Resolves the visual row containing a caret, treating a wrap boundary as the next row's start.
pub(crate) fn visual_row_range_for_offset(
    line: &WrappedLine,
    offset: usize,
) -> Option<Range<usize>> {
    let offsets = wrapped_row_offsets(line);
    if offsets.len() < 2 {
        return Some(0..line.len());
    }

    let offset = offset.min(line.len());
    let row_count = offsets.len() - 1;
    let row = (0..row_count)
        .find(|row| offset < offsets[row + 1])
        .unwrap_or(row_count - 1);
    Some(offsets[row]..offsets[row + 1])
}

pub(super) fn wrapped_row_origin_x(
    line: &WrappedLine,
    bounds: Bounds<Pixels>,
    align: TextAlign,
    row_start: usize,
    row_end: usize,
) -> Pixels {
    let row_width =
        line.unwrapped_layout.x_for_index(row_end) - line.unwrapped_layout.x_for_index(row_start);
    let align_width = line.width();
    let slack = (align_width - row_width).max(px(0.0));
    let line_left = aligned_line_left(line, bounds, align);
    match align {
        TextAlign::Left => line_left,
        TextAlign::Center => line_left + slack / 2.0,
        TextAlign::Right => line_left + slack,
    }
}

mod code_language_input;
mod geometry;
mod text;
mod text_element;
mod text_paint;
mod text_prepaint;
mod text_styles;

pub use code_language_input::CodeLanguageInputElement;
pub use geometry::{
    cursor_bounds_for_offset, footnote_at_position, link_at_position, position_for_offset,
    range_bounds, range_segment_bounds,
};
use geometry::{visible_cursor_bounds, visible_selection_bounds};
pub use text::BlockTextElement;
pub(crate) use text::{
    BlockTextRequestLayoutState, PrepaintState, measured_text_size, reshape_plain_source,
    shared_source_paint_syntax, source_text_viewport_bounds,
};
