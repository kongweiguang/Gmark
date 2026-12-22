// @author kongweiguang

//! 轻量、UTF-8 安全的声明式片段体展开器。

use std::fmt;
use std::ops::Range;

const SELECTION_TOKEN: &str = "SELECTION";

/// 单个声明式片段展开后的最大 UTF-8 字节预算（4 MiB），防止 `$SELECTION` 重复展开导致 OOM。
pub const MAX_SNIPPET_EXPANDED_BYTES: usize = 4 * 1024 * 1024;

/// 片段体展开结果：展开后的 UTF-8 文本与初始选区或光标字节范围。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnippetExpansion {
    pub text: String,
    pub selection: Range<usize>,
}

/// 声明式片段体展开失败原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnippetExpandError {
    /// 预计展开字节数超过上限 `max`。
    BudgetExceeded { required: usize, max: usize },
    /// 展开字节数计算发生算术溢出。
    Overflow,
}

impl fmt::Display for SnippetExpandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BudgetExceeded { required, max } => write!(
                f,
                "snippet expansion requires {required} bytes, exceeding the {max}-byte budget"
            ),
            Self::Overflow => f.write_str("snippet expansion byte-size calculation overflowed"),
        }
    }
}

impl std::error::Error for SnippetExpandError {}

enum SnippetToken<'a> {
    Literal(&'a str),
    Selection,
    FinalCaret,
    Placeholder { tabstop: usize, text: &'a str },
}

/// 返回片段正文是否包含有效 `$SELECTION` 占位符，供调用方按需读取选区文本。
#[must_use]
pub fn snippet_body_uses_selection(body: &str) -> bool {
    let mut found = false;
    let _ = for_each_snippet_token(body, |token| {
        if matches!(token, SnippetToken::Selection) {
            found = true;
        }
        Ok(())
    });
    found
}

/// 在分配输出缓冲区前以 `checked_mul`/`checked_add` 校验预算并安全展开片段正文。
///
/// 失败时零分配返回 [`SnippetExpandError`]，保证包含重复 `$SELECTION` 的片段不会触发 OOM。
pub fn try_expand_snippet_body(
    body: &str,
    selection: &str,
    max_bytes: usize,
) -> Result<SnippetExpansion, SnippetExpandError> {
    let mut fixed_bytes: usize = 0;
    let mut selection_count: usize = 0;
    for_each_snippet_token(body, |token| {
        match token {
            SnippetToken::Literal(text) | SnippetToken::Placeholder { text, .. } => {
                fixed_bytes = fixed_bytes
                    .checked_add(text.len())
                    .ok_or(SnippetExpandError::Overflow)?;
            }
            SnippetToken::Selection => {
                selection_count = selection_count
                    .checked_add(1)
                    .ok_or(SnippetExpandError::Overflow)?;
            }
            SnippetToken::FinalCaret => {}
        }
        Ok(())
    })?;

    let selection_bytes = selection_count
        .checked_mul(selection.len())
        .ok_or(SnippetExpandError::Overflow)?;
    let total_bytes = fixed_bytes
        .checked_add(selection_bytes)
        .ok_or(SnippetExpandError::Overflow)?;
    if total_bytes > max_bytes {
        return Err(SnippetExpandError::BudgetExceeded {
            required: total_bytes,
            max: max_bytes,
        });
    }

    let mut out = String::with_capacity(total_bytes);
    let mut placeholders: Vec<(usize, Range<usize>)> = Vec::new();
    let mut final_caret: Option<usize> = None;

    for_each_snippet_token(body, |token| {
        match token {
            SnippetToken::Literal(text) => out.push_str(text),
            SnippetToken::Selection => out.push_str(selection),
            SnippetToken::FinalCaret => {
                if final_caret.is_none() {
                    final_caret = Some(out.len());
                }
            }
            SnippetToken::Placeholder { tabstop, text } => {
                let start = out.len();
                out.push_str(text);
                placeholders.push((tabstop, start..out.len()));
            }
        }
        Ok(())
    })?;

    let range = select_initial_range(&placeholders, final_caret, out.len());
    Ok(SnippetExpansion {
        text: out,
        selection: range,
    })
}

/// 展开片段正文并返回 `(展开后的文本, 初始选区或光标字节范围)`。
///
/// 支持的 v1 语法：
/// - `$$` -> 字面量 `$`
/// - `$SELECTION` -> 替换为 `selection`（后面紧跟 ASCII 字母/数字/`_` 时视为普通文本）
/// - `${N:placeholder}` -> 插入 `placeholder` 并记录 tabstop `N`（`N` 为 ASCII 数字）
/// - `$0` -> 在无 `${N:placeholder}` 时作为最终零长度光标位置
///
/// 所有切片边界均基于 ASCII 定界符计算，确保包含中文与 Emoji 时返回合法 UTF-8 字符边界。
/// 若展开结果超过 [`MAX_SNIPPET_EXPANDED_BYTES`]，则降级为忽略 `$SELECTION`（仍超限则返回空文本），
/// 避免向后兼容入口触发无界分配或 panic；需要明确失败语义时请调用 [`try_expand_snippet_body`]。
#[must_use]
pub fn expand_snippet_body(body: &str, selection: &str) -> (String, Range<usize>) {
    if let Ok(expanded) = try_expand_snippet_body(body, selection, MAX_SNIPPET_EXPANDED_BYTES) {
        return (expanded.text, expanded.selection);
    }
    if let Ok(expanded) = try_expand_snippet_body(body, "", MAX_SNIPPET_EXPANDED_BYTES) {
        return (expanded.text, expanded.selection);
    }
    (String::new(), 0..0)
}

/// 统一词法扫描 `body`，使预算预检与实际展开共享同一套 token 边界规则。
fn for_each_snippet_token<'a>(
    body: &'a str,
    mut visitor: impl FnMut(SnippetToken<'a>) -> Result<(), SnippetExpandError>,
) -> Result<(), SnippetExpandError> {
    let bytes = body.as_bytes();
    let mut pos = 0;

    while pos < bytes.len() {
        let Some(rel_dollar) = bytes[pos..].iter().position(|&b| b == b'$') else {
            visitor(SnippetToken::Literal(&body[pos..]))?;
            break;
        };
        let dollar = pos + rel_dollar;
        if dollar > pos {
            visitor(SnippetToken::Literal(&body[pos..dollar]))?;
        }

        let rest = &bytes[dollar + 1..];
        if let Some(&next) = rest.first() {
            if next == b'$' {
                visitor(SnippetToken::Literal("$"))?;
                pos = dollar + 2;
                continue;
            }
            if next == b'0' && !matches!(rest.get(1), Some(b) if b.is_ascii_digit()) {
                visitor(SnippetToken::FinalCaret)?;
                pos = dollar + 2;
                continue;
            }
            if starts_with_selection_token(rest) {
                visitor(SnippetToken::Selection)?;
                pos = dollar + 1 + SELECTION_TOKEN.len();
                continue;
            }
            if next == b'{' {
                if let Some((tabstop, text_range_in_body, end_pos)) =
                    parse_placeholder(bytes, dollar)
                {
                    visitor(SnippetToken::Placeholder {
                        tabstop,
                        text: &body[text_range_in_body],
                    })?;
                    pos = end_pos;
                    continue;
                }
                // 畸形 `${...` 作为字面量输出并跳过 `${`，避免死循环并保留后续 token 展开。
                visitor(SnippetToken::Literal("${"))?;
                pos = dollar + 2;
                continue;
            }
        }

        visitor(SnippetToken::Literal("$"))?;
        pos = dollar + 1;
    }

    Ok(())
}

fn starts_with_selection_token(rest: &[u8]) -> bool {
    if !rest.starts_with(SELECTION_TOKEN.as_bytes()) {
        return false;
    }
    !matches!(
        rest.get(SELECTION_TOKEN.len()),
        Some(b) if b.is_ascii_alphanumeric() || *b == b'_'
    )
}

/// 解析从 `dollar` 开始的 `${N:text}`，返回 `(N, text 在原 body 中的字节范围, '}' 之后的偏移)`。
fn parse_placeholder(bytes: &[u8], dollar: usize) -> Option<(usize, Range<usize>, usize)> {
    let digits_start = dollar + 2;
    let mut cursor = digits_start;
    while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
        cursor += 1;
    }
    if cursor == digits_start || cursor >= bytes.len() || bytes[cursor] != b':' {
        return None;
    }
    let digits = std::str::from_utf8(&bytes[digits_start..cursor]).ok()?;
    let tabstop = digits.parse::<usize>().ok()?;

    let text_start = cursor + 1;
    let rel_close = bytes[text_start..].iter().position(|&b| b == b'}')?;
    let text_end = text_start + rel_close;
    Some((tabstop, text_start..text_end, text_end + 1))
}

fn select_initial_range(
    placeholders: &[(usize, Range<usize>)],
    final_caret: Option<usize>,
    end_len: usize,
) -> Range<usize> {
    if let Some((_, range)) = placeholders
        .iter()
        .filter(|(index, _)| *index > 0)
        .min_by_key(|(index, _)| *index)
    {
        return range.clone();
    }
    if let Some((_, range)) = placeholders.iter().find(|(index, _)| *index == 0) {
        return range.clone();
    }
    if let Some(caret) = final_caret {
        return caret..caret;
    }
    end_len..end_len
}
