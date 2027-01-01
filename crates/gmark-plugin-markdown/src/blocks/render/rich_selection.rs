// @author kongweiguang

//! Support for highlighting matching selections of inline visual blocks, HTML flow blocks, YAML Frontmatter, and MathBlocks in RC3 & RC7 versions.
//!
//! Design constraints:
//! - It uniformly uses the GPUI real layout coordinates (`WrappedLine` / segment geometry
//!   `Bounds<Pixels>`) to map byte offsets. This solution addresses the issue where
//!   `last_layout`/`last_bounds == None` causes words to be unselectable or unclickable when
//!   bypassing `BlockTextElement`.
//! - All highlighted colors are consumed `ThemeColors::workbench.selection`, with no solid colors available. Additionally, no read-only `Preview` is used to create editable blinking carves.

use std::ops::Range;

use gpui::{Bounds, Pixels, Point, WrappedLine, point, px};

/// A snapshot of the hit distribution for individual, formatted read-only text streams (HTML streams or Frontmatter).
#[derive(Clone)]
pub struct HtmlFlowHitSegment {
    pub text_range: Range<usize>,
    pub bounds: Bounds<Pixels>,
    pub lines: Vec<WrappedLine>,
    pub line_height: Pixels,
}

/// Align any byte offset downward to the valid UTF-8 character boundary.
#[must_use]
pub fn clamp_utf8_boundary(text: &str, byte_offset: usize) -> usize {
    let mut idx = byte_offset.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Parse the YAML Frontmatter, and identify the starting byte offset of the main text in the complete source code, as well as the slice of the main text.
#[must_use]
pub fn frontmatter_body_byte_span(source: &str) -> Option<(usize, &str)> {
    let bom_len = if source.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    let rest = &source[bom_len..];
    let opening_end = rest.find('\n')?;
    if rest[..opening_end].trim_end() != "---" {
        return None;
    }
    let body_start = bom_len + opening_end + 1;
    let remainder = &source[body_start..];
    if matches!(remainder.trim_end(), "---" | "...") {
        return Some((body_start, ""));
    }
    let closing_start = remainder.rfind('\n')?;
    let closing = remainder[closing_start + 1..].trim_end();
    matches!(closing, "---" | "...").then_some((body_start, &remainder[..closing_start]))
}

/// Divide a single text segment into normal/sub-selected segments according to the active selection, allowing for precise selection highlighting during the drawing of inline paths.
#[must_use]
pub fn split_inline_piece_for_selection<'a>(
    text: &'a str,
    base_offset: usize,
    selection: Option<&Range<usize>>,
) -> Vec<(Range<usize>, &'a str, bool)> {
    if text.is_empty() {
        return Vec::new();
    }
    let piece_end = base_offset.saturating_add(text.len());
    let Some(sel) = selection.filter(|range| !range.is_empty()) else {
        return vec![(base_offset..piece_end, text, false)];
    };
    if sel.end <= base_offset || sel.start >= piece_end {
        return vec![(base_offset..piece_end, text, false)];
    }
    let rel_start = clamp_utf8_boundary(text, sel.start.saturating_sub(base_offset));
    let rel_end = clamp_utf8_boundary(text, sel.end.saturating_sub(base_offset)).max(rel_start);
    let mut out = Vec::with_capacity(3);
    if rel_start > 0 {
        out.push((
            base_offset..(base_offset + rel_start),
            &text[..rel_start],
            false,
        ));
    }
    if rel_end > rel_start {
        out.push((
            (base_offset + rel_start)..(base_offset + rel_end),
            &text[rel_start..rel_end],
            true,
        ));
    }
    if rel_end < text.len() {
        out.push(((base_offset + rel_end)..piece_end, &text[rel_end..], false));
    }
    out
}

/// Based on the geometric boundaries of the various segments recorded in the inline blocks, the window coordinates are deduced to a stable clean-text byte offset.
#[must_use]
pub fn mixed_inline_index_for_position(
    text: &str,
    segments: &[(Range<usize>, Bounds<Pixels>)],
    position: Point<Pixels>,
) -> Option<usize> {
    if segments.is_empty() {
        return None;
    }
    if text.is_empty() {
        return Some(0);
    }

    // 1. Directly hitting within a certain segment boundary: Derive the character position based on the proportion of segment X.
    for (range, bounds) in segments {
        if position.x >= bounds.left()
            && position.x <= bounds.right()
            && position.y >= bounds.top()
            && position.y <= bounds.bottom()
        {
            return Some(interpolate_offset_in_segment(
                text, range, *bounds, position.x,
            ));
        }
    }

    // 2. When falling above or below this block, it will be constrained at the beginning or end of the block.
    let min_top = segments
        .iter()
        .map(|(_, b)| b.top())
        .fold(Pixels::MAX, Pixels::min);
    let max_bottom = segments
        .iter()
        .map(|(_, b)| b.bottom())
        .fold(Pixels::MIN, Pixels::max);
    if position.y < min_top {
        return Some(0);
    }
    if position.y > max_bottom {
        return Some(text.len());
    }

    // 3. Spaces between segments that fall on the same visual line, or empty spaces at the end of lines: Prioritize finding the nearest segment based on vertical distance, and then horizontal distance if necessary.
    let mut best: Option<(f32, f32, Range<usize>, Bounds<Pixels>)> = None;
    for (range, bounds) in segments {
        let dy = if position.y < bounds.top() {
            f32::from(bounds.top() - position.y)
        } else if position.y > bounds.bottom() {
            f32::from(position.y - bounds.bottom())
        } else {
            0.0
        };
        let dx = if position.x < bounds.left() {
            f32::from(bounds.left() - position.x)
        } else if position.x > bounds.right() {
            f32::from(position.x - bounds.right())
        } else {
            0.0
        };
        let replace = match &best {
            None => true,
            Some((best_dy, best_dx, _, _)) => {
                dy < *best_dy - 0.5 || ((dy - *best_dy).abs() <= 0.5 && dx < *best_dx)
            }
        };
        if replace {
            best = Some((dy, dx, range.clone(), *bounds));
        }
    }
    let (_, _, range, bounds) = best?;
    if position.x <= bounds.left() {
        Some(clamp_utf8_boundary(text, range.start))
    } else if position.x >= bounds.right() {
        Some(clamp_utf8_boundary(text, range.end))
    } else {
        Some(interpolate_offset_in_segment(
            text, &range, bounds, position.x,
        ))
    }
}

