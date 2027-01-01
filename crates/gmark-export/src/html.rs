// @author kongweiguang

//! Full HTML document generation from Markdown and a neutral export theme.

use std::path::Path;

use anyhow::anyhow;
use gmark_markdown::escape_html;
use pulldown_cmark::{Options, html};

use crate::inline_events::{ExportSlots, build_export_events_and_titles};
use crate::markup::{
    CodeFenceState, collect_html_region, is_closing_fence, is_root_comment_start,
    maybe_image_reference_definitions, rewrite_scaled_standalone_image_line, root_html_start,
    sanitize_html_block,
};
use crate::math::{
    collect_display_math_region, is_root_display_math_start, parse_mermaid_fence_start,
    render_display_math_region_html, render_mermaid_fence_html,
    rewrite_inline_math_line_with_slots,
};
use crate::resources::{StandaloneMediaRewrite, rewrite_standalone_media_line};
use crate::theme::{chromium_pdf_theme_css_with_options, theme_css_with_template};
use crate::toc::{apply_table_of_contents_and_heading_ids, strip_yaml_frontmatter};
use crate::{
    ExportCancellation, ExportLocale, ExportMediaMode, ExportOptions, ExportRequest, ExportTheme,
};

struct NeverCancelled;

impl ExportCancellation for NeverCancelled {
    fn is_cancelled(&self) -> bool {
        false
    }
}

/// Builds a standalone browser HTML document from a unified [`ExportRequest`] while honoring cancellation.
pub fn render_html_request(
    request: &ExportRequest<'_>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<String> {
    let css = theme_css_with_template(request.theme, request.options.template.as_ref());
    render_html_document_cancellable(request, &css, true, cancelled)
}

/// Builds Chromium print-to-PDF HTML from a unified [`ExportRequest`] while honoring cancellation.
pub fn render_chromium_pdf_html_request(
    request: &ExportRequest<'_>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<String> {
    let css = chromium_pdf_theme_css_with_options(
        request.theme,
        request.options.paper_size,
        request.options.template.as_ref(),
    );
    render_html_document_cancellable(request, &css, false, cancelled)
}

/// Builds only the safe rendered HTML body fragment from a unified [`ExportRequest`] while honoring cancellation.
pub fn render_html_fragment_request(
    request: &ExportRequest<'_>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<String> {
    render_browser_html_body_cancellable(
        request.markdown,
        request.theme,
        request.normalized_base_dir(),
        request.effective_allowed_root(),
        &request.options,
        cancelled,
    )
}

/// Builds a standalone browser HTML document.
pub fn render_html(markdown: &str, theme: &ExportTheme, title: &str) -> String {
    render_html_with_options(markdown, theme, title, None, &ExportOptions::default())
}

/// Builds browser HTML while resolving local image paths relative to the source document.
pub fn render_html_with_base_dir(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_dir: Option<&Path>,
) -> String {
    render_html_with_options(markdown, theme, title, base_dir, &ExportOptions::default())
}

/// Builds browser HTML with explicit export presentation options for media and file links.
pub fn render_html_with_options(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_dir: Option<&Path>,
    options: &ExportOptions,
) -> String {
    render_html_with_locale(markdown, theme, title, base_dir, options, options.locale)
}

/// Builds browser HTML with explicit export presentation options and resource badge locale.
pub fn render_html_with_locale(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_dir: Option<&Path>,
    options: &ExportOptions,
    locale: ExportLocale,
) -> String {
    let request = ExportRequest::new(markdown, theme, title)
        .with_base_path(base_dir)
        .with_options(options.clone().with_locale(locale));
    render_html_request(&request, &NeverCancelled).unwrap_or_default()
}

/// Builds only the safe rendered body used by rich clipboard adapters.
///
/// It intentionally reuses the exact same rewrite, URL, HTML, math and
/// Mermaid pipeline as full HTML/PDF export; callers must not parse Markdown
/// a second time merely to populate `text/html`.
pub fn render_html_fragment_with_base_dir(
    markdown: &str,
    theme: &ExportTheme,
    base_dir: Option<&Path>,
) -> String {
    render_html_fragment_with_options(markdown, theme, base_dir, &ExportOptions::default())
}

/// Builds only the safe rendered body using explicit export presentation options.
pub fn render_html_fragment_with_options(
    markdown: &str,
    theme: &ExportTheme,
    base_dir: Option<&Path>,
    options: &ExportOptions,
) -> String {
    render_html_fragment_with_locale(markdown, theme, base_dir, options, options.locale)
}

/// Builds only the safe rendered body using explicit export presentation options and locale.
pub fn render_html_fragment_with_locale(
    markdown: &str,
    theme: &ExportTheme,
    base_dir: Option<&Path>,
    options: &ExportOptions,
    locale: ExportLocale,
) -> String {
    let request = ExportRequest::new(markdown, theme, "")
        .with_base_path(base_dir)
        .with_options(options.clone().with_locale(locale));
    render_html_fragment_request(&request, &NeverCancelled).unwrap_or_default()
}

