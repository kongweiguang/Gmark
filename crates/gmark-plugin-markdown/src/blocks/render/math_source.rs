// @author kongweiguang

//! The LaTeX source code resident editor panel (with `$`/`$$` logos and compact prompt bars) supports both inline formula magnification modes.

use super::math_visual::{render_math_editing_svg_content, scaled_display_math_font_size};
use super::*;
use crate::blocks::runtime::math_source::MathSourceInputElement;

impl Block {
    pub(super) fn render_math_source_editor(
        &mut self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = &theme.colors;
        let wb = &colors.workbench;
        let dimensions = &theme.dimensions;
        let focus = self.ensure_math_source_focus_handle(cx);
        let block = cx.entity();
        let is_inline = self
            .math_state()
            .is_some_and(|m| m.edit_inline_range.is_some());
        let delimiter_badge = if is_inline { "$" } else { "$$" };
        let zh = crate::i18n::is_chinese(cx);
        let code_font =
            crate::settings::MarkdownEditorSettings::effective_code_font_spec(theme, cx);

        let input_row = div()
            .id("math-source-editor")
            .debug_selector(|| "math-source-editor".to_owned())
            .w_full()
            .min_w(px(0.0))
            .h(px(34.0))
            .overflow_hidden()
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .rounded(px(dimensions.code_language_input_radius.clamp(6.0, 10.0)))
            .border(px(dimensions.code_language_input_border_width))
            .border_color(colors.code_language_input_border)
            .bg(colors.code_language_input_bg)
            .text_size(px((theme.typography.code_size - 0.5).max(11.0)))
            .text_color(colors.code_language_input_text)
            .when_some(code_font.family, |el, family| el.font_family(family))
            .when_some(code_font.fallbacks, |el, fallbacks| {
                el.font_fallbacks(fallbacks)
            })
            .cursor(CursorStyle::IBeam)
            .key_context(BLOCK_EDITOR_CONTEXT)
            .track_focus(&focus)
            .focus(|this| this.border_color(wb.focus_ring))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(Self::on_math_source_mouse_down),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(Self::on_math_source_mouse_up),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(Self::on_math_source_mouse_up_out),
            )
            .on_mouse_move(cx.listener(Self::on_math_source_mouse_move))
            .on_key_down(cx.listener(Self::on_math_source_key_down))
            .on_action(cx.listener(Self::on_math_source_delete_back))
            .on_action(cx.listener(Self::on_math_source_delete))
            .on_action(cx.listener(Self::on_math_source_move_left))
            .on_action(cx.listener(Self::on_math_source_move_right))
            .on_action(cx.listener(Self::on_math_source_select_left))
            .on_action(cx.listener(Self::on_math_source_select_right))
            .on_action(cx.listener(Self::on_math_source_home))
            .on_action(cx.listener(Self::on_math_source_end))
            .on_action(cx.listener(Self::on_math_source_select_all))
            .on_action(cx.listener(Self::on_math_source_copy))
            .on_action(cx.listener(Self::on_math_source_cut))
            .on_action(cx.listener(Self::on_math_source_paste))
            .on_action(cx.listener(Self::on_exit_code_block))
            .on_action(cx.listener(Self::on_math_dismiss))
            .child(
                div()
                    .debug_selector(|| "math-source-delimiter-badge".to_owned())
                    .flex_shrink_0()
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(wb.accent_soft)
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(wb.accent)
                    .child(delimiter_badge),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .child(MathSourceInputElement::new(block)),
            );

