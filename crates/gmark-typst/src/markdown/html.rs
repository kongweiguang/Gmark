// @author kongweiguang

//! Graceful, safe conversion of simple inline/block HTML fragments into Typst markup.

use crate::fonts::escape_typst_string;
use crate::markdown::format::{escape_typst_content, is_safe_link_url};

/// Result of inspecting a raw HTML fragment encountered during Markdown parsing.
pub(crate) enum HtmlAction {
    /// Emit exact Typst markup immediately.
    Emit(String),
    /// Load and emit a local image with optional alt text and percentage width.
    Image {
        src: String,
        alt: String,
        width_percent: Option<u8>,
    },
    /// Open a `<details>` block (closed by `</details>`).
    OpenDetails { summary: Option<String> },
    /// Close a `<details>` block.
    CloseDetails,
    /// Open an inline tag wrapper (matching a later closing tag).
    OpenInline(InlineHtmlTag),
    /// Open an inline `<a>` link with optional validated safe `href`.
    OpenLink { href: Option<String> },
    /// Close an inline tag wrapper.
    CloseInline(InlineHtmlTag),
    /// Enter an unsafe raw tag whose inner body must be suppressed (`<script>`, `<style>`, etc.).
    EnterSuppressed,
    /// Exit a suppressed raw tag (`</script>`, `</style>`, etc.).
    ExitSuppressed,
    /// Safely ignored (comments, unknown structural wrappers).
    Ignore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InlineHtmlTag {
    Sup,
    Sub,
    Kbd,
    Strong,
    Emph,
    Code,
    Strike,
    Underline,
    Mark,
    Link,
}

/// Translates a single inline or block HTML token from `pulldown-cmark` into a safe [`HtmlAction`].
pub(crate) fn classify_html_fragment(raw: &str) -> HtmlAction {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("<!--") {
        return HtmlAction::Ignore;
    }

    // Handle multi-line `<details>` blocks when pulldown-cmark emits them as a single HTML block.
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("<details") && lower.contains("</details>") {
        return HtmlAction::Emit(render_inline_details_block(trimmed));
    }

    if lower.starts_with("<details") {
        let summary = extract_tag_inner_text(trimmed, "summary");
        return HtmlAction::OpenDetails { summary };
    }
    if lower.starts_with("</details") {
        return HtmlAction::CloseDetails;
    }
    if lower.starts_with("<summary") || lower.starts_with("</summary") {
        if let Some(text) = extract_tag_inner_text(trimmed, "summary") {
            return HtmlAction::Emit(format!("#strong[{}]#linebreak()", escape_typst_content(&text)));
        }
        return HtmlAction::Ignore;
    }

    if let Some(tag) = suppressed_open_tag_name(&lower) {
        if tag == "embed"
            || lower.ends_with("/>")
            || lower.contains(&format!("</{tag}"))
        {
            return HtmlAction::Ignore;
        }
        return HtmlAction::EnterSuppressed;
    }
    if is_suppressed_close_tag(&lower) {
        return HtmlAction::ExitSuppressed;
    }

    if is_void_tag(&lower, "br") {
        return HtmlAction::Emit("#linebreak()\n".to_owned());
    }
    if is_void_tag(&lower, "hr") {
        return HtmlAction::Emit("\n#gmark-hr\n".to_owned());
    }
    if lower.starts_with("<img") {
        if let Some(src) = extract_attr(trimmed, "src") {
            let alt = extract_attr(trimmed, "alt").unwrap_or_default();
            let width_percent = extract_attr(trimmed, "width")
                .and_then(|v| v.trim().strip_suffix('%').and_then(|n| n.parse::<u8>().ok()))
                .filter(|w| (10..=100).contains(w));
            return HtmlAction::Image {
                src,
                alt,
                width_percent,
            };
        }
        return HtmlAction::Ignore;
    }

    if lower.starts_with("<a ") || lower.starts_with("<a>") {
        let href = extract_attr(trimmed, "href").filter(|url| is_safe_link_url(url));
        return HtmlAction::OpenLink { href };
    }
    if lower.starts_with("</a") {
        return HtmlAction::CloseInline(InlineHtmlTag::Link);
    }

    if let Some((tag, is_close)) = match_inline_tag(&lower) {
        return if is_close {
            HtmlAction::CloseInline(tag)
        } else {
            HtmlAction::OpenInline(tag)
        };
    }

    if !trimmed.starts_with('<') {
        return HtmlAction::Emit(format!("{}\n", escape_typst_content(trimmed)));
    }

    HtmlAction::Ignore
}

pub(crate) fn open_inline_markup(tag: InlineHtmlTag) -> &'static str {
    match tag {
        InlineHtmlTag::Sup => "#super[",
        InlineHtmlTag::Sub => "#sub[",
        InlineHtmlTag::Kbd => "#gmark-kbd([",
        InlineHtmlTag::Strong => "#strong[",
        InlineHtmlTag::Emph => "#emph[",
        InlineHtmlTag::Code => "#gmark-inline-code(\"",
        InlineHtmlTag::Strike => "#strike[",
        InlineHtmlTag::Underline => "#underline[",
        InlineHtmlTag::Mark => "#highlight[",
        InlineHtmlTag::Link => "[",
    }
}

