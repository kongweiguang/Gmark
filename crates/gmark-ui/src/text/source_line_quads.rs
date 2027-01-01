// @author kongweiguang

//! Selection, search-highlight (with active-find overlap suppression), gutter, and caret quad builders for [`SourceLine`].

use std::ops::Range;

use gpui::{
    BorderStyle, Bounds, Corners, Edges, Hsla, PaintQuad, Pixels, ShapedLine, SharedString,
    TextAlign, TextRun, UnderlineStyle, Window, WrappedLine, fill, point, px, size,
};

use super::ime::clamp_ime_range;
use super::source_geometry::{cursor_bounds_for_offset, range_segment_bounds, wrapped_line_height};
use super::source_layout::source_line_separator_x;
use super::source_line::SourceLine;
use crate::theme::Theme;

/// Groups painted highlight and caret quads prepared during `SourceLineElement::prepaint`.
pub(super) struct PreparedLineQuads {
    pub(super) line_numbers: Vec<(Pixels, ShapedLine)>,
    pub(super) gutter_separator: Option<PaintQuad>,
    pub(super) indent_guide_quads: Vec<PaintQuad>,
    pub(super) occurrence_quads: Vec<PaintQuad>,
    pub(super) bracket_quads: Vec<PaintQuad>,
    pub(super) symbol_hover_quads: Vec<PaintQuad>,
    pub(super) selection_quads: Vec<PaintQuad>,
    pub(super) find_match_quads: Vec<PaintQuad>,
    pub(super) cursor_quad: Option<PaintQuad>,
}

/// Geometry and theme inputs bundled for [`build_line_quads`].
pub(super) struct LineQuadContext<'a> {
    pub(super) theme: &'a Theme,
    pub(super) lines: &'a [WrappedLine],
    pub(super) display_text: &'a str,
    pub(super) bounds: Bounds<Pixels>,
    pub(super) gutter_adjusted: Bounds<Pixels>,
    pub(super) text_bounds: Bounds<Pixels>,
    pub(super) line_height: Pixels,
}

