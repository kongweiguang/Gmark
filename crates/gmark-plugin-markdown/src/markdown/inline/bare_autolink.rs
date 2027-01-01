// @author kongweiguang

//! GFM bare URL automatic link parsing (`http://`, `https://`, `www.`) and proper matching of end punctuation marks/brackets in clip.

use super::*;

/// Parse the automatic links of GFM raw URLs (`http://`, `https://`, `www.`), following the rules for boundary validation and removing trailing punctuation marks.
///
/// A raw URL does not consume any package delimiters. The visible text is mapped 1:1 to the
/// original source code bytes, thereby supporting lossless serialization and in-place editing.
pub(super) fn parse_bare_autolink(
    tokens: &[CharToken],
    index: usize,
    end_delimiter: Option<Delimiter>,
    extra_style: InlineStyle,
    extra_html_style: Option<HtmlInlineStyle>,
    builder: &mut NormalizeBuilder,
) -> Option<usize> {
    let end_index = locate_bare_autolink(tokens, index, end_delimiter)?;
    let target_tokens = &tokens[index..end_index];
    let target = tokens_to_string(target_tokens);
    let fragment = InlineFragment {
        text: target.clone(),
        style: extra_style,
        html_style: extra_html_style,
        link: Some(InlineLink::Autolink {
            target,
            bracketed: false,
        }),
        footnote: None,
        math: None,
        image: None,
    };

    let normalized_start = builder.normalized_len;
    let mut local_boundary = 0usize;
    for token in target_tokens {
        let token_len = token.source_range.len();
        for delta in 0..=token_len {
            builder.visible_to_normalized[token.source_range.start + delta] =
                normalized_start + local_boundary + delta;
        }
        local_boundary += token_len;
    }

    builder.normalized_len += fragment.text.len();
    builder.fragments.push(fragment);
    Some(end_index)
}

/// The valid GFM raw URL starting from `index` is located at the end of this range (open interval).
fn locate_bare_autolink(
    tokens: &[CharToken],
    index: usize,
    end_delimiter: Option<Delimiter>,
) -> Option<usize> {
    if !has_valid_bare_autolink_prefix(tokens, index) {
        return None;
    }
    let (prefix_len, is_www) = bare_autolink_prefix(tokens, index)?;

    let mut cursor = index + prefix_len;
    while cursor < tokens.len() {
        let ch = tokens[cursor].ch;
        if is_bare_autolink_stop_char(ch) {
            break;
        }
        if let Some(delim) = end_delimiter
            && matches_closing_delimiter_for_autolink(tokens, cursor, delim)
        {
            break;
        }
        cursor += 1;
    }

    let trimmed_end = trim_bare_autolink_end(tokens, index, cursor);
    if trimmed_end <= index + prefix_len {
        return None;
    }
    let candidate = tokens_to_string(&tokens[index..trimmed_end]);
    is_valid_bare_autolink_target(&candidate, is_www).then_some(trimmed_end)
}

/// Determine whether the cursor position matches the closed markers of the inline delimiters in the current outer row, to prevent raw URLs from capturing closed delimiters such as `**==` and `~~`.
fn matches_closing_delimiter_for_autolink(
    tokens: &[CharToken],
    cursor: usize,
    delim: Delimiter,
) -> bool {
    match delim {
        Delimiter::CodeMarkdown { .. } => false,
        Delimiter::SuperscriptMarkdown => {
            tokens[cursor].ch == '^' && can_close_delimiter(tokens, cursor, delim)
        }
        Delimiter::SubscriptMarkdown => {
            is_single_tilde_delimiter(tokens, cursor) && can_close_delimiter(tokens, cursor, delim)
        }
        Delimiter::HighlightMarkdown => {
            is_double_equals_delimiter(tokens, cursor) && can_close_delimiter(tokens, cursor, delim)
        }
        _ => {
            matches_sequence(tokens, cursor, &delim.close())
                && can_close_delimiter(tokens, cursor, delim)
        }
    }
}

/// Validate the boundary of the raw URL, and prevent matching fragments within the path or concatenation (such as `foohttps://...` and `a/www.b.com`).
fn has_valid_bare_autolink_prefix(tokens: &[CharToken], index: usize) -> bool {
    let Some(prev) = index.checked_sub(1).and_then(|i| tokens.get(i)) else {
        return true;
    };
    let ch = prev.ch;
    if ch.is_whitespace() {
        return true;
    }
    if ch == '_' {
        return index < 2 || !tokens[index - 2].ch.is_ascii_alphanumeric();
    }
    if matches!(ch, '*' | '~' | '=' | '(' | '[' | '{' | '"' | '\'' | '>') {
        return true;
    }
    !ch.is_ascii() && (is_chinese_opening_or_separator_punct(ch) || is_cjk_ideograph(ch))
}

