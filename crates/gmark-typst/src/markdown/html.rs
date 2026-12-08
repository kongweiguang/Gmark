// @author kongweiguang

//! Graceful, safe tokenization and conversion of inline/block HTML fragments into Typst markup.

use crate::markdown::format::is_safe_link_url;
use crate::markdown::preprocess::parse_placeholder_id;

/// Action emitted for each safe token discovered while scanning a raw HTML fragment.
pub(crate) enum HtmlAction {
    /// Decoded plain text found inside an HTML block (e.g. inside `<p>` or `<summary>`).
    Text(String),
    /// Preprocessed placeholder token embedded inside an HTML block.
    Placeholder(usize),
    /// Emit exact Typst markup immediately (`<br>`, `<hr>`).
    Emit(String),
    /// Load and emit a local image with optional alt text and percentage width.
    Image {
        src: String,
        alt: String,
        width_percent: Option<u8>,
    },
    /// Open a `<details>` block (header emitted once `<summary>` or first content arrives).
    OpenDetails,
    /// Close a `<details>` block.
    CloseDetails,
    /// Begin `<summary>` title capture.
    OpenSummary,
    /// End `<summary>` title capture.
    CloseSummary,
    /// Begin an HTML block paragraph/container (`<p>`, `<div>`).
    OpenParagraph,
    /// End an HTML block paragraph/container (`</p>`, `</div>`).
    CloseParagraph,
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
    Small,
    Link,
}

/// Tokenizes an inline or block HTML fragment from `pulldown-cmark` into safe [`HtmlAction`] items.
///
/// Multi-tag HTML blocks (such as `<details><summary>...</summary><p>...<mark>...</mark>...</p></details>`)
/// are decomposed into ordered tag and text actions so inner paragraphs and inline formatting tags
/// are preserved rather than silently dropped.
pub(crate) fn tokenize_html_fragment(raw: &str) -> Vec<HtmlAction> {
    let mut actions = Vec::new();
    let mut cursor = 0usize;
    let bytes = raw.as_bytes();

    while cursor < raw.len() {
        if bytes[cursor] == b'<' {
            // HTML comments (including our own preprocessed placeholder comments).
            if raw[cursor..].starts_with("<!--") {
                let end = raw[cursor + 4..]
                    .find("-->")
                    .map(|rel| cursor + 4 + rel + 3)
                    .unwrap_or(raw.len());
                if let Some(id) = parse_placeholder_id(&raw[cursor..end]) {
                    actions.push(HtmlAction::Placeholder(id));
                }
                cursor = end;
                continue;
            }
            if let Some(tag_end) = find_html_tag_end(raw, cursor) {
                let tag_slice = &raw[cursor..=tag_end];
                if let Some(action) = classify_single_tag(tag_slice) {
                    actions.push(action);
                }
                cursor = tag_end + 1;
                continue;
            }
        }

        let next_tag = raw[cursor..]
            .find('<')
            .map(|rel| cursor + rel)
            .unwrap_or(raw.len());
        let text_chunk = if next_tag == cursor {
            // Lone `<` without matching `>`: advance by one byte as literal text.
            cursor += 1;
            "<"
        } else {
            let chunk = &raw[cursor..next_tag];
            cursor = next_tag;
            chunk
        };

        let decoded = decode_basic_html_entities(text_chunk);
        if !decoded.is_empty() {
            actions.push(HtmlAction::Text(decoded));
        }
    }

    actions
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
        InlineHtmlTag::Mark => "#gmark-highlight[",
        InlineHtmlTag::Small => "#text(size: 0.85em)[",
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

fn find_html_tag_end(raw: &str, start: usize) -> Option<usize> {
    let bytes = raw.as_bytes();
    let mut quote: Option<u8> = None;
    let mut idx = start + 1;
    while idx < bytes.len() {
        let b = bytes[idx];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(idx),
            None => {}
        }
        idx += 1;
    }
    None
}