pub(crate) fn close_inline_markup(tag: InlineHtmlTag) -> &'static str {
    match tag {
        InlineHtmlTag::Kbd => "])",
        InlineHtmlTag::Code => "\")",
        _ => "]",
    }
}

fn suppressed_open_tag_name(lower: &str) -> Option<&'static str> {
    ["script", "style", "iframe", "object", "embed"]
        .into_iter()
        .find(|name| {
            let prefix = format!("<{name}");
            lower.starts_with(&prefix)
                && matches!(
                    lower[prefix.len()..].chars().next(),
                    Some('>' | '/' | ' ' | '\t')
                )
        })
}

fn is_suppressed_close_tag(lower: &str) -> bool {
    ["script", "style", "iframe", "object"]
        .iter()
        .any(|name| {
            let prefix = format!("</{name}");
            lower.starts_with(&prefix)
                && matches!(
                    lower[prefix.len()..].chars().next(),
                    Some('>' | ' ' | '\t')
                )
        })
}

fn is_void_tag(lower: &str, name: &str) -> bool {
    let prefix = format!("<{name}");
    if !lower.starts_with(&prefix) {
        return false;
    }
    matches!(
        lower[prefix.len()..].chars().next(),
        Some('>' | '/' | ' ' | '\t')
    )
}

fn match_inline_tag(lower: &str) -> Option<(InlineHtmlTag, bool)> {
    let is_close = lower.starts_with("</");
    let rest = if is_close { &lower[2..] } else { &lower[1..] };
    let name_end = rest
        .find(|ch: char| !ch.is_ascii_alphanumeric())
        .unwrap_or(rest.len());
    let name = &rest[..name_end];
    let tag = match name {
        "sup" => InlineHtmlTag::Sup,
        "sub" => InlineHtmlTag::Sub,
        "kbd" => InlineHtmlTag::Kbd,
        "b" | "strong" => InlineHtmlTag::Strong,
        "i" | "em" => InlineHtmlTag::Emph,
        "code" => InlineHtmlTag::Code,
        "s" | "del" => InlineHtmlTag::Strike,
        "u" => InlineHtmlTag::Underline,
        "mark" => InlineHtmlTag::Mark,
        _ => return None,
    };
    Some((tag, is_close))
}

fn render_inline_details_block(raw: &str) -> String {
    let summary = extract_tag_inner_text(raw, "summary").unwrap_or_else(|| "Details".to_owned());
    let body = strip_details_wrapper(raw);
    format!(
        "\n#gmark-details(summary: \"{}\")[{}]\n",
        escape_typst_string(summary.trim()),
        escape_typst_content(body.trim())
    )
}

fn strip_details_wrapper(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let start = lower
        .find("</summary>")
        .map(|pos| pos + "</summary>".len())
        .or_else(|| lower.find('>').map(|pos| pos + 1))
        .unwrap_or(0);
    let end = lower.rfind("</details>").unwrap_or(raw.len());
    if start >= end || end > raw.len() {
        return String::new();
    }
    strip_simple_tags(&raw[start..end])
}

fn extract_tag_inner_text(raw: &str, tag: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let open_pos = lower.find(&open)?;
    let content_start = lower[open_pos..].find('>')? + open_pos + 1;
    let content_end = lower[content_start..].find(&close)? + content_start;
    Some(strip_simple_tags(&raw[content_start..content_end]).trim().to_owned())
}

fn strip_simple_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn extract_attr(tag: &str, attr_name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{attr_name}=");
    let mut search_from = 0;
    while let Some(rel) = lower[search_from..].find(&needle) {
        let pos = search_from + rel;
        let preceded_ok = pos == 0
            || lower[..pos]
                .chars()
                .next_back()
                .is_some_and(|ch| ch.is_ascii_whitespace());
        if !preceded_ok {
            search_from = pos + needle.len();
            continue;
        }
        let value_start = pos + needle.len();
        let rest = tag.get(value_start..)?.trim_start();
        if let Some(quote) = rest.chars().next().filter(|ch| matches!(ch, '"' | '\'')) {
            let after_quote = &rest[1..];
            let end = after_quote.find(quote)?;
            return Some(after_quote[..end].to_owned());
        }
        let end = rest
            .find(|ch: char| ch.is_ascii_whitespace() || ch == '>' || ch == '/')
            .unwrap_or(rest.len());
        return (!rest[..end].is_empty()).then(|| rest[..end].to_owned());
    }
    None
}
