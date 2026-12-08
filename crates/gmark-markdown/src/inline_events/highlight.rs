// @author kongweiguang

//! Same-depth `==highlight==` -> `<mark>...</mark>` expansion over `pulldown-cmark` event streams.

use pulldown_cmark::{CowStr, Event, LinkType, Tag, TagEnd};

use super::{AnnotatedEvent, update_raw_html_tag_depth};

#[derive(Debug)]
enum HighlightToken<'a> {
    Event {
        event: Event<'a>,
        depth: usize,
    },
    Marker {
        depth: usize,
        can_open: bool,
        can_close: bool,
    },
}

/// Converts paired same-depth `==highlight==` delimiters into `<mark>` / `</mark>` inline HTML
/// events, excluding `===`/`====`, escaped `\==`, code blocks, image alt, autolinks, and raw
/// HTML `<code>` scopes.
pub fn expand_highlight_events<'a>(events: Vec<AnnotatedEvent<'a>>) -> Vec<Event<'a>> {
    let mut tokens: Vec<HighlightToken<'a>> = Vec::with_capacity(events.len());
    let mut depth = 0usize;
    let mut code_block_depth = 0usize;
    let mut image_depth = 0usize;
    let mut autolink_depth = 0usize;
    let mut raw_html_code_depth = 0usize;
    let mut link_autolink_stack: Vec<bool> = Vec::new();

    for item in events {
        match &item.event {
            Event::Start(tag) => {
                let current_depth = depth;
                match tag {
                    Tag::CodeBlock(_) => code_block_depth += 1,
                    Tag::Image { .. } => image_depth += 1,
                    Tag::Link { link_type, .. } => {
                        let is_autolink = matches!(link_type, LinkType::Autolink | LinkType::Email);
                        link_autolink_stack.push(is_autolink);
                        if is_autolink {
                            autolink_depth += 1;
                        }
                    }
                    _ => {}
                }
                depth += 1;
                tokens.push(HighlightToken::Event {
                    event: item.event,
                    depth: current_depth,
                });
            }
            Event::End(tag_end) => {
                depth = depth.saturating_sub(1);
                match tag_end {
                    TagEnd::CodeBlock => {
                        code_block_depth = code_block_depth.saturating_sub(1);
                    }
                    TagEnd::Image => {
                        image_depth = image_depth.saturating_sub(1);
                    }
                    TagEnd::Link if link_autolink_stack.pop().unwrap_or(false) => {
                        autolink_depth = autolink_depth.saturating_sub(1);
                    }
                    _ => {}
                }
                tokens.push(HighlightToken::Event {
                    event: item.event,
                    depth,
                });
            }
            Event::InlineHtml(raw) => {
                update_raw_html_tag_depth(raw, "code", &mut raw_html_code_depth);
                tokens.push(HighlightToken::Event {
                    event: item.event,
                    depth,
                });
            }
            Event::Text(text)
                if !item.escaped
                    && code_block_depth == 0
                    && image_depth == 0
                    && autolink_depth == 0
                    && raw_html_code_depth == 0
                    && text.contains("==") =>
            {
                push_split_highlight_tokens(text.as_ref(), depth, &mut tokens);
            }
            _ => {
                tokens.push(HighlightToken::Event {
                    event: item.event,
                    depth,
                });
            }
        }
    }

    resolve_highlight_markers(tokens)
}

fn push_split_highlight_tokens<'a>(text: &str, depth: usize, tokens: &mut Vec<HighlightToken<'a>>) {
    let bytes = text.as_bytes();
    let mut literal_start = 0usize;
    let mut index = 0usize;

    while index < bytes.len() {
        if bytes[index] != b'=' {
            index += 1;
            continue;
        }
        let run_start = index;
        while index < bytes.len() && bytes[index] == b'=' {
            index += 1;
        }
        let run_len = index - run_start;
        if run_len != 2 {
            continue;
        }
        if run_start > literal_start {
            tokens.push(HighlightToken::Event {
                event: Event::Text(CowStr::from(text[literal_start..run_start].to_owned())),
                depth,
            });
        }
        let prev_char = text[..run_start].chars().next_back();
        let next_char = text[index..].chars().next();
        let can_open = next_char.is_none_or(|ch| !ch.is_whitespace());
        let can_close = prev_char.is_none_or(|ch| !ch.is_whitespace());
        tokens.push(HighlightToken::Marker {
            depth,
            can_open,
            can_close,
        });
        literal_start = index;
    }

    if literal_start < text.len() {
        tokens.push(HighlightToken::Event {
            event: Event::Text(CowStr::from(text[literal_start..].to_owned())),
            depth,
        });
    }
}

