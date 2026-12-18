// @author kongweiguang

//! Markdown 标题索引与显式目标文档的有界读取。
//!
//! 标题锚点必须与 `MarkdownView::jump_to_heading_anchor` 的 `slugify` + 同名计数
//! 规则完全一致；显式目标读取只消费受限前缀，文本解析保持线性且跳过代码围栏。

use std::collections::HashMap;
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use gmark_markdown::slugify;

use super::MAX_TARGET_HEADING_BYTES;

/// 单个 Markdown 标题及其与实际跳转一致的稳定锚点。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownHeading {
    pub level: u8,
    pub title: String,
    pub anchor: String,
}

/// 目标标题读取的错误；只暴露 I/O 失败，不把超限前缀当作错误吞掉。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeadingReadError {
    Io(String),
}

impl fmt::Display for HeadingReadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for HeadingReadError {}

#[derive(Clone, Copy)]
struct Fence {
    marker: char,
    len: usize,
}

/// 从已提取的 `(level, title)` 顺序计算锚点，复刻实际跳转的同名计数 `base` / `base-1` 规则。
#[must_use]
pub fn compute_heading_anchors(
    headings: impl IntoIterator<Item = (u8, String)>,
) -> Vec<MarkdownHeading> {
    let mut used = HashMap::<String, usize>::new();
    let mut result = Vec::new();
    for (level, title) in headings {
        if !(1..=6).contains(&level) {
            continue;
        }
        let base = slugify(&title);
        let count = used.entry(base.clone()).or_insert(0);
        let anchor = if *count == 0 {
            base
        } else {
            format!("{base}-{count}")
        };
        *count += 1;
        result.push(MarkdownHeading {
            level,
            title,
            anchor,
        });
    }
    result
}

/// 对受限 Markdown 文本建立标题索引；代码围栏与 HTML 注释中的 `#` 不参与标题识别。
#[must_use]
pub fn index_markdown_headings(markdown: &str) -> Vec<MarkdownHeading> {
    compute_heading_anchors(extract_heading_titles(markdown))
}

/// 有界读取指定目标文档的标题：最多读取 `max_bytes.min(MAX_TARGET_HEADING_BYTES)` 字节，
/// 截断处的半行不会伪装成标题。
pub fn read_target_headings_bounded(
    path: &Path,
    max_bytes: usize,
) -> Result<Vec<MarkdownHeading>, HeadingReadError> {
    let mut file = File::open(path).map_err(|error| {
        HeadingReadError::Io(format!(
            "failed to open '{}' for heading index: {error}",
            path.display()
        ))
    })?;
    read_target_headings_from_reader(&mut file, max_bytes)
}

/// 从任意 `Read` 读取受限前缀并生成标题索引；独立接口便于测试确认读取字节不超限。
pub fn read_target_headings_from_reader<R: Read>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Vec<MarkdownHeading>, HeadingReadError> {
    let limit = max_bytes.min(MAX_TARGET_HEADING_BYTES);
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut buffer = Vec::new();
    let mut limited = reader.take(u64::try_from(limit).unwrap_or(u64::MAX));
    limited
        .read_to_end(&mut buffer)
        .map_err(|error| HeadingReadError::Io(format!("failed to read heading source: {error}")))?;
    let truncated = buffer.len() == limit;
    let usable = if truncated && buffer.last() != Some(&b'\n') {
        match buffer.iter().rposition(|byte| *byte == b'\n') {
            Some(last_newline) => &buffer[..=last_newline],
            None => &[][..],
        }
    } else {
        &buffer[..]
    };
    let text = String::from_utf8_lossy(usable);
    Ok(index_markdown_headings(&text))
}