fn classify_single_tag(tag_slice: &str) -> Option<HtmlAction> {
    let trimmed = tag_slice.trim();
    if trimmed.len() < 3 || !trimmed.starts_with('<') || !trimmed.ends_with('>') {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let is_close = lower.starts_with("</");
    let is_self_closing = lower.ends_with("/>");
    let name_start = if is_close { 2 } else { 1 };
    let rest = &lower[name_start..lower.len() - 1];
    let name_end = rest
        .find(|ch: char| !ch.is_ascii_alphanumeric())
        .unwrap_or(rest.len());
    let name = &rest[..name_end];
    if name.is_empty() {
        return None;
    }

    match (name, is_close) {
        ("script" | "style" | "iframe" | "object" | "embed", false) => {
            if name == "embed" || is_self_closing {
                None
            } else {
                Some(HtmlAction::EnterSuppressed)
            }
        }
        ("script" | "style" | "iframe" | "object", true) => Some(HtmlAction::ExitSuppressed),
        ("details", false) => Some(HtmlAction::OpenDetails),
        ("details", true) => Some(HtmlAction::CloseDetails),
        ("summary", false) => Some(HtmlAction::OpenSummary),
        ("summary", true) => Some(HtmlAction::CloseSummary),
        ("p" | "div", false) => Some(HtmlAction::OpenParagraph),
        ("p" | "div", true) => Some(HtmlAction::CloseParagraph),
        ("br", false) => Some(HtmlAction::Emit("#linebreak()\n".to_owned())),
        ("hr", false) => Some(HtmlAction::Emit("\n#gmark-hr\n".to_owned())),
        ("img", false) => {
            let src = extract_attr(trimmed, "src")?;
            let alt = extract_attr(trimmed, "alt").unwrap_or_default();
            let width_percent = extract_attr(trimmed, "width")
                .and_then(|v| {
                    v.trim()
                        .strip_suffix('%')
                        .and_then(|n| n.parse::<u8>().ok())
                })
                .filter(|w| (10..=100).contains(w));
            Some(HtmlAction::Image {
                src,
                alt,
                width_percent,
            })
        }
        ("a", false) => {
            let href = extract_attr(trimmed, "href").filter(|url| is_safe_link_url(url));
            Some(HtmlAction::OpenLink { href })
        }
        ("a", true) => Some(HtmlAction::CloseInline(InlineHtmlTag::Link)),
        _ => {
            let inline = match name {
                "sup" => InlineHtmlTag::Sup,
                "sub" => InlineHtmlTag::Sub,
                "kbd" => InlineHtmlTag::Kbd,
                "b" | "strong" => InlineHtmlTag::Strong,
                "i" | "em" => InlineHtmlTag::Emph,
                "code" => InlineHtmlTag::Code,
                "s" | "del" => InlineHtmlTag::Strike,
                "u" => InlineHtmlTag::Underline,
                "mark" => InlineHtmlTag::Mark,
                "small" => InlineHtmlTag::Small,
                _ => return None,
            };
            if is_close {
                Some(HtmlAction::CloseInline(inline))
            } else {
                Some(HtmlAction::OpenInline(inline))
            }
        }
    }
}

fn decode_basic_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while cursor < input.len() {
        let rest = &input[cursor..];
        if rest.starts_with('&')
            && let Some(semi) = rest.find(';')
            && semi <= 12
        {
            let entity = &rest[1..semi];
            if let Some(decoded) = decode_entity(entity) {
                out.push_str(&decoded);
                cursor += semi + 1;
                continue;
            }
        }
        let Some(ch) = rest.chars().next() else {
            break;
        };
        out.push(ch);
        cursor += ch.len_utf8();
    }
    out
}

fn decode_entity(entity: &str) -> Option<String> {
    match entity {
        "amp" => Some("&".to_owned()),
        "lt" => Some("<".to_owned()),
        "gt" => Some(">".to_owned()),
        "quot" => Some("\"".to_owned()),
        "apos" | "#39" => Some("'".to_owned()),
        "nbsp" => Some(" ".to_owned()),
        "mdash" => Some("—".to_owned()),
        "ndash" => Some("–".to_owned()),
        "hellip" => Some("…".to_owned()),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            let code = u32::from_str_radix(&entity[2..], 16).ok()?;
            char::from_u32(code).map(|c| c.to_string())
        }
        _ if entity.starts_with('#') => {
            let code = entity[1..].parse::<u32>().ok()?;
            char::from_u32(code).map(|c| c.to_string())
        }
        _ => None,
    }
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
