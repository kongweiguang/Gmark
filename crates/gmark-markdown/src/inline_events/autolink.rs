// @author kongweiguang

//! GFM Extended Autolinks (`http://`, `https://`, `www.`) over `pulldown-cmark` event streams.

use pulldown_cmark::{CowStr, Event, LinkType, Tag, TagEnd};

use super::{AnnotatedEvent, next_char_boundary, update_raw_html_tag_depth};

/// Expands GFM bare URL autolinks in unescaped text events while skipping code blocks,
/// existing links, image alt text, and raw inline HTML `<a>` / `<code>` scopes.
pub fn expand_bare_url_autolinks<'a>(
    events: Vec<AnnotatedEvent<'a>>,
    is_safe_url: impl Fn(&str) -> bool,
) -> Vec<AnnotatedEvent<'a>> {
    let mut output = Vec::with_capacity(events.len());
    let mut code_block_depth = 0usize;
    let mut link_depth = 0usize;
    let mut image_depth = 0usize;
    let mut raw_html_link_depth = 0usize;
    let mut raw_html_code_depth = 0usize;

    for item in events {
        match &item.event {
            Event::Start(Tag::CodeBlock(_)) => code_block_depth += 1,
            Event::End(TagEnd::CodeBlock) => code_block_depth = code_block_depth.saturating_sub(1),
            Event::Start(Tag::Link { .. }) => link_depth += 1,
            Event::End(TagEnd::Link) => link_depth = link_depth.saturating_sub(1),
            Event::Start(Tag::Image { .. }) => image_depth += 1,
            Event::End(TagEnd::Image) => image_depth = image_depth.saturating_sub(1),
            Event::InlineHtml(raw) => {
                update_raw_html_tag_depth(raw, "a", &mut raw_html_link_depth);
                update_raw_html_tag_depth(raw, "code", &mut raw_html_code_depth);
            }
            _ => {}
        }

        let eligible = !item.escaped
            && code_block_depth == 0
            && link_depth == 0
            && image_depth == 0
            && raw_html_link_depth == 0
            && raw_html_code_depth == 0;

        if eligible && let Event::Text(text) = &item.event {
            let matches = find_bare_urls(text.as_ref(), &is_safe_url);
            if !matches.is_empty() {
                let mut cursor = 0usize;
                for matched in matches {
                    if matched.start > cursor {
                        output.push(AnnotatedEvent {
                            event: Event::Text(CowStr::from(
                                text[cursor..matched.start].to_owned(),
                            )),
                            escaped: false,
                        });
                    }
                    output.push(AnnotatedEvent {
                        event: Event::Start(Tag::Link {
                            link_type: LinkType::Autolink,
                            dest_url: CowStr::from(matched.href),
                            title: CowStr::Borrowed(""),
                            id: CowStr::Borrowed(""),
                        }),
                        escaped: false,
                    });
                    output.push(AnnotatedEvent {
                        event: Event::Text(CowStr::from(
                            text[matched.start..matched.end].to_owned(),
                        )),
                        escaped: false,
                    });
                    output.push(AnnotatedEvent {
                        event: Event::End(TagEnd::Link),
                        escaped: false,
                    });
                    cursor = matched.end;
                }
                if cursor < text.len() {
                    output.push(AnnotatedEvent {
                        event: Event::Text(CowStr::from(text[cursor..].to_owned())),
                        escaped: false,
                    });
                }
                continue;
            }
        }
        output.push(item);
    }

    output
}

struct BareUrlMatch {
    start: usize,
    end: usize,
    href: String,
}

fn find_bare_urls(text: &str, is_safe_url: &impl Fn(&str) -> bool) -> Vec<BareUrlMatch> {
    let mut matches = Vec::new();
    let mut cursor = 0usize;
    while cursor < text.len() {
        let Some((start, is_www)) = find_next_bare_url_start(text, cursor) else {
            break;
        };
        if !has_valid_bare_url_leading_boundary(text, start) {
            cursor = next_char_boundary(text, start);
            continue;
        }
        let raw_end = scan_bare_url_raw_end(text, start);
        let preceded_by_highlight =
            text[..start].ends_with("==") && !text[..start].ends_with("===");
        let trimmed_end = trim_bare_url_trailing(text, start, raw_end, preceded_by_highlight);
        if trimmed_end > start
            && let Some(href) =
                validate_bare_url_href(&text[start..trimmed_end], is_www, is_safe_url)
        {
            matches.push(BareUrlMatch {
                start,
                end: trimmed_end,
                href,
            });
            cursor = trimmed_end;
        } else {
            cursor = next_char_boundary(text, start);
        }
    }
    matches
}

