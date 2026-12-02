// @author kongweiguang

//! Standalone media/file line detection and safe HTML/Markdown rendering for export.

use std::path::Path;

use gmark_markdown::{
    ResourceLocation, StandardMediaKind, StandardMediaLink, escape_html,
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

/// Renders one structured GMark resource card HTML snippet with escaped metadata.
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
    match href.filter(|value| !value.is_empty()) {
        Some(value) => format!(
            "<a class=\"gmark-resource-card\" href=\"{}\">{content}</a>",
            escape_html(value)
        ),
        None => format!("<div class=\"gmark-resource-card\">{content}</div>"),
    }
}

/// Renders a GMark-owned inline `<video>` or `<audio>` figure after user-HTML sanitization.
pub(crate) fn render_inline_media_html(link: &StandardMediaLink, href: &str) -> String {
    let escaped_href = escape_html(href);
    let escaped_label = escape_html(&link.label);
    let element = match link.kind {
        StandardMediaKind::Video => format!(
            "<video controls preload=\"metadata\" src=\"{escaped_href}\"></video>"
        ),
        StandardMediaKind::Audio => format!(
            "<audio controls preload=\"metadata\" src=\"{escaped_href}\"></audio>"
        ),
        StandardMediaKind::Image | StandardMediaKind::File => {
            return render_resource_card_html(link, Some(href), "就绪");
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

/// Renders a standard HTML hyperlink when an image syntax line is exported in link mode.
pub(crate) fn render_standard_link_html(link: &StandardMediaLink, href: &str) -> String {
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
