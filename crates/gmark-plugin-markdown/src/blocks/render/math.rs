// @author kongweiguang

use std::hash::{Hash, Hasher};

use super::math_visual::{render_math_editing_svg_content, scaled_display_math_font_size};
use super::*;
use crate::blocks::MathPalettePage;

fn preview_key(source: &str, parameters: impl Hash) -> u64 {
    let mut hasher = crate::render::StableHasher::new();
    source.hash(&mut hasher);
    parameters.hash(&mut hasher);
    hasher.finish()
}

pub(super) const MATH_PALETTE_WIDTH: f32 = 520.0;
pub(super) const MATH_PALETTE_GAP: f32 = 8.0;
pub(super) const MATH_PALETTE_VIEWPORT_INSET: f32 = 8.0;
pub(super) const MATH_FORMULA_ANCHOR_HEIGHT: f32 = 56.0;
pub(super) const MATH_PALETTE_CONTROL_RADIUS: f32 = 6.0;

fn effective_math_palette_width(viewport: Size<Pixels>) -> f32 {
    let viewport_width = f32::from(viewport.width).max(320.0);
    MATH_PALETTE_WIDTH.min((viewport_width - 32.0).max(320.0))
}

fn math_palette_panel_height(is_inline: bool) -> f32 {
    // 4 分类 Tab 固定 2 行符号网格，切换 Tab 高度严格恒定零跳动；行内浮层额外包含放大版 2D 舞台。
    if is_inline { 296.0 } else { 212.0 }
}

