// @author kongweiguang

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::*;
use smallvec::SmallVec;

use super::{Block, BlockImeCompositionOwner, code_highlight_color};
use gmark_ui::theme::{ThemeColors, ThemeManager};

/// Map the clean byte range of the code virtual slice to the current IME candidate visible
/// coordinates, and safely extract the corresponding window text. `request_layout` and `prepaint`
/// share this entry, ensuring that the layout, highlighting, and caret coordinates are strictly
/// consistent during IME combination.
pub(super) fn ime_visible_slice(
    input: &Block,
    full_text: &SharedString,
    line_slice: Option<&text::TextLineSlice>,
) -> (Option<Range<usize>>, SharedString) {
    let Some(slice) = line_slice else {
        return (None, full_text.clone());
    };
    let owner = BlockImeCompositionOwner::BlockText;
    let raw_range = input.ime_visible_range(&owner, slice.byte_range.clone());
    let clamped = gmark_ui::text::ime::clamp_ime_range(full_text.as_ref(), raw_range);
    let text_len = full_text.len();
    let visible_range =
        clamped.start.min(clamped.end).min(text_len)..clamped.start.max(clamped.end).min(text_len);
    let window_text = full_text
        .as_ref()
        .get(visible_range.clone())
        .map(|slice_text| SharedString::from(slice_text.to_owned()))
        .unwrap_or_default();
    (Some(visible_range), window_text)
}

pub(super) fn source_line_count(text: &str) -> usize {
    text.split('\n').count().max(1)
}

/// The number of digits reserved for the maximum line number of the entire file is determined by this value. The margins are determined independently for each piece of source code.
pub fn source_line_number_digits_width(line_count: usize, font_size: Pixels) -> Pixels {
    gmark_ui::text::source_line_number_digits_width(line_count, font_size)
}

/// The text measurement within the block is calculated and displayed using the same slot number and text spacing.
pub(super) fn source_line_number_gutter_width(line_count: usize, font_size: Pixels) -> Pixels {
    gmark_ui::text::source_line_number_gutter_width(line_count, font_size)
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
    number_visible: bool,
}

/// Retain intersecting hard lines according to the actual clip range; when the line wrap is extended, do not repeat the line numbers.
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
                number_visible: top + line_height > clip_top,
            });
        }
        relative_top = next_relative_top;
    }
    visible
}

use text_styles::{build_code_text_runs, build_code_text_runs_window, build_text_runs};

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
mod text_layout_cache;
mod text_paint;
mod text_prepaint;
mod text_styles;

pub use code_language_input::CodeLanguageInputElement;
pub use geometry::{
    cursor_bounds_for_offset, footnote_at_position, link_at_position, position_for_offset,
    range_bounds, range_segment_bounds,
};
pub use text::BlockTextElement;
pub(crate) use text::TextSliceHitGeometry;
pub(crate) use text::{BlockTextRequestLayoutState, PrepaintState, measured_text_size};
pub(crate) use text_layout_cache::{
    TextLayoutCacheStore, advance_layout_generation, invalidate_layout_cache_for_mutation,
    prune_stale_layout_blocks, record_layout_deferred_processed, record_layout_refresh_plan,
    remove_block_layout_cache, set_text_layout_cache_budget, shape_shared_text_cached,
    text_layout_cache_budget, text_layout_cache_stats,
};
pub(crate) use text_styles::{
    html_css_color_to_hsla, inline_script_metrics, plain_inline_span, resolve_inline_run_color,
    resolve_inline_run_font,
};
