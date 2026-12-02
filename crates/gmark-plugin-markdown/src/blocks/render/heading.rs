// @author kongweiguang

use super::*;

const FOLD_BUTTON_SIZE: f32 = 16.0;
const HEADING_FOLD_GUTTER_OFFSET: f32 = 20.0;

struct HeadingTitleRenderSpec {
    focused: bool,
    is_placeholder: bool,
    style: InlineTextStyle,
    bottom_divider: Option<(f32, Hsla)>,
}

impl Block {
    pub(super) fn render_fold_button(
        &self,
        theme: &Theme,
        heading: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !crate::settings::MarkdownEditorSettings::code_folding(cx) {
            return None;
        }
        let key = self.presentation_fold_key.as_ref()?.to_string();
        let collapsed = self.presentation_collapsed;
        let focus_handle = self.fold_focus_handle.clone();
        let ui = crate::i18n::markdown_strings(cx);
        let label = if collapsed {
            ui.fold_expand
        } else {
            ui.fold_collapse
        };
        let icon = if collapsed {
            "icon/ui/chevron-right.svg"
        } else {
            "icon/ui/chevron-down.svg"
        };
        let accent = theme.colors.workbench.text_secondary;
        let focus_ring = theme.colors.workbench.focus_ring;
        Some(
            div()
                .id(ElementId::Name(
                    format!("markdown-fold-{}-{}", self.record.id, heading).into(),
                ))
                .debug_selector(move || {
                    if heading {
                        "heading-fold-button".to_owned()
                    } else {
                        "callout-fold-button".to_owned()
                    }
                })
                .tab_index(0)
                .track_focus(&focus_handle)
                .cursor_pointer()
                .size(px(FOLD_BUTTON_SIZE))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .text_color(accent)
                .hover(|this| this.bg(theme.colors.workbench.control_hover))
                .focus(|this| this.bg(focus_ring.opacity(0.22)))
                .tooltip(move |_window, cx| gmark_ui::ui_tooltip(label, cx))
                .on_click(cx.listener({
                    let key = key.clone();
                    let focus_handle = focus_handle.clone();
                    move |_block, _event, window, cx| {
                        focus_handle.focus(window, cx);
                        cx.emit(BlockEvent::RequestToggleCollapse {
                            key: key.clone(),
                            heading,
                        });
                        cx.stop_propagation();
                    }
                }))
                .on_key_down(cx.listener({
                    let key = key.clone();
                    let focus_handle = focus_handle.clone();
                    move |_block, event: &KeyDownEvent, window, cx| match event
                        .keystroke
                        .key
                        .as_str()
                    {
                        "enter" | "space" => {
                            focus_handle.focus(window, cx);
                            cx.emit(BlockEvent::RequestToggleCollapse {
                                key: key.clone(),
                                heading,
                            });
                            cx.stop_propagation();
                        }
                        "escape" => {
                            _block.focus_handle.focus(window, cx);
                            cx.stop_propagation();
                        }
                        _ => {}
                    }
                }))
                .child(svg().path(icon).size(px(12.0)).text_color(accent))
                .into_any_element(),
        )
    }

    fn render_heading_title_with_gutter(
        &mut self,
        theme: &Theme,
        spec: HeadingTitleRenderSpec,
        fold_button: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let HeadingTitleRenderSpec {
            focused,
            is_placeholder,
            style,
            bottom_divider,
        } = spec;
        let title = self.render_text_or_mixed_inline_visuals(
            theme,
            focused,
            is_placeholder,
            None,
            style,
            cx,
        );
        let ms_typo = &theme.markdown_style.typography;
        let fold_top = ((style.font_size * ms_typo.heading_line_height - FOLD_BUTTON_SIZE) / 2.0)
            .max(0.0);
        let fold_slot = fold_button.map(|button| {
            div()
                .debug_selector(|| "heading-fold-slot".to_owned())
                .absolute()
                .left(px(-HEADING_FOLD_GUTTER_OFFSET))
                .top(px(fold_top))
                .size(px(FOLD_BUTTON_SIZE))
                .child(button)
        });

        div()
            .debug_selector(|| "heading-fold-title".to_owned())
            .relative()
            .w_full()
            .min_w(px(0.0))
            .when_some(bottom_divider, |container, (pad_bottom, divider_color)| {
                container
                    .pb(px(pad_bottom))
                    .border_b(px(1.0))
                    .border_color(divider_color)
            })
            .children(fold_slot)
            .child(title)
            .into_any_element()
    }

    /// 统一渲染六级标题，直接消费 `Theme.markdown_style.typography` 的字号、字重、行高、
    /// 字体族、上下留白与底线开关，并遵循飞书式「归属感（段前 > 段后）」节奏。
    pub(super) fn render_heading_content(
        &mut self,
        focused_base: Stateful<Div>,
        focused: bool,
        is_placeholder: bool,
        level: u8,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = &theme.colors;
        let ms_typo = &theme.markdown_style.typography;
        let fold_button = self.render_fold_button(theme, true, cx);
        let (text_color, token, border_color) = match level {
            1 => (c.text_h1, &ms_typo.h1, c.border_h1),
            2 => (c.text_h2, &ms_typo.h2, c.border_h2),
            3 => (c.text_h3, &ms_typo.h3, c.border_h2),
            4 => (c.text_h4, &ms_typo.h4, c.border_h2),
            5 => (c.text_h5, &ms_typo.h5, c.border_h2),
            6 => (c.text_h6, &ms_typo.h6, c.border_h2),
            _ => unreachable!("heading level is normalized to 1..=6"),
        };
        let text_size = token.size;
        let font_weight = token.weight.to_font_weight();
        let heading_font_family = ms_typo
            .heading_font_family
            .as_deref()
            .map(str::trim)
            .filter(|family| !family.is_empty())
            .map(|family| SharedString::from(family.to_owned()));
        // 顶层第一块为标题时 margin_top 归零，消除文档顶部多余空白；其余保持 H1/H2 充沛段前留白与清晰章节归属感。
        let is_first_top_level_block = self.render_depth == 0
            && self.structural_sibling_index == 0
            && self.callout_depth == 0
            && self.quote_depth == 0
            && self.footnote_anchor.is_none();
        let top_boost = match level {
            1 => 4.0,
            2 => 2.0,
            _ => 0.0,
        };
        let base_margin_top = token.margin_top + top_boost;
        let margin_top = if is_first_top_level_block {
            0.0
        } else {
            base_margin_top
        };
        let margin_bottom = token.margin_bottom.min(base_margin_top * 0.55);
        // 底部分割线收敛在标题内容列内部，不侵占左侧 gutter。
        let bottom_divider = token.bottom_border.then(|| {
            let pad_bottom = if level == 1 { 8.0 } else { 6.0 };
            let divider_color = c.workbench.border_subtle.blend(border_color.opacity(0.45));
            (pad_bottom, divider_color)
        });
        let title = self.render_heading_title_with_gutter(
            theme,
            HeadingTitleRenderSpec {
                focused,
                is_placeholder,
                style: InlineTextStyle {
                    base_color: text_color,
                    font_size: text_size,
                    font_weight,
                },
                bottom_divider,
            },
            fold_button,
            cx,
        );

        focused_base
            .debug_selector(move || format!("heading-level-{level}"))
            .when_some(heading_font_family, |base, family| base.font_family(family))
            .text_size(px(text_size))
            .line_height(relative(ms_typo.heading_line_height))
            .font_weight(font_weight)
            .text_color(text_color)
            .mt(px(margin_top))
            .mb(px(margin_bottom))
            .child(title)
            .into_any_element()
    }
}