fn find_next_bare_url_start(text: &str, from: usize) -> Option<(usize, bool)> {
    let mut index = from;
    while index < text.len() {
        let tail = &text[index..];
        if starts_with_ascii_case_insensitive(tail, "https://")
            || starts_with_ascii_case_insensitive(tail, "http://")
        {
            return Some((index, false));
        }
        if starts_with_ascii_case_insensitive(tail, "www.") {
            return Some((index, true));
        }
        index = next_char_boundary(text, index);
    }
    None
}

fn starts_with_ascii_case_insensitive(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn has_valid_bare_url_leading_boundary(text: &str, start: usize) -> bool {
    let Some(prev) = text[..start].chars().next_back() else {
        return true;
    };
    !(prev.is_ascii_alphanumeric()
        || matches!(
            prev,
            '/' | '\\' | '.' | '@' | ':' | '-' | '_' | '&' | '?' | '#' | '%'
        ))
}

fn scan_bare_url_raw_end(text: &str, start: usize) -> usize {
    let mut end = start;
    for ch in text[start..].chars() {
        if ch.is_whitespace() || matches!(ch, '<' | '>') || is_cjk_boundary_punctuation(ch) {
            break;
        }
        end += ch.len_utf8();
    }
    end
}

fn is_cjk_boundary_punctuation(ch: char) -> bool {
    matches!(
        ch,
        '，' | '。'
            | '、'
            | '；'
            | '：'
            | '！'
            | '？'
            | '（'
            | '）'
            | '【'
            | '】'
            | '《'
            | '》'
            | '「'
            | '」'
            | '『'
            | '』'
            | '“'
            | '”'
            | '‘'
            | '’'
    )
}

fn trim_bare_url_trailing(
    text: &str,
    start: usize,
    mut end: usize,
    preceded_by_highlight: bool,
) -> usize {
    loop {
        let candidate = &text[start..end];
        if candidate.is_empty() {
            return start;
        }
        if preceded_by_highlight && candidate.ends_with("==") && !candidate.ends_with("===") {
            end -= 2;
            continue;
        }
        let Some(last) = candidate.chars().next_back() else {
            return start;
        };
        if matches!(
            last,
            '?' | '!' | '.' | ',' | ':' | '*' | '_' | '~' | '\'' | '"'
        ) || is_cjk_boundary_punctuation(last)
        {
            end -= last.len_utf8();
            continue;
        }
        if let Some((open_byte, close_byte)) = match last {
            ')' => Some((b'(', b')')),
            ']' => Some((b'[', b']')),
            '}' => Some((b'{', b'}')),
            _ => None,
        } {
            let open_count = candidate.bytes().filter(|&b| b == open_byte).count();
            let close_count = candidate.bytes().filter(|&b| b == close_byte).count();
            if close_count > open_count {
                end -= 1;
                continue;
            }
        }
        if last == ';' {
            if let Some(entity_len) = trailing_html_entity_len(candidate) {
                end -= entity_len;
                continue;
            }
            end -= 1;
            continue;
        }
        break;
    }
    end
}

fn trailing_html_entity_len(candidate: &str) -> Option<usize> {
    let without_semi = candidate.strip_suffix(';')?;
    let amp_pos = without_semi.rfind('&')?;
    let entity_name = &without_semi[amp_pos + 1..];
    (!entity_name.is_empty() && entity_name.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then_some(candidate.len() - amp_pos)
}

fn validate_bare_url_href(
    candidate: &str,
    is_www: bool,
    is_safe_url: &impl Fn(&str) -> bool,
) -> Option<String> {
    let after_scheme = if is_www {
        candidate
            .get(4..)
            .filter(|_| starts_with_ascii_case_insensitive(candidate, "www."))?
    } else if let Some(rest) = candidate
        .get(8..)
        .filter(|_| starts_with_ascii_case_insensitive(candidate, "https://"))
    {
        rest
    } else {
        candidate
            .get(7..)
            .filter(|_| starts_with_ascii_case_insensitive(candidate, "http://"))?
    };

    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host_and_port = if is_www {
        authority
    } else {
        authority
            .rsplit_once('@')
            .map_or(authority, |(_, host_part)| host_part)
    };
    let host = match host_and_port.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => host,
        Some(_) => return None,
        None => host_and_port,
    };
    if !is_valid_bare_url_host(host, is_www) {
        return None;
    }

    let href = if is_www {
        format!("https://{candidate}")
    } else {
        candidate.to_owned()
    };
    is_safe_url(&href).then_some(href)
}

fn is_valid_bare_url_host(host: &str, is_www: bool) -> bool {
    if host.is_empty() {
        return false;
    }
    if !is_www && host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let segments: Vec<&str> = host.split('.').collect();
    if segments.len() < 2 || segments.iter().any(|segment| segment.is_empty()) {
        return false;
    }
    let valid_chars = segments.iter().all(|segment| {
        segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    });
    let no_underscore_in_tail = segments
        .iter()
        .rev()
        .take(2)
        .all(|segment| !segment.contains('_'));
    valid_chars && no_underscore_in_tail
}
