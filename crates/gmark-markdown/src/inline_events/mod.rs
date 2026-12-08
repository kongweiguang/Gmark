// @author kongweiguang

//! Shared `pulldown-cmark` inline event normalization pipeline consumed by both
//! `gmark-export` (HTML/PDF/TOC) and `gmark-typst` (Markdown-to-Typst).
//!
//! Keeping escape splitting, bare URL autolinking, intraword `^sup^`/`~sub~`,
//! `==highlight==`, and standalone-image detection in one place prevents the HTML
//! and Typst pipelines from drifting apart.

mod autolink;
mod highlight;
mod scripts;

use std::collections::HashSet;
use std::ops::Range;

use pulldown_cmark::{CowStr, Event, Tag, TagEnd};

pub use autolink::expand_bare_url_autolinks;
pub use highlight::expand_highlight_events;
pub use scripts::expand_inline_script_events;

/// A `pulldown-cmark` event annotated with whether its text originated from a backslash
/// escape or HTML entity decode (e.g. `\=` or `&equals;`) and must not merge or trigger syntax.
#[derive(Debug)]
pub struct AnnotatedEvent<'a> {
    pub event: Event<'a>,
    pub escaped: bool,
}

/// Records an event while preserving backslash-escape and HTML-entity boundaries so
/// `\==foo==`, `==foo\==`, `\\==foo==`, and `&equals;` follow CommonMark escape semantics.
pub fn push_annotated_event<'a>(
    event: Event<'a>,
    source: &str,
    range: &Range<usize>,
    output: &mut Vec<AnnotatedEvent<'a>>,
) {
    if let Event::Text(text) = event {
        if is_preceded_by_odd_backslashes(source, range.start) {
            let mut chars = text.chars();
            if let Some(first) = chars.next() {
                let first_len = first.len_utf8();
                output.push(AnnotatedEvent {
                    event: Event::Text(CowStr::from(text[..first_len].to_owned())),
                    escaped: true,
                });
                if first_len < text.len() {
                    output.push(AnnotatedEvent {
                        event: Event::Text(CowStr::from(text[first_len..].to_owned())),
                        escaped: false,
                    });
                }
                return;
            }
        }
        let escaped = source
            .get(range.clone())
            .is_none_or(|raw| raw != text.as_ref());
        output.push(AnnotatedEvent {
            event: Event::Text(text),
            escaped,
        });
        return;
    }
    output.push(AnnotatedEvent {
        event,
        escaped: false,
    });
}

/// Merges adjacent unescaped `Event::Text` items so punctuation-split bare URLs and `==`
/// markers stay contiguous without absorbing escaped characters.
pub fn coalesce_plain_text_events<'a>(events: Vec<AnnotatedEvent<'a>>) -> Vec<AnnotatedEvent<'a>> {
    let mut merged: Vec<AnnotatedEvent<'a>> = Vec::with_capacity(events.len());
    for item in events {
        if !item.escaped
            && let Event::Text(next_text) = &item.event
            && let Some(prev) = merged.last_mut()
            && !prev.escaped
            && let Event::Text(prev_text) = &mut prev.event
        {
            let mut combined = String::with_capacity(prev_text.len() + next_text.len());
            combined.push_str(prev_text.as_ref());
            combined.push_str(next_text.as_ref());
            *prev_text = CowStr::from(combined);
            continue;
        }
        merged.push(item);
    }
    merged
}

