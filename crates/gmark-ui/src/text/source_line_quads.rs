// @author kongweiguang

//! Selection, search-highlight (with active-find overlap suppression), gutter, and caret quad builders for [`SourceLine`].

use std::ops::Range;

use gpui::{
    BorderStyle, Bounds, Corners, Edges, Hsla, PaintQuad, Pixels, ShapedLine, SharedString,
    TextAlign, TextRun, UnderlineStyle, Window, WrappedLine, fill, point, px, size,
};

use super::source_geometry::{cursor_bounds_for_offset, range_segment_bounds, wrapped_line_height};
use super::source_layout::source_line_separator_x;
use super::source_line::SourceLine;
use crate::theme::Theme;

/// Groups painted highlight and caret quads prepared during `SourceLineElement::prepaint`.
pub(super) struct PreparedLineQuads {
    pub(super) line_numbers: Vec<(Pixels, ShapedLine)>,
    pub(super) gutter_separator: Option<PaintQuad>,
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

/// Builds line-number labels, selection quads (suppressed when matching the active find hit),
/// find-match quads (`find_match_bg` / `find_match_active_bg`), and the caret quad.
/// 行号槽独立于水平滚动，保证分隔线与编辑命中坐标稳定。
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

    let cursor_quad = if focused && selected_range.is_empty() && !lines.is_empty() {
        cursor_bounds_for_offset(
            lines,
            text_bounds,
            line_height,
            display_text,
            cursor,
            TextAlign::Left,
            px(theme.dimensions.cursor_width),
        )
        .map(|caret_bounds| fill(caret_bounds, wb.caret))
    } else {
        None
    };

    PreparedLineQuads {
        line_numbers,
        gutter_separator,
        selection_quads,
        find_match_quads,
        cursor_quad,
    }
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
mod gutter_regressions {
    use super::*;
    use crate::theme::ThemeManager;
    use gpui::TestAppContext;

    /// 字号和行数变化时，分隔线两侧都要留出空间，且文本槽不得缩进到数字内。
    #[test]
    fn source_gutter_scales_with_font_and_line_count() {
        use super::super::source_layout::{
            source_line_number_digits_width, source_line_number_gap,
            source_line_number_gutter_width, source_line_separator_text_gap,
            source_line_separator_x,
        };
        for font_size in [px(14.0), px(32.0), px(64.0)] {
            for lines in [1, 100_000] {
                let gutter = source_line_number_gutter_width(lines, font_size);
                let digits = source_line_number_digits_width(lines, font_size);
                let separator = source_line_separator_x(px(0.0), gutter, font_size)
                    .expect("完整槽位应显示分隔线");
                assert!(separator + px(0.001) >= digits + px(4.0));
                assert!(
                    gutter - separator - px(1.0) + px(0.001)
                        >= source_line_separator_text_gap(font_size)
                );
                assert!(
                    f32::from(gutter - digits - source_line_number_gap(font_size)).abs() < 0.001
                );
            }
        }
    }

    /// 分隔线不能挨着正文，否则零间距在各缩进宽度下都会重现。
    #[gpui::test]
    async fn source_separator_leaves_space_before_text(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_global(ThemeManager::default()));
        let (source, vcx) = cx.add_window_view(|_window, cx| {
            let mut source = SourceLine::new(String::new(), cx);
            source.set_show_line_numbers(true, cx);
            source
        });
        vcx.update(|window, cx| {
            let source = source.read(cx);
            let theme = cx.global::<ThemeManager>().current_arc();
            let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(200.0), px(20.0)));
            let text = Bounds::new(point(px(40.0), px(0.0)), size(px(160.0), px(20.0)));
            let quads = build_line_quads(
                source,
                LineQuadContext {
                    theme: &theme,
                    lines: &[],
                    display_text: "",
                    bounds,
                    gutter_adjusted: text,
                    text_bounds: text,
                    line_height: px(20.0),
                },
                window,
            );
            let separator = quads
                .gutter_separator
                .expect("numbered source has a separator");
            let style = window.text_style();
            let font_size = style.font_size.to_pixels(window.rem_size());
            assert!(
                separator.bounds.right() + font_size * 0.3 <= text.left(),
                "separator must leave font-relative space before source text: {:?}, font {:?}",
                separator.bounds,
                font_size
            );
            let narrow_text = Bounds::new(point(px(5.0), px(0.0)), size(px(1.0), px(20.0)));
            let narrow = build_line_quads(
                source,
                LineQuadContext {
                    theme: &theme,
                    lines: &[],
                    display_text: "",
                    bounds: Bounds::new(point(px(0.0), px(0.0)), size(px(6.0), px(20.0))),
                    gutter_adjusted: narrow_text,
                    text_bounds: narrow_text,
                    line_height: px(20.0),
                },
                window,
            );
            assert!(
                narrow.gutter_separator.is_none(),
                "窄槽位不应出现挤压正文的分隔线"
            );
        });
    }
}
