// @author kongweiguang

//! 块内纯文本、行内样式分段、行内公式与混合视觉元素渲染。
//!
//! 可编辑混排路径与只读镜像路径（如吸顶表头）共用本模块的区间遍历、
//! 样式/上下标/背景解析、正文字体回退与行内公式 SVG 缩放管线。

use super::*;
use crate::render::block::LinkFollowCursor;
use gmark_ui::text::{ResolvedGpuiFont, resolve_gpui_font_stack};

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

/// 只读行内渲染上下文：传入单元格内容宽度上限与源单元格实体以复用公式限幅和已解析图片资产。
#[derive(Clone, Copy, Default)]
pub(crate) struct ReadonlyInlineRenderContext<'a> {
    pub(crate) max_content_width: Option<f32>,
    pub(crate) source_cell: Option<&'a Block>,
}

/// 行内树遍历产出的统一片段描述，供可编辑混排与只读镜像共用同一套区间补齐逻辑。
pub(super) enum InlineRunPiece<'a> {
    Text {
        text: &'a str,
        base_offset: usize,
        span: &'a crate::markdown::inline::InlineSpan,
    },
    Math {
        math: &'a crate::markdown::inline::InlineMath,
        span_text: &'a str,
        span: &'a crate::markdown::inline::InlineSpan,
    },
    Image {
        image: &'a crate::markdown::inline::InlineImage,
        span_text: &'a str,
        span: &'a crate::markdown::inline::InlineSpan,
    },
}

/// 行内片段底色语义：区分行内代码/高亮胶囊底色与 HTML 显式背景色，
/// 保持可编辑 `Div` 的内边距语义与只读 `TextRun` 的纯背景色语义完全一致。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum InlineSpanChipBg {
    None,
    Code(Hsla),
    Highlight(Hsla),
}

impl InlineSpanChipBg {
    fn color(self) -> Option<Hsla> {
        match self {
            Self::None => None,
            Self::Code(color) | Self::Highlight(color) => Some(color),
        }
    }
}

/// 可编辑混排与只读 `TextRun` 共享的已解析行内样式。
#[derive(Clone, Copy, Debug)]
pub(super) struct ResolvedInlineSpanStyle {
    pub(super) color: Hsla,
    pub(super) display_font_size: f32,
    pub(super) script_offset: f32,
    pub(super) underline: bool,
    pub(super) strikethrough: bool,
    pub(super) chip_bg: InlineSpanChipBg,
    pub(super) html_bg: Option<Hsla>,
}

/// 打包只读行内渲染所需的正文与代码字体规格，避免公式回退路径参数膨胀。
#[derive(Clone, Copy)]
pub(super) struct InlineFontPair<'a> {
    pub(super) body: &'a ResolvedGpuiFont,
    pub(super) code: &'a ResolvedGpuiFont,
}

/// 判断行内样式片段是否带有需要保持整段不拆词的背景色（高亮或 HTML 背景）。
pub(super) fn inline_span_has_background(span: &crate::markdown::inline::InlineSpan) -> bool {
    span.style.highlight
        || span
            .html_style
            .is_some_and(|style| style.background_color.is_some())
}

/// 按编辑器设置、主题正文、GPUI 默认字体优先级返回正文渲染字体族与回退链。
pub(super) fn inline_body_font_spec(theme: &Theme, cx: &App) -> ResolvedGpuiFont {
    let raw = crate::settings::MarkdownEditorSettings::raw_editor_font_family(cx);
    let mut spec = resolve_gpui_font_stack(&raw);
    if spec.family.is_none() {
        spec = resolve_gpui_font_stack(
            theme
                .markdown_style
                .typography
                .body_font_family
                .as_deref()
                .unwrap_or(""),
        );
    }
    if spec.family.is_none() {
        spec.family = Some(gpui::Font::default().family);
    }
    spec
}

