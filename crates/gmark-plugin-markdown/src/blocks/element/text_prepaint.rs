// @author kongweiguang

//! [BlockTextElement] 预绘制阶段：选区、查找命中、拼写波浪线、代码高亮与光标几何计算。

use super::text::{BlockTextRequestLayoutState, PrepaintState};
use super::*;
/// 槽位与文本绘制使用同一几何边界，避免分隔线挤占正文或影响命中坐标。
pub(super) fn prepaint_block_text(
    element: &mut BlockTextElement,
    _id: Option<&GlobalElementId>,
    _inspector_id: Option<&InspectorElementId>,
    bounds: Bounds<Pixels>,
    request_layout: &mut BlockTextRequestLayoutState,
    window: &mut Window,
    cx: &mut App,
) -> PrepaintState {
    let theme = cx.global::<ThemeManager>().current_arc();
    let wb = &theme.colors.workbench;
    let input = element.input.read(cx);
    let display_text = input.display_text_with_ime();
    let is_placeholder = element.is_placeholder && display_text.is_empty();
    let editor_selection_range = input
        .editor_selection_range
        .as_ref()
        .filter(|range| !range.is_empty())
        .cloned();
    let ime_selection = input.ime_render_selection(&super::BlockImeCompositionOwner::BlockText);
    let selected_range = ime_selection
        .as_ref()
        .map(|(range, _)| range.clone())
        .or_else(|| editor_selection_range.clone())
        .unwrap_or_else(|| input.selected_range.clone());
    let cursor = ime_selection
        .as_ref()
        .map(|(range, reversed)| if *reversed { range.start } else { range.end })
        .unwrap_or_else(|| input.cursor_offset());
    let line_height = window.line_height();
    let focused = input.text_input_focus_handle().is_focused(window);
    let read_only = input.is_read_only();
    let show_inline_code_backgrounds = !input.is_source_raw_mode();
    let show_source_line_numbers = input.kind().is_code_block();
    let style = window.text_style();
    let font_size = style.font_size.to_pixels(window.rem_size());

    let lines = request_layout.lines.borrow_mut().take().unwrap_or_default();
    let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
    let source_line_number_gutter_width = if show_source_line_numbers {
        source_line_number_gutter_width(lines.len().max(1), font_size)
    } else {
        px(0.0)
    };
    let text_bounds = source_text_bounds(bounds, source_line_number_gutter_width);
    let clip = window.content_mask().bounds;
    let viewport_bottom = window.viewport_size().height;
    let visible_lines = visible_hard_lines(
        &lines,
        line_height,
        text_bounds.top(),
        clip.top().max(px(0.0)),
        clip.bottom().min(viewport_bottom),
    );
    let source_line_numbers = if show_source_line_numbers {
        let run_color = theme.colors.code_syntax_comment;
        visible_lines
            .iter()
            .filter(|line| line.number_visible)
            .map(|line| {
                let label = (line.index + 1).to_string();
                let shaped = window.text_system().shape_line(
                    SharedString::from(label.clone()),
                    font_size,
                    &[TextRun {
                        len: label.len(),
                        font: style.font(),
                        color: run_color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }],
                    None,
                );
                (line.top, shaped)
            })
            .collect()
    } else {
        Vec::new()
    };
    let source_gutter_separator = show_source_line_numbers
        .then(|| {
            gmark_ui::text::source_line_separator_x(bounds.left(), text_bounds.left(), font_size)
        })
        .flatten()
        .map(|x| {
            fill(
                Bounds::new(point(x, bounds.top()), size(px(1.0), bounds.size.height)),
                wb.border_subtle.opacity(0.7),
            )
        });

    let cursor_opacity = input.cursor_opacity();
    let cursor_color = {
        let mut c = theme.colors.cursor;
        c.a *= cursor_opacity;
        c
    };
    let cursor_width = theme.dimensions.cursor_width;
    let selection_color = wb.selection;
    let text_align = input.text_align();
    let caret_bounds = (!read_only && (focused || editor_selection_range.is_some()))
        .then(|| {
            if !is_placeholder && (selected_range.is_empty() || input.is_source_raw_mode()) {
                cursor_bounds_for_offset(
                    &lines,
                    text_bounds,
                    line_height,
                    display_text.as_ref(),
                    cursor,
                    text_align,
                    px(cursor_width),
                )
            } else {
                None
            }
        })
        .flatten();

    // 如果当前选区与活跃查找命中完全一致，优先展示清晰的查找命中高亮，避免蓝橙半透明叠加发灰。
    let selection_matches_active_find = !selected_range.is_empty()
        && input.find_match_ranges.iter().any(|(range, is_active)| {
            *is_active
                && input
                    .ime_visible_range(&super::BlockImeCompositionOwner::BlockText, range.clone())
                    == selected_range
        });

    let show_selection_or_caret =
        focused || editor_selection_range.is_some() || (read_only && !selected_range.is_empty());
    let (selection_quads, cursor_quad) = if show_selection_or_caret && !lines.is_empty() {
        if is_placeholder {
            // 只读 Preview 严禁绘制可编辑闪烁光标（RC7）。
            let caret = (!read_only && focused).then(|| {
                let layout = &lines[0];
                let origin_x = aligned_line_left(layout, text_bounds, text_align);
                let cursor_pos = layout
                    .position_for_index(0, line_height)
                    .unwrap_or_default();
                fill(
                    Bounds::new(
                        point(origin_x + cursor_pos.x, text_bounds.top() + cursor_pos.y),
                        size(px(cursor_width), line_height),
                    ),
                    cursor_color,
                )
            });
            (vec![], caret)
        } else if selected_range.is_empty() {
            // 无选区时：可编辑态画光标，只读 Preview 态保持零闪烁光标。
            let caret = (!read_only && focused)
                .then(|| caret_bounds.map(|bounds| fill(bounds, cursor_color)))
                .flatten();
            (vec![], caret)
        } else if selection_matches_active_find {
            (vec![], None)
        } else {
            let segments = range_segment_bounds(
                &lines,
                text_bounds,
                line_height,
                display_text.as_ref(),
                selected_range,
                text_align,
            );
            let quads = segments
                .into_iter()
                .map(|bounds| fill(bounds, selection_color))
                .collect();
            (quads, None)
        }
    } else {
        (vec![], None)
    };

    // Compute find-match quads (ordinary matches + higher-emphasis active match).
    let mut find_match_quads = Vec::new();
    if !input.find_match_ranges.is_empty() && !is_placeholder && !lines.is_empty() {
        let match_bg = theme.colors.find_match_bg;
        let active_bg = theme.colors.find_match_active_bg;
        let mut active_border = active_bg;
        active_border.a = (active_border.a * 1.9).clamp(0.65, 0.92);
        for (range, is_active) in &input.find_match_ranges {
            if range.is_empty() {
                continue;
            }
            let visible_range =
                input.ime_visible_range(&super::BlockImeCompositionOwner::BlockText, range.clone());
            if visible_range.is_empty() {
                continue;
            }
            let segments = range_segment_bounds(
                &lines,
                text_bounds,
                line_height,
                display_text.as_ref(),
                visible_range,
                text_align,
            );
            for segment in segments {
                if *is_active {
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

    let active_source_line =
        (focused && input.is_source_raw_mode() && !is_placeholder && !lines.is_empty())
            .then(|| {
                caret_bounds.map(|caret| {
                    fill(
                        Bounds::new(
                            point(bounds.left(), caret.top()),
                            size(bounds.size.width, caret.size.height),
                        ),
                        theme.colors.active_line_bg,
                    )
                })
            })
            .flatten();

    // Compute inline code and semantic highlight capsule quads with rounded corners.
    let mut code_quads = Vec::new();
    if show_inline_code_backgrounds && !is_placeholder {
        let text = display_text.as_ref();
        let inline_code_color = theme.colors.inline_code_bg;
        let highlight_color = theme.colors.highlight_bg;
        let ms_blocks = &theme.markdown_style.blocks;
        let pad_x = px(ms_blocks.inline_code_pad_x);
        let pad_y = px(ms_blocks.inline_code_pad_y);
        let radius = px(ms_blocks.inline_code_radius);
        for span in input.inline_spans() {
            if span.range.is_empty() {
                continue;
            }
            let capsule_color = if span.style.code {
                Some(inline_code_color)
            } else if span.style.highlight {
                Some(highlight_color)
            } else {
                None
            };
            let Some(capsule_color) = capsule_color else {
                continue;
            };
            let visible_range = input.ime_visible_range(
                &super::BlockImeCompositionOwner::BlockText,
                span.range.clone(),
            );
            if visible_range.is_empty() {
                continue;
            }
            for segment in range_segment_bounds(
                &lines,
                text_bounds,
                line_height,
                text,
                visible_range.clone(),
                text_align,
            ) {
                let quad_bounds = Bounds::from_corners(
                    point(segment.left() - pad_x, segment.top() - pad_y),
                    point(segment.right() + pad_x, segment.bottom() + pad_y),
                );
                code_quads.push({
                    let mut q = fill(quad_bounds, capsule_color);
                    q.corner_radii = Corners::all(radius);
                    q
                });
            }
        }
    }

    PrepaintState {
        lines,
        text_bounds,
        source_line_numbers,
        visible_lines,
        source_gutter_separator,
        active_source_line,
        cursor: cursor_quad,
        selection: selection_quads,
        find_matches: find_match_quads,
        code_backgrounds: code_quads,
        line_height,
        hitbox,
    }
}