fn resolve_highlight_markers<'a>(tokens: Vec<HighlightToken<'a>>) -> Vec<Event<'a>> {
    let mut replacements: Vec<Option<Event<'a>>> = vec![None; tokens.len()];
    let mut index = 0usize;

    while index < tokens.len() {
        let HighlightToken::Marker {
            depth: open_depth,
            can_open,
            ..
        } = &tokens[index]
        else {
            index += 1;
            continue;
        };

        if !*can_open || !marker_has_valid_following_content(&tokens, index, *open_depth) {
            index += 1;
            continue;
        }

        let mut close_index = None;
        let mut cursor = index + 1;
        while cursor < tokens.len() {
            match &tokens[cursor] {
                HighlightToken::Event { event, depth } => {
                    if *depth < *open_depth || is_block_boundary_event(event) {
                        break;
                    }
                }
                HighlightToken::Marker {
                    depth: close_depth,
                    can_close,
                    ..
                } => {
                    if *close_depth < *open_depth {
                        break;
                    }
                    if *close_depth == *open_depth
                        && *can_close
                        && cursor > index + 1
                        && marker_has_valid_preceding_content(&tokens, cursor, *open_depth)
                    {
                        close_index = Some(cursor);
                        break;
                    }
                }
            }
            cursor += 1;
        }

        if let Some(close) = close_index {
            replacements[index] = Some(Event::InlineHtml(CowStr::Borrowed("<mark>")));
            replacements[close] = Some(Event::InlineHtml(CowStr::Borrowed("</mark>")));
            index = close + 1;
        } else {
            index += 1;
        }
    }

    let mut output = Vec::with_capacity(tokens.len());
    for (token, replacement) in tokens.into_iter().zip(replacements) {
        if let Some(event) = replacement {
            output.push(event);
            continue;
        }
        match token {
            HighlightToken::Event { event, .. } => output.push(event),
            HighlightToken::Marker { .. } => {
                output.push(Event::Text(CowStr::Borrowed("==")));
            }
        }
    }
    output
}

fn marker_has_valid_following_content(
    tokens: &[HighlightToken<'_>],
    marker_index: usize,
    depth: usize,
) -> bool {
    let Some(next) = tokens.get(marker_index + 1) else {
        return false;
    };
    match next {
        HighlightToken::Marker { .. } => false,
        HighlightToken::Event {
            event,
            depth: next_depth,
        } => {
            if *next_depth < depth || is_block_boundary_event(event) {
                return false;
            }
            match event {
                Event::Text(text) => text.chars().next().is_some_and(|ch| !ch.is_whitespace()),
                Event::SoftBreak | Event::HardBreak | Event::End(_) => false,
                _ => true,
            }
        }
    }
}

fn marker_has_valid_preceding_content(
    tokens: &[HighlightToken<'_>],
    marker_index: usize,
    depth: usize,
) -> bool {
    let Some(prev_index) = marker_index.checked_sub(1) else {
        return false;
    };
    match &tokens[prev_index] {
        HighlightToken::Marker { .. } => false,
        HighlightToken::Event {
            event,
            depth: prev_depth,
        } => {
            if *prev_depth < depth || is_block_boundary_event(event) {
                return false;
            }
            match event {
                Event::Text(text) => text
                    .chars()
                    .next_back()
                    .is_some_and(|ch| !ch.is_whitespace()),
                Event::SoftBreak | Event::HardBreak | Event::Start(_) => false,
                _ => true,
            }
        }
    }
}

fn is_block_boundary_event(event: &Event<'_>) -> bool {
    matches!(
        event,
        Event::Start(
            Tag::Paragraph
                | Tag::Heading { .. }
                | Tag::BlockQuote(_)
                | Tag::CodeBlock(_)
                | Tag::HtmlBlock
                | Tag::List(_)
                | Tag::Item
                | Tag::FootnoteDefinition(_)
                | Tag::Table(_)
                | Tag::TableHead
                | Tag::TableRow
                | Tag::TableCell
                | Tag::MetadataBlock(_)
        ) | Event::End(
            TagEnd::Paragraph
                | TagEnd::Heading(_)
                | TagEnd::BlockQuote(_)
                | TagEnd::CodeBlock
                | TagEnd::HtmlBlock
                | TagEnd::List(_)
                | TagEnd::Item
                | TagEnd::FootnoteDefinition
                | TagEnd::Table
                | TagEnd::TableHead
                | TagEnd::TableRow
                | TagEnd::TableCell
                | TagEnd::MetadataBlock(_)
        ) | Event::Rule
    )
}