/// Builds HTML tailored to Chromium's print-to-PDF pipeline.
pub fn render_chromium_pdf_html_with_base_dir(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_dir: Option<&Path>,
) -> String {
    render_chromium_pdf_html_with_options(
        markdown,
        theme,
        title,
        base_dir,
        &ExportOptions::default(),
    )
}

/// Builds Chromium print-to-PDF HTML with explicit export presentation options.
pub fn render_chromium_pdf_html_with_options(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_dir: Option<&Path>,
    options: &ExportOptions,
) -> String {
    render_chromium_pdf_html_with_locale(markdown, theme, title, base_dir, options, options.locale)
}

/// Builds Chromium print-to-PDF HTML with explicit export options and resource badge locale.
pub fn render_chromium_pdf_html_with_locale(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_dir: Option<&Path>,
    options: &ExportOptions,
    locale: ExportLocale,
) -> String {
    let request = ExportRequest::new(markdown, theme, title)
        .with_base_path(base_dir)
        .with_options(options.clone().with_locale(locale));
    render_chromium_pdf_html_request(&request, &NeverCancelled).unwrap_or_default()
}

/// Detects Tibetan text so the document can opt into an appropriate language and font fallback.
pub fn contains_tibetan_text(text: &str) -> bool {
    text.chars()
        .any(|character| ('\u{0f00}'..='\u{0fff}').contains(&character))
}

