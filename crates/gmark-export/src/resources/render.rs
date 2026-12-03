// @author kongweiguang

//! Standalone media/file line detection, export URL allowlist validation, and safe HTML rendering.

use std::path::Path;

use gmark_markdown::{
    RESOURCE_MARKER, ResourceLocation, StandardMediaKind, StandardMediaLink, escape_html,
    format_standard_markdown_link, parse_standard_media_link,
};

/// Parses a standalone media/file line, preserving any list, task, or quote container prefix.
pub(crate) fn standalone_media_line(
    line: &str,
    base_dir: Option<&Path>,
) -> Option<(String, StandardMediaLink)> {
    let indent_length = line.len() - line.trim_start().len();
    let indent = &line[..indent_length];
    let rest = &line[indent_length..];
    let (prefix_length, content) = resource_container_prefix(rest);
    let link = parse_standard_media_link(content.trim(), base_dir)?;
    Some((format!("{indent}{}", &rest[..prefix_length]), link))
}

/// Validates a URL or relative path before emitting it into exported HTML `href` or `src`.
///
/// Mirrors `gmark-markdown`'s HTML export sanitizer (`html_policy.rs`) after stripping ASCII
/// whitespace and control characters so smuggled schemes (` javascript:`, `java\tscript:`,
/// `vbscript:`, `data:`, `blob:`, `file:`, etc.), protocol-relative URLs, and raw Windows
/// drive paths can never bypass sanitization.
pub(crate) fn is_safe_export_url(raw: &str, allow_mailto: bool) -> bool {
    if raw.is_empty()
        || raw.trim() != raw
        || raw.chars().any(char::is_control)
        || raw.starts_with("//")
        || raw.starts_with("\\\\")
    {
        return false;
    }
    let normalized: String = raw
        .chars()
        .filter(|character| !character.is_ascii_whitespace() && !character.is_control())
        .collect();
    if normalized.is_empty() || normalized.starts_with("//") || normalized.starts_with("\\\\") {
        return false;
    }
    let before_delimiter = normalized
        .split(['/', '\\', '?', '#'])
        .next()
        .unwrap_or_default();
    if let Some((scheme, _)) = before_delimiter.split_once(':') {
        let scheme = scheme.to_ascii_lowercase();
        let allowed = match scheme.as_str() {
            "http" | "https" => true,
            "mailto" => allow_mailto,
            _ => false,
        };
        return allowed && url::Url::parse(raw).is_ok();
    }
    true
}

/// Returns whether a raw Markdown destination declares a `file:` URI scheme (even with
/// whitespace/control smuggling), which must be rejected on HTML export.
pub(crate) fn is_file_uri_destination(raw: &str) -> bool {
    let normalized: String = raw
        .chars()
        .filter(|character| !character.is_ascii_whitespace() && !character.is_control())
        .collect();
    normalized
        .split(['/', '\\', '?', '#'])
        .next()
        .and_then(|segment| segment.split_once(':'))
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("file"))
}

/// Renders one structured GMark resource card HTML snippet with escaped metadata and
/// strict `href` protocol allowlist enforcement.
pub(crate) fn render_resource_card_html(
    link: &StandardMediaLink,
    href: Option<&str>,
    status: &str,
) -> String {
    let kind = link.kind.badge_label();
    let target = match &link.location {
        ResourceLocation::Local(path) => path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("resource"),
        ResourceLocation::Url(url) => url.host_str().unwrap_or(url.as_str()),
    };
    let content = format!(
        "<span class=\"gmark-resource-kind\">{}</span><span class=\"gmark-resource-main\"><strong>{}</strong><small>{}</small></span><span class=\"gmark-resource-status\">{}</span>",
        escape_html(kind),
        escape_html(&link.label),
        escape_html(target),
        escape_html(status),
    );
    match href.filter(|value| is_safe_export_url(value, true)) {
        Some(value) => format!(
            "<a class=\"gmark-resource-card\" href=\"{}\">{content}</a>",
            escape_html(value)
        ),
        None => format!("<div class=\"gmark-resource-card\">{content}</div>"),
    }
}

use crate::ExportLocale;

/// Renders a GMark-owned inline `<video>` or `<audio>` figure after user-HTML sanitization,
/// refusing any `src` that fails the strict export media URL allowlist.
pub(crate) fn render_inline_media_html(
    link: &StandardMediaLink,
    href: &str,
    locale: ExportLocale,
) -> String {
    if !is_safe_export_url(href, false) {
        return render_resource_card_html(link, None, locale.status_unsupported_protocol());
    }
    let escaped_href = escape_html(href);
    let escaped_label = escape_html(&link.label);
    let element = match link.kind {
        StandardMediaKind::Video => {
            format!("<video controls preload=\"metadata\" src=\"{escaped_href}\"></video>")
        }
        StandardMediaKind::Audio => {
            format!("<audio controls preload=\"metadata\" src=\"{escaped_href}\"></audio>")
        }
        StandardMediaKind::Image | StandardMediaKind::File => {
            return render_resource_card_html(link, Some(href), locale.status_ready());
        }
    };
    format!(
        "<figure class=\"gmark-media-inline\">{element}<figcaption>{escaped_label}</figcaption></figure>"
    )
}

