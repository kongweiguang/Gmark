// @author kongweiguang

//! 按 [BlockKind] 分派渲染各类 Markdown 语义块主体内容。

use super::*;
use crate::blocks::runtime::ListIndentMarker;

/// 按块类型分派渲染主体内容所需的布局与状态参数。
#[derive(Clone, Copy)]
pub(super) struct BlockKindRenderArgs<'a> {
    pub(super) focused: bool,
    pub(super) is_placeholder: bool,
    pub(super) showing_rendered_image: bool,
    pub(super) block_id: &'a ElementId,
    pub(super) padding_x: (f32, f32),
    pub(super) rendered_frontmatter: bool,
}

impl Block {
    pub(super) fn render_block_kind_content(
        &mut self,
        focused_base: Stateful<Div>,
        args: BlockKindRenderArgs<'_>,
        env: BlockRenderEnv<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let BlockKindRenderArgs {
            focused,
            is_placeholder,
            showing_rendered_image,
            block_id,
            padding_x,
            rendered_frontmatter,
        } = args;
        let theme = env.theme;
        let strings = env.strings;
        let c = &theme.colors;
        let d = &theme.dimensions;
        let ms = &theme.markdown_style;
        let t = &ms.typography;
        let ms_blocks = &ms.blocks;
        let default_inline_style = InlineTextStyle {
            base_color: c.text_default,
            font_size: t.text_size,
            font_weight: FontWeight::NORMAL,
        };
        match self.kind() {
            BlockKind::Separator => {
                let hr_active = focused || self.active_visual_selection_range().is_some();
                let wb = &c.workbench;
                focused_base
                    .debug_selector(|| "separator-shell".to_owned())
                    .py(px(d.separator_margin_y))
                    .flex()
                    .items_center()
                    .when(hr_active, |shell| {
                        shell.rounded(px(4.0)).bg(wb.accent.opacity(0.10))
                    })
                    .child(
                        div()
                            .debug_selector(|| "separator-surface".to_owned())
                            .flex_1()
                            .min_w(px(0.0))
                            .h(px(if hr_active {
                                (d.separator_thickness + 0.5).max(2.0)
                            } else {
                                d.separator_thickness
                            }))
                            .bg(if hr_active {
                                wb.accent
                            } else {
                                c.separator_color
                            })
                            // GPUI 对远大于元素高度的圆角会生成越界几何；分隔线只需半高圆角。
                            .rounded(px(d.separator_thickness / 2.0)),
                    )
                    .into_any_element()
            }
            BlockKind::Heading {
                level: level @ 1..=6,
            } => {
                self.render_heading_content(focused_base, focused, is_placeholder, level, theme, cx)
            }
            BlockKind::HeadingListItem {
                level: level @ 1..=6,
                marker,
            } => self.render_heading_list_item_content(
                focused_base,
                super::heading::HeadingListRenderSpec {
                    focused,
                    is_placeholder,
                    level,
                    marker,
                },
                theme,
                cx,
            ),
            BlockKind::BulletedListItem => {
                let render_depth = self.render_depth;
                let marker_width = list_marker_column_width(ListIndentMarker::Bulleted, theme);
                focused_base
                    .text_size(px(t.text_size))
                    .text_color(c.text_default)
                    .line_height(rems(t.text_line_height))
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(d.list_marker_gap))
                    .children([
                        div()
                            .debug_selector(move || {
                                bulleted_list_marker_slot_selector(render_depth).to_owned()
                            })
                            .w(px(marker_width))
                            .h(px(t.text_size * t.text_line_height))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(bulleted_list_marker(render_depth, c.list_marker)),
                        if self.record.resource.is_some() && (!focused || self.resource_selected) {
                            div()
                                .min_w(px(0.0))
                                .flex_grow_1()
                                .child(self.render_resource_content(theme, cx))
                        } else if showing_rendered_image {
                            let viewport_width =
                                f32::from(window.viewport_size().width.max(px(1.0)));
                            let resize_basis_width =
                                effective_list_item_image_width(self, viewport_width, d);
                            if let Some(mut runtime) = self.image_runtime().cloned() {
                                let width_percent = self.current_image_width_percent();
                                let explicit_width = self.has_explicit_image_width();
                                runtime.width_percent = width_percent;
                                let max_width =
                                    Length::Definite(relative(f32::from(width_percent) / 100.0));
                                div()
                                    .min_w(px(0.0))
                                    .flex_grow_1()
                                    .child(self.render_image_content(
                                        runtime,
                                        ImageBoxLayout {
                                            max_width,
                                            explicit_width,
                                            max_height: px(ms_blocks.image_root_max_height),
                                            placeholder_height: px(d.image_root_placeholder_height),
                                            resize_basis_width,
                                            allow_resize: true,
                                        },
                                        env,
                                        ImageRetryTarget::Standalone,
                                        cx,
                                    ))
                            } else {
                                div().min_w(px(0.0)).flex_grow_1().child(
                                    self.render_text_or_mixed_inline_visuals(
                                        theme,
                                        focused,
                                        is_placeholder,
                                        None,
                                        default_inline_style,
                                        cx,
                                    ),
                                )
                            }
                        } else {
                            div().min_w(px(0.0)).flex_grow_1().child(
                                self.render_text_or_mixed_inline_visuals(
                                    theme,
                                    focused,
                                    is_placeholder,
                                    None,
                                    default_inline_style,
                                    cx,
                                ),
                            )
                        },
                    ])
                    .into_any_element()
            }
            BlockKind::TaskListItem { checked } => self.render_task_list_content(
                focused_base,
                task::TaskListRenderFlags {
                    focused,
                    is_placeholder,
                    checked,
                    showing_rendered_image,
                },
                env,
                window,
                cx,
            ),
            BlockKind::NumberedListItem => {
                let ordinal = self.list_ordinal.unwrap_or(1);
                let render_depth = self.render_depth;
                let marker_width =
                    list_marker_column_width(ListIndentMarker::Numbered { ordinal }, theme);
                focused_base
                    .text_size(px(t.text_size))
                    .text_color(c.text_default)
                    .line_height(rems(t.text_line_height))
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(d.list_marker_gap))
                    .children([
                        div()
                            .debug_selector(|| "numbered-list-marker-slot".to_owned())
                            .w(px(marker_width))
                            .h(px(t.text_size * t.text_line_height))
                            .flex_shrink_0()
                            .flex()
                            .items_start()
                            .justify_end()
                            .text_color(c.list_marker)
                            .whitespace_nowrap()
                            .child(SharedString::from(numbered_list_marker(
                                render_depth,
                                ordinal,
                            ))),
                        if self.record.resource.is_some() && (!focused || self.resource_selected) {
                            div()
                                .min_w(px(0.0))
                                .flex_grow_1()
                                .child(self.render_resource_content(theme, cx))
                        } else if showing_rendered_image {
                            let viewport_width =
                                f32::from(window.viewport_size().width.max(px(1.0)));
                            let resize_basis_width =
                                effective_list_item_image_width(self, viewport_width, d);
                            if let Some(mut runtime) = self.image_runtime().cloned() {
                                let width_percent = self.current_image_width_percent();
                                let explicit_width = self.has_explicit_image_width();
                                runtime.width_percent = width_percent;
                                let max_width =
                                    Length::Definite(relative(f32::from(width_percent) / 100.0));
                                div()
                                    .min_w(px(0.0))
                                    .flex_grow_1()
                                    .child(self.render_image_content(
                                        runtime,
                                        ImageBoxLayout {
                                            max_width,
                                            explicit_width,
                                            max_height: px(d.image_root_max_height),
                                            placeholder_height: px(d.image_root_placeholder_height),
                                            resize_basis_width,
                                            allow_resize: true,
                                        },
                                        env,
                                        ImageRetryTarget::Standalone,
                                        cx,
                                    ))
                            } else {
                                div().min_w(px(0.0)).flex_grow_1().child(
                                    self.render_text_or_mixed_inline_visuals(
                                        theme,
                                        focused,
                                        is_placeholder,
                                        None,
                                        default_inline_style,
                                        cx,
                                    ),
                                )
                            }
                        } else {
                            div().min_w(px(0.0)).flex_grow_1().child(
                                self.render_text_or_mixed_inline_visuals(
                                    theme,
                                    focused,
                                    is_placeholder,
                                    None,
                                    default_inline_style,
                                    cx,
                                ),
                            )
                        },
                    ])
                    .into_any_element()
            }
            BlockKind::Quote => {
                let content =
                    if self.record.resource.is_some() && (!focused || self.resource_selected) {
                        self.render_resource_content(theme, cx)
                    } else {
                        self.render_text_or_mixed_inline_visuals(
                            theme,
                            focused,
                            is_placeholder,
                            None,
                            InlineTextStyle {
                                base_color: c.text_quote,
                                font_size: t.text_size,
                                font_weight: FontWeight::NORMAL,
                            },
                            cx,
                        )
                    };
                focused_base
                    .text_size(px(t.text_size))
                    .text_color(c.text_quote)
                    .line_height(rems(t.text_line_height))
                    .child(content)
                    .into_any_element()
            }
            BlockKind::Callout(variant) => self.render_callout_content(
                focused_base,
                focused,
                is_placeholder,
                variant,
                theme,
                cx,
            ),
            BlockKind::FootnoteDefinition => self.render_footnote_definition_content(
                focused_base,
                focused,
                is_placeholder,
                theme,
                strings,
                cx,
            ),
            BlockKind::CodeBlock { .. } => self.render_code_block_content(
                focused_base.w_full().min_w(px(0.0)),
                is_placeholder,
                theme,
                strings,
                window,
                cx,
            ),
            BlockKind::Table => {
                self.render_table_content(focused_base, focused, is_placeholder, env, window, cx)
            }
            BlockKind::HtmlBlock => {
                self.render_html_block(focused_base, t.text_size, is_placeholder, theme, cx)
            }
            BlockKind::MathBlock => {
                if !focused {
                    self.last_layout = None;
                    self.last_bounds = None;
                }
                let selected = !focused && self.active_visual_selection_range().is_some();
                let child = if focused {
                    BlockTextElement::new(cx.entity(), is_placeholder).into_any_element()
                } else {
                    div()
                        .relative()
                        .w_full()
                        .rounded(px(ms_blocks.math_block_radius))
                        .when(selected, |this| this.bg(c.workbench.selection))
                        .child(super::selectable_elements::bounds_probe_canvas(
                            std::sync::Arc::clone(&self.visual_fallback_bounds),
                        ))
                        .child(self.render_math_content(theme, cx))
                        .into_any_element()
                };
                focused_base.w_full().child(child).into_any_element()
            }
            BlockKind::MermaidBlock => self.render_mermaid_workbench(
                block_id.clone(),
                padding_x,
                is_placeholder,
                env,
                window,
                cx,
            ),
            BlockKind::RawMarkdown if rendered_frontmatter => {
                self.last_layout = None;
                self.last_bounds = None;
                let wb = &c.workbench;
                let block_id_uuid = self.record.id;
                let collapsed =
                    quote_edges::FrontmatterCollapseStore::is_collapsed(block_id_uuid, cx);
                let (body_offset, body) =
                    super::rich_selection::frontmatter_body_byte_span(self.display_text())
                        .unwrap_or((
                            0,
                            yaml_frontmatter_body(self.display_text()).unwrap_or_default(),
                        ));
                let prop_count = body
                    .lines()
                    .filter(|line| {
                        let trimmed = line.trim();
                        !trimmed.is_empty() && !trimmed.starts_with('#') && trimmed.contains(':')
                    })
                    .count();
                let zh = crate::i18n::is_chinese(cx);
                let header_label = if zh {
                    format!("文档属性 · {prop_count}")
                } else {
                    format!("Properties · {prop_count}")
                };
                let chevron_icon = if collapsed {
                    "icon/ui/chevron-right.svg"
                } else {
                    CHEVRON_DOWN_ICON
                };
                let props_header = div()
                    .id(SharedString::from(format!(
                        "yaml-frontmatter-header-{block_id_uuid}"
                    )))
                    .debug_selector(|| "yaml-frontmatter-header".to_owned())
                    .w_full()
                    .h(px(26.0))
                    .px(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .rounded(px(5.0))
                    .bg(wb.control_surface.opacity(0.45))
                    .hover(|this| this.bg(wb.control_hover))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |_block, _e, _w, cx| {
                        quote_edges::FrontmatterCollapseStore::toggle(block_id_uuid, cx);
                        cx.notify();
                    }))
                    .child(
                        svg()
                            .path(chevron_icon)
                            .size(px(12.0))
                            .text_color(wb.text_tertiary),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(wb.text_secondary)
                            .child(SharedString::from(header_label)),
                    );
                let content = (!collapsed).then(|| {
                    div()
                        .debug_selector(|| "yaml-frontmatter-rendered-body".to_owned())
                        .w_full()
                        .pt(px(6.0))
                        .child(super::selectable_elements::SelectablePlainTextElement::new(
                            super::selectable_elements::SelectablePlainTextSpec {
                                text: SharedString::from(body.to_owned()),
                                text_offset: body_offset,
                                color: c.text_placeholder,
                                font_size: t.code_size,
                                line_height_multiplier: t.text_line_height,
                                selection: self.active_visual_selection_range(),
                                segments_sink: std::sync::Arc::clone(&self.html_flow_segments),
                                bounds_sink: std::sync::Arc::clone(&self.visual_fallback_bounds),
                            },
                        ))
                });
                let separator = div()
                    .debug_selector(|| "yaml-frontmatter-separator".to_owned())
                    .w_full()
                    .mt(px(6.0))
                    .border_b(px(1.0))
                    .border_dashed()
                    .border_color(c.text_placeholder.opacity(0.48));

