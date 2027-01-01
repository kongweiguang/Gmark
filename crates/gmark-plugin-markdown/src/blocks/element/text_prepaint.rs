// @author kongweiguang

//! `[BlockTextElement]` Pre-paint phase: selection, matching results, spelling underline, code highlighting, and caret geometry calculation.

use super::text::{BlockTextRequestLayoutState, PrepaintState};
use super::*;
/// The slot and the text are drawn using the same geometric boundary, ensuring that the separator lines do not overlap the text or affect the hit coordinates.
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
    let full_text = input.display_text_with_ime();
    let line_slice = element.line_slice.clone();
    let owner = super::BlockImeCompositionOwner::BlockText;
    // Share ime_visible_slice with request_layout so slice window coordinates stay identical during IME composition.
    let (visible_slice_range, window_text) =
        super::ime_visible_slice(input, &full_text, line_slice.as_ref());
    let window_start = visible_slice_range
        .as_ref()
        .map(|range| range.start)
        .unwrap_or(0);
    let window_end = visible_slice_range
        .as_ref()
        .map(|range| range.end)
        .unwrap_or(window_text.len());
    let to_visible_local = |range: std::ops::Range<usize>| -> Option<std::ops::Range<usize>> {
        if range.end <= window_start || range.start >= window_end {
            return None;
        }
        Some(
            range.start.max(window_start).saturating_sub(window_start)
                ..range.end.min(window_end).saturating_sub(window_start),
        )
    };
    let to_local = |range: std::ops::Range<usize>| -> Option<std::ops::Range<usize>> {
        let visible = if line_slice.is_some() {
            input.ime_visible_range(&owner, range)
        } else {
            range
        };
        to_visible_local(visible)
    };
    let display_text = window_text;
    let is_placeholder = element.is_placeholder && display_text.is_empty();
    let editor_selection_range = input
        .editor_selection_range
        .as_ref()
        .filter(|range| !range.is_empty())
        .and_then(|range| to_local(range.clone()));
    let ime_selection_full = input.ime_render_selection(&owner);
    let full_cursor = ime_selection_full
        .as_ref()
        .map(|(range, reversed)| if *reversed { range.start } else { range.end })
        .unwrap_or_else(|| {
            let cursor = input.cursor_offset();
            if line_slice.is_some() {
                input.ime_visible_range(&owner, cursor..cursor).end
            } else {
                cursor
            }
        });
    // In the editing mode, only the segment containing the caret is registered with the input processor/caret rendering mechanism. Other visible segments can still render the intersection of the selection.
    let cursor_in_slice =
        line_slice.is_none() || (full_cursor >= window_start && full_cursor <= window_end);
    let ime_selection = ime_selection_full
        .and_then(|(range, reversed)| to_visible_local(range).map(|range| (range, reversed)));
    let selected_range = ime_selection
        .as_ref()
        .map(|(range, _)| range.clone())
        .or_else(|| editor_selection_range.clone())
        .or_else(|| to_local(input.selected_range.clone()))
        .unwrap_or(0..0);
    let cursor = if cursor_in_slice {
        full_cursor.saturating_sub(window_start)
    } else {
        0
    };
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
        let total_lines = line_slice
            .as_ref()
            .map(|slice| slice.total_lines)
            .unwrap_or_else(|| source_line_count(display_text.as_ref()));
        source_line_number_gutter_width(total_lines, font_size)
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
        let line_offset = line_slice
            .as_ref()
            .map(|slice| slice.line_start)
            .unwrap_or(0);
        visible_lines
            .iter()
            .filter(|line| line.number_visible)
            .map(|line| {
                let line_number = line_offset + line.index + 1;
                let shaped = super::text_layout_cache::shape_line_number_cached(
                    line_number,
                    style.font(),
                    font_size,
                    run_color,
                    window,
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
    let caret_bounds =
        (cursor_in_slice && !read_only && (focused || editor_selection_range.is_some()))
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

    // If the current selection matches the active search results exactly, it is recommended to display the high-lights of the matching results clearly, to avoid the blue-orange translucent highlights blending into a grayish color.
    let selection_matches_active_find = !selected_range.is_empty()
        && input.find_match_ranges.iter().any(|(range, is_active)| {
            *is_active && to_local(range.clone()).as_ref() == Some(&selected_range)
        });

    let show_selection_or_caret =
        focused || editor_selection_range.is_some() || (read_only && !selected_range.is_empty());
    let (selection_quads, cursor_quad) = if show_selection_or_caret && !lines.is_empty() {
        if is_placeholder {
            // Read-only Preview. It is strictly prohibited to draw editable blinking carves (RC7).
            let caret = (!read_only && focused && cursor_in_slice).then(|| {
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
            // When there is no selection: The caret can be edited in the editable state, while in the read-only Preview state, it remains a zero-flickering caret.
            let caret = (!read_only && focused && cursor_in_slice)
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
            let Some(visible_range) = to_local(range.clone()) else {
                continue;
            };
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

    if let (Some(slice), Some(hit_geometry)) = (&line_slice, &element.slice_hit_geometry) {
        *hit_geometry.borrow_mut() = Some(super::TextSliceHitGeometry {
            text_bounds,
            lines: Arc::clone(&lines),
            text: SharedString::from(display_text.as_ref().to_owned()),
            line_height,
            byte_start: slice.byte_range.start,
            line_start: slice.line_start,
            align: text_align,
        });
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
        handles_input: cursor_in_slice,
    }
}