/// 按可见文本顺序遍历行内样式区间并补齐纯文本空隙，避免可编辑与只读路径各自维护循环。
pub(super) fn for_each_inline_run_piece(
    text: &str,
    spans: &[crate::markdown::inline::InlineSpan],
    mut emit: impl FnMut(InlineRunPiece<'_>),
) {
    let mut cursor = 0usize;
    for span in spans {
        if cursor < span.range.start {
            let fallback_span = crate::blocks::element::plain_inline_span(cursor..span.range.start);
            emit(InlineRunPiece::Text {
                text: &text[cursor..span.range.start],
                base_offset: cursor,
                span: &fallback_span,
            });
        }

        let span_text = &text[span.range.clone()];
        if let Some(math) = span.math.as_ref() {
            emit(InlineRunPiece::Math {
                math,
                span_text,
                span,
            });
        } else if let Some(image) = span.image.as_ref() {
            emit(InlineRunPiece::Image {
                image,
                span_text,
                span,
            });
        } else {
            emit(InlineRunPiece::Text {
                text: span_text,
                base_offset: span.range.start,
                span,
            });
        }
        cursor = span.range.end;
    }

    if cursor < text.len() {
        let fallback_span = crate::blocks::element::plain_inline_span(cursor..text.len());
        emit(InlineRunPiece::Text {
            text: &text[cursor..],
            base_offset: cursor,
            span: &fallback_span,
        });
    }
}

/// 统一解析单个行内片段的颜色、上下标度量、下划线/删除线及底色语义。
pub(super) fn resolve_inline_span_style(
    span: Option<&crate::markdown::inline::InlineSpan>,
    style: InlineTextStyle,
    theme: &Theme,
    force_strikethrough: bool,
) -> ResolvedInlineSpanStyle {
    let inline_style = span.map_or_else(Default::default, |span| span.style);
    let html_style = span.and_then(|span| span.html_style);
    let is_link = span.is_some_and(|span| span.link.is_some());
    let is_footnote = span.is_some_and(|span| span.footnote.is_some());
    let color = crate::blocks::element::resolve_inline_run_color(
        style.base_color,
        inline_style,
        html_style,
        is_link,
        is_footnote,
        true,
        &theme.colors,
    );
    let ms_typo = &theme.markdown_style.typography;
    let (display_font_size, script_offset) = crate::blocks::element::inline_script_metrics(
        inline_style.script,
        style.font_size,
        ms_typo.script_scale,
        ms_typo.script_offset,
    );
    let chip_bg = if inline_style.code {
        InlineSpanChipBg::Code(theme.colors.inline_code_bg)
    } else if inline_style.highlight {
        InlineSpanChipBg::Highlight(theme.colors.highlight_bg)
    } else {
        InlineSpanChipBg::None
    };
    let html_bg = html_style
        .and_then(|style| style.background_color)
        .map(|background| html_css_color_to_hsla(background, color));

    ResolvedInlineSpanStyle {
        color,
        display_font_size,
        script_offset,
        underline: inline_style.underline || is_link || is_footnote,
        strikethrough: inline_style.strikethrough || force_strikethrough,
        chip_bg,
        html_bg,
    }
}

/// 把单个可见片段映射为与 `BlockTextElement` 相同的字体、回退链、颜色和装饰 `TextRun`。
pub(super) fn build_inline_text_run(
    len: usize,
    span: Option<&crate::markdown::inline::InlineSpan>,
    style: InlineTextStyle,
    theme: &Theme,
    fonts: InlineFontPair<'_>,
) -> gpui::TextRun {
    let inline_style = span.map_or_else(Default::default, |span| span.style);
    let resolved = resolve_inline_span_style(span, style, theme, false);

    let family = fonts
        .body
        .family
        .clone()
        .unwrap_or_else(|| gpui::Font::default().family);
    let mut base_font = gpui::font(family);
    // 显式透传回退链，避免 `gpui::font(family)` 将 `fallbacks` 重置为 `None`。
    base_font.fallbacks = fonts.body.fallbacks.clone();
    let font = crate::blocks::element::resolve_inline_run_font(
        &base_font,
        style.font_weight,
        inline_style,
        false,
        true,
        fonts.code,
    );

    let underline = resolved.underline.then_some(gpui::UnderlineStyle {
        color: Some(resolved.color),
        thickness: px(theme.dimensions.underline_thickness),
        wavy: false,
    });
    let strikethrough = resolved.strikethrough.then_some(gpui::StrikethroughStyle {
        color: Some(resolved.color),
        thickness: px(theme.dimensions.underline_thickness),
    });
    let background_color = resolved.html_bg.or_else(|| resolved.chip_bg.color());

    gpui::TextRun {
        len,
        font,
        color: resolved.color,
        background_color,
        underline,
        strikethrough,
    }
}

/// 合并纯文字区间并夹紧范围，确保 `TextRun` 字节长度完整覆盖正文。
fn build_inline_text_runs_for_spans(
    text_len: usize,
    spans: &[crate::markdown::inline::InlineSpan],
    style: InlineTextStyle,
    theme: &Theme,
    fonts: InlineFontPair<'_>,
) -> Vec<gpui::TextRun> {
    let mut runs = Vec::with_capacity(spans.len().saturating_mul(2).saturating_add(1));
    let mut cursor = 0usize;
    for span in spans {
        let start = span.range.start.max(cursor).min(text_len);
        let end = span.range.end.min(text_len);
        if cursor < start {
            runs.push(build_inline_text_run(
                start - cursor,
                None,
                style,
                theme,
                fonts,
            ));
            cursor = start;
        }
        if start < end {
            runs.push(build_inline_text_run(
                end - start,
                Some(span),
                style,
                theme,
                fonts,
            ));
            cursor = end;
        }
    }
    if cursor < text_len {
        runs.push(build_inline_text_run(
            text_len - cursor,
            None,
            style,
            theme,
            fonts,
        ));
    }
    runs
}

/// 为行内混排容器应用统一的水平对齐。
fn apply_inline_align_justify(el: Div, align: TextAlign) -> Div {
    match align {
        TextAlign::Center => el.justify_center(),
        TextAlign::Right => el.justify_end(),
        TextAlign::Left => el,
    }
}

/// 渲染单个行内公式 SVG 并按最大宽度/高度等比收敛；失败时交由调用方回退到源码文本。
pub(super) fn render_fitted_inline_math_svg(
    formula: &str,
    span: &crate::markdown::inline::InlineSpan,
    style: InlineTextStyle,
    theme: &Theme,
    max_content_width: Option<f32>,
    include_inline_margin: bool,
) -> Result<AnyElement, ()> {
    let ms = &theme.markdown_style;
    let color = span
        .html_style
        .and_then(|html_style| html_style.color)
        .map(|html_color| html_css_color_to_hsla(html_color, style.base_color))
        .unwrap_or(style.base_color);
    let math_size = crate::render::latex::inline_math_font_size_scaled(
        style.font_size,
        ms.blocks.math_font_scale,
    );
    let max_height = math_size * 1.65;

    let rendered =
        crate::render::latex::render_inline_math_svg(formula, color, math_size).map_err(|_| ())?;
    let image = match crate::render::latex::fit_inline_math_display_size_within(
        &rendered.svg,
        max_content_width,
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
    Ok(div()
        .flex()
        .items_center()
        .h(px(max_height))
        .when(include_inline_margin, |el| {
            el.mx(px(ms.blocks.math_inline_pad_x))
        })
        .max_w_full()
        .min_w(px(0.0))
        .child(image)
        .into_any_element())
}

/// 使用显式宽度和来源单元格渲染只读行内混排，不创建交互或边界探针。
pub(crate) fn render_readonly_inline_tree_runs_with_context(
    tree: &crate::markdown::inline::InlineTextTree,
    theme: &Theme,
    cx: &App,
    style: InlineTextStyle,
    align: TextAlign,
    ctx: ReadonlyInlineRenderContext<'_>,
) -> AnyElement {
    let cache = tree.render_cache();
    let text = cache.visible_text();
    let spans = cache.spans();
    let has_visuals = spans
        .iter()
        .any(|span| span.math.is_some() || span.image.is_some());

    let ms_typo = &theme.markdown_style.typography;
    let body_font = inline_body_font_spec(theme, cx);
    let code_font = crate::settings::MarkdownEditorSettings::effective_code_font_spec(theme, cx);
    let fonts = InlineFontPair {
        body: &body_font,
        code: &code_font,
    };
    let mut container = div()
        .w_full()
        .min_w(px(0.0))
        .when_some(body_font.family.clone(), |el, family| {
            el.font_family(family)
        })
        .when_some(body_font.fallbacks.clone(), |el, fallbacks| {
            el.font_fallbacks(fallbacks)
        })
        .font_weight(style.font_weight)
        .text_color(style.base_color)
        .text_size(px(style.font_size))
        .line_height(rems(ms_typo.text_line_height));
    container = match align {
        TextAlign::Center => container.text_center(),
        TextAlign::Right => container.text_right(),
        TextAlign::Left => container.text_left(),
    };

    if !has_visuals {
        let runs = build_inline_text_runs_for_spans(text.len(), spans, style, theme, fonts);
        return container
            .child(gpui::StyledText::new(text.to_owned()).with_runs(runs))
            .into_any_element();
    }

    let mut children = Vec::new();
    for_each_inline_run_piece(text, spans, |piece| match piece {
        InlineRunPiece::Text { text, span, .. } => {
            children.extend(
                inline_word_chunks(text, span.style.code, inline_span_has_background(span))
                    .into_iter()
                    .map(|word| {
                        render_readonly_inline_text_segment(word, span, style, theme, fonts)
                    }),
            );
        }
        InlineRunPiece::Math {
            math,
            span_text,
            span,
        } => {
            let formula = if math.body.trim().is_empty() {
                span_text
            } else {
                math.body.as_str()
            };
            let element = render_fitted_inline_math_svg(
                formula,
                span,
                style,
                theme,
                ctx.max_content_width,
                true,
            )
            .unwrap_or_else(|()| {
                render_readonly_inline_text_segment(&math.source, span, style, theme, fonts)
            });
            children.push(element);
        }
        InlineRunPiece::Image {
            image, span_text, ..
        } => {
            children.push(render_readonly_inline_image_segment(
                image, span_text, style, theme, ctx,
            ));
        }
    });

    apply_inline_align_justify(
        container.flex().flex_wrap().items_center().gap(px(0.0)),
        align,
    )
    .children(children)
    .into_any_element()
}

/// 混排路径仍用 GPUI shaped text 渲染每个文字片段，并保留上下标的字号与基线偏移。
fn render_readonly_inline_text_segment(
    text: &str,
    span: &crate::markdown::inline::InlineSpan,
    style: InlineTextStyle,
    theme: &Theme,
    fonts: InlineFontPair<'_>,
) -> AnyElement {
    if text.is_empty() {
        return div().into_any_element();
    }

    let ms_typo = &theme.markdown_style.typography;
    let resolved = resolve_inline_span_style(Some(span), style, theme, false);
    let run = build_inline_text_run(text.len(), Some(span), style, theme, fonts);
    let mut element = div()
        .min_w(px(0.0))
        .when_some(fonts.body.family.clone(), |el, family| {
            el.font_family(family)
        })
        .when_some(fonts.body.fallbacks.clone(), |el, fallbacks| {
            el.font_fallbacks(fallbacks)
        })
        .font_weight(style.font_weight)
        .text_color(style.base_color)
        .text_size(px(resolved.display_font_size))
        .line_height(rems(ms_typo.text_line_height))
        .child(gpui::StyledText::new(text.to_owned()).with_runs(vec![run]));
    if resolved.script_offset != 0.0 {
        element = element.relative().top(px(resolved.script_offset));
    }
    element.into_any_element()
}

/// 只读镜像仅读取源单元格已解析并缓存的图片；未命中时退回紧凑 alt 胶囊。
fn render_readonly_inline_image_segment(
    image: &crate::markdown::inline::InlineImage,
    span_text: &str,
    style: InlineTextStyle,
    theme: &Theme,
    ctx: ReadonlyInlineRenderContext<'_>,
) -> AnyElement {
    let cached_from = |runtime: &ImageRuntime| {
        runtime
            .local_asset_state()
            .and_then(|_| runtime.asset_state.last_good())
            .and_then(|asset| asset.render_image())
    };
    let cached_image = ctx.source_cell.and_then(|cell| {
        cell.inline_image_runtime_for_syntax(&image.syntax)
            .as_ref()
            .and_then(cached_from)
            .or_else(|| cell.image_runtime().and_then(cached_from))
    });
    if let Some(render_image) = cached_image {
        return img(render_image)
            .max_h(px((style.font_size * 1.4).max(16.0)))
            .max_w(px(ctx.max_content_width.unwrap_or(f32::MAX)))
            .object_fit(ObjectFit::Contain)
            .into_any_element();
    }

    let wb = &theme.colors.workbench;
    let ms = &theme.markdown_style;
    let alt = image.syntax.alt.trim();
    let label: SharedString = if !alt.is_empty() {
        SharedString::from(alt.to_owned())
    } else if !span_text.trim().is_empty() {
        SharedString::from(span_text.trim().to_owned())
    } else {
        SharedString::from("Image")
    };
    let pill_height = (style.font_size * 1.35).max(18.0);

    div()
        .min_w(px(0.0))
        .max_w(px(180.0))
        .h(px(pill_height))
        .mx(px(2.0))
        .px(px(5.0))
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(3.0))
        .overflow_hidden()
        .rounded(px(ms.blocks.image_radius.min(4.0)))
        .border(px(1.0))
        .border_color(wb.border_subtle)
        .bg(wb.elevated_surface)
        .text_size(px((style.font_size * 0.85).max(10.5)))
        .text_color(wb.text_secondary)
        .child(
            svg()
                .path(super::media_cards::MEDIA_IMAGE_ICON)
                .size(px(11.0))
                .flex_shrink_0()
                .text_color(wb.text_secondary),
        )
        .child(
            div()
                .min_w(px(0.0))
                .overflow_hidden()
                .truncate()
                .child(label),
        )
        .into_any_element()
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
        let container = div()
            .relative()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(0.0))
            .text_size(px(font_size))
            .line_height(rems(theme.markdown_style.typography.text_line_height));
        apply_inline_align_justify(container, self.text_align())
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
        let mut children = Vec::new();
        for_each_inline_run_piece(text, cache.spans(), |piece| match piece {
            InlineRunPiece::Text {
                text,
                base_offset,
                span,
            } => {
                children.extend(self.render_inline_text_word_segments(
                    text,
                    base_offset,
                    span,
                    &run_ctx,
                    cx,
                ));
            }
            InlineRunPiece::Math { math, span, .. } => {
                let highlight = inline_range_find_highlight(&span.range, find_matches);
                children.push(self.render_inline_math_segment(math, span, highlight, &run_ctx, cx));
            }
            InlineRunPiece::Image {
                image,
                span_text,
                span,
            } => {
                let highlight = inline_range_find_highlight(&span.range, find_matches);
                children.push(
                    self.render_inline_image_segment(
                        image, span_text, span, highlight, &run_ctx, cx,
                    ),
                );
            }
        });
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
        let mut segments = Vec::new();
        let mut chunk_offset = base_offset;
        for word in inline_word_chunks(text, span.style.code, inline_span_has_background(span)) {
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
        if text.is_empty() {
            return div().into_any_element();
        }

        let is_checked_task = matches!(self.kind(), BlockKind::TaskListItem { checked: true });
        let resolved = resolve_inline_span_style(Some(span), style, theme, is_checked_task);
        let ms = &theme.markdown_style;
        let ms_typo = &ms.typography;
        let ms_blocks = &ms.blocks;
        let inline_code_font_spec = span
            .style
            .code
            .then(|| crate::settings::MarkdownEditorSettings::effective_code_font_spec(theme, cx));

        let mut element = div()
            .min_w(px(0.0))
            .text_size(px(resolved.display_font_size))
            .line_height(rems(ms_typo.text_line_height))
            .text_color(resolved.color)
            .font_weight(if span.style.bold {
                FontWeight::BOLD
            } else {
                style.font_weight
            })
            .child(SharedString::from(text.to_string()));

        if span.style.italic {
            element = element.italic();
        }
        if resolved.script_offset != 0.0 {
            element = element.relative().top(px(resolved.script_offset));
        }
        if resolved.underline {
            element = element.underline();
        }
        if resolved.strikethrough {
            element = element
                .debug_selector(|| "inline-strikethrough-run".to_owned())
                .line_through();
        }
        match resolved.chip_bg {
            InlineSpanChipBg::Code(bg) => {
                element = element
                    .debug_selector(|| "inline-code-run".to_owned())
                    .when_some(inline_code_font_spec, |el, spec| {
                        el.when_some(spec.family, |el, family| el.font_family(family))
                            .when_some(spec.fallbacks, |el, fallbacks| el.font_fallbacks(fallbacks))
                    })
                    .rounded(px(ms_blocks.inline_code_radius))
                    .px(px(ms_blocks.inline_code_pad_x))
                    .py(px(ms_blocks.inline_code_pad_y))
                    .bg(bg);
            }
            InlineSpanChipBg::Highlight(bg) => {
                element = element
                    .rounded(px(ms_blocks.inline_code_radius))
                    .px(px(ms_blocks.inline_code_pad_x))
                    .py(px(ms_blocks.inline_code_pad_y))
                    .bg(bg);
            }
            InlineSpanChipBg::None => {}
        }
        if let Some(bg) = resolved.html_bg {
            element = element.rounded(px(3.0)).px(px(2.0)).bg(bg);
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

#[cfg(test)]
#[path = "../../../tests/unit/blocks/render/inline_runs.rs"]
mod tests;