/// Builds paint-only code-reading overlays below selection, find matches, text, and the caret.
///
/// The indent guides use the already paned text positions as their reference points. Meanwhile, the
/// range overlay function maps the source UTF-8 character ranges based on the input from the IME.
/// None of these inputs are involved in any text shaping or layout operations. The line number
/// slots operate independently of horizontal scrolling, ensuring that the separation lines remain
/// stable and consistent across different editing scenarios.
pub(super) fn build_line_quads(
    input: &SourceLine,
    ctx: LineQuadContext<'_>,
    window: &Window,
) -> PreparedLineQuads {
    let LineQuadContext {
        theme,
        lines,
        display_text,
        bounds,
        gutter_adjusted,
        text_bounds,
        line_height,
    } = ctx;
    let wb = &theme.colors.workbench;
    let style = window.text_style();
    let font_size = style.font_size.to_pixels(window.rem_size());
    let focused = input.is_input_focused(window);
    let (selected_range, reversed) = input.active_visible_selection();
    let cursor = if reversed {
        selected_range.start
    } else {
        selected_range.end
    };

    let line_numbers = if input.show_line_numbers {
        let mut y = text_bounds.top();
        lines
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let label = (index + 1).to_string();
                let shaped = window.text_system().shape_line(
                    SharedString::from(label.clone()),
                    font_size,
                    &[TextRun {
                        len: label.len(),
                        font: style.font(),
                        color: wb.text_tertiary,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }],
                    None,
                );
                let row_top = y;
                y += wrapped_line_height(line, line_height);
                (row_top, shaped)
            })
            .collect()
    } else {
        Vec::new()
    };

    let gutter_separator = input
        .show_line_numbers
        .then(|| source_line_separator_x(bounds.left(), gutter_adjusted.left(), font_size))
        .flatten()
        .map(|x| {
            fill(
                Bounds::new(point(x, bounds.top()), size(px(1.0), bounds.size.height)),
                wb.border_subtle.opacity(0.7),
            )
        });

    let indent_guide_quads = if input.indent_guide_columns.is_empty() {
        Vec::new()
    } else {
        // Shape one monospace zero per frame, not one glyph per guide column.
        let shaped_zero = window.text_system().shape_line(
            SharedString::from("0"),
            font_size,
            &[TextRun {
                len: 1,
                font: style.font(),
                color: wb.text_primary,
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        );
        let char_width = shaped_zero.x_for_index(1);
        if char_width <= px(0.0) {
            Vec::new()
        } else {
            input
                .indent_guide_columns
                .iter()
                .filter_map(|column| {
                    // `text_bounds` already includes `horizontal_offset`; do not apply it twice.
                    let x = text_bounds.left() + char_width * *column as f32;
                    if x < text_bounds.left() || x > bounds.right() {
                        return None;
                    }
                    Some(fill(
                        Bounds::new(point(x, bounds.top()), size(px(1.0), bounds.size.height)),
                        wb.border_subtle.opacity(0.45),
                    ))
                })
                .collect()
        }
    };

    let highlight_geometry = RangeHighlightGeometry {
        lines,
        display_text,
        text_bounds,
        line_height,
    };
    let occurrence_quads = range_highlight_quads(
        input,
        &input.occurrence_highlights,
        &highlight_geometry,
        wb.control_hover.opacity(0.75),
        None,
    );
    let bracket_quads = range_highlight_quads(
        input,
        &input.bracket_highlights,
        &highlight_geometry,
        wb.accent_soft.opacity(0.75),
        Some(wb.accent.opacity(0.55)),
    );
    let symbol_hover_quads =
        build_symbol_hover_quads(input, &highlight_geometry, theme.colors.text_link);

    let has_projected = input
        .projected_selection
        .as_ref()
        .is_some_and(|r| !r.is_empty());
    let suppress_selection = input.selection_suppressed_by_active_find();
    let selection_quads = if (focused || has_projected)
        && !selected_range.is_empty()
        && !suppress_selection
        && !lines.is_empty()
    {
        range_segment_bounds(
            lines,
            text_bounds,
            line_height,
            display_text,
            selected_range.clone(),
            TextAlign::Left,
        )
        .into_iter()
        .map(|segment| fill(segment, wb.selection))
        .collect()
    } else {
        Vec::new()
    };

    let mut find_match_quads = Vec::new();
    if !input.search_highlights.is_empty() && !lines.is_empty() {
        let match_bg = theme.colors.find_match_bg;
        let active_bg = theme.colors.find_match_active_bg;
        let mut active_border = active_bg;
        active_border.a = (active_border.a * 1.9).clamp(0.65, 0.92);
        for (index, range) in input.search_highlights.iter().enumerate() {
            if range.is_empty() {
                continue;
            }
            let visible_range = input.ime_visible_range(range.clone());
            if visible_range.is_empty() {
                continue;
            }
            let is_active = input.active_search_highlight == Some(index);
            for segment in range_segment_bounds(
                lines,
                text_bounds,
                line_height,
                display_text,
                visible_range,
                TextAlign::Left,
            ) {
                if is_active {
                    find_match_quads.push(PaintQuad {
                        bounds: segment,
                        corner_radii: Corners::all(px(2.5)),
                        background: active_bg.into(),
                        border_widths: Edges::all(px(1.0)),
                        border_color: active_border,
                        border_style: BorderStyle::Solid,
                    });
                } else {
                    let mut quad = fill(segment, match_bg);
                    quad.corner_radii = Corners::all(px(2.0));
                    find_match_quads.push(quad);
                }
            }
        }
    }

    let cursor_opacity = input.cursor_opacity();
    let cursor_quad = if input.caret_paintable(focused) && cursor_opacity > 0.0 && !lines.is_empty()
    {
        cursor_bounds_for_offset(
            lines,
            text_bounds,
            line_height,
            display_text,
            cursor,
            TextAlign::Left,
            px(theme.dimensions.cursor_width),
        )
        .map(|caret_bounds| {
            let mut color = wb.caret;
            color.a *= cursor_opacity;
            fill(caret_bounds, color)
        })
    } else {
        // Skipping the quad in the hidden phase avoids paint work and keeps first-frame tests solid.
        None
    };

    PreparedLineQuads {
        line_numbers,
        gutter_separator,
        indent_guide_quads,
        occurrence_quads,
        bracket_quads,
        symbol_hover_quads,
        selection_quads,
        find_match_quads,
        cursor_quad,
    }
}

/// Paints indent guides, occurrences, then brackets and returns their counts in that order.
///
/// Keeping this sequence beside the quad builder prevents future overlay work from accidentally
/// covering selection, find matches, text, or the caret.
pub(super) fn paint_code_reading_quads(
    quads: &mut PreparedLineQuads,
    window: &mut Window,
) -> (usize, usize, usize) {
    let counts = (
        quads.indent_guide_quads.len(),
        quads.occurrence_quads.len(),
        quads.bracket_quads.len(),
    );
    for quad in quads.indent_guide_quads.drain(..) {
        window.paint_quad(quad);
    }
    for quad in quads.occurrence_quads.drain(..) {
        window.paint_quad(quad);
    }
    for quad in quads.bracket_quads.drain(..) {
        window.paint_quad(quad);
    }
    counts
}

/// Paints symbol hover underlines after glyphs so the accent remains crisp over selection fills.
pub(super) fn paint_symbol_hover_quads(
    quads: &mut PreparedLineQuads,
    window: &mut Window,
) -> usize {
    let count = quads.symbol_hover_quads.len();
    for quad in quads.symbol_hover_quads.drain(..) {
        window.paint_quad(quad);
    }
    count
}

/// Shaped-line geometry shared by occurrence, bracket, and symbol hover overlay builders.
struct RangeHighlightGeometry<'a> {
    lines: &'a [WrappedLine],
    display_text: &'a str,
    text_bounds: Bounds<Pixels>,
    line_height: Pixels,
}

