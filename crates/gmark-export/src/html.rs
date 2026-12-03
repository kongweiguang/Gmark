// @author kongweiguang

//! Full HTML document generation from Markdown and a neutral export theme.

use std::path::Path;

use base64::{Engine as _, engine::general_purpose};
use gmark_markdown::escape_html;
use pulldown_cmark::{Options, Parser, html};

use crate::markup::{
    is_closing_fence, is_root_comment_start, opening_fence, rewrite_local_image_event,
    rewrite_scaled_standalone_images, rewrite_unsafe_html_blocks,
};
use crate::math::{rewrite_display_math_blocks, rewrite_inline_math, rewrite_mermaid_blocks};
use crate::resources::rewrite_standalone_media_blocks;
use crate::theme::{chromium_pdf_theme_css, theme_css};
use crate::toc::{collect_toc_entries, inject_heading_ids, rewrite_table_of_contents_markers};
use crate::{ExportLocale, ExportMediaMode, ExportOptions, ExportTheme};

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
    render_html_with_locale(
        markdown,
        theme,
        title,
        base_dir,
        options,
        ExportLocale::ZhCn,
    )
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
    render_html_document(
        markdown,
        theme,
        title,
        base_dir,
        &theme_css(theme),
        options,
        locale,
    )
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
    render_browser_html_body(markdown, theme, base_dir, options, ExportLocale::ZhCn)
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
    render_chromium_pdf_html_with_locale(
        markdown,
        theme,
        title,
        base_dir,
        options,
        ExportLocale::ZhCn,
    )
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
    render_html_document(
        markdown,
        theme,
        title,
        base_dir,
        &chromium_pdf_theme_css(theme),
        options,
        locale,
    )
}

/// Detects Tibetan text so the document can opt into an appropriate language and font fallback.
pub fn contains_tibetan_text(text: &str) -> bool {
    text.chars()
        .any(|character| ('\u{0f00}'..='\u{0fff}').contains(&character))
}

/// 标注正文采用的文字语言，让中文与藏文导出使用合适的读屏语言和字体回退。
fn render_html_document(
    markdown: &str,
    theme: &ExportTheme,
    title: &str,
    base_dir: Option<&Path>,
    css: &str,
    options: &ExportOptions,
    locale: ExportLocale,
) -> String {
    let language = if contains_tibetan_text(markdown) || contains_tibetan_text(title) {
        "bo"
    } else if markdown
        .chars()
        .chain(title.chars())
        .any(|character| ('\u{3040}'..='\u{30ff}').contains(&character))
    {
        "ja"
    } else if markdown
        .chars()
        .chain(title.chars())
        .any(|character| ('\u{ac00}'..='\u{d7af}').contains(&character))
    {
        "ko"
    } else if markdown
        .chars()
        .chain(title.chars())
        .any(|character| ('\u{4e00}'..='\u{9fff}').contains(&character))
    {
        "zh"
    } else {
        "en"
    };
    let body = render_browser_html_body(markdown, theme, base_dir, options, locale);
    format!(
        "<!doctype html>\n<html lang=\"{language}\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{}</title>\n<style>\n{css}\n</style>\n</head>\n<body>\n<main class=\"vlt-document\">\n{body}</main>\n</body>\n</html>\n",
        escape_html(title)
    )
}

fn render_browser_html_body(
    markdown: &str,
    theme: &ExportTheme,
    base_dir: Option<&Path>,
    options: &ExportOptions,
    locale: ExportLocale,
) -> String {
    let rewritten = rewrite_unsafe_html_blocks(markdown, base_dir, markdown_options());
    let rewritten = if options.media_display.image == ExportMediaMode::Inline {
        rewrite_scaled_standalone_images(&rewritten)
    } else {
        rewritten
    };
    let rewritten = rewrite_visible_comment_blocks(&rewritten);
    let rewritten = rewrite_unsafe_html_blocks(&rewritten, base_dir, markdown_options());
    // Rewrite standalone media/file links after raw HTML sanitization so GMark-owned
    // `<video>`/`<audio>` figures pass through intact while user-authored media tags stay blocked.
    let rewritten =
        rewrite_standalone_media_blocks(&rewritten, base_dir, &options.media_display, locale);
    let rewritten = rewrite_display_math_blocks(&rewritten, theme);
    let rewritten = rewrite_inline_math(&rewritten, theme);
    let rewritten = rewrite_mermaid_blocks(&rewritten, theme);
    let rewritten = rewrite_table_of_contents_markers(&rewritten, markdown_options());
    let parser = Parser::new_ext(&rewritten, markdown_options())
        .map(|event| rewrite_local_image_event(event, base_dir));
    let mut body = String::new();
    html::push_html(&mut body, parser);
    let body = restore_visible_comment_payloads(&body);
    inject_heading_ids(&body, &collect_toc_entries(markdown, markdown_options()))
}

fn markdown_options() -> Options {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_FOOTNOTES);
    options.insert(Options::ENABLE_TASKLISTS);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_GFM);
    options
}

fn rewrite_visible_comment_blocks(markdown: &str) -> String {
    let lines = markdown.split('\n').collect::<Vec<_>>();
    let mut rewritten = Vec::with_capacity(lines.len());
    let mut index = 0;
    let mut active_fence = None;
    while index < lines.len() {
        let line = lines[index];
        if let Some((marker, length)) = active_fence {
            rewritten.push(line.to_owned());
            if is_closing_fence(line, marker, length) {
                active_fence = None;
            }
            index += 1;
            continue;
        }
        if let Some(fence) = opening_fence(line) {
            active_fence = Some(fence);
            rewritten.push(line.to_owned());
            index += 1;
            continue;
        }
        if !is_root_comment_start(line) {
            rewritten.push(line.to_owned());
            index += 1;
            continue;
        }
        let start = index;
        while index < lines.len() && !lines[index].contains("-->") {
            index += 1;
        }
        if index >= lines.len() {
            rewritten.push(line.to_owned());
            index = start + 1;
            continue;
        }
        let raw = lines[start..=index].join("\n");
        rewritten.push(format!(
            "<pre class=\"vlt-comment\">{}{}</pre>",
            VISIBLE_COMMENT_PREFIX,
            general_purpose::STANDARD.encode(raw.as_bytes()),
        ));
        index += 1;
    }
    rewritten.join("\n")
}

const VISIBLE_COMMENT_PREFIX: &str = "gmark-comment:";

fn restore_visible_comment_payloads(html: &str) -> String {
    let mut output = String::with_capacity(html.len());
    let mut cursor = 0;
    while let Some(relative_start) = html[cursor..].find(VISIBLE_COMMENT_PREFIX) {
        let start = cursor + relative_start;
        output.push_str(&html[cursor..start]);
        let payload_start = start + VISIBLE_COMMENT_PREFIX.len();
        let end = html[payload_start..]
            .find('<')
            .map(|offset| payload_start + offset)
            .unwrap_or(html.len());
        let payload = &html[payload_start..end];
        let Ok(decoded) = general_purpose::STANDARD.decode(payload) else {
            output.push_str(VISIBLE_COMMENT_PREFIX);
            cursor = payload_start;
            continue;
        };
        let Ok(decoded) = String::from_utf8(decoded) else {
            output.push_str(VISIBLE_COMMENT_PREFIX);
            cursor = payload_start;
            continue;
        };
        output.push_str(&escape_html(&decoded));
        cursor = end;
    }
    output.push_str(&html[cursor..]);
    output
}