/// 按 CommonMark 常见结构逐行提取 ATX/Setext 标题并剥离行内标记，避免为有界前缀做全文重解析。
fn extract_heading_titles(markdown: &str) -> Vec<(u8, String)> {
    let markdown = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);
    let mut headings = Vec::new();
    let mut lines = markdown.split('\n').peekable();
    let mut active_fence: Option<Fence> = None;
    let mut in_html_comment = false;

    while let Some(raw_line) = lines.next() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(fence) = active_fence {
            if is_closing_fence(line, fence) {
                active_fence = None;
            }
            continue;
        }
        if in_html_comment {
            if line.contains("-->") {
                in_html_comment = false;
            }
            continue;
        }
        if let Some(fence) = parse_opening_fence(line) {
            active_fence = Some(fence);
            continue;
        }
        let trimmed_start = line.trim_start();
        if trimmed_start.starts_with("<!--") {
            if !trimmed_start.contains("-->") {
                in_html_comment = true;
            }
            continue;
        }
        if let Some((level, title)) = parse_list_heading(line).or_else(|| parse_atx_heading(line)) {
            headings.push((level, title));
            continue;
        }
        if can_be_setext_paragraph(line)
            && let Some(next) = lines.peek()
            && let Some(level) = parse_setext_underline(next.strip_suffix('\r').unwrap_or(next))
        {
            headings.push((level, strip_inline_markdown_plain(line.trim())));
            lines.next();
        }
    }
    headings
}

/// Parses a top-level list-item heading (`- ## Title` / `1. ## Title`) so
/// target-document heading anchors match outline and jump behavior.
fn parse_list_heading(line: &str) -> Option<(u8, String)> {
    let leading = line.bytes().take_while(|byte| *byte == b' ').count();
    if leading > 3 {
        return None;
    }
    let rest = &line[leading..];
    let marker_len = if rest.starts_with("- ") || rest.starts_with("* ") || rest.starts_with("+ ") {
        1
    } else {
        let digits = rest
            .bytes()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if !(1..=9).contains(&digits) {
            return None;
        }
        let delimiter = rest.as_bytes().get(digits).copied()?;
        if delimiter != b'.' && delimiter != b')' {
            return None;
        }
        let after = rest.as_bytes().get(digits + 1).copied()?;
        if after != b' ' && after != b'\t' {
            return None;
        }
        digits + 1
    };
    let after_marker = rest.get(marker_len..)?;
    let content = after_marker.trim_start_matches([' ', '\t']);
    let consumed = after_marker.len() - content.len();
    if consumed == 0 || consumed > 4 {
        return None;
    }
    parse_atx_heading(content)
}

/// 解析 ATX 标题并剥离可选闭合 `#` 与行内标记；超过 3 个缩进或 `#` 后无空白均不算标题。
fn parse_atx_heading(line: &str) -> Option<(u8, String)> {
    let leading_spaces = line.bytes().take_while(|byte| *byte == b' ').count();
    if leading_spaces > 3 {
        return None;
    }
    let rest = &line[leading_spaces..];
    let hashes = rest.bytes().take_while(|byte| *byte == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let after = &rest[hashes..];
    if let Some(first) = after.chars().next()
        && !first.is_whitespace()
    {
        return None;
    }
    let content = after.trim();
    let trimmed_end = content.trim_end();
    let trailing_hashes = trimmed_end
        .bytes()
        .rev()
        .take_while(|byte| *byte == b'#')
        .count();
    let content = if trailing_hashes > 0 {
        let without_hashes = &trimmed_end[..trimmed_end.len() - trailing_hashes];
        if without_hashes.is_empty()
            || without_hashes
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace)
        {
            without_hashes.trim_end()
        } else {
            content
        }
    } else {
        content
    };
    let content = strip_heading_attributes(content);
    Some((hashes as u8, strip_inline_markdown_plain(content)))
}

