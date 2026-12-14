// @author kongweiguang

//! Markdown 查找匹配引擎、安全替换算法与按行/块范围投影。
//!
//! 纯函数设计使其不依赖 GPUI 上下文，可在任意模式（Live/Preview/Source/Split）及单元测试中复用。

use std::collections::HashMap;
use std::ops::Range;

use regex::{Regex, RegexBuilder};

use super::{MarkdownFindMatch, MarkdownFindOptions};

const MAX_FIND_MATCHES: usize = 50_000;
const COMPLEX_REGEX_TEXT_BYTES: usize = 16 * 1024;
const COMPLEX_REGEX_QUERY_BYTES: usize = 64;

/// 判断是否需要把正则检索转交后台：长文本或含多重量词/交替的复杂模式走限流后台。
#[must_use]
pub fn is_complex_regex_search(query: &str, options: MarkdownFindOptions, text_len: usize) -> bool {
    if !options.regex || query.is_empty() {
        return false;
    }
    let pattern = regex_pattern(query, options);
    text_len >= COMPLEX_REGEX_TEXT_BYTES
        || pattern.len() >= COMPLEX_REGEX_QUERY_BYTES
        || pattern.matches("*)").count() + pattern.matches("+)").count() >= 2
        || pattern.matches('|').count() >= 4
}

/// 在派发后台检索前同步校验正则语法，保证非法模式立即显示本地化错误。
pub fn validate_regex_pattern(query: &str, options: MarkdownFindOptions) -> Result<(), String> {
    if !options.regex {
        return Ok(());
    }
    build_regex(query, options).map(|_| ())
}

fn regex_pattern(query: &str, options: MarkdownFindOptions) -> String {
    if options.whole_word {
        format!(r"\b(?:{query})\b")
    } else {
        query.to_owned()
    }
}

fn build_regex(query: &str, options: MarkdownFindOptions) -> Result<Regex, String> {
    RegexBuilder::new(&regex_pattern(query, options))
        .case_insensitive(!options.case_sensitive)
        .multi_line(true)
        .size_limit(4 * 1024 * 1024)
        .build()
        .map_err(|err| err.to_string())
}

/// 在规范 LF 文本 `text` 中执行查找并返回按字节偏移升序排列的命中集合。
///
/// 当正则语法非法时返回明确错误文本，防止 panic 或阻塞渲染线程。
pub fn compute_find_matches(
    text: &str,
    query: &str,
    options: MarkdownFindOptions,
) -> Result<Vec<MarkdownFindMatch>, String> {
    if query.is_empty() {
        return Ok(Vec::new());
    }

    let line_starts = collect_line_starts(text);
    let raw_ranges = if options.regex {
        find_regex_ranges(text, query, options)?
    } else {
        find_literal_ranges(text, query, options)
    };

    let mut matches = Vec::with_capacity(raw_ranges.len().min(MAX_FIND_MATCHES));
    for byte_range in raw_ranges.into_iter().take(MAX_FIND_MATCHES) {
        if byte_range.is_empty() {
            continue;
        }
        let line = line_starts
            .partition_point(|start| *start <= byte_range.start)
            .saturating_sub(1);
        let line_offset = line_starts.get(line).copied().unwrap_or(0);
        let next_line_offset = line_starts
            .get(line + 1)
            .copied()
            .map(|offset| offset.saturating_sub(1))
            .unwrap_or(text.len());
        let line_start = byte_range.start.saturating_sub(line_offset);
        let line_end = byte_range
            .end
            .min(next_line_offset)
            .saturating_sub(line_offset);
        matches.push(MarkdownFindMatch {
            byte_range,
            line,
            line_start,
            line_end,
        });
    }
    Ok(matches)
}

/// 将查找命中按行号投影为每行的局部字节区间列表及激活索引，供 `SourceLine` 直接消费。
#[must_use]
pub fn project_matches_to_lines(
    matches: &[MarkdownFindMatch],
    active_index: usize,
) -> HashMap<usize, (Vec<Range<usize>>, Option<usize>)> {
    let mut by_line: HashMap<usize, (Vec<Range<usize>>, Option<usize>)> = HashMap::new();
    for (idx, item) in matches.iter().enumerate() {
        if item.line_start >= item.line_end {
            continue;
        }
        let entry = by_line
            .entry(item.line)
            .or_insert_with(|| (Vec::new(), None));
        if idx == active_index {
            entry.1 = Some(entry.0.len());
        }
        entry.0.push(item.line_start..item.line_end);
    }
    by_line
}

/// 替换当前激活命中，返回替换后的完整文本及新光标字节偏移。
///
/// 若当前索引越界或命中区间不在字符边界上，返回 `None` 且不修改原文。
#[must_use]
pub fn apply_replace_single(
    text: &str,
    matches: &[MarkdownFindMatch],
    active_index: usize,
    replacement: &str,
) -> Option<(String, usize)> {
    let target = matches.get(active_index)?;
    let start = target.byte_range.start;
    let end = target.byte_range.end;
    if end > text.len() || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
        return None;
    }
    let mut updated = String::with_capacity(text.len() - (end - start) + replacement.len());
    updated.push_str(&text[..start]);
    updated.push_str(replacement);
    updated.push_str(&text[end..]);
    Some((updated, start.saturating_add(replacement.len())))
}

