// @author kongweiguang

//! Intraword `^sup^` and `~sub~` event expansion complementing `pulldown-cmark 0.13`.

use pulldown_cmark::{CowStr, Event, LinkType, Tag, TagEnd};

use super::{AnnotatedEvent, next_char_boundary, update_raw_html_tag_depth};

/// Complements `pulldown-cmark`'s superscript/subscript flags for intraword expressions like
/// `x^2^` and `H~2~O`, skipping code blocks, image alt text, autolinks, and raw HTML `<code>`.
pub fn expand_inline_script_events<'a>(events: Vec<AnnotatedEvent<'a>>) -> Vec<AnnotatedEvent<'a>> {
    let mut output = Vec::with_capacity(events.len());
    let mut code_block_depth = 0usize;
    let mut image_depth = 0usize;
    let mut autolink_depth = 0usize;
    let mut raw_html_code_depth = 0usize;
    let mut link_autolink_stack: Vec<bool> = Vec::new();

    for item in events {
        match &item.event {
            Event::Start(Tag::CodeBlock(_)) => code_block_depth += 1,
            Event::End(TagEnd::CodeBlock) => code_block_depth = code_block_depth.saturating_sub(1),
            Event::Start(Tag::Image { .. }) => image_depth += 1,
            Event::End(TagEnd::Image) => image_depth = image_depth.saturating_sub(1),
            Event::Start(Tag::Link { link_type, .. }) => {
                let is_autolink = matches!(link_type, LinkType::Autolink | LinkType::Email);
                link_autolink_stack.push(is_autolink);
                if is_autolink {
                    autolink_depth += 1;
                }
            }
            Event::End(TagEnd::Link) if link_autolink_stack.pop().unwrap_or(false) => {
                autolink_depth = autolink_depth.saturating_sub(1);
            }
            Event::InlineHtml(raw) => {
                update_raw_html_tag_depth(raw, "code", &mut raw_html_code_depth);
            }
            _ => {}
        }

        let eligible = !item.escaped
            && code_block_depth == 0
            && image_depth == 0
            && autolink_depth == 0
            && raw_html_code_depth == 0;

        if eligible
            && let Event::Text(text) = &item.event
            && (text.contains('^') || text.contains('~'))
        {
            let expanded = split_inline_scripts(text.as_ref());
            if !expanded.is_empty() {
                output.extend(expanded);
                continue;
            }
        }
        output.push(item);
    }

    output
}

fn split_inline_scripts<'a>(text: &str) -> Vec<AnnotatedEvent<'a>> {
    let bytes = text.as_bytes();
    let mut output = Vec::new();
    let mut literal_start = 0usize;
    let mut index = 0usize;
    let mut matched_any = false;

    while index < bytes.len() {
        let marker = bytes[index];
        if !matches!(marker, b'^' | b'~') {
            index = next_char_boundary(text, index);
            continue;
        }
        let run_len = bytes[index..].iter().take_while(|&&b| b == marker).count();
        if run_len != 1 {
            index += run_len;
            continue;
        }
        if let Some((close_index, body)) = find_inline_script_close(text, index + 1, marker) {
            matched_any = true;
            if index > literal_start {
                output.push(AnnotatedEvent {
                    event: Event::Text(CowStr::from(text[literal_start..index].to_owned())),
                    escaped: false,
                });
            }
            let (start_tag, end_tag) = if marker == b'^' {
                (Tag::Superscript, TagEnd::Superscript)
            } else {
                (Tag::Subscript, TagEnd::Subscript)
            };
            output.push(AnnotatedEvent {
                event: Event::Start(start_tag),
                escaped: false,
            });
            output.push(AnnotatedEvent {
                event: Event::Text(CowStr::from(body.to_owned())),
                escaped: false,
            });
            output.push(AnnotatedEvent {
                event: Event::End(end_tag),
                escaped: false,
            });
            index = close_index + 1;
            literal_start = index;
            continue;
        }
        index += 1;
    }

    if !matched_any {
        return Vec::new();
    }
    if literal_start < text.len() {
        output.push(AnnotatedEvent {
            event: Event::Text(CowStr::from(text[literal_start..].to_owned())),
            escaped: false,
        });
    }
    output
}

fn find_inline_script_close(text: &str, body_start: usize, marker: u8) -> Option<(usize, &str)> {
    let bytes = text.as_bytes();
    let mut cursor = body_start;
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        if byte == marker {
            let run_len = bytes[cursor..].iter().take_while(|&&b| b == marker).count();
            if run_len != 1 {
                return None;
            }
            let body = &text[body_start..cursor];
            return (!body.is_empty()).then_some((cursor, body));
        }
        let ch = text[cursor..].chars().next()?;
        if ch.is_whitespace() {
            return None;
        }
        cursor += ch.len_utf8();
    }
    None
}