fn is_chinese_opening_or_separator_punct(ch: char) -> bool {
    matches!(
        ch,
        '，' | '。'
            | '、'
            | '；'
            | '：'
            | '！'
            | '？'
            | '（'
            | '【'
            | '《'
            | '「'
            | '『'
            | '“'
            | '‘'
    )
}

fn is_cjk_ideograph(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
    )
}

fn bare_autolink_prefix(tokens: &[CharToken], index: usize) -> Option<(usize, bool)> {
    if matches_ascii_ignore_case(tokens, index, "https://") {
        Some((8, false))
    } else if matches_ascii_ignore_case(tokens, index, "http://") {
        Some((7, false))
    } else if matches_ascii_ignore_case(tokens, index, "www.") {
        Some((4, true))
    } else {
        None
    }
}

fn matches_ascii_ignore_case(tokens: &[CharToken], index: usize, prefix: &str) -> bool {
    prefix.chars().enumerate().all(|(offset, expected)| {
        tokens
            .get(index + offset)
            .is_some_and(|token| token.ch.eq_ignore_ascii_case(&expected))
    })
}

fn is_bare_autolink_stop_char(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '<' | '>'
                | '，'
                | '。'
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

/// According to the GFM 6.9 specification, it is necessary to remove trailing punctuation marks, unbalanced right parentheses, and HTML entity semicolons from raw URLs during the iteration process.
fn trim_bare_autolink_end(tokens: &[CharToken], start: usize, mut end: usize) -> usize {
    while end > start {
        let last = tokens[end - 1].ch;
        if matches!(
            last,
            '?' | '!'
                | '.'
                | ','
                | ':'
                | '*'
                | '_'
                | '~'
                | '\''
                | '"'
                | '，'
                | '。'
                | '、'
                | '；'
                | '：'
                | '！'
                | '？'
                | '）'
                | '】'
                | '》'
                | '」'
                | '』'
        ) {
            end -= 1;
            continue;
        }
        let open_ch = match last {
            ')' => Some('('),
            ']' => Some('['),
            '}' => Some('{'),
            _ => None,
        };
        if let Some(open_ch) = open_ch {
            let mut open_count = 0usize;
            let mut close_count = 0usize;
            for token in &tokens[start..end] {
                if token.ch == open_ch {
                    open_count += 1;
                } else if token.ch == last {
                    close_count += 1;
                }
            }
            if close_count > open_count {
                end -= 1;
                continue;
            }
        }
        if last == ';' {
            if let Some(entity_start) = trailing_html_entity_start(tokens, start, end) {
                end = entity_start;
            } else {
                end -= 1;
            }
            continue;
        }
        break;
    }
    end
}

fn trailing_html_entity_start(tokens: &[CharToken], start: usize, end: usize) -> Option<usize> {
    if end < start + 3 || tokens[end - 1].ch != ';' {
        return None;
    }
    let mut cursor = end - 1;
    while cursor > start && tokens[cursor - 1].ch.is_ascii_alphanumeric() {
        cursor -= 1;
    }
    (cursor < end - 1 && cursor > start && tokens[cursor - 1].ch == '&').then_some(cursor - 1)
}

/// Validate the bare URL hostname to ensure it constitutes a valid GFM domain name containing `.`
/// (no underscores in the last two segments), or `localhost` under `http://` / `https://`.
fn is_valid_bare_autolink_target(candidate: &str, is_www: bool) -> bool {
    let after_prefix = if is_www {
        candidate.get(4..).unwrap_or_default()
    } else if candidate
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
    {
        candidate.get(8..).unwrap_or_default()
    } else if candidate
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
    {
        candidate.get(7..).unwrap_or_default()
    } else {
        return false;
    };

    let authority_end = after_prefix
        .find(['/', '?', '#'])
        .unwrap_or(after_prefix.len());
    let authority = &after_prefix[..authority_end];
    if authority.is_empty() {
        return false;
    }
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => host,
        Some(_) => return false,
        None => authority,
    };

    if !is_www && host.eq_ignore_ascii_case("localhost") {
        return true;
    }

    let segments = host.split('.').collect::<Vec<_>>();
    if segments.len() < 2 {
        return false;
    }
    let segment_count = segments.len();
    for (idx, segment) in segments.iter().enumerate() {
        if segment.is_empty()
            || !segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return false;
        }
        if idx + 2 >= segment_count && segment.contains('_') {
            return false;
        }
    }
    true
}
