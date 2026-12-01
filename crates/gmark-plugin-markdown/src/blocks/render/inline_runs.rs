// @author kongweiguang

//! 块内纯文本、行内样式分段、行内公式与混合视觉元素渲染。

use super::*;
use crate::markdown::inline::InlineScript;
use crate::render::block::LinkFollowCursor;
use crate::render::latex::{
    fit_inline_math_display_size, inline_math_font_size, render_inline_math_svg,
};

#[derive(Clone, Copy)]
struct InlineRunRenderCtx<'a> {
    theme: &'a Theme,
    style: InlineTextStyle,
    find_matches: &'a [(std::ops::Range<usize>, bool)],
}

impl Block {
    pub(super) fn render_text_or_mixed_inline_visuals(
        &self,
        theme: &Theme,
        focused: bool,
        is_placeholder: bool,
        placeholder: Option<(SharedString, Option<Hsla>)>,
        style: InlineTextStyle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Mixed inline visuals are display-only. Once focused, the text element
        // takes over so caret movement, projection markers, and IME ranges stay
        // anchored to editable text rather than rendered SVG/script offsets.
        if focused || is_placeholder || !self.has_mixed_inline_visuals() {
            return match placeholder {
                Some((text, color)) => {
                    BlockTextElement::with_placeholder(cx.entity(), is_placeholder, text, color)
                        .into_any_element()
                }
                None => BlockTextElement::new(cx.entity(), is_placeholder).into_any_element(),
            };
        }

        self.render_mixed_inline_visual_runs(
            theme,
            style.base_color,
            style.font_size,
            style.font_weight,
            cx,
        )
    }

    pub(super) fn render_mixed_inline_visual_runs(
        &self,
        theme: &Theme,
        base_color: Hsla,
        font_size: f32,
        font_weight: FontWeight,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.render_inline_tree_runs(
            &self.record.title,
            theme,
            base_color,
            font_size,
            font_weight,
            cx,
        )
    }

    pub(super) fn render_inline_tree_runs(
        &self,
        tree: &crate::markdown::inline::InlineTextTree,
        theme: &Theme,
        base_color: Hsla,
        font_size: f32,
        font_weight: FontWeight,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_wrap()
            .items_center()
            .when(self.text_align() == TextAlign::Center, |this| {
                this.justify_center()
            })
            .when(self.text_align() == TextAlign::Right, |this| {
                this.justify_end()
            })
            .gap(px(0.0))
            .text_size(px(font_size))
            .line_height(rems(theme.typography.text_line_height))
            .children(self.render_inline_tree_children(
                tree,
                theme,
                base_color,
                font_size,
                font_weight,
                cx,
            ))
            .into_any_element()
    }

    pub(super) fn render_inline_tree_children(
        &self,
        tree: &crate::markdown::inline::InlineTextTree,
        theme: &Theme,
        base_color: Hsla,
        font_size: f32,
        font_weight: FontWeight,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let cache = tree.render_cache();
        let text = cache.visible_text();
        let find_matches: &[(std::ops::Range<usize>, bool)] =
            if std::ptr::eq(tree, &self.record.title) {
                &self.find_match_ranges
            } else {
                &[]
            };
        let mut children = Vec::new();
        let mut cursor = 0usize;

        let run_ctx = InlineRunRenderCtx {
            theme,
            style: InlineTextStyle {
                base_color,
                font_size,
                font_weight,
            },
            find_matches,
        };
        for span in cache.spans() {
            if cursor < span.range.start {
                let fallback_span = crate::markdown::inline::InlineSpan {
                    range: cursor..span.range.start,
                    style: crate::markdown::inline::InlineStyle::default(),
                    html_style: None,
                    link: None,
                    footnote: None,
                    math: None,
                };
                children.extend(self.render_inline_text_word_segments(
                    &text[cursor..span.range.start],
                    cursor,
                    &fallback_span,
                    run_ctx,
                    cx,
                ));
            }

            let span_text = &text[span.range.clone()];
            if let Some(math) = span.math.as_ref() {
                let highlight = inline_range_find_highlight(&span.range, find_matches);
                children.push(self.render_inline_math_segment(math, span, highlight, run_ctx, cx));
            } else {
                children.extend(self.render_inline_text_word_segments(
                    span_text,
                    span.range.start,
                    span,
                    run_ctx,
                    cx,
                ));
            }
            cursor = span.range.end;
        }

        if cursor < text.len() {
            let fallback_span = crate::markdown::inline::InlineSpan {
                range: cursor..text.len(),
                style: crate::markdown::inline::InlineStyle::default(),
                html_style: None,
                link: None,
                footnote: None,
                math: None,
            };
            children.extend(self.render_inline_text_word_segments(
                &text[cursor..],
                cursor,
                &fallback_span,
                run_ctx,
                cx,
            ));
        }

        children
    }