/// Keeps the formula palette in the same floating-surface radius range as other transient
/// editor actions while allowing a theme's larger dialog radius to remain bounded.
pub fn math_palette_radius(dialog_radius: f32) -> f32 {
    dialog_radius.clamp(10.0, 14.0)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MathPalettePlacement {
    pub left: f32,
    pub top: f32,
    pub above: bool,
}

pub fn math_palette_placement(
    bounds: Bounds<Pixels>,
    pointer_anchor_y: Option<Pixels>,
    viewport: Size<Pixels>,
    _page: MathPalettePage,
    drag_offset: Point<Pixels>,
) -> MathPalettePlacement {
    math_palette_placement_for_mode(bounds, pointer_anchor_y, viewport, false, drag_offset)
}

fn math_palette_placement_for_mode(
    bounds: Bounds<Pixels>,
    pointer_anchor_y: Option<Pixels>,
    viewport: Size<Pixels>,
    is_inline: bool,
    drag_offset: Point<Pixels>,
) -> MathPalettePlacement {
    let viewport_width = f32::from(viewport.width);
    let viewport_height = f32::from(viewport.height);
    let panel_width = effective_math_palette_width(viewport);
    let panel_height = math_palette_panel_height(is_inline);
    let anchor_top = pointer_anchor_y
        .map(f32::from)
        .map(|anchor| anchor - MATH_FORMULA_ANCHOR_HEIGHT / 2.0)
        .unwrap_or_else(|| f32::from(bounds.top()));
    let anchor_bottom = pointer_anchor_y
        .map(f32::from)
        .map(|anchor| anchor + MATH_FORMULA_ANCHOR_HEIGHT / 2.0)
        .unwrap_or_else(|| f32::from(bounds.bottom()));
    let available_below = viewport_height - anchor_bottom - MATH_PALETTE_GAP;
    let available_above = anchor_top - MATH_PALETTE_GAP;
    let above = available_below < panel_height && available_above > available_below;
    let unclamped_left = f32::from(bounds.left())
        + (f32::from(bounds.size.width) - panel_width) / 2.0
        + f32::from(drag_offset.x);
    let max_left = (viewport_width - panel_width - MATH_PALETTE_VIEWPORT_INSET)
        .max(MATH_PALETTE_VIEWPORT_INSET);
    let left = unclamped_left.clamp(MATH_PALETTE_VIEWPORT_INSET, max_left);
    let unclamped_top = if above {
        anchor_top - MATH_PALETTE_GAP - panel_height
    } else {
        anchor_bottom + MATH_PALETTE_GAP
    } + f32::from(drag_offset.y);
    let max_top = (viewport_height - panel_height - MATH_PALETTE_VIEWPORT_INSET)
        .max(MATH_PALETTE_VIEWPORT_INSET);
    let top = unclamped_top.clamp(MATH_PALETTE_VIEWPORT_INSET, max_top);
    MathPalettePlacement { left, top, above }
}

pub fn math_caret_scroll_offset(
    current: f32,
    maximum: f32,
    viewport_width: f32,
    caret_left: f32,
    caret_right: f32,
) -> f32 {
    const MARGIN: f32 = 12.0;
    if viewport_width <= MARGIN * 2.0 || maximum <= 0.0 {
        return 0.0;
    }
    let mut next = current.clamp(-maximum, 0.0);
    if caret_left + next < MARGIN {
        next = MARGIN - caret_left;
    } else if caret_right + next > viewport_width - MARGIN {
        next = viewport_width - MARGIN - caret_right;
    }
    next.clamp(-maximum, 0.0)
}

impl Block {
    pub(super) fn render_math_visual_editor(
        &mut self,
        theme: &Theme,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let preview = self.render_math_content(theme, cx);
        let math_focus = self.ensure_math_structure_focus_handle(cx);
        let wb = &theme.colors.workbench;
        let scroll_handle = self.ensure_math_visual_scroll_handle();
        if let Some(session) = self.math_state().and_then(|m| m.edit_session.as_ref()) {
            let projection =
                gmark_math_edit::MathVisualProjection::from_document(session.document());
            if let Some(caret) = projection.caret_rect(session.editor().cursor()) {
                let font_size = scaled_display_math_font_size(theme);
                let padding = (font_size * 0.35).max(4.0);
                let viewport_width = f32::from(scroll_handle.bounds().size.width);
                let maximum = f32::from(scroll_handle.max_offset().x);
                let current = f32::from(scroll_handle.offset().x);
                let next = math_caret_scroll_offset(
                    current,
                    maximum,
                    viewport_width,
                    caret.x as f32 * font_size + padding,
                    caret.right() as f32 * font_size + padding,
                );
                let mut offset = scroll_handle.offset();
                offset.x = px(next);
                scroll_handle.set_offset(offset);
            }
        }
        let surface = div()
            .id("math-visual-editor-surface")
            .debug_selector(|| "math-visual-editor-surface".to_owned())
            .w_full()
            .min_w(px(0.0))
            .min_h(px(64.0))
            .px(px(12.0))
            .py(px(8.0))
            .rounded(px(theme.markdown_style.blocks.math_block_radius.max(8.0)))
            .border(px(1.5))
            .border_color(wb.accent.opacity(0.45))
            .bg(wb.elevated_surface.opacity(0.6))
            .overflow_x_scroll()
            .track_scroll(&scroll_handle)
            .tab_index(0)
            .key_context(BLOCK_EDITOR_CONTEXT)
            .track_focus(&math_focus)
            .on_click(cx.listener({
                let math_focus = math_focus.clone();
                move |_block, _event, window, cx| {
                    math_focus.focus(window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(Self::on_math_structure_delete_back))
            .on_action(cx.listener(Self::on_math_structure_delete))
            .on_action(cx.listener(Self::on_exit_code_block))
            .on_key_down(cx.listener(Self::on_math_structure_key_down))
            .child(preview)
            .into_any_element();
        let root = div()
            .id("math-visual-editor")
            .debug_selector(|| "math-visual-editor".to_owned())
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .key_context(BLOCK_EDITOR_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_exit_code_block))
            .on_action(cx.listener(Self::on_math_dismiss))
            .relative();
        root.child(surface)
            .child(self.render_math_palette_overlay(theme, viewport, None, cx))
            .into_any_element()
    }

    pub(super) fn render_math_palette_overlay(
        &mut self,
        theme: &Theme,
        viewport: Size<Pixels>,
        inline_stage: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_inline = inline_stage.is_some();
        let bounds = self
            .last_bounds
            .unwrap_or_else(|| Bounds::new(point(px(0.0), px(0.0)), viewport));
        let panel_width = effective_math_palette_width(viewport);
        let (palette_anchor_y, palette_offset) = self
            .math_state()
            .map(|m| (m.palette_anchor_y, m.palette_offset))
            .unwrap_or((None, point(px(0.0), px(0.0))));
        let placement = math_palette_placement_for_mode(
            bounds,
            palette_anchor_y,
            viewport,
            is_inline,
            point(px(0.0), px(0.0)),
        );
        let dragged_placement = math_palette_placement_for_mode(
            bounds,
            palette_anchor_y,
            viewport,
            is_inline,
            palette_offset,
        );
        let base_left =
            f32::from(bounds.left()) + (f32::from(bounds.size.width) - panel_width) / 2.0;
        let effective_offset = point(px(dragged_placement.left - base_left), palette_offset.y);
        let toolbar = self.render_math_structure_toolbar(
            theme,
            panel_width,
            effective_offset,
            inline_stage,
            cx,
        );
        let panel_height = math_palette_panel_height(is_inline);
        let panel = div()
            .id("math-palette-overlay")
            .absolute()
            .left_0()
            .w(px(panel_width))
            .occlude()
            .when(placement.above, |panel| panel.bottom(px(MATH_PALETTE_GAP)))
            .when(!placement.above, |panel| panel.top(px(MATH_PALETTE_GAP)))
            .child(toolbar);
        let hit_container = div()
            .absolute()
            .left(relative(0.5))
            .ml(px(-panel_width / 2.0))
            .w(px(panel_width))
            .h(px(panel_height + MATH_PALETTE_GAP))
            .when(placement.above, |container| container.bottom(relative(1.0)))
            .when(!placement.above, |container| container.top(relative(1.0)))
            .child(panel);
        deferred(hit_container).with_priority(30).into_any_element()
    }

    /// Renders structured IME candidates from a disposable session so preview never mutates source.
    /// Keeps the last successful SVG rendered during the 32ms debounce window to avoid flicker.
    pub(super) fn render_math_content(
        &mut self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = &theme.colors;
        let wb = &c.workbench;
        let d = &theme.dimensions;
        let t = &theme.typography;
        let ime_preview = self.math_ime_preview_session();
        let visible_session = ime_preview
            .as_ref()
            .or_else(|| self.math_state().and_then(|m| m.edit_session.as_ref()));
        let ime_marked_selection = ime_preview
            .as_ref()
            .and_then(|preview| self.math_ime_marked_selection(preview));
        let editing_geometry = visible_session.map(|session| {
            (
                gmark_math_edit::MathVisualProjection::from_document(session.document()),
                session.editor().cursor().clone(),
                session.editor().selection().clone(),
            )
        });
        let raw = if let Some((projection, _, _)) = editing_geometry.as_ref() {
            let base_raw = self.current_math_raw();
            if let Some(span) = crate::math_edit::MathSourceSpan::parse(&base_raw)
                && let Some(body) = span.body(&base_raw)
            {
                let leading = body.len() - body.trim_start().len();
                let trailing = body.len() - body.trim_end().len();
                let start = span.body_range.start + leading;
                let end = span.body_range.end.saturating_sub(trailing);
                let mut preview = base_raw;
                if start <= end && end <= preview.len() {
                    preview.replace_range(start..end, projection.render_latex());
                }
                preview
            } else {
                base_raw
            }
        } else {
            self.current_math_raw()
        };
        let text_color = c.text_default;
        let font_size = scaled_display_math_font_size(theme);
        let key = preview_key(&raw, (format!("{text_color:?}"), font_size.to_bits()));
        let render_target = crate::assets::ResourceTargetId::new(*self.record.id.as_bytes(), 0);
        if self.math_state_mut().preview_key != Some(key) {
            self.math_state_mut().preview_key = Some(key);
            self.math_state_mut().render_error = None;
            let generation = crate::render::latex::issue_math_render_generation(render_target, key);
            if let Some(parsed) = parse_display_math_source(&raw)
                && let Some(cached) = crate::render::latex::try_cached_display_math_svg(
                    &parsed, text_color, font_size,
                )
            {
                // Memory cache hit: update synchronously and drop any older in-flight task
                // without waiting for the 32ms debounce or touching disk.
                self.math_state_mut().last_successful_render = Some(cached);
                self.math_state_mut().preview_task = None;
            } else {
                let source = raw.clone();
                self.math_state_mut().preview_task = Some(cx.spawn(
                    async move |this: WeakEntity<Block>, cx: &mut AsyncApp| {
                        cx.background_executor()
                            .timer(Duration::from_millis(32))
                            .await;
                        let result = cx
                            .background_spawn(async move {
                                parse_display_math_source(&source)
                                    .ok_or_else(|| "invalid display math source".to_owned())
                                    .and_then(|parsed| {
                                        render_display_math_svg(&parsed, text_color, font_size)
                                            .map_err(|error| error.to_string())
                                    })
                            })
                            .await;
                        let _ = this.update(cx, |block, cx| {
                            if block.math_state_mut().preview_key != Some(key)
                                || !crate::render::latex::is_math_render_generation_current(
                                    render_target,
                                    key,
                                    generation,
                                )
                            {
                                return;
                            }
                            block.math_state_mut().preview_task = None;
                            match result {
                                Ok(rendered) => {
                                    block.math_state_mut().last_successful_render = Some(rendered);
                                    block.math_state_mut().render_error = None;
                                }
                                Err(error) => block.math_state_mut().render_error = Some(error),
                            }
                            cx.notify();
                        });
                    },
                ));
            }
        }

        let weak = cx.entity().downgrade();
        match (
            self.math_state()
                .and_then(|m| m.last_successful_render.as_ref()),
            self.math_state().and_then(|m| m.render_error.as_ref()),
        ) {
            (Some(rendered), None) => editing_geometry
                .as_ref()
                .map(|(projection, cursor, selection)| {
                    render_math_editing_svg_content(
                        rendered,
                        theme,
                        projection,
                        cursor,
                        selection,
                        ime_marked_selection.as_ref(),
                        weak,
                    )
                })
                .unwrap_or_else(|| render_math_svg_content(rendered, theme)),
            (Some(rendered), Some(error)) => div()
                .id("math-render-fallback")
                .debug_selector(|| "math-render-fallback".to_owned())
                .w_full()
                .min_w(px(0.0))
                .max_w(Length::Definite(relative(1.0)))
                .overflow_hidden()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(render_math_svg_content(rendered, theme))
                .child(render_complex_warning(
                    format!("LaTeX render error: {error}"),
                    theme,
                    "math-render-warning",
                ))
                .into_any_element(),
            (None, Some(error)) => div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .rounded_sm()
                .bg(wb.solid_surface)
                .px(px(d.block_padding_x))
                .py(px(d.block_padding_y))
                .text_size(px(t.text_size))
                .line_height(rems(t.text_line_height))
                .text_color(c.text_default)
                .child(SharedString::from(raw))
                .child(render_complex_warning(
                    format!("LaTeX render error: {error}"),
                    theme,
                    "math-render-warning",
                ))
                .into_any_element(),
            (None, None) => div()
                .id("math-render-pending")
                .debug_selector(|| "math-render-pending".to_owned())
                .w_full()
                .min_h(px(64.0))
                .rounded_sm()
                .bg(wb.editor_surface)
                .into_any_element(),
        }
    }

    /// 渲染混合行内段落中的行内公式片段，同步记录几何边界并在选中时绘制选区高亮。
    pub(super) fn render_inline_math_segment(
        &self,
        math: &crate::markdown::inline::InlineMath,
        span: &crate::markdown::inline::InlineSpan,
        find_highlight: MixedInlineFindHighlight,
        run_ctx: &super::inline_runs::InlineRunRenderCtx<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = run_ctx.theme;
        let base_color = run_ctx.style.base_color;
        let font_size = run_ctx.style.font_size;
        let mut color = base_color;
        if let Some(style) = span.html_style
            && let Some(html_color) = style.color
        {
            color = html_css_color_to_hsla(html_color, color);
        }
        let ms_blocks = &theme.markdown_style.blocks;
        let math_size = crate::render::latex::inline_math_font_size_scaled(
            font_size,
            ms_blocks.math_font_scale,
        );
        let max_height = math_size * 1.65;
        let selected = run_ctx
            .selection
            .as_ref()
            .is_some_and(|sel| sel.start < span.range.end && sel.end > span.range.start);
        let rendered =
            match crate::render::latex::render_inline_math_svg(&math.body, color, math_size) {
                Ok(rendered) => {
                    let image = match crate::render::latex::fit_inline_math_display_size_within(
                        &rendered.svg,
                        self.table_cell_content_width,
                        max_height,
                    ) {
                        Some((width, height)) => img(rendered.path)
                            .w(px(width))
                            .h(px(height))
                            .max_w_full()
                            .min_w(px(0.0))
                            .object_fit(ObjectFit::Contain),
                        None => img(rendered.path)
                            .max_h(px(max_height))
                            .max_w_full()
                            .min_w(px(0.0))
                            .object_fit(ObjectFit::Contain),
                    };
                    div()
                        .flex()
                        .items_center()
                        .h(px(max_height))
                        .max_w_full()
                        .min_w(px(0.0))
                        .child(image)
                        .into_any_element()
                }
                Err(_) => self.render_inline_text_segment(
                    &math.source,
                    span,
                    super::inline_runs::InlineTextSegmentOpts {
                        find_highlight,
                        selected,
                        probe_range: None,
                    },
                    theme,
                    InlineTextStyle {
                        base_color,
                        font_size,
                        font_weight: FontWeight::NORMAL,
                    },
                    cx,
                ),
            };
        let block = cx.entity().downgrade();
        let source = math.source.clone();
        let range = span.range.clone();
        let mut container = div()
            .id(ElementId::Name(
                format!("inline-math-{}-{}", self.record.id, range.start).into(),
            ))
            .relative()
            .mx(px(ms_blocks.math_inline_pad_x))
            .max_w_full()
            .min_w(px(0.0))
            .debug_selector(|| "inline-math-editor-target".to_owned())
            .cursor(CursorStyle::PointingHand)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_event, window, cx| {
                cx.stop_propagation();
                let _ = block.update(cx, |block, cx| {
                    if !block.is_read_only() {
                        block.begin_inline_math_edit(&source, range.clone(), window, cx);
                    }
                });
            });
        match find_highlight {
            MixedInlineFindHighlight::None => {}
            MixedInlineFindHighlight::Match => {
                container = container.rounded(px(2.0)).bg(theme.colors.find_match_bg);
            }
            MixedInlineFindHighlight::ActiveMatch => {
                let mut active_border = theme.colors.find_match_active_bg;
                active_border.a = (active_border.a * 1.9).clamp(0.65, 0.92);
                container = container
                    .rounded(px(2.5))
                    .border(px(1.0))
                    .border_color(active_border)
                    .bg(theme.colors.find_match_active_bg);
            }
        }
        if selected {
            container = container
                .rounded(px(2.0))
                .bg(theme.colors.workbench.selection);
        }
        if run_ctx.track_segments {
            container = container.child(super::selectable_elements::segment_bounds_probe_canvas(
                span.range.clone(),
                std::sync::Arc::clone(&self.mixed_inline_segment_bounds),
            ));
        }
        container.child(rendered).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn effective_math_palette_width_expands_to_520_and_clamps() {
        assert_eq!(
            effective_math_palette_width(size(px(1280.0), px(800.0))),
            520.0
        );
        assert_eq!(
            effective_math_palette_width(size(px(552.0), px(800.0))),
            520.0
        );
        assert_eq!(
            effective_math_palette_width(size(px(480.0), px(800.0))),
            448.0
        );
        assert_eq!(
            effective_math_palette_width(size(px(300.0), px(800.0))),
            320.0
        );
    }
}
