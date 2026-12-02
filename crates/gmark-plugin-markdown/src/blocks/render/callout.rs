// @author kongweiguang

use super::*;

impl Block {
    /// 渲染 callout 标题、图标与折叠状态，全面消费 `Theme.markdown_style` 与语义 `ThemeColors`。
    pub(super) fn render_callout_content(
        &mut self,
        focused_base: Stateful<Div>,
        focused: bool,
        is_placeholder: bool,
        variant: crate::blocks::CalloutVariant,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ms = &theme.markdown_style;
        let typo = &ms.typography;
        let blocks = &ms.blocks;
        let title_weight = typo.callout_title_weight.to_font_weight();
        let (accent, _) = callout_accent_and_background(variant, theme);
        let title_is_empty = self.record.title.visible_text().is_empty();
        let show_static_default_label = title_is_empty && !focused;
        let header_label = SharedString::from(variant.label());
        let header_text = if show_static_default_label {
            div()
                .text_size(px(typo.text_size))
                .line_height(relative(typo.text_line_height))
                .font_weight(title_weight)
                .text_color(accent)
                .child(header_label.clone())
                .into_any_element()
        } else if self.record.resource.is_some() && (!focused || self.resource_selected) {
            div()
                .min_w(px(0.0))
                .flex_grow_1()
                .child(self.render_resource_content(theme, cx))
                .into_any_element()
        } else {
            div()
                .min_w(px(0.0))
                .flex_grow_1()
                .text_size(px(typo.text_size))
                .line_height(relative(typo.text_line_height))
                .font_weight(title_weight)
                .text_color(accent)
                .child(self.render_text_or_mixed_inline_visuals(
                    theme,
                    focused,
                    is_placeholder,
                    Some((header_label, Some(accent))),
                    InlineTextStyle {
                        base_color: accent,
                        font_size: typo.text_size,
                        font_weight: title_weight,
                    },
                    cx,
                ))
                .into_any_element()
        };

        focused_base
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(blocks.callout_header_gap))
            .children(self.render_fold_button(theme, false, cx))
            .child(
                div()
                    .id(ElementId::Name(
                        format!("callout-icon-{}-{}", variant.marker(), self.record.id).into(),
                    ))
                    .debug_selector(move || {
                        format!("callout-icon-{}", variant.marker().to_ascii_lowercase())
                    })
                    .size(px(18.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(accent)
                    .child(
                        svg()
                            .path(callout_icon(variant))
                            .size(px(15.0))
                            .text_color(accent),
                    ),
            )
            .child(header_text)
            .into_any_element()
    }
}
