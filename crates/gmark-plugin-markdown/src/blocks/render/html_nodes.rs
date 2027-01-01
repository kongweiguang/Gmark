// @author kongweiguang

//! A recursive mapping from secure HTML semantic nodes to native block/inline elements in GPUI.

use super::*;
use crate::markdown::html::{HtmlNode, HtmlNodeKind, attr_value};

impl Block {
    pub(super) fn render_html_node(
        &self,
        node: &HtmlNode,
        theme: &Theme,
        inherited_style: HtmlComputedStyle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = &theme.colors;
        let wb = &c.workbench;
        let d = &theme.dimensions;
        let t = &theme.typography;

        if node.kind == HtmlNodeKind::RawTextBlock {
            return div()
                .w_full()
                .rounded_sm()
                .bg(wb.solid_surface)
                .px(px(d.block_padding_x * 0.6))
                .py(px(d.block_padding_y * 0.6))
                .text_size(px(t.code_size))
                .text_color(c.text_default)
                .child(SharedString::from(node.raw_source.clone()))
                .into_any_element();
        }

        if node.tag_name == "#text" {
            return self.render_html_inline_flow(
                std::slice::from_ref(&node),
                theme,
                inherited_style,
                cx,
            );
        }

        let node_style = html_node_visual_style(node, inherited_style, theme);
        match node.tag_name.as_str() {
            "strong" | "b" => {
                self.render_html_inline_container(node, theme, node_style, FontWeight::BOLD, cx)
            }
            "em" | "i" | "span" | "abbr" | "dfn" | "time" | "u" | "ins" | "del" | "small"
            | "sup" | "sub" => {
                self.render_html_inline_container(node, theme, node_style, FontWeight::NORMAL, cx)
            }
            "a" => self.render_html_link(node, theme, node_style, cx),
            "mark" => {
                self.render_html_inline_container(node, theme, node_style, FontWeight::NORMAL, cx)
            }
            "code" | "kbd" => self.render_html_inline_flow(
                std::slice::from_ref(&node),
                theme,
                node_style.computed,
                cx,
            ),
            "q" => self.render_html_inline_flow(
                std::slice::from_ref(&node),
                theme,
                node_style.computed,
                cx,
            ),
            "br" => div().child("\n").into_any_element(),
            "hr" => div()
                .w_full()
                .h(px(d.separator_thickness))
                .my(px(d.separator_margin_y))
                .bg(c.separator_color)
                .rounded(px(999.0))
                .into_any_element(),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = node.tag_name.as_bytes().get(1).copied().unwrap_or(b'6') - b'0';
                let scale = match level {
                    1 => 1.8,
                    2 => 1.55,
                    3 => 1.35,
                    4 => 1.2,
                    5 => 1.08,
                    _ => 1.0,
                };
                let mut element = div()
                    .w_full()
                    .font_weight(FontWeight::BOLD)
                    .text_size(px((t.text_size * scale).clamp(8.0, 48.0)))
                    .text_color(node_style.computed.color)
                    .children(self.render_html_children(
                        &node.children,
                        theme,
                        node_style.computed,
                        cx,
                    ));
                if let Some(bg) = node_style.background {
                    element = element.bg(bg);
                }
                element.into_any_element()
            }
            "ul" | "ol" | "dl" => {
                let mut element = div()
                    .w_full()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(d.block_gap * 0.25))
                    .text_size(px(node_style.computed.font_size))
                    .text_color(node_style.computed.color)
                    .children(self.render_html_children(
                        &node.children,
                        theme,
                        node_style.computed,
                        cx,
                    ));
                if let Some(bg) = node_style.background {
                    element = element.bg(bg);
                }
                element.into_any_element()
            }
            "li" => {
                let marker =
                    if node.children.iter().any(|child| {
                        child.tag_name == "#text" && !child.raw_source.trim().is_empty()
                    }) {
                        "•"
                    } else {
                        ""
                    };
                div()
                    .w_full()
                    .min_w(px(0.0))
                    .flex()
                    .gap(px(d.list_marker_gap))
                    .text_size(px(node_style.computed.font_size))
                    .text_color(node_style.computed.color)
                    .child(div().min_w(px(d.list_marker_width)).child(marker))
                    .children(self.render_html_children(
                        &node.children,
                        theme,
                        node_style.computed,
                        cx,
                    ))
                    .into_any_element()
            }
            "dt" => div()
                .w_full()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(node_style.computed.font_size))
                .text_color(node_style.computed.color)
                .children(self.render_html_children(&node.children, theme, node_style.computed, cx))
                .into_any_element(),
            "dd" => div()
                .w_full()
                .pl(px(d.list_marker_width + d.list_marker_gap))
                .text_size(px(node_style.computed.font_size))
                .text_color(node_style.computed.color)
                .children(self.render_html_children(&node.children, theme, node_style.computed, cx))
                .into_any_element(),
            "caption" => div()
                .w_full()
                .text_center()
                .text_size(px(node_style.computed.font_size))
                .text_color(node_style.computed.color)
                .children(self.render_html_children(&node.children, theme, node_style.computed, cx))
                .into_any_element(),
            "section" | "article" | "aside" | "main" | "header" | "footer" | "nav" => {
                let mut element = div()
                    .w_full()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(d.block_gap * 0.4))
                    .text_size(px(node_style.computed.font_size))
                    .text_color(node_style.computed.color)
                    .children(self.render_html_children(
                        &node.children,
                        theme,
                        node_style.computed,
                        cx,
                    ));
                if let Some(bg) = node_style.background {
                    element = element.bg(bg);
                }
                element.into_any_element()
            }
            "blockquote" => {
                let mut element = div()
                    .w_full()
                    .pl(px(d.quote_padding_left))
                    .border_l(px(d.quote_border_width))
                    .border_color(c.border_quote)
                    .text_size(px(node_style.computed.font_size))
                    .text_color(node_style.computed.color)
                    .children(self.render_html_children(
                        &node.children,
                        theme,
                        node_style.computed,
                        cx,
                    ));
                if let Some(bg) = node_style.background {
                    element = element.bg(bg);
                }
                element.into_any_element()
            }
            "pre" => {
                let mut element = div()
                    .w_full()
                    .rounded_sm()
                    .px(px(d.code_block_padding_x))
                    .py(px(d.code_block_padding_y))
                    .text_size(px(node_style.computed.font_size))
                    .text_color(node_style.computed.color)
                    .child(SharedString::from(html_children_text(node)));
                if let Some(bg) = node_style.background {
                    element = element.bg(bg);
                }
                element.into_any_element()
            }
            "img" => self.render_html_image(node, theme, node_style, cx),
            "table" => self.render_html_table(node, theme, node_style, cx),
            "thead" | "tbody" | "tfoot" => {
                let mut element = div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .text_size(px(node_style.computed.font_size))
                    .text_color(node_style.computed.color)
                    .children(self.render_html_children(
                        &node.children,
                        theme,
                        node_style.computed,
                        cx,
                    ));
                if let Some(bg) = node_style.background {
                    element = element.bg(bg);
                }
                element.into_any_element()
            }
            "tr" => self.render_html_table_row(node, theme, node_style, cx),
            "th" | "td" => {
                let span = attr_value(node, "colspan")
                    .and_then(|value| value.parse::<usize>().ok())
                    .filter(|span| *span > 0)
                    .unwrap_or(1);
                let mut element = div()
                    .min_w(px(0.0))
                    .flex_grow_1()
                    .flex_shrink_0()
                    .min_w(px(96.0 * span as f32))
                    .border(px(1.0))
                    .border_color(wb.border_subtle)
                    .px(px(d.table_cell_padding_x))
                    .py(px(d.table_cell_padding_y))
                    .text_size(px(node_style.computed.font_size))
                    .text_color(node_style.computed.color)
                    .font_weight(if node.tag_name == "th" {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .children(self.render_html_children(
                        &node.children,
                        theme,
                        node_style.computed,
                        cx,
                    ));
                if let Some(bg) = node_style.background {
                    element = element.bg(bg);
                }
                element.into_any_element()
            }
            "details" => self.render_html_details(node, theme, node_style, cx),
            "summary" => {
                let mut element = div()
                    .w_full()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(node_style.computed.font_size))
                    .text_color(node_style.computed.color)
                    .children(self.render_html_children(
                        &node.children,
                        theme,
                        node_style.computed,
                        cx,
                    ));
                if let Some(bg) = node_style.background {
                    element = element.bg(bg);
                }
                element.into_any_element()
            }
            "figure" => {
                let mut element = div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(d.image_caption_gap))
                    .text_size(px(node_style.computed.font_size))
                    .text_color(node_style.computed.color)
                    .children(self.render_html_children(
                        &node.children,
                        theme,
                        node_style.computed,
                        cx,
                    ));
                if let Some(bg) = node_style.background {
                    element = element.bg(bg);
                }
                element.into_any_element()
            }
            "figcaption" => {
                let mut element = div()
                    .w_full()
                    .text_center()
                    .text_size(px(node_style.computed.font_size))
                    .text_color(node_style.computed.color)
                    .children(self.render_html_children(
                        &node.children,
                        theme,
                        node_style.computed,
                        cx,
                    ));
                if let Some(bg) = node_style.background {
                    element = element.bg(bg);
                }
                element.into_any_element()
            }
            _ => {
                let mut element = div()
                    .w_full()
                    .text_size(px(node_style.computed.font_size))
                    .text_color(node_style.computed.color)
                    .children(self.render_html_children(
                        &node.children,
                        theme,
                        node_style.computed,
                        cx,
                    ));
                if let Some(bg) = node_style.background {
                    element = element.bg(bg);
                }
                element.into_any_element()
            }
        }
    }

    /// Render the secure HTML table as a native table based on the minimum number of columns and node styles. The overflow is handled by a horizontal scrolling container that includes an event attribution statement.
    pub(super) fn render_html_table(
        &self,
        node: &HtmlNode,
        theme: &Theme,
        node_style: HtmlNodeVisualStyle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let column_count = node
            .children
            .iter()
            .flat_map(|section| section.children.iter())
            .filter(|row| row.tag_name == "tr")
            .map(|row| {
                row.children
                    .iter()
                    .filter(|cell| matches!(cell.tag_name.as_str(), "td" | "th"))
                    .map(|cell| {
                        attr_value(cell, "colspan")
                            .and_then(|value| value.parse::<usize>().ok())
                            .filter(|span| *span > 0)
                            .unwrap_or(1)
                    })
                    .sum::<usize>()
            })
            .max()
            .unwrap_or(1)
            .min(16);
        let min_width = (column_count as f32 * 112.0).clamp(240.0, 1_792.0);
        let mut table = div()
            .debug_selector(|| "html-table-content".to_owned())
            .min_w(px(min_width))
            .border(px(1.0))
            .border_color(theme.colors.workbench.border_subtle)
            .text_size(px(node_style.computed.font_size))
            .text_color(node_style.computed.color)
            .children(self.render_html_children(&node.children, theme, node_style.computed, cx));
        if let Some(bg) = node_style.background {
            table = table.bg(bg);
        }
        let mut scroll = div()
            .id(SharedString::from(format!(
                "html-table-scroll-{}",
                self.record.id
            )))
            .debug_selector(|| "html-table-scroll".to_owned())
            .w_full()
            .min_w(px(0.0))
            .overflow_x_scroll()
            .on_scroll(super::table_controls::claim_table_horizontal_scroll_event)
            .child(table);
        scroll.style().restrict_scroll_to_axis = Some(true);
        scroll.into_any_element()
    }

    pub(super) fn render_html_table_row(
        &self,
        node: &HtmlNode,
        theme: &Theme,
        node_style: HtmlNodeVisualStyle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut element = div()
            .w_full()
            .flex()
            .text_size(px(node_style.computed.font_size))
            .text_color(node_style.computed.color)
            .children(self.render_html_children(&node.children, theme, node_style.computed, cx));
        if let Some(bg) = node_style.background {
            element = element.bg(bg);
        }
        element.into_any_element()
    }
}
