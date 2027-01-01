// @author kongweiguang

//! Paints the RaTeX image, semantic selection, caret, and 2D click hit-testing for the active formula.

use std::sync::{Arc, Mutex};

use super::*;

/// Unified display-math font size shared by RaTeX rendering, caret projection, and 2D hit-testing.
pub(super) fn scaled_display_math_font_size(theme: &Theme) -> f32 {
    crate::render::latex::display_math_font_size_scaled(
        theme.markdown_style.typography.text_size,
        theme.markdown_style.blocks.math_font_scale,
    )
}

/// Paints semantic selection, IME preedit underline, caret, and 2D click hit-testing over the formula SVG.
pub(super) fn render_math_editing_svg_content(
    rendered: &crate::render::latex::LatexSvgRender,
    theme: &Theme,
    projection: &gmark_math_edit::MathVisualProjection,
    cursor: &gmark_math_edit::MathCursor2D,
    selection: &gmark_math_edit::MathSelection,
    ime_marked_selection: Option<&gmark_math_edit::MathSelection>,
    target_block: WeakEntity<Block>,
) -> AnyElement {
    let font_size = scaled_display_math_font_size(theme);
    let padding = (font_size * 0.35).max(4.0);
    let width = (projection.width() as f32 * font_size + padding * 2.0).max(24.0);
    let height =
        ((projection.height() + projection.depth()) as f32 * font_size + padding * 2.0).max(28.0);
    let selection_rect = projection.selection_rect(selection);
    let marked_rect = ime_marked_selection.and_then(|marked| projection.selection_rect(marked));
    let caret_rect = projection.caret_rect(cursor);
    let wb = &theme.colors.workbench;

    let stage_bounds: Arc<Mutex<Option<Bounds<Pixels>>>> = Arc::new(Mutex::new(None));
    let probe_bounds = Arc::clone(&stage_bounds);
    let hit_bounds = Arc::clone(&stage_bounds);
    let hit_projection = projection.clone();
    let hit_block = target_block;

    div()
        .id("math-rendered-content")
        .debug_selector(|| "math-rendered-content".to_owned())
        .w_full()
        .min_w(px(0.0))
        .flex()
        .justify_center()
        .py(px(theme.dimensions.block_padding_y.max(6.0)))
        .child(
            div()
                .id("math-2d-stage-box")
                .relative()
                .w(px(width))
                .h(px(height))
                .cursor(CursorStyle::IBeam)
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    cx.stop_propagation();
                    let origin = hit_bounds
                        .lock()
                        .ok()
                        .and_then(|guard| *guard)
                        .map(|bounds| bounds.origin);
                    let _ = hit_block.update(cx, |block, cx| {
                        block
                            .ensure_math_structure_focus_handle(cx)
                            .focus(window, cx);
                        if let Some(origin) = origin
                            && font_size > 1.0
                        {
                            let em_x = ((f32::from(event.position.x - origin.x) - padding)
                                / font_size) as f64;
                            let em_y = ((f32::from(event.position.y - origin.y) - padding)
                                / font_size) as f64;
                            if let Some(cursor) = hit_projection.hit_test_cursor(em_x, em_y)
                                && let Some(session) = block.math_state_mut().edit_session.as_mut()
                            {
                                let _ = session.editor_mut().set_cursor(cursor);
                            }
                        }
                        cx.notify();
                    });
                })
                .child(
                    canvas(
                        move |bounds, _, _| {
                            if let Ok(mut guard) = probe_bounds.lock() {
                                *guard = Some(bounds);
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
                .when_some(selection_rect, |this, rect| {
                    this.child(
                        div()
                            .absolute()
                            .left(px(padding + rect.x as f32 * font_size))
                            .top(px(padding + rect.y as f32 * font_size))
                            .w(px((rect.w as f32 * font_size).max(2.0)))
                            .h(px((rect.h as f32 * font_size).max(font_size)))
                            .rounded(px(2.0))
                            .bg(wb.selection),
                    )
                })
                .child(
                    img(rendered.path.clone())
                        .w(px(width))
                        .h(px(height))
                        .object_fit(ObjectFit::Contain),
                )
                .when_some(marked_rect, |this, rect| {
                    this.child(
                        div()
                            .absolute()
                            .left(px(padding + rect.x as f32 * font_size))
                            .top(px(padding + (rect.y + rect.h) as f32 * font_size - 1.0))
                            .w(px((rect.w as f32 * font_size).max(2.0)))
                            .h(px(1.5))
                            .bg(wb.accent),
                    )
                })
                .when_some(caret_rect, |this, rect| {
                    this.child(
                        div()
                            .absolute()
                            .left(px(padding + rect.x as f32 * font_size))
                            .top(px(padding + rect.y as f32 * font_size))
                            .w(px(2.0))
                            .h(px((rect.h as f32 * font_size).max(font_size)))
                            .rounded(px(1.0))
                            .bg(wb.accent),
                    )
                }),
        )
        .into_any_element()
}
