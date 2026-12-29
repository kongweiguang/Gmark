// @author kongweiguang

//! 块内纯文本、行内样式分段、行内公式与混合视觉元素渲染。

use super::*;
use crate::markdown::inline::InlineScript;
use crate::render::block::LinkFollowCursor;

#[derive(Clone)]
pub(super) struct InlineTextSegmentOpts {
    pub(super) find_highlight: MixedInlineFindHighlight,
    pub(super) selected: bool,
    pub(super) probe_range: Option<std::ops::Range<usize>>,
}

#[derive(Clone)]
pub(super) struct InlineRunRenderCtx<'a> {
    pub(super) theme: &'a Theme,
    pub(super) style: InlineTextStyle,
    pub(super) find_matches: &'a [(std::ops::Range<usize>, bool)],
    pub(super) selection: Option<std::ops::Range<usize>>,
    pub(super) track_segments: bool,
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
        let track_root = std::ptr::eq(tree, &self.record.title);
        if track_root && let Ok(mut guard) = self.mixed_inline_segment_bounds.lock() {
            guard.clear();
        }
        div()
            .relative()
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
            .line_height(rems(theme.markdown_style.typography.text_line_height))
            .when(track_root, |this| {
                this.child(super::selectable_elements::dual_bounds_probe_canvas(
                    std::sync::Arc::clone(&self.mixed_inline_bounds),
                    std::sync::Arc::clone(&self.visual_fallback_bounds),
                ))
            })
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
        let track_segments = std::ptr::eq(tree, &self.record.title);
        let find_matches: &[(std::ops::Range<usize>, bool)] = if track_segments {
            &self.find_match_ranges
        } else {
            &[]
        };
        let selection = track_segments
            .then(|| self.active_clean_selection_range())
            .flatten();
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
            selection,
            track_segments,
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
                    image: None,
                };
                children.extend(self.render_inline_text_word_segments(
                    &text[cursor..span.range.start],
                    cursor,
                    &fallback_span,
                    &run_ctx,
                    cx,
                ));
            }

            let span_text = &text[span.range.clone()];
            if let Some(math) = span.math.as_ref() {
                let highlight = inline_range_find_highlight(&span.range, find_matches);
                children.push(self.render_inline_math_segment(math, span, highlight, &run_ctx, cx));
            } else if let Some(image) = span.image.as_ref() {
                let highlight = inline_range_find_highlight(&span.range, find_matches);
                children.push(
                    self.render_inline_image_segment(
                        image, span_text, span, highlight, &run_ctx, cx,
                    ),
                );
            } else {
                children.extend(self.render_inline_text_word_segments(
                    span_text,
                    span.range.start,
                    span,
                    &run_ctx,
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
                image: None,
            };
            children.extend(self.render_inline_text_word_segments(
                &text[cursor..],
                cursor,
                &fallback_span,
                &run_ctx,
                cx,
            ));
        }

        children
    }

    /// Split a styled text run into wrap-friendly word segments and intersect each chunk
    /// with `find_matches` and active selection so unfocused mixed-inline blocks support selection & highlights.
    fn render_inline_text_word_segments(
        &self,
        text: &str,
        base_offset: usize,
        span: &crate::markdown::inline::InlineSpan,
        run_ctx: &InlineRunRenderCtx<'_>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let has_background = span.style.highlight
            || span
                .html_style
                .is_some_and(|style| style.background_color.is_some());
        let mut segments = Vec::new();
        let mut chunk_offset = base_offset;
        for word in inline_word_chunks(text, span.style.code, has_background) {
            let mut piece_offset = chunk_offset;
            for piece in
                split_inline_text_for_find_matches(word, chunk_offset, run_ctx.find_matches)
            {
                for (sub_range, sub_text, selected) in
                    super::rich_selection::split_inline_piece_for_selection(
                        piece.text,
                        piece_offset,
                        run_ctx.selection.as_ref(),
                    )
                {
                    let probe = run_ctx.track_segments.then_some(sub_range);
                    segments.push(self.render_inline_text_segment(
                        sub_text,
                        span,
                        InlineTextSegmentOpts {
                            find_highlight: piece.highlight,
                            selected,
                            probe_range: probe,
                        },
                        run_ctx.theme,
                        run_ctx.style,
                        cx,
                    ));
                }
                piece_offset = piece_offset.saturating_add(piece.text.len());
            }
            chunk_offset = chunk_offset.saturating_add(word.len());
        }
        segments
    }

    /// 渲染混合行内视觉段落中的单个样式片段，确保查找高亮、选区高亮、删除线、斜体、行内代码、
    /// 已完成任务项删除线与脚注上标跳转在混合行内路径下与 `BlockTextElement` 保持一致。
    pub(super) fn render_inline_text_segment(
        &self,
        text: &str,
        span: &crate::markdown::inline::InlineSpan,
        opts: InlineTextSegmentOpts,
        theme: &Theme,
        style: InlineTextStyle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let InlineTextSegmentOpts {
            find_highlight,
            selected,
            probe_range,
        } = opts;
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

        let ms = &theme.markdown_style;
        let ms_typo = &ms.typography;
        let ms_blocks = &ms.blocks;
        let script_offset = match span.style.script {
            InlineScript::Normal => 0.0,
            InlineScript::Superscript => -font_size * ms_typo.script_offset * 0.8,
            InlineScript::Subscript => font_size * ms_typo.script_offset * 0.65,
        };
        let display_font_size = if span.style.has_script() {
            (font_size * ms_typo.script_scale).max(6.0)
        } else {
            font_size
        };
        let inline_code_font_spec = span.style.code.then(|| {
            gmark_ui::text::resolve_gpui_code_font_stack(
                ms_typo.code_font_family.as_deref(),
                &crate::settings::MarkdownEditorSettings::raw_editor_font_family(cx),
            )
        });

        let mut element = div()
            .min_w(px(0.0))
            .text_size(px(display_font_size))
            .line_height(rems(ms_typo.text_line_height))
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
                .debug_selector(|| "inline-code-run".to_owned())
                .when_some(inline_code_font_spec, |el, spec| {
                    el.when_some(spec.family, |el, family| el.font_family(family))
                        .when_some(spec.fallbacks, |el, fallbacks| el.font_fallbacks(fallbacks))
                })
                .rounded(px(ms_blocks.inline_code_radius))
                .px(px(ms_blocks.inline_code_pad_x))
                .py(px(ms_blocks.inline_code_pad_y))
                .bg(theme.colors.inline_code_bg);
        } else if span.style.highlight {
            element = element
                .rounded(px(ms_blocks.inline_code_radius))
                .px(px(ms_blocks.inline_code_pad_x))
                .py(px(ms_blocks.inline_code_pad_y))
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
        if selected {
            element = element
                .rounded(px(2.0))
                .bg(theme.colors.workbench.selection);
        }
        if let Some(range) = probe_range {
            element =
                element
                    .relative()
                    .child(super::selectable_elements::segment_bounds_probe_canvas(
                        range,
                        std::sync::Arc::clone(&self.mixed_inline_segment_bounds),
                    ));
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
}