/// 一次性替换全部不重叠命中，返回替换后的完整文本与实际替换次数。
#[must_use]
pub fn apply_replace_all(
    text: &str,
    matches: &[MarkdownFindMatch],
    replacement: &str,
) -> Option<(String, usize)> {
    if matches.is_empty() {
        return None;
    }
    let mut updated = String::with_capacity(text.len());
    let mut cursor = 0usize;
    let mut count = 0usize;
    for item in matches {
        let start = item.byte_range.start;
        let end = item.byte_range.end;
        if start < cursor
            || end > text.len()
            || !text.is_char_boundary(start)
            || !text.is_char_boundary(end)
        {
            continue;
        }
        updated.push_str(&text[cursor..start]);
        updated.push_str(replacement);
        cursor = end;
        count += 1;
    }
    if count == 0 {
        return None;
    }
    updated.push_str(&text[cursor..]);
    Some((updated, count))
}

fn collect_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (idx, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

fn find_regex_ranges(
    text: &str,
    query: &str,
    options: MarkdownFindOptions,
) -> Result<Vec<Range<usize>>, String> {
    let regex = build_regex(query, options)?;
    Ok(regex
        .find_iter(text)
        .take(MAX_FIND_MATCHES)
        .map(|hit| hit.start()..hit.end())
        .collect())
}

fn find_literal_ranges(text: &str, query: &str, options: MarkdownFindOptions) -> Vec<Range<usize>> {
    if options.case_sensitive {
        let mut ranges = Vec::new();
        let mut cursor = 0usize;
        while cursor <= text.len() && ranges.len() < MAX_FIND_MATCHES {
            let Some(offset) = text[cursor..].find(query) else {
                break;
            };
            let start = cursor + offset;
            let end = start + query.len();
            if !options.whole_word || is_whole_word_match(text, start, end) {
                ranges.push(start..end);
            }
            cursor = end.max(next_char_boundary(text, start));
        }
        return ranges;
    }

    // 不区分大小写时走转义后的 Regex，天然保证 Unicode 大小写折叠下字节偏移严格对齐原文本。
    let escaped = regex::escape(query);
    let pattern = if options.whole_word {
        format!(r"\b{escaped}\b")
    } else {
        escaped
    };
    let Ok(regex) = RegexBuilder::new(&pattern)
        .case_insensitive(true)
        .size_limit(4 * 1024 * 1024)
        .build()
    else {
        return Vec::new();
    };
    regex
        .find_iter(text)
        .take(MAX_FIND_MATCHES)
        .map(|hit| hit.start()..hit.end())
        .collect()
}

fn is_whole_word_match(text: &str, start: usize, end: usize) -> bool {
    let left_ok = text[..start]
        .chars()
        .next_back()
        .is_none_or(|ch| !is_word_char(ch));
    let right_ok = text[end..]
        .chars()
        .next()
        .is_none_or(|ch| !is_word_char(ch));
    left_ok && right_ok
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn next_char_boundary(text: &str, index: usize) -> usize {
    if index >= text.len() {
        return text.len().saturating_add(1);
    }
    text[index..]
        .chars()
        .next()
        .map(|ch| index + ch.len_utf8())
        .unwrap_or_else(|| text.len().saturating_add(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complex_regex_requires_regex_enabled_and_limits_match() {
        let literal = MarkdownFindOptions::default();
        let regex = MarkdownFindOptions {
            regex: true,
            ..MarkdownFindOptions::default()
        };
        assert!(!is_complex_regex_search("abc", literal, 1024 * 1024));
        assert!(!is_complex_regex_search("abc", regex, 128));
        assert!(is_complex_regex_search(
            "abc",
            regex,
            COMPLEX_REGEX_TEXT_BYTES
        ));
        assert!(is_complex_regex_search(
            &"a".repeat(COMPLEX_REGEX_QUERY_BYTES),
            regex,
            16
        ));
        assert!(is_complex_regex_search("(a+)+|(b+)+|c|d", regex, 16));
    }

    #[test]
    fn invalid_regex_is_reported_synchronously_before_background_dispatch() {
        let regex = MarkdownFindOptions {
            regex: true,
            ..MarkdownFindOptions::default()
        };
        assert!(validate_regex_pattern("[unclosed", regex).is_err());
        assert!(validate_regex_pattern("abc+", regex).is_ok());
        assert!(validate_regex_pattern("[unclosed", MarkdownFindOptions::default()).is_ok());
        assert!(
            compute_find_matches("abc abc", "abc", regex)
                .expect("simple regex")
                .len()
                == 2
        );
    }
}