                let frontmatter_surface = div()
                    .debug_selector(|| "yaml-frontmatter".to_owned())
                    .w_full()
                    .min_w(px(0.0))
                    .px(px(ms_blocks.code_block_padding_x))
                    .py(px(ms_blocks.code_block_padding_y))
                    .flex()
                    .flex_col()
                    .text_size(px(t.code_size))
                    .text_color(c.text_placeholder)
                    .line_height(rems(t.text_line_height))
                    .child(props_header)
                    .children(content)
                    .child(separator);
                focused_base.child(frontmatter_surface).into_any_element()
            }
            BlockKind::Comment => focused_base
                .debug_selector(|| "html-comment".to_owned())
                .text_size(px(t.code_size))
                .text_color(c.code_syntax_comment)
                .line_height(rems(t.text_line_height))
                .child(BlockTextElement::new(cx.entity(), is_placeholder))
                .into_any_element(),
            BlockKind::Paragraph
            | BlockKind::RawMarkdown
            | BlockKind::Heading { .. }
            | BlockKind::HeadingListItem { .. } => {
                // 引用块内嵌套的普通段落继续继承 `text_quote` 柔和色，保持同一引用块视觉连贯。
                let paragraph_color =
                    if self.kind() == BlockKind::Paragraph && self.visible_quote_depth > 0 {
                        c.text_quote
                    } else {
                        c.text_default
                    };
                let paragraph_style = InlineTextStyle {
                    base_color: paragraph_color,
                    ..default_inline_style
                };
                focused_base
                    .text_size(px(t.text_size))
                    .text_color(paragraph_color)
                    .line_height(rems(t.text_line_height))
                    .child(self.render_text_or_mixed_inline_visuals(
                        theme,
                        focused,
                        is_placeholder,
                        None,
                        paragraph_style,
                        cx,
                    ))
                    .into_any_element()
            }
        }
    }
}
