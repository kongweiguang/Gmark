// @author kongweiguang

use super::*;
use crate::blocks::HeadingListMarker;

const FOLD_BUTTON_SIZE: f32 = 16.0;
const HEADING_FOLD_GUTTER_OFFSET: f32 = 20.0;

pub(super) struct HeadingTitleRenderSpec {
    focused: bool,
    is_placeholder: bool,
    style: InlineTextStyle,
    bottom_divider: Option<(f32, Hsla)>,
}

pub(super) struct HeadingListRenderSpec {
    pub(super) focused: bool,
    pub(super) is_placeholder: bool,
    pub(super) level: u8,
    pub(super) marker: HeadingListMarker,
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
        let fold_top =
            ((style.font_size * ms_typo.heading_line_height - FOLD_BUTTON_SIZE) / 2.0).max(0.0);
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

    /// Renders a first-line heading owned by a list item.
    ///
    /// The fold control anchors to the outer row's left gutter so it stays left
    /// of the marker and never consumes title width; the marker column is
    /// `flex_shrink_0` while the title column owns wrapping and alignment.
    pub(super) fn render_heading_list_item_content(
        &mut self,
        focused_base: Stateful<Div>,
        spec: HeadingListRenderSpec,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let HeadingListRenderSpec {
            focused,
            is_placeholder,
            level,
            marker,
        } = spec;
        let c = &theme.colors;
        let d = &theme.dimensions;
        let ms_typo = &theme.markdown_style.typography;
        let level = level.clamp(1, 6);
        let (text_color, token, border_color) = match level {
            1 => (c.text_h1, &ms_typo.h1, c.border_h1),
            2 => (c.text_h2, &ms_typo.h2, c.border_h2),
            3 => (c.text_h3, &ms_typo.h3, c.border_h2),
            4 => (c.text_h4, &ms_typo.h4, c.border_h2),
            5 => (c.text_h5, &ms_typo.h5, c.border_h2),
            _ => (c.text_h6, &ms_typo.h6, c.border_h2),
        };
        let text_size = token.size;
        let font_weight = token.weight.to_font_weight();
        let heading_font_family = ms_typo
            .heading_font_family
            .as_deref()
            .map(str::trim)
            .filter(|family| !family.is_empty())
            .map(|family| SharedString::from(family.to_owned()));
        // List headings share a compact rhythm: cap section margins so list
        // items stay visually grouped instead of splitting into sections.
        let margin_top = token.margin_top.min(12.0);
        let margin_bottom = token.margin_bottom.min(margin_top * 0.35).min(6.0);
        let bottom_divider = token.bottom_border.then(|| {
            let pad_bottom = if level == 1 { 8.0 } else { 6.0 };
            let divider_color = c.workbench.border_subtle.blend(border_color.opacity(0.45));
            (pad_bottom, divider_color)
        });
        let fold_top =
            ((text_size * ms_typo.heading_line_height - FOLD_BUTTON_SIZE) / 2.0).max(0.0);
        let fold_slot = self.render_fold_button(theme, true, cx).map(|button| {
            div()
                .debug_selector(|| "heading-fold-slot".to_owned())
                .absolute()
                .left(px(-HEADING_FOLD_GUTTER_OFFSET))
                .top(px(fold_top))
                .size(px(FOLD_BUTTON_SIZE))
                .child(button)
        });
        let marker_slot = match marker {
            HeadingListMarker::Bulleted => div()
                .debug_selector(|| "heading-list-marker".to_owned())
                .w(px(d.list_marker_width))
                .h(px(text_size * ms_typo.heading_line_height))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(bulleted_list_marker(self.render_depth, c.list_marker)),
            HeadingListMarker::Numbered => div()
                .debug_selector(|| "heading-list-marker".to_owned())
                .min_w(px(d.ordered_list_marker_width))
                .h(px(text_size * ms_typo.heading_line_height))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .text_color(c.list_marker)
                .text_size(px(ms_typo.text_size))
                .line_height(rems(ms_typo.text_line_height))
                .child(SharedString::from(numbered_list_marker(
                    self.render_depth,
                    self.list_ordinal.unwrap_or(1),
                ))),
        };
        let title = self.render_text_or_mixed_inline_visuals(
            theme,
            focused,
            is_placeholder,
            None,
            InlineTextStyle {
                base_color: text_color,
                font_size: text_size,
                font_weight,
            },
            cx,
        );
        let title_column = div()
            .debug_selector(|| "heading-list-title".to_owned())
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col();
        let title_column = if let Some((pad_bottom, divider_color)) = bottom_divider {
            title_column.child(
                div()
                    .pb(px(pad_bottom))
                    .border_b(px(1.0))
                    .border_color(divider_color)
                    .child(title),
            )
        } else {
            title_column.child(title)
        };

        focused_base
            .debug_selector(|| "heading-list-item".to_owned())
            .relative()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_row()
            .items_start()
            .gap(px(d.list_marker_gap))
            .when_some(heading_font_family, |base, family| base.font_family(family))
            .text_size(px(text_size))
            .line_height(relative(ms_typo.heading_line_height))
            .font_weight(font_weight)
            .text_color(text_color)
            .mt(px(margin_top))
            .mb(px(margin_bottom))
            .children(fold_slot)
            .child(marker_slot)
            .child(title_column)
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
        let level = level.clamp(1, 6);
        let (text_color, token, border_color) = match level {
            1 => (c.text_h1, &ms_typo.h1, c.border_h1),
            2 => (c.text_h2, &ms_typo.h2, c.border_h2),
            3 => (c.text_h3, &ms_typo.h3, c.border_h2),
            4 => (c.text_h4, &ms_typo.h4, c.border_h2),
            5 => (c.text_h5, &ms_typo.h5, c.border_h2),
            _ => (c.text_h6, &ms_typo.h6, c.border_h2),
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