/// 去掉行尾 GMark/CommonMark 标题属性块（如 `{#id .class key=value}`），避免属性值污染可见标题锚点。
fn strip_heading_attributes(content: &str) -> &str {
    let trimmed = content.trim_end();
    if !trimmed.ends_with('}') {
        return trimmed;
    }
    let Some(open) = trimmed.rfind('{') else {
        return trimmed;
    };
    if open == 0
        || !trimmed[..open]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace)
    {
        return trimmed;
    }
    let attribute_body = &trimmed[open + 1..trimmed.len() - 1];
    if attribute_body.trim().is_empty()
        || !attribute_body
            .split_whitespace()
            .all(|token| token.starts_with('#') || token.starts_with('.') || token.contains('='))
    {
        return trimmed;
    }
    trimmed[..open].trim_end()
}

/// 识别 Setext 下划线 `===` / `---`，最多允许 3 个前导空格与尾随空白。
fn parse_setext_underline(line: &str) -> Option<u8> {
    let leading_spaces = line.bytes().take_while(|byte| *byte == b' ').count();
    if leading_spaces > 3 {
        return None;
    }
    let trimmed = line[leading_spaces..].trim_end();
    let mut chars = trimmed.chars();
    let marker = chars.next()?;
    if !matches!(marker, '=' | '-') {
        return None;
    }
    if !chars.all(|candidate| candidate == marker) {
        return None;
    }
    Some(if marker == '=' { 1 } else { 2 })
}

/// 判断当前行是否可能作为 Setext 标题正文，排除空白、引用、列表、表格与围栏起始行。
fn can_be_setext_paragraph(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with('>')
        || trimmed.starts_with('|')
        || trimmed.starts_with("```")
        || trimmed.starts_with("~~~")
    {
        return false;
    }
    let stripped = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "));
    if stripped.is_some() {
        return false;
    }
    let digit_len = trimmed
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digit_len > 0 && matches!(trimmed.as_bytes().get(digit_len), Some(b'.' | b')')) {
        return false;
    }
    true
}

/// 识别 CommonMark 围栏起始行，记录围栏字符与长度以跳过代码中的伪标题。
fn parse_opening_fence(line: &str) -> Option<Fence> {
    let leading_spaces = line.bytes().take_while(|byte| *byte == b' ').count();
    if leading_spaces > 3 {
        return None;
    }
    let rest = &line[leading_spaces..];
    let marker = rest.chars().next()?;
    if !matches!(marker, '`' | '~') {
        return None;
    }
    let len = rest
        .chars()
        .take_while(|candidate| *candidate == marker)
        .count();
    if len < 3 {
        return None;
    }
    if marker == '`' && rest[marker.len_utf8() * len..].contains('`') {
        return None;
    }
    Some(Fence { marker, len })
}

/// 仅允许同字符且长度不少于起始围栏的闭合行，阻止代码内标题泄漏到补全候选。
fn is_closing_fence(line: &str, fence: Fence) -> bool {
    let leading_spaces = line.bytes().take_while(|byte| *byte == b' ').count();
    if leading_spaces > 3 {
        return false;
    }
    let trimmed = line[leading_spaces..].trim_end();
    let len = trimmed
        .chars()
        .take_while(|candidate| *candidate == fence.marker)
        .count();
    len >= fence.len
        && trimmed[..fence.marker.len_utf8() * len]
            .chars()
            .all(|candidate| candidate == fence.marker)
        && trimmed[fence.marker.len_utf8() * len..].trim().is_empty()
}