/// Returns indices of `Event::Start(Tag::Paragraph)` whose only non-whitespace content is a
/// single image (optionally wrapped in a single link).
#[must_use]
pub fn collect_standalone_image_paragraphs(events: &[Event<'_>]) -> HashSet<usize> {
    let mut indices = HashSet::new();
    let mut index = 0usize;
    while index < events.len() {
        if !matches!(events[index], Event::Start(Tag::Paragraph)) {
            index += 1;
            continue;
        }
        let mut end = index + 1;
        while end < events.len() && !matches!(events[end], Event::End(TagEnd::Paragraph)) {
            end += 1;
        }
        if end < events.len() && is_standalone_image_paragraph(&events[index + 1..end]) {
            indices.insert(index);
        }
        index = end.saturating_add(1);
    }
    indices
}

/// Returns `true` when `slice` (the body between `Start(Paragraph)` and `End(Paragraph)`)
/// contains only a single image or a single link wrapping a single image.
#[must_use]
pub fn is_standalone_image_paragraph(slice: &[Event<'_>]) -> bool {
    let trimmed = trim_whitespace_text_events(slice);
    if trimmed.is_empty() {
        return false;
    }
    if is_single_image_span(trimmed) {
        return true;
    }
    if matches!(trimmed.first(), Some(Event::Start(Tag::Link { .. })))
        && matches!(trimmed.last(), Some(Event::End(TagEnd::Link)))
        && trimmed.len() >= 2
    {
        let inner = &trimmed[1..trimmed.len() - 1];
        return is_single_image_span(trim_whitespace_text_events(inner));
    }
    false
}

pub(crate) fn next_char_boundary(text: &str, index: usize) -> usize {
    text.get(index..)
        .and_then(|slice| slice.chars().next())
        .map_or(text.len(), |ch| index + ch.len_utf8())
}

/// Tracks open/close depth for a specific inline HTML tag name (`a`, `code`, etc.) so bare URL,
/// script, and highlight passes never rewrite literal content inside raw inline HTML tags.
pub(crate) fn update_raw_html_tag_depth(raw: &str, tag_name: &str, depth: &mut usize) {
    let trimmed = raw.trim();
    if trimmed.len() < tag_name.len() + 2 || !trimmed.starts_with('<') {
        return;
    }
    let lower = trimmed.to_ascii_lowercase();
    let open_prefix = format!("<{tag_name}");
    let close_prefix = format!("</{tag_name}");
    if lower.starts_with(&open_prefix)
        && lower
            .as_bytes()
            .get(open_prefix.len())
            .is_some_and(|byte| byte.is_ascii_whitespace() || matches!(*byte, b'>' | b'/'))
        && !lower.ends_with("/>")
        && !lower.contains(&format!("</{tag_name}>"))
    {
        *depth += 1;
    } else if lower.starts_with(&close_prefix)
        && lower
            .as_bytes()
            .get(close_prefix.len())
            .is_some_and(|byte| byte.is_ascii_whitespace() || *byte == b'>')
    {
        *depth = depth.saturating_sub(1);
    }
}

fn is_preceded_by_odd_backslashes(source: &str, byte_offset: usize) -> bool {
    let bytes = source.as_bytes();
    let mut cursor = byte_offset.min(bytes.len());
    let mut count = 0usize;
    while cursor > 0 && bytes[cursor - 1] == b'\\' {
        count += 1;
        cursor -= 1;
    }
    count % 2 == 1
}

fn trim_whitespace_text_events<'a, 'b>(mut slice: &'b [Event<'a>]) -> &'b [Event<'a>] {
    while let Some(Event::Text(text)) = slice.first() {
        if text.trim().is_empty() {
            slice = &slice[1..];
        } else {
            break;
        }
    }
    while let Some(Event::Text(text)) = slice.last() {
        if text.trim().is_empty() {
            slice = &slice[..slice.len() - 1];
        } else {
            break;
        }
    }
    slice
}

fn is_single_image_span(slice: &[Event<'_>]) -> bool {
    if !matches!(slice.first(), Some(Event::Start(Tag::Image { .. }))) {
        return false;
    }
    let mut depth = 0usize;
    for (offset, event) in slice.iter().enumerate() {
        match event {
            Event::Start(_) => depth += 1,
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return offset + 1 == slice.len();
                }
            }
            _ => {}
        }
    }
    false
}
