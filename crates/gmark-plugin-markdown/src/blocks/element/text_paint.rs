// @author kongweiguang

//! [BlockTextElement] 绘制阶段：输入处理器注册、高亮色块、行号、文本与输入到绘制延迟闭环埋点。

use super::text::PrepaintState;
use super::*;
pub(super) fn paint_block_text(
    element: &mut BlockTextElement,
    prepaint: &mut PrepaintState,
    window: &mut Window,
    cx: &mut App,
) {
    let (focus_handle, hovering_link, input_snapshot) = {
        let input = element.input.read(cx);
        let text_bounds = prepaint.text_bounds;
        let hovering_link = !element.is_placeholder
            && input.ime_composition_owner().is_none()
            && !input.is_source_raw_mode()
            && prepaint.hitbox.is_hovered(window)
            && link_at_position(
                input,
                &prepaint.lines,
                text_bounds,
                prepaint.line_height,
                window.mouse_position(),
            )
            .is_some();
        (
            input.text_input_focus_handle().clone(),
            hovering_link,
            input.input_paint_snapshot(crate::perf_bridge::InputPaintSurface::BlockText),
        )
    };

    if hovering_link {
        // The hand cursor only appears while the Cmd/Ctrl follow modifier is
        // held (matching the gesture that opens the link); a plain hover keeps
        // the text cursor. The editor root repaints on follow-modifier
        // toggles, so this re-evaluates even when the pointer stays still.
        if window.modifiers().secondary(cx) {
            window.set_cursor_style(CursorStyle::PointingHand, &prepaint.hitbox);
        }
    }

    let is_read_only = element.input.read(cx).is_read_only();
    if focus_handle.is_focused(window) && !is_read_only {
        let text_bounds = prepaint.text_bounds;
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(text_bounds, element.input.clone()),
            cx,
        );
    }

    if let Some(active_source_line) = prepaint.active_source_line.take() {
        window.paint_quad(active_source_line);
    }
    if let Some(source_gutter_separator) = prepaint.source_gutter_separator.take() {
        window.paint_quad(source_gutter_separator);
    }

    // Paint code backgrounds behind text.
    for code_bg in prepaint.code_backgrounds.drain(..) {
        window.paint_quad(code_bg);
    }

    for selection in prepaint.selection.drain(..) {
        window.paint_quad(selection);
    }

    for find_match in prepaint.find_matches.drain(..) {
        window.paint_quad(find_match);
    }

    let line_height = prepaint.line_height;
    let lines = Arc::clone(&prepaint.lines);
    let text_align = element.input.read(cx).text_align();
    let text_bounds = prepaint.text_bounds;
    let line_number_gap = px(SOURCE_LINE_NUMBER_GAP);
    let line_numbers = std::mem::take(&mut prepaint.source_line_numbers);
    for (top, line_number) in &line_numbers {
        let line_number_width = line_number.x_for_index(line_number.len());
        line_number
            .paint(
                point(
                    text_bounds.left() - line_number_gap - line_number_width,
                    *top,
                ),
                line_height,
                gpui::TextAlign::Left,
                None,
                window,
                cx,
            )
            .ok();
    }

    let theme = cx.global::<ThemeManager>().current_arc();
    let decorated_lines = prepaint
        .source_paint_only_syntax
        .then(|| {
            let input = element.input.read(cx);
            let marked_range = input
                .ime_marked_range(&super::BlockImeCompositionOwner::BlockText)
                .or_else(|| input.marked_range.clone());
            input.code_highlight_result().map(|highlight| {
                prepaint
                    .visible_lines
                    .iter()
                    .map(|visible| {
                        decorate_source_line(
                            &lines[visible.index],
                            visible.byte_start,
                            highlight,
                            input,
                            &SourceLineDecorationStyle {
                                base: prepaint.source_text_color,
                                colors: &theme.colors,
                                marked_range: marked_range.as_ref(),
                                underline_thickness: px(theme.dimensions.underline_thickness),
                            },
                        )
                    })
                    .collect::<SmallVec<[_; 4]>>()
            })
        })
        .flatten();
    for (index, visible) in prepaint.visible_lines.iter().enumerate() {
        let line = &lines[visible.index];
        let line = decorated_lines
            .as_ref()
            .and_then(|decorations| decorations[index].as_ref())
            .unwrap_or(line);
        let origin_x = aligned_line_left(line, text_bounds, text_align);
        line.paint(
            point(origin_x, visible.top),
            line_height,
            TextAlign::Left,
            None,
            window,
            cx,
        )
        .ok();
    }

    for trace in
        crate::perf_bridge::take_input_to_gpui_paint(element.input.entity_id(), input_snapshot)
            .into_iter()
            .flatten()
    {
        trace.record_gpui_text_paint();
    }

    if focus_handle.is_focused(window)
        && !is_read_only
        && let Some(cursor) = prepaint.cursor.take()
    {
        window.paint_quad(cursor);
    }

    element.input.update(cx, |input, _cx| {
        input.last_layout = Some(lines);
        input.source_layout_cache_key = prepaint.source_layout_cache_key.clone();
        input.source_layout_cache_size = prepaint.source_layout_cache_size;
        input.source_layout_measurements = std::mem::take(&mut prepaint.source_layout_measurements);
        if prepaint.source_layout_cache_key.is_some() {
            if prepaint.source_layout_cache_hit {
                input.source_layout_cache_hits = input.source_layout_cache_hits.saturating_add(1);
            } else {
                input.source_layout_cache_misses =
                    input.source_layout_cache_misses.saturating_add(1);
            }
        }
        input.last_bounds = Some(text_bounds);
        input.source_horizontal_offset = prepaint.source_horizontal_offset;
        input.last_line_height = line_height;
    });
}