/// Renders a clean standard CommonMark link or image without any proprietary title markers.
pub(crate) fn render_standard_link_markdown(
    link: &StandardMediaLink,
    href: &str,
    preserve_image_syntax: bool,
) -> String {
    format_standard_markdown_link(
        &link.label,
        href,
        link.title.as_deref(),
        preserve_image_syntax && link.is_image_syntax,
    )
}

/// Formats the intermediate Markdown line produced by `prepare_html_resources_with_options`
/// for `video_audio: ExportMediaMode::Inline`.
///
/// Standard media links and legacy links whose destination already carries a video/audio
/// extension emit pure CommonMark `[label](href)`. Only legacy extensionless `type=video`
/// links retain their legacy hint in the intermediate projection so the subsequent
/// `render_html_with_options` pass still renders `<video>` and strips the marker from HTML.
pub(crate) fn render_prepared_inline_media_markdown(
    link: &StandardMediaLink,
    href: &str,
) -> String {
    let standard = render_standard_link_markdown(link, href, false);
    if !link.is_legacy_resource_marker {
        return standard;
    }
    let reparsed_matches =
        parse_standard_media_link(&standard, None).is_some_and(|parsed| parsed.kind == link.kind);
    if reparsed_matches {
        return standard;
    }
    if link.kind == StandardMediaKind::Video {
        let escaped_label = link
            .label
            .replace('\\', "\\\\")
            .replace('[', "\\[")
            .replace(']', "\\]");
        let escaped_href = if href
            .chars()
            .any(|ch| ch.is_whitespace() || matches!(ch, '(' | ')' | '"'))
        {
            format!(
                "<{}>",
                href.replace('\\', "\\\\")
                    .replace('<', "\\<")
                    .replace('>', "\\>")
            )
        } else {
            href.replace('\\', "\\\\")
                .replace('(', "\\(")
                .replace(')', "\\)")
                .replace('<', "\\<")
                .replace('>', "\\>")
        };
        return format!("[{escaped_label}]({escaped_href} \"{RESOURCE_MARKER};type=video\")");
    }
    standard
}

/// Renders a standard HTML hyperlink when an image syntax line is exported in link mode,
/// falling back to a non-executable status card if `href` fails the export URL allowlist.
pub(crate) fn render_standard_link_html(
    link: &StandardMediaLink,
    href: &str,
    locale: ExportLocale,
) -> String {
    if !is_safe_export_url(href, true) {
        return render_resource_card_html(link, None, locale.status_unsupported_protocol());
    }
    let title = link
        .title
        .as_deref()
        .filter(|value| !value.is_empty())
        .map(|value| format!(" title=\"{}\"", escape_html(value)))
        .unwrap_or_default();
    format!(
        "<a href=\"{}\"{title}>{}</a>",
        escape_html(href),
        escape_html(&link.label)
    )
}

fn resource_container_prefix(line: &str) -> (usize, &str) {
    if let Some(after_marker) = line.strip_prefix('>') {
        let whitespace_length = after_marker.len() - after_marker.trim_start().len();
        if whitespace_length > 0 {
            let mut prefix_length = 1 + whitespace_length;
            let content = &line[prefix_length..];
            if content.starts_with("[!")
                && let Some(close) = content.find(']')
            {
                let after_header = &content[close + 1..];
                let separator_length = after_header.len() - after_header.trim_start().len();
                if separator_length > 0 {
                    prefix_length += close + 1 + separator_length;
                }
            }
            return (prefix_length, &line[prefix_length..]);
        }
    }
    if matches!(line.as_bytes().first(), Some(b'-' | b'*' | b'+')) {
        let whitespace_length = line[1..].len() - line[1..].trim_start().len();
        if whitespace_length > 0 {
            let mut prefix_length = 1 + whitespace_length;
            let content = &line[prefix_length..];
            if matches!(content.get(..3), Some("[ ]" | "[x]" | "[X]"))
                && content
                    .as_bytes()
                    .get(3)
                    .is_some_and(u8::is_ascii_whitespace)
            {
                let separator_length = content[3..].len() - content[3..].trim_start().len();
                prefix_length += 3 + separator_length;
            }
            return (prefix_length, &line[prefix_length..]);
        }
    }
    let digit_length = line
        .as_bytes()
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digit_length > 0
        && matches!(line.as_bytes().get(digit_length), Some(b'.' | b')'))
        && line
            .as_bytes()
            .get(digit_length + 1)
            .is_some_and(u8::is_ascii_whitespace)
    {
        let whitespace_start = digit_length + 1;
        let whitespace_length =
            line[whitespace_start..].len() - line[whitespace_start..].trim_start().len();
        let prefix_length = whitespace_start + whitespace_length;
        return (prefix_length, &line[prefix_length..]);
    }
    (0, line)
}