        let status_hint =
            if let Some(error) = self.math_state().and_then(|m| m.render_error.as_deref()) {
                Some((true, format!("LaTeX: {error}")))
            } else if self.math_state().is_none_or(|m| m.edit_session.is_none()) {
                Some((
                    false,
                    if zh {
                        "源码编辑中，语法闭合后自动恢复 2D 图形舞台"
                    } else {
                        "Source mode active; 2D stage resumes automatically once syntax closes"
                    }
                    .to_owned(),
                ))
            } else {
                None
            };

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(input_row)
            .when_some(status_hint, |col, (is_error, message)| {
                col.child(
                    div()
                        .debug_selector(|| "math-source-status-bar".to_owned())
                        .w_full()
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .bg(if is_error {
                            wb.warning.opacity(0.14)
                        } else {
                            wb.control_surface.opacity(0.65)
                        })
                        .text_size(px(10.5))
                        .text_color(if is_error {
                            wb.warning
                        } else {
                            wb.text_tertiary
                        })
                        .truncate()
                        .child(SharedString::from(message)),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_active_inline_math_editor(
        &mut self,
        _content: AnyElement,
        theme: &Theme,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let visual = self.render_mixed_inline_visual_runs(
            theme,
            theme.colors.text_default,
            theme.typography.text_size,
            FontWeight::NORMAL,
            cx,
        );
        let inline_stage = self.render_inline_math_enlarged_stage(theme, cx);
        let structure_focus = self.ensure_math_structure_focus_handle(cx);
        let source_focus = self.ensure_math_source_focus_handle(cx);
        let structured = self.math_state().is_some_and(|m| m.edit_session.is_some());
        let root = div()
            .id("active-inline-math-editor")
            .w_full()
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .key_context(BLOCK_EDITOR_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_exit_code_block))
            .on_action(cx.listener(Self::on_math_dismiss))
            .child(
                div()
                    .id("inline-math-visual-editor")
                    .debug_selector(|| "inline-math-visual-editor".to_owned())
                    .w_full()
                    .min_w(px(0.0))
                    .tab_index(0)
                    .key_context(BLOCK_EDITOR_CONTEXT)
                    .track_focus(&structure_focus)
                    .on_click(move |_event, window, cx| {
                        if structured {
                            structure_focus.focus(window, cx);
                        } else {
                            source_focus.focus(window, cx);
                        }
                        cx.stop_propagation();
                    })
                    .on_action(cx.listener(Self::on_math_structure_delete_back))
                    .on_action(cx.listener(Self::on_math_structure_delete))
                    .on_action(cx.listener(Self::on_exit_code_block))
                    .on_key_down(cx.listener(Self::on_math_structure_key_down))
                    .child(visual),
            );
        root.child(self.render_math_palette_overlay(theme, viewport, Some(inline_stage), cx))
            .into_any_element()
    }

    fn render_inline_math_enlarged_stage(
        &mut self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let wb = &theme.colors.workbench;
        let font_size = scaled_display_math_font_size(theme);
        let text_color = theme.colors.text_default;
        let ime_preview = self.math_ime_preview_session();
        let visible_session = ime_preview
            .as_ref()
            .or_else(|| self.math_state().and_then(|m| m.edit_session.as_ref()));
        let ime_marked_selection = ime_preview
            .as_ref()
            .and_then(|preview| self.math_ime_marked_selection(preview));
        let projection = visible_session.map(|session| {
            gmark_math_edit::MathVisualProjection::from_document(session.document())
        });
        let body = projection
            .as_ref()
            .map(|projection| projection.render_latex().to_owned())
            .unwrap_or_else(|| self.math_source_text());

        let stage_inner: AnyElement =
            match crate::render::latex::render_inline_math_svg(&body, text_color, font_size) {
                Ok(rendered) => {
                    if let (Some(session), Some(projection)) =
                        (visible_session, projection.as_ref())
                    {
                        render_math_editing_svg_content(
                            &rendered,
                            theme,
                            projection,
                            session.editor().cursor(),
                            session.editor().selection(),
                            ime_marked_selection.as_ref(),
                            cx.entity().downgrade(),
                        )
                    } else {
                        render_math_svg_content(&rendered, theme)
                    }
                }
                Err(_) => {
                    let code_font =
                        crate::settings::MarkdownEditorSettings::effective_code_font_spec(
                            theme, cx,
                        );
                    div()
                        .w_full()
                        .py(px(8.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.0))
                        .when_some(code_font.family, |el, family| el.font_family(family))
                        .when_some(code_font.fallbacks, |el, fallbacks| {
                            el.font_fallbacks(fallbacks)
                        })
                        .text_color(wb.text_secondary)
                        .child(SharedString::from(body))
                        .into_any_element()
                }
            };

        let structure_focus = self.ensure_math_structure_focus_handle(cx);
        let source_focus = self.ensure_math_source_focus_handle(cx);
        let structured = self.math_state().is_some_and(|m| m.edit_session.is_some());
        div()
            .id("math-inline-stage")
            .debug_selector(|| "math-inline-stage".to_owned())
            .w_full()
            .min_h(px(66.0))
            .max_h(px(96.0))
            .overflow_x_scroll()
            .px(px(8.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.0))
            .border(px(1.0))
            .border_color(if structured {
                wb.accent.opacity(0.35)
            } else {
                wb.border_subtle
            })
            .bg(wb.editor_surface)
            .on_mouse_down(MouseButton::Left, move |_event, window, cx| {
                if structured {
                    structure_focus.focus(window, cx);
                } else {
                    source_focus.focus(window, cx);
                }
                cx.stop_propagation();
            })
            .child(stage_inner)
            .into_any_element()
    }
}