fn interpolate_offset_in_segment(
    text: &str,
    range: &Range<usize>,
    bounds: Bounds<Pixels>,
    mouse_x: Pixels,
) -> usize {
    let start = clamp_utf8_boundary(text, range.start);
    let end = clamp_utf8_boundary(text, range.end).max(start);
    let slice = &text[start..end];
    if slice.is_empty() {
        return start;
    }
    let width = f32::from(bounds.size.width).max(1.0);
    let ratio = (f32::from(mouse_x - bounds.left()) / width).clamp(0.0, 1.0);
    let chars: Vec<(usize, char)> = slice.char_indices().collect();
    let count = chars.len();
    if count == 0 {
        return start;
    }
    let char_idx = ((ratio * count as f32).floor() as usize).min(count.saturating_sub(1));
    let char_start = chars[char_idx].0;
    let char_end = chars
        .get(char_idx + 1)
        .map(|(idx, _)| *idx)
        .unwrap_or(slice.len());
    let frac = ratio * count as f32 - char_idx as f32;
    let chosen = if frac > 0.75 { char_end } else { char_start };
    clamp_utf8_boundary(text, start.saturating_add(chosen))
}

/// Calculate the precise byte offset based on the actual `WrappedLine` snapshot recorded in the HTML stream or Frontmatter.
#[must_use]
pub fn html_flow_index_for_position(
    text: &str,
    segments: &[HtmlFlowHitSegment],
    position: Point<Pixels>,
) -> Option<usize> {
    if segments.is_empty() {
        return None;
    }
    if text.is_empty() {
        return Some(0);
    }

    let first_top = segments
        .iter()
        .map(|seg| seg.bounds.top())
        .fold(Pixels::MAX, Pixels::min);
    let last_bottom = segments
        .iter()
        .map(|seg| seg.bounds.bottom())
        .fold(Pixels::MIN, Pixels::max);
    if position.y < first_top {
        return Some(clamp_utf8_boundary(text, segments[0].text_range.start));
    }
    if position.y > last_bottom {
        return Some(clamp_utf8_boundary(
            text,
            segments.last().map_or(text.len(), |s| s.text_range.end),
        ));
    }

    let target = segments
        .iter()
        .find(|seg| position.y >= seg.bounds.top() && position.y <= seg.bounds.bottom())
        .or_else(|| {
            segments.iter().min_by(|a, b| {
                let da = vertical_distance(position.y, a.bounds);
                let db = vertical_distance(position.y, b.bounds);
                da.total_cmp(&db)
            })
        })?;
    let local =
        wrapped_lines_closest_index(&target.lines, target.bounds, target.line_height, position);
    let max_local = target
        .text_range
        .end
        .saturating_sub(target.text_range.start);
    let global = target.text_range.start.saturating_add(local.min(max_local));
    Some(clamp_utf8_boundary(text, global))
}

fn vertical_distance(y: Pixels, bounds: Bounds<Pixels>) -> f32 {
    if y < bounds.top() {
        f32::from(bounds.top() - y)
    } else if y > bounds.bottom() {
        f32::from(y - bounds.bottom())
    } else {
        0.0
    }
}

fn wrapped_lines_closest_index(
    lines: &[WrappedLine],
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    position: Point<Pixels>,
) -> usize {
    if lines.is_empty() {
        return 0;
    }
    if position.y < bounds.top() {
        return 0;
    }
    let mut line_origin = bounds.origin;
    let mut line_start = 0usize;
    for (idx, line) in lines.iter().enumerate() {
        let line_bottom = line_origin.y + line.size(line_height).height;
        if position.y <= line_bottom || idx + 1 == lines.len() {
            let within = point(
                position.x - line_origin.x,
                (position.y - line_origin.y).max(px(0.0)),
            );
            let local = match line.closest_index_for_position(within, line_height) {
                Ok(i) | Err(i) => i,
            };
            return line_start.saturating_add(local);
        }
        line_origin.y = line_bottom;
        line_start = line_start.saturating_add(line.len() + 1);
    }
    line_start
}
