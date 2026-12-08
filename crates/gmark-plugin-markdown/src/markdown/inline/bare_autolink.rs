// @author kongweiguang

//! GFM 裸 URL 自动链接解析（`http://`、`https://`、`www.`）与尾标点/括号配平裁剪。

use super::*;

/// 解析 GFM 裸 URL 自动链接（`http://`、`https://`、`www.`），遵循前边界校验与尾标点剥离规则。
///
/// 裸 URL 不消耗任何包裹定界符，可见文本与原始源码字节保持 1:1 映射，
/// 从而支持无损往返序列化与原地编辑。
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

/// 定位从 `index` 开始的合法 GFM 裸 URL 结束下标（开区间）。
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

/// 判断游标位置是否命中当前外层行内定界符的可闭合标记，避免裸 URL 吞掉 `**==`、`~~` 等闭合定界符。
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

/// 校验裸 URL 前边界，禁止匹配词内或路径拼接片段（如 `foohttps://...`、`a/www.b.com`）。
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

/// 按 GFM 6.9 规范迭代剥离裸 URL 尾标点、非配平右括号及末尾 HTML 实体分号。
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
        if matches!(last, ')' | ']' | '}') {
            let open_ch = match last {
                ')' => '(',
                ']' => '[',
                '}' => '{',
                _ => unreachable!(),
            };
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

/// 校验裸 URL 主机名是否构成含 `.` 的合法 GFM 域名（末尾两段不允许下划线），
/// 或 `http://` / `https://` 下的 `localhost`。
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