    /// Split a styled text run into wrap-friendly word segments and intersect each chunk
    /// with `find_matches` so unfocused mixed-inline blocks still paint find highlights.
    fn render_inline_text_word_segments(
        &self,
        text: &str,
        base_offset: usize,
        span: &crate::markdown::inline::InlineSpan,
        run_ctx: InlineRunRenderCtx<'_>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let has_background = span.style.highlight
            || span
                .html_style
                .is_some_and(|style| style.background_color.is_some());
        let mut segments = Vec::new();
        let mut chunk_offset = base_offset;
        for word in inline_word_chunks(text, span.style.code, has_background) {
            for piece in split_inline_text_for_find_matches(word, chunk_offset, run_ctx.find_matches)
            {
                segments.push(self.render_inline_text_segment(
                    piece.text,
                    span,
                    piece.highlight,
                    run_ctx.theme,
                    run_ctx.style,
                    cx,
                ));
            }
            chunk_offset = chunk_offset.saturating_add(word.len());
        }
        segments
    }

    /// 渲染混合行内视觉段落中的单个样式片段，确保查找高亮、删除线、斜体、高亮、行内代码、
    /// 已完成任务项删除线与脚注上标跳转在混合行内路径下与 `BlockTextElement` 保持一致。
    pub(super) fn render_inline_text_segment(
        &self,
        text: &str,
        span: &crate::markdown::inline::InlineSpan,
        find_highlight: MixedInlineFindHighlight,
        theme: &Theme,
        style: InlineTextStyle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let InlineTextStyle {
            base_color,
            font_size,
            font_weight,
        } = style;
        if text.is_empty() {
            return div().into_any_element();
        }

        let mut color = if span.link.is_some() || span.footnote.is_some() {
            theme.colors.text_link
        } else if span.style.code {
            theme.colors.inline_code_text
        } else {
            base_color
        };
        if let Some(style) = span.html_style
            && let Some(html_color) = style.color
        {
            color = html_css_color_to_hsla(html_color, color);
        }

        let script_offset = match span.style.script {
            InlineScript::Normal => 0.0,
            InlineScript::Superscript => -font_size * 0.28,
            InlineScript::Subscript => font_size * 0.22,
        };
        let display_font_size = if span.style.has_script() {
            (font_size * 0.72).max(6.0)
        } else {
            font_size
        };

        let mut element = div()
            .min_w(px(0.0))
            .text_size(px(display_font_size))
            .line_height(rems(theme.typography.text_line_height))
            .text_color(color)
            .font_weight(if span.style.bold {
                FontWeight::BOLD
            } else {
                font_weight
            })
            .child(SharedString::from(text.to_string()));

        if span.style.italic {
            element = element.italic();
        }
        if script_offset != 0.0 {
            element = element.relative().top(px(script_offset));
        }
        if span.style.underline || span.link.is_some() || span.footnote.is_some() {
            element = element.underline();
        }
        let is_checked_task = matches!(self.kind(), BlockKind::TaskListItem { checked: true });
        if span.style.strikethrough || is_checked_task {
            element = element
                .debug_selector(|| "inline-strikethrough-run".to_owned())
                .line_through();
        }
        if span.style.code {
            element = element
                .font_family(gmark_ui::text::source_layout::source_monospace_font_family())
                .rounded(px(theme.dimensions.code_bg_radius))
                .px(px(theme.dimensions.code_bg_pad_x))
                .py(px(theme.dimensions.code_bg_pad_y))
                .bg(theme.colors.code_bg);
        } else if span.style.highlight {
            element = element
                .rounded(px(theme.dimensions.code_bg_radius))
                .px(px(theme.dimensions.code_bg_pad_x))
                .py(px(theme.dimensions.code_bg_pad_y))
                .bg(theme.colors.highlight_bg);
        }
        if let Some(style) = span.html_style
            && let Some(background) = style.background_color
        {
            element = element
                .rounded(px(3.0))
                .px(px(2.0))
                .bg(html_css_color_to_hsla(background, color));
        }
        match find_highlight {
            MixedInlineFindHighlight::None => {}
            MixedInlineFindHighlight::Match => {
                element = element
                    .debug_selector(|| "mixed-inline-find-match".to_owned())
                    .rounded(px(2.0))
                    .bg(theme.colors.find_match_bg);
            }
            MixedInlineFindHighlight::ActiveMatch => {
                let mut active_border = theme.colors.find_match_active_bg;
                active_border.a = (active_border.a * 1.9).clamp(0.65, 0.92);
                element = element
                    .debug_selector(|| "mixed-inline-find-match-active".to_owned())
                    .rounded(px(2.5))
                    .border(px(1.0))
                    .border_color(active_border)
                    .bg(theme.colors.find_match_active_bg);
            }
        }

        // This run renders as plain (non-interactive) text, so a link inside a
        // mixed inline-visual block (alongside math or a script) would otherwise
        // have no way to be followed. Attach the open-link handlers directly to
        // the segment; they act only on Cmd/Ctrl+click so a plain click still
        // falls through and focuses the block for editing. The wrapper element
        // gates the hand cursor on that same modifier, matching the normal-text
        // path where links render through `BlockTextElement`.
        if let Some(link) = span.link.clone() {
            let element = element
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(Self::on_rendered_link_mouse_down),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |block, event: &MouseUpEvent, _window, cx| {
                        if event.modifiers.secondary(cx) {
                            block.open_rendered_link(&link, cx);
                        }
                    }),
                );
            return LinkFollowCursor {
                child: element.into_any_element(),
            }
            .into_any_element();
        }

        if let Some(footnote) = span.footnote.clone() {
            let footnote_id = footnote.id;
            return element
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_block, event: &MouseDownEvent, _window, cx| {
                        if event.modifiers.secondary(cx) || event.click_count >= 2 {
                            cx.stop_propagation();
                        }
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |_block, event: &MouseUpEvent, _window, cx| {
                        if event.modifiers.secondary(cx) || event.click_count >= 2 {
                            cx.stop_propagation();
                            cx.emit(BlockEvent::RequestJumpToFootnoteDefinition {
                                id: footnote_id.clone(),
                            });
                        }
                    }),
                )
                .into_any_element();
        }

        element.into_any_element()
    }

    fn render_inline_math_segment(
        &self,
        math: &crate::markdown::inline::InlineMath,
        span: &crate::markdown::inline::InlineSpan,
        find_highlight: MixedInlineFindHighlight,
        run_ctx: InlineRunRenderCtx<'_>,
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
        let math_size = inline_math_font_size(font_size);
        let max_height = math_size * 1.65;
        let rendered = match render_inline_math_svg(&math.body, color, math_size) {
            Ok(rendered) => {
                // Taffy 0.15.1 (gpui-pre 0.3.14) 下仅设 `max_h` 而不设确定宽高时，
                // `img` 会按未缩放的 `pt -> 96 DPI` 自然宽占位并在公式右侧留下多余空白；
                // 此处显式传入按 `max_height` 等比限幅后的逻辑宽高，确保各 DPI 下紧贴标点。
                let image = match fit_inline_math_display_size(&rendered.svg, max_height) {
                    Some((width, height)) => img(rendered.path)
                        .w(px(width))
                        .h(px(height))
                        .object_fit(ObjectFit::Contain),
                    None => img(rendered.path)
                        .max_h(px(max_height))
                        .object_fit(ObjectFit::Contain),
                };
                div()
                    .flex()
                    .items_center()
                    .h(px(max_height))
                    .child(image)
                    .into_any_element()
            }
            Err(_) => self.render_inline_text_segment(
                &math.source,
                span,
                find_highlight,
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
            .debug_selector(|| "inline-math-editor-target".to_owned())
            .cursor(CursorStyle::PointingHand)
            .on_click(move |_event, window, cx| {
                let _ = block.update(cx, |block, cx| {
                    block.begin_inline_math_edit(&source, range.clone(), window, cx);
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
        container.child(rendered).into_any_element()
    }
}
