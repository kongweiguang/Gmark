// @author kongweiguang

//! [BlockTextElement] 绘制阶段：输入处理器注册、高亮色块、行号、文本与输入到绘制延迟闭环埋点。

use super::text::PrepaintState;
use super::*;
/// 行号使用与布局阶段一致的字号间距，确保正文定位和绘制不分叉。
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
    let focused = focus_handle.is_focused(window);
    if element.line_slice.is_none() {
        element.input.update(cx, |input, _cx| {
            input.input_slice_geometry = None;
        });
    } else if focused && !is_read_only && prepaint.handles_input {
        if let Some(geometry) = element
            .slice_hit_geometry
            .as_ref()
            .and_then(|geometry| geometry.borrow().clone())
        {
            element.input.update(cx, |input, _cx| {
                input.input_slice_geometry = Some(geometry);
            });
        }
    } else if !focused && element.line_slice.is_some() {
        element.input.update(cx, |input, _cx| {
            input.input_slice_geometry = None;
        });
    }
    if focused && !is_read_only && prepaint.handles_input {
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
    let font_size = window.text_style().font_size.to_pixels(window.rem_size());
    let line_number_gap = gmark_ui::text::source_line_number_gap(font_size);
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

    for visible in &prepaint.visible_lines {
        let line = &lines[visible.index];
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

    // 静态代码切片只为点击几何服务，不能覆盖完整 Block 的 last_layout/last_bounds；
    // 否则同一实体多段渲染时，最后一次切片会污染下一次全量光标与选区定位。
    if element.line_slice.is_none() {
        element.input.update(cx, |input, _cx| {
            input.last_layout = Some(lines);
            input.last_bounds = Some(text_bounds);
            input.virtual_slice_bounds = None;
            input.virtual_text_slice = None;
            input.virtual_visible_text_slices.clear();
            input.input_slice_geometry = None;
            input.last_line_height = line_height;
        });
    } else {
        // 代码切片只记录当前可见段的阅读边界，优先保留视口内更靠上的段；
        // 不触碰完整布局，保证下一次聚焦全量渲染的光标/选区坐标准确。
        let viewport = window.content_mask().bounds;
        if viewport.size.width > px(0.0)
            && viewport.size.height > px(0.0)
            && text_bounds.bottom() > viewport.top()
            && text_bounds.top() < viewport.bottom()
        {
            let geometry = element
                .slice_hit_geometry
                .as_ref()
                .and_then(|geometry| geometry.borrow().clone());
            element.input.update(cx, |input, _cx| {
                if let Some(geom) = geometry.clone() {
                    input.virtual_visible_text_slices.push(geom);
                }
                let keep_existing = input.virtual_slice_bounds.is_some_and(|old| {
                    old.bottom() > viewport.top() && old.top() < text_bounds.top()
                });
                if !keep_existing {
                    input.virtual_slice_bounds = Some(text_bounds);
                    input.virtual_text_slice = geometry;
                }
            });
        }
    }
}