/// Maps source ranges through IME and builds rounded segments without reshaping text.
///
/// A shared builder keeps occurrence and bracket geometry identical; only their semantic paint
/// tokens differ, and empty or out-of-document ranges naturally produce no segments.
fn range_highlight_quads(
    input: &SourceLine,
    ranges: &[Range<usize>],
    geometry: &RangeHighlightGeometry<'_>,
    background: Hsla,
    border: Option<Hsla>,
) -> Vec<PaintQuad> {
    let mut quads = Vec::new();
    for range in ranges {
        if range.is_empty() {
            continue;
        }
        let visible_range = input.ime_visible_range(range.clone());
        if visible_range.is_empty() {
            continue;
        }
        for segment in range_segment_bounds(
            geometry.lines,
            geometry.text_bounds,
            geometry.line_height,
            geometry.display_text,
            visible_range,
            TextAlign::Left,
        ) {
            let mut quad = fill(segment, background);
            quad.corner_radii = Corners::all(px(2.0));
            if let Some(border_color) = border {
                quad.border_widths = Edges::all(px(1.0));
                quad.border_color = border_color;
                quad.border_style = BorderStyle::Solid;
            }
            quads.push(quad);
        }
    }
    quads
}

/// Builds one thin underline per wrapped segment using the same range geometry as code overlays.
///
/// The source range is mapped through IME and clamped at the paint boundary only; shaped runs and
/// layout cache keys are never mutated. Empty or invalid ranges naturally produce no quads.
fn build_symbol_hover_quads(
    input: &SourceLine,
    geometry: &RangeHighlightGeometry<'_>,
    color: Hsla,
) -> Vec<PaintQuad> {
    let Some(range) = input.symbol_hover_range.as_ref() else {
        return Vec::new();
    };
    if range.is_empty() {
        return Vec::new();
    }
    let visible_range = clamp_ime_range(
        geometry.display_text,
        input.ime_visible_range(range.clone()),
    );
    if visible_range.is_empty() {
        return Vec::new();
    }

    range_segment_bounds(
        geometry.lines,
        geometry.text_bounds,
        geometry.line_height,
        geometry.display_text,
        visible_range,
        TextAlign::Left,
    )
    .into_iter()
    .map(|segment| {
        // Keep the hairline inside the visual row, directly below the glyph bottoms.
        let top = (segment.bottom() - px(1.0)).max(segment.top());
        fill(
            Bounds::from_corners(
                point(segment.left(), top),
                point(segment.right(), segment.bottom()),
            ),
            color,
        )
    })
    .collect()
}

/// Splits base plain-text shaping runs only around an active IME marked preedit range.
pub(super) fn build_base_runs(
    text: &str,
    base_run: &TextRun,
    marked_range: Option<&Range<usize>>,
    accent: Hsla,
) -> Vec<TextRun> {
    let Some(marked) = marked_range else {
        return vec![base_run.clone()];
    };
    let start = marked.start.min(text.len());
    let end = marked.end.min(text.len());
    if start >= end {
        return vec![base_run.clone()];
    }
    vec![
        TextRun {
            len: start,
            ..base_run.clone()
        },
        TextRun {
            len: end - start,
            background_color: Some(accent.opacity(0.10)),
            underline: Some(UnderlineStyle {
                color: Some(accent),
                thickness: px(1.5),
                wavy: false,
            }),
            ..base_run.clone()
        },
        TextRun {
            len: text.len() - end,
            ..base_run.clone()
        },
    ]
    .into_iter()
    .filter(|run| run.len > 0)
    .collect()
}

#[cfg(test)]
#[path = "../../tests/unit/source_line_quads.rs"]
mod gutter_regressions;
