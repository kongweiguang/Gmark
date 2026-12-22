// @author kongweiguang

//! Full HTML document generation from Markdown and a neutral export theme.

use std::path::Path;

use anyhow::anyhow;
use base64::{Engine as _, engine::general_purpose};
use gmark_markdown::escape_html;
use pulldown_cmark::{Options, html};

use crate::inline_events::build_export_events;
use crate::markup::{
    CodeFenceState, is_root_comment_start, rewrite_scaled_standalone_images,
    rewrite_unsafe_html_blocks,
};
use crate::math::{rewrite_display_math_blocks, rewrite_inline_math, rewrite_mermaid_blocks};
use crate::resources::rewrite_standalone_media_blocks;
use crate::theme::{chromium_pdf_theme_css_with_options, theme_css_with_template};
use crate::toc::{
    apply_table_of_contents_and_heading_ids, collect_heading_titles, strip_yaml_frontmatter,
};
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

/// 标注正文采用的文字语言，让中文与藏文导出使用合适的读屏语言和字体回退。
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

/// 将 Markdown 源码渲染为浏览器导出正文 HTML 片段。
///
/// 管线约束：最前端统一剥离合法 YAML Frontmatter；随后仅执行一次用户原始 HTML 安全清洗，
/// 再依次注入 GMark 自有受控 HTML（缩放图片、注释、媒体卡片、数学、Mermaid、目录、高亮与裸链），
/// 既不重复清洗也不降低任何安全边界。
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
    let rewritten = rewrite_unsafe_html_blocks(
        markdown,
        base_dir,
        allowed_root,
        markdown_options(),
        cancelled,
    )?;
    let rewritten = if options.media_display.image == ExportMediaMode::Inline {
        rewrite_scaled_standalone_images(&rewritten, base_dir, allowed_root, cancelled)?
    } else {
        rewritten
    };
    if cancelled.is_cancelled() {
        return Err(anyhow!("export cancelled"));
    }
    let rewritten = rewrite_visible_comment_blocks(&rewritten);
    if cancelled.is_cancelled() {
        return Err(anyhow!("export cancelled"));
    }
    // Rewrite standalone media/file links after raw HTML sanitization so GMark-owned
    // `<video>`/`<audio>` figures pass through intact while user-authored media tags stay blocked.
    let rewritten = rewrite_standalone_media_blocks(
        &rewritten,
        base_dir,
        &options.media_display,
        options.locale,
    );
    let rewritten = rewrite_display_math_blocks(&rewritten, theme, cancelled)?;
    if cancelled.is_cancelled() {
        return Err(anyhow!("export cancelled"));
    }
    let rewritten = rewrite_mermaid_blocks(&rewritten, theme, cancelled)?;
    if cancelled.is_cancelled() {
        return Err(anyhow!("export cancelled"));
    }
    // Collect plain heading titles before inline math is replaced by SVG markup so heading
    // titles/slugs keep the original math source text (`$E=mc^2$`). Inline math is line-local and
    // never changes heading events, so titles stay aligned with final parsed heading events.
    let heading_titles = collect_heading_titles(&rewritten, markdown_options());
    let rewritten = rewrite_inline_math(&rewritten, theme, cancelled)?;
    if cancelled.is_cancelled() {
        return Err(anyhow!("export cancelled"));
    }
    let events = build_export_events(
        &rewritten,
        markdown_options(),
        base_dir,
        allowed_root,
        cancelled,
    )?;
    let events = apply_table_of_contents_and_heading_ids(events, &heading_titles);
    let mut body = String::new();
    html::push_html(&mut body, events.into_iter());
    let body = restore_visible_comment_payloads(&body);
    if cancelled.is_cancelled() {
        return Err(anyhow!("export cancelled"));
    }
    Ok(body)
}

/// 导出解析器启用的 Markdown 扩展集，与 Live 编辑器上下标、删除线、表格、脚注及 YAML 元数据块对齐。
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

fn rewrite_visible_comment_blocks(markdown: &str) -> String {
    let lines = markdown.split('\n').collect::<Vec<_>>();
    let mut rewritten = Vec::with_capacity(lines.len());
    let mut index = 0;
    let mut active_fence = CodeFenceState::default();
    while index < lines.len() {
        let line = lines[index];
        if active_fence.consume_line(line) {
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
