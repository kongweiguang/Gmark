// @author kongweiguang

use super::*;
use crate::markdown::inline::InlineScript;
use gmark_ui::text::{ResolvedGpuiFont, resolve_gpui_code_font_stack, resolve_gpui_font_stack};

/// 只读行内渲染上下文：传入单元格内容宽度上限与源单元格实体以复用公式限幅和已解析图片资产。
#[derive(Clone, Copy, Default)]
pub(crate) struct ReadonlyInlineRenderContext<'a> {
    pub(crate) max_content_width: Option<f32>,
    pub(crate) source_cell: Option<&'a Block>,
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
    let body_font = readonly_inline_body_font_spec(theme, cx);
    let code_font = readonly_inline_code_font_spec(theme, cx);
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
        let runs =
            readonly_inline_text_runs(text.len(), spans, style, theme, &body_font, &code_font);
        return container
            .child(gpui::StyledText::new(text.to_owned()).with_runs(runs))
            .into_any_element();
    }

    let mut children = Vec::new();
    let mut cursor = 0usize;
    for span in spans {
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
            children.extend(render_readonly_inline_text_word_segments(
                &text[cursor..span.range.start],
                &fallback_span,
                style,
                theme,
                &body_font,
                &code_font,
            ));
        }

        let span_text = &text[span.range.clone()];
        if let Some(math) = span.math.as_ref() {
            children.push(render_readonly_inline_math_segment(
                math,
                span_text,
                span,
                style,
                theme,
                ReadonlyFontPair {
                    body: &body_font,
                    code: &code_font,
                },
                ctx.max_content_width,
            ));
        } else if let Some(image) = span.image.as_ref() {
            children.push(render_readonly_inline_image_segment(
                image, span_text, style, theme, ctx,
            ));
        } else {
            children.extend(render_readonly_inline_text_word_segments(
                span_text, span, style, theme, &body_font, &code_font,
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
        children.extend(render_readonly_inline_text_word_segments(
            &text[cursor..],
            &fallback_span,
            style,
            theme,
            &body_font,
            &code_font,
        ));
    }

    let mut mixed_container = container.flex().flex_wrap().items_center().gap(px(0.0));
    mixed_container = match align {
        TextAlign::Center => mixed_container.justify_center(),
        TextAlign::Right => mixed_container.justify_end(),
        TextAlign::Left => mixed_container,
    };
    mixed_container.children(children).into_any_element()
}

/// 合并纯文字区间并夹紧范围，确保 TextRun 字节长度完整覆盖正文。
fn readonly_inline_text_runs(
    text_len: usize,
    spans: &[crate::markdown::inline::InlineSpan],
    style: InlineTextStyle,
    theme: &Theme,
    body_font: &ResolvedGpuiFont,
    code_font: &ResolvedGpuiFont,
) -> Vec<gpui::TextRun> {
    let mut runs = Vec::with_capacity(spans.len().saturating_mul(2).saturating_add(1));
    let mut cursor = 0usize;
    for span in spans {
        let start = span.range.start.max(cursor).min(text_len);
        let end = span.range.end.min(text_len);
        if cursor < start {
            runs.push(readonly_inline_text_run(
                start - cursor,
                None,
                style,
                theme,
                body_font,
                code_font,
            ));
            cursor = start;
        }
        if start < end {
            runs.push(readonly_inline_text_run(
                end - start,
                Some(span),
                style,
                theme,
                body_font,
                code_font,
            ));
            cursor = end;
        }
    }
    if cursor < text_len {
        runs.push(readonly_inline_text_run(
            text_len - cursor,
            None,
            style,
            theme,
            body_font,
            code_font,
        ));
    }
    runs
}

/// 把单个可见片段映射为与 BlockTextElement 相同的字体、回退链、颜色和装饰 run。
fn readonly_inline_text_run(
    len: usize,
    span: Option<&crate::markdown::inline::InlineSpan>,
    style: InlineTextStyle,
    theme: &Theme,
    body_font: &ResolvedGpuiFont,
    code_font: &ResolvedGpuiFont,
) -> gpui::TextRun {
    let inline_style = span.map_or_else(Default::default, |span| span.style);
    let is_link = span.is_some_and(|span| span.link.is_some());
    let is_footnote = span.is_some_and(|span| span.footnote.is_some());
    let mut color = if is_link || is_footnote {
        theme.colors.text_link
    } else if inline_style.code {
        theme.colors.inline_code_text
    } else {
        style.base_color
    };
    if let Some(html_style) = span.and_then(|span| span.html_style)
        && let Some(html_color) = html_style.color
    {
        color = html_css_color_to_hsla(html_color, color);
    }

    let active_font = if inline_style.code {
        code_font
    } else {
        body_font
    };
    let family = active_font
        .family
        .clone()
        .unwrap_or_else(|| gpui::Font::default().family);
    let mut font = gpui::font(family);
    // 显式透传回退链，避免 `gpui::font(family)` 将 `fallbacks` 重置为 `None`。
    font.fallbacks = active_font.fallbacks.clone();
    font.weight = if inline_style.bold && style.font_weight < FontWeight::BOLD {
        FontWeight::BOLD
    } else {
        style.font_weight
    };
    font.style = if inline_style.italic {
        gpui::FontStyle::Italic
    } else {
        gpui::FontStyle::Normal
    };

    let underline =
        (inline_style.underline || is_link || is_footnote).then_some(gpui::UnderlineStyle {
            color: Some(color),
            thickness: px(theme.dimensions.underline_thickness),
            wavy: false,
        });
    let strikethrough = inline_style
        .strikethrough
        .then_some(gpui::StrikethroughStyle {
            color: Some(color),
            thickness: px(theme.dimensions.underline_thickness),
        });
    let mut background_color = if inline_style.code {
        Some(theme.colors.inline_code_bg)
    } else if inline_style.highlight {
        Some(theme.colors.highlight_bg)
    } else {
        None
    };
    if let Some(html_style) = span.and_then(|span| span.html_style)
        && let Some(background) = html_style.background_color
    {
        background_color = Some(html_css_color_to_hsla(background, color));
    }

    gpui::TextRun {
        len,
        font,
        color,
        background_color,
        underline,
        strikethrough,
    }
}

/// 按编辑器设置、主题正文、GPUI 默认字体优先级返回只读文本字体族与回退链。
fn readonly_inline_body_font_spec(theme: &Theme, cx: &App) -> ResolvedGpuiFont {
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

/// 解析只读行内代码字体族，并合并用户编辑器或主题正文回退链（与 `BlockTextElement` 一致）。
fn readonly_inline_code_font_spec(theme: &Theme, cx: &App) -> ResolvedGpuiFont {
    let raw_editor = crate::settings::MarkdownEditorSettings::raw_editor_font_family(cx);
    let effective_editor = if raw_editor.trim().is_empty() {
        theme
            .markdown_style
            .typography
            .body_font_family
            .as_deref()
            .unwrap_or("")
    } else {
        raw_editor.as_str()
    };
    resolve_gpui_code_font_stack(
        theme.markdown_style.typography.code_font_family.as_deref(),
        effective_editor,
    )
}

fn render_readonly_inline_text_word_segments(
    text: &str,
    span: &crate::markdown::inline::InlineSpan,
    style: InlineTextStyle,
    theme: &Theme,
    body_font: &ResolvedGpuiFont,
    code_font: &ResolvedGpuiFont,
) -> Vec<AnyElement> {
    let has_background = span.style.highlight
        || span
            .html_style
            .is_some_and(|html_style| html_style.background_color.is_some());
    inline_word_chunks(text, span.style.code, has_background)
        .into_iter()
        .map(|word| {
            render_readonly_inline_text_segment(word, span, style, theme, body_font, code_font)
        })
        .collect()
}

/// 混排路径仍用 GPUI shaped text 渲染每个文字片段，并保留上下标的字号与基线偏移。
fn render_readonly_inline_text_segment(
    text: &str,
    span: &crate::markdown::inline::InlineSpan,
    style: InlineTextStyle,
    theme: &Theme,
    body_font: &ResolvedGpuiFont,
    code_font: &ResolvedGpuiFont,
) -> AnyElement {
    if text.is_empty() {
        return div().into_any_element();
    }

    let ms_typo = &theme.markdown_style.typography;
    let display_font_size = if span.style.has_script() {
        (style.font_size * ms_typo.script_scale).max(6.0)
    } else {
        style.font_size
    };
    let script_offset = match span.style.script {
        InlineScript::Normal => 0.0,
        InlineScript::Superscript => -style.font_size * ms_typo.script_offset * 0.8,
        InlineScript::Subscript => style.font_size * ms_typo.script_offset * 0.65,
    };
    let run = readonly_inline_text_run(text.len(), Some(span), style, theme, body_font, code_font);
    let mut element = div()
        .min_w(px(0.0))
        .when_some(body_font.family.clone(), |el, family| {
            el.font_family(family)
        })
        .when_some(body_font.fallbacks.clone(), |el, fallbacks| {
            el.font_fallbacks(fallbacks)
        })
        .font_weight(style.font_weight)
        .text_color(style.base_color)
        .text_size(px(display_font_size))
        .line_height(rems(ms_typo.text_line_height))
        .child(gpui::StyledText::new(text.to_owned()).with_runs(vec![run]));
    if script_offset != 0.0 {
        element = element.relative().top(px(script_offset));
    }
    element.into_any_element()
}

/// 打包只读行内渲染所需的正文与代码字体规格，避免公式回退路径参数膨胀。
#[derive(Clone, Copy)]
struct ReadonlyFontPair<'a> {
    body: &'a ResolvedGpuiFont,
    code: &'a ResolvedGpuiFont,
}

/// 行内公式优先复用 LaTeX SVG 缓存，失败时以同一 run 样式显示源码。
fn render_readonly_inline_math_segment(
    math: &crate::markdown::inline::InlineMath,
    span_text: &str,
    span: &crate::markdown::inline::InlineSpan,
    style: InlineTextStyle,
    theme: &Theme,
    fonts: ReadonlyFontPair<'_>,
    max_content_width: Option<f32>,
) -> AnyElement {
    let formula = if math.body.trim().is_empty() {
        span_text
    } else {
        math.body.as_str()
    };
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

    match crate::render::latex::render_inline_math_svg(formula, color, math_size) {
        Ok(rendered) => {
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
            div()
                .flex()
                .items_center()
                .h(px(max_height))
                .mx(px(ms.blocks.math_inline_pad_x))
                .max_w_full()
                .min_w(px(0.0))
                .child(image)
                .into_any_element()
        }
        Err(_) => render_readonly_inline_text_segment(
            &math.source,
            span,
            style,
            theme,
            fonts.body,
            fonts.code,
        ),
    }
}

/// 只读镜像仅读取源单元格已解析并缓存的图片；未命中时退回紧凑 alt 胶囊。
fn render_readonly_inline_image_segment(
    image: &crate::markdown::inline::InlineImage,
    span_text: &str,
    style: InlineTextStyle,
    theme: &Theme,
    ctx: ReadonlyInlineRenderContext<'_>,
) -> AnyElement {
    if let Some(cell) = ctx.source_cell
        && let Some(runtime) = cell.inline_image_runtime_for_syntax(&image.syntax)
        && runtime.local_asset_state().is_some()
        && let Some(render_image) = runtime
            .asset_state
            .last_good()
            .and_then(|asset| asset.render_image())
    {
        return img(render_image)
            .max_h(px((style.font_size * 1.4).max(16.0)))
            .max_w(px(ctx.max_content_width.unwrap_or(f32::MAX)))
            .object_fit(ObjectFit::Contain)
            .into_any_element();
    }

    if let Some(cell) = ctx.source_cell
        && let Some(runtime) = cell.image_runtime()
        && runtime.local_asset_state().is_some()
        && let Some(render_image) = runtime
            .asset_state
            .last_good()
            .and_then(|asset| asset.render_image())
    {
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

#[cfg(test)]
#[path = "../../../tests/unit/blocks/render/inline_runs_readonly.rs"]
mod tests;
