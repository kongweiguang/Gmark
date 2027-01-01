// @author kongweiguang

//! The Markdown search matching engine, secure replacement algorithm, and projection based on line/block ranges.
//!
//! Pure functions are designed in such a way that they do not rely on any specific GPUI context. Therefore, they can be reused in any mode (Live/Preview/Source/Split) as well as during unit testing.

use std::collections::HashMap;
use std::ops::Range;

use regex::{Regex, RegexBuilder};

use super::{MarkdownFindMatch, MarkdownFindOptions};

const MAX_FIND_MATCHES: usize = 50_000;
const COMPLEX_REGEX_TEXT_BYTES: usize = 16 * 1024;
const COMPLEX_REGEX_QUERY_BYTES: usize = 64;

/// Determine whether it is necessary to transfer regular expression searches to the backend. Long texts or complex patterns with multiple keywords/alternating terms should be processed by the backend with rate-limiting mechanisms.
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

/// Perform pre-synchronization validation of the regular expression syntax before distributing the data in the backend, ensuring that illegal patterns are immediately displayed with localized errors.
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

/// Execute the search in the standardized LF text `text` and return a hit collection sorted in ascending order by byte offset.
///
/// When the regular expression syntax is invalid, a clear error message is returned to prevent panic or block the rendering thread.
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

/// The found hits are projected as a list of local byte ranges for each row, along with the active index, so that `SourceLine` can consume them directly.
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

/// Replace the currently active hit, and return the fully replaced text along with the new caret byte offset.
///
/// If the current index exceeds the boundary or the hit range is not within the character boundary, return `None` without modifying the original text.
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

/// It replaces all non-overlapping matches at once, returning the complete text after the replacement, along with the number of replacements made.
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

    // When case-insensitive, the escaped Regex naturally ensures that the byte offset of Unicode uppercase and lowercase characters is strictly aligned with the original text.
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
#[path = "../../tests/unit/find_replace/matcher.rs"]
mod tests;