/// Annotate the body's text language so Chinese and Tibetan exports get proper screen-reader language and font fallback.
fn render_html_document_cancellable(
    request: &ExportRequest<'_>,
    css: &str,
    include_inline_chrome: bool,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<String> {
    if cancelled.is_cancelled() {
        return Err(anyhow!("export cancelled"));
    }
    let markdown = request.markdown;
    let body_markdown = strip_yaml_frontmatter(markdown);
    let title = request.title;
    let language = if contains_tibetan_text(body_markdown) || contains_tibetan_text(title) {
        "bo"
    } else if body_markdown
        .chars()
        .chain(title.chars())
        .any(|character| ('\u{3040}'..='\u{30ff}').contains(&character))
    {
        "ja"
    } else if body_markdown
        .chars()
        .chain(title.chars())
        .any(|character| ('\u{ac00}'..='\u{d7af}').contains(&character))
    {
        "ko"
    } else if body_markdown
        .chars()
        .chain(title.chars())
        .any(|character| ('\u{4e00}'..='\u{9fff}').contains(&character))
    {
        "zh"
    } else {
        "en"
    };
    let body = render_browser_html_body_cancellable(
        markdown,
        request.theme,
        request.normalized_base_dir(),
        request.effective_allowed_root(),
        &request.options,
        cancelled,
    )?;
    let (header_html, footer_html) = if include_inline_chrome {
        let html_cfg = request
            .options
            .template
            .as_ref()
            .filter(|tpl| tpl.target().supports_html())
            .map(|tpl| tpl.html());
        let header = html_cfg
            .and_then(|cfg| cfg.header_text.as_deref())
            .map(|text| {
                format!(
                    "<header class=\"gmark-template-header\">{}</header>\n",
                    escape_html(text)
                )
            })
            .unwrap_or_default();
        let footer = html_cfg
            .and_then(|cfg| cfg.footer_text.as_deref())
            .map(|text| {
                format!(
                    "<footer class=\"gmark-template-footer\">{}</footer>\n",
                    escape_html(text)
                )
            })
            .unwrap_or_default();
        (header, footer)
    } else {
        (String::new(), String::new())
    };
    Ok(format!(
        "<!doctype html>\n<html lang=\"{language}\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{}</title>\n<style>\n{css}\n</style>\n</head>\n<body>\n{header_html}<main class=\"vlt-document\">\n{body}</main>\n{footer_html}</body>\n</html>\n",
        escape_html(title)
    ))
}

/// Render Markdown source into the body HTML fragment for browser export.
///
/// Use a "single pre-scan pass + one `pulldown-cmark` parse" pipeline: the pre-scan handles fence tracking, user block-level HTML
/// sanitization, zoomable images, visible comments, standalone media, display math, Mermaid, and inline-math slot isolation; the single parse then
/// simultaneously performs inline HTML sanitization, plain-text heading extraction (keeping formula source), local image inlining, slot restoration, and `[TOC]` expansion.
fn render_browser_html_body_cancellable(
    markdown: &str,
    theme: &ExportTheme,
    base_dir: Option<&Path>,
    allowed_root: Option<&Path>,
    options: &ExportOptions,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<String> {
    if cancelled.is_cancelled() {
        return Err(anyhow!("export cancelled"));
    }
    let markdown = strip_yaml_frontmatter(markdown);
    let mut slots = ExportSlots::new(markdown);
    let rewritten = rewrite_blocks_and_inline_math_single_pass(
        markdown,
        theme,
        base_dir,
        allowed_root,
        options,
        &mut slots,
        cancelled,
    )?;
    if cancelled.is_cancelled() {
        return Err(anyhow!("export cancelled"));
    }
    let (events, heading_titles) = build_export_events_and_titles(
        &rewritten,
        markdown_options(),
        base_dir,
        allowed_root,
        &slots,
        cancelled,
    )?;
    let events = apply_table_of_contents_and_heading_ids(events, &heading_titles);
    let mut body = String::with_capacity(rewritten.len() + 64);
    html::push_html(&mut body, events.into_iter());
    if cancelled.is_cancelled() {
        return Err(anyhow!("export cancelled"));
    }
    Ok(body)
}

/// Scan root-level block structure and inline math in one pass, writing into a single buffer and storing controlled HTML in collision-free slots.
fn rewrite_blocks_and_inline_math_single_pass(
    markdown: &str,
    theme: &ExportTheme,
    base_dir: Option<&Path>,
    allowed_root: Option<&Path>,
    options: &ExportOptions,
    slots: &mut ExportSlots,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<String> {
    let lines: Vec<&str> = markdown.split('\n').collect();
    let image_defs = if options.media_display.image == ExportMediaMode::Inline {
        maybe_image_reference_definitions(markdown)
    } else {
        std::collections::HashMap::new()
    };
    let mut output = String::with_capacity(markdown.len() + 64);
    let mut active_fence = CodeFenceState::default();
    let mut index = 0usize;

    while index < lines.len() {
        if cancelled.is_cancelled() {
            return Err(anyhow!("export cancelled"));
        }
        let line = lines[index];
        if index > 0 {
            output.push('\n');
        }
        if active_fence.is_inside() {
            output.push_str(line);
            active_fence.observe_closing(line);
            index += 1;
            continue;
        }
        if let Some(fence) = parse_mermaid_fence_start(line) {
            let mut end = index + 1;
            while end < lines.len() && !is_closing_fence(lines[end], fence.marker, fence.length) {
                end += 1;
            }
            if end < lines.len() {
                let raw = lines[index..=end].join("\n");
                if cancelled.is_cancelled() {
                    return Err(anyhow!("export cancelled"));
                }
                if let Some(html) = render_mermaid_fence_html(&raw, theme) {
                    output.push_str(&slots.push_block(html));
                } else {
                    output.push_str(&raw);
                }
                index = end + 1;
                continue;
            }
            active_fence.enter(fence.marker, fence.length);
            output.push_str(line);
            index += 1;
            continue;
        }
        if active_fence.observe_opening(line) {
            output.push_str(line);
            index += 1;
            continue;
        }
        if let Some(html_start) = root_html_start(line) {
            let end = collect_html_region(&lines, index, &html_start);
            let raw = lines[index..end].join("\n");
            let sanitized = sanitize_html_block(&raw, base_dir, allowed_root);
            output.push_str(&slots.push_block(sanitized));
            index = end;
            continue;
        }
        if is_root_comment_start(line) {
            let start = index;
            let mut end = index;
            while end < lines.len() && !lines[end].contains("-->") {
                end += 1;
            }
            if end < lines.len() {
                let raw = lines[start..=end].join("\n");
                output.push_str(&slots.push_block(format!(
                    "<pre class=\"vlt-comment\">{}</pre>",
                    escape_html(&raw)
                )));
                index = end + 1;
                continue;
            }
        }
        if options.media_display.image == ExportMediaMode::Inline
            && let Some(html) =
                rewrite_scaled_standalone_image_line(line, &image_defs, base_dir, allowed_root)
        {
            output.push_str(&slots.push_block(html));
            index += 1;
            continue;
        }
        if let Some(media) =
            rewrite_standalone_media_line(line, base_dir, &options.media_display, options.locale)
        {
            match media {
                StandaloneMediaRewrite::Html { prefix, html } => {
                    output.push_str(&prefix);
                    output.push_str(&slots.push_block(html));
                }
                StandaloneMediaRewrite::Markdown(md) => output.push_str(&md),
            }
            index += 1;
            continue;
        }
        if is_root_display_math_start(line) {
            let end = collect_display_math_region(&lines, index);
            let raw = lines[index..end].join("\n");
            if cancelled.is_cancelled() {
                return Err(anyhow!("export cancelled"));
            }
            if let Some(html) = render_display_math_region_html(&raw, theme) {
                output.push_str(&slots.push_block(html));
            } else {
                output.push_str(&raw);
            }
            index = end;
            continue;
        }
        let rewritten_line = rewrite_inline_math_line_with_slots(line, theme, cancelled, slots)?;
        output.push_str(&rewritten_line);
        index += 1;
    }

    Ok(output)
}

/// Markdown extension set enabled for the export parser, aligned with the Live editor's sub/superscript, strikethrough, tables, footnotes, and YAML metadata blocks.
fn markdown_options() -> Options {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_FOOTNOTES);
    options.insert(Options::ENABLE_TASKLISTS);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_GFM);
    options.insert(Options::ENABLE_SUPERSCRIPT);
    options.insert(Options::ENABLE_SUBSCRIPT);
    options.insert(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS);
    options
}