/// 轻量剥离标题行内标记，保留可见文字和链接标签，使 `slugify` 尽量贴近编辑器可见标题。
fn strip_inline_markdown_plain(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut index = 0usize;
    while index < input.len() {
        let Some(ch) = input[index..].chars().next() else {
            break;
        };
        if ch == '\\' {
            let slash_end = index + ch.len_utf8();
            if let Some(next) = input[slash_end..].chars().next() {
                if next.is_ascii_punctuation() {
                    output.push(next);
                    index = slash_end + next.len_utf8();
                    continue;
                }
                output.push(ch);
                index = slash_end;
                continue;
            }
            index = slash_end;
            continue;
        }
        if ch == '`' {
            let run = input[index..]
                .chars()
                .take_while(|candidate| *candidate == '`')
                .count();
            let content_start = index + run;
            if let Some(relative_close) = input[content_start..].find(&"`".repeat(run)) {
                let content_end = content_start + relative_close;
                let mut content = &input[content_start..content_end];
                if content.starts_with(' ') && content.ends_with(' ') && content.chars().count() > 1
                {
                    content = &content[1..content.len() - 1];
                }
                output.push_str(content);
                index = content_end + run;
                continue;
            }
            index = content_start;
            continue;
        }
        if ch == '!'
            && input[index + 1..].starts_with('[')
            && let Some(link) = find_inline_link_parts(input, index + 1)
        {
            output.push_str(&strip_inline_markdown_plain(
                &input[link.label_start..link.label_end],
            ));
            index = link.end;
            continue;
        }
        if ch == '['
            && let Some(link) = find_inline_link_parts(input, index)
        {
            output.push_str(&strip_inline_markdown_plain(
                &input[link.label_start..link.label_end],
            ));
            index = link.end;
            continue;
        }
        if ch == '<'
            && let Some(relative_close) = input[index + 1..].find('>')
        {
            let close = index + 1 + relative_close;
            let inner = &input[index + 1..close];
            if inner.contains("://") || inner.contains('@') || inner.starts_with("mailto:") {
                output.push_str(inner);
            }
            index = close + 1;
            continue;
        }
        if matches!(ch, '*' | '~' | '=') {
            index += ch.len_utf8();
            continue;
        }
        if ch == '_' {
            let previous = output.chars().next_back();
            let next = input[index + 1..].chars().next();
            if previous.is_some_and(|candidate| candidate.is_alphanumeric())
                && next.is_some_and(|candidate| candidate.is_alphanumeric())
            {
                output.push('_');
            }
            index += 1;
            continue;
        }
        output.push(ch);
        index += ch.len_utf8();
    }
    output.trim().to_owned()
}

struct LinkParts {
    label_start: usize,
    label_end: usize,
    end: usize,
}

/// 从 `[` 起始位置定位标签与结尾（内联 `(dest)`、引用 `[ref]` 或快捷标签），用于提取可见标签文字。
fn find_inline_link_parts(input: &str, open_bracket: usize) -> Option<LinkParts> {
    let bytes = input.as_bytes();
    let mut depth = 0usize;
    let mut cursor = open_bracket + 1;
    let label_end = loop {
        let byte = *bytes.get(cursor)?;
        if byte == b'\\' {
            cursor = cursor.saturating_add(2).min(bytes.len());
            continue;
        }
        match byte {
            b'[' => depth += 1,
            b']' if depth == 0 => break cursor,
            b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        cursor += 1;
    };
    let end = match bytes.get(label_end + 1).copied() {
        Some(b'(') => {
            let mut paren_depth = 0usize;
            let mut inner = label_end + 2;
            loop {
                let byte = *bytes.get(inner)?;
                if byte == b'\\' {
                    inner = inner.saturating_add(2).min(bytes.len());
                    continue;
                }
                match byte {
                    b'(' => paren_depth += 1,
                    b')' if paren_depth == 0 => break inner + 1,
                    b')' => paren_depth = paren_depth.saturating_sub(1),
                    _ => {}
                }
                inner += 1;
            }
        }
        Some(b'[') => {
            let mut inner = label_end + 2;
            loop {
                let byte = *bytes.get(inner)?;
                if byte == b'\\' {
                    inner = inner.saturating_add(2).min(bytes.len());
                    continue;
                }
                if byte == b']' {
                    break inner + 1;
                }
                inner += 1;
            }
        }
        _ => label_end + 1,
    };
    Some(LinkParts {
        label_start: open_bracket + 1,
        label_end,
        end,
    })
}
