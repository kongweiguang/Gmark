// @author kongweiguang

//! Compiled matcher and preview-highlight slicer shared by workspace full-text search and cross-file replace.
//!
//! Matching (case sensitivity, whole word, regex) is uniformly performed through `regex::RegexBuilder`, keeping UTF-8 byte ranges 1:1 aligned with the original text,
//! and completely avoiding byte/character offset drift caused by `to_lowercase()` under Unicode case folding.

use std::ops::Range;

use regex::{Regex, RegexBuilder};

use super::search::WorkspaceSearchOptions;

/// Binary file sniffing window size (a NUL byte within the first 8 KiB means the file is treated as binary and skipped).
pub(super) const BINARY_SNIFF_BYTES: usize = 8 * 1024;
/// Regex compilation size limit, preventing malicious or pathological expressions from exhausting memory.
const SEARCH_REGEX_SIZE_LIMIT: usize = 4 * 1024 * 1024;
const PREVIEW_MAX_COLS: usize = 140;
const PREVIEW_CONTEXT_BEFORE_COLS: usize = 10;
const PREVIEW_MAX_LEAD_COLS: usize = 14;

/// Compiled matcher shared by search and cross-file replace, guaranteeing strictly consistent case, whole-word, and regex semantics.
pub(super) struct CompiledSearchMatcher {
    regex: Regex,
    use_captures: bool,
    post_whole_word: bool,
}

impl CompiledSearchMatcher {
    /// Compiles the matcher according to the search options; returns a readable error message on regex syntax errors.
    pub(super) fn compile(query: &str, options: &WorkspaceSearchOptions) -> Result<Self, String> {
        if query.is_empty() {
            return Err("search query must not be empty".to_owned());
        }
        if options.regex {
            let pattern = if options.whole_word {
                format!(r"\b(?:{query})\b")
            } else {
                query.to_owned()
            };
            let regex = RegexBuilder::new(&pattern)
                .case_insensitive(!options.case_sensitive)
                .multi_line(true)
                .crlf(true)
                .size_limit(SEARCH_REGEX_SIZE_LIMIT)
                .build()
                .map_err(|err| err.to_string())?;
            Ok(Self {
                regex,
                use_captures: true,
                post_whole_word: false,
            })
        } else {
            let escaped = regex::escape(query);
            let regex = RegexBuilder::new(&escaped)
                .case_insensitive(!options.case_sensitive)
                .size_limit(SEARCH_REGEX_SIZE_LIMIT)
                .build()
                .map_err(|err| err.to_string())?;
            Ok(Self {
                regex,
                use_captures: false,
                post_whole_word: options.whole_word,
            })
        }
    }

    /// Streams a count of all non-empty hits in UTF-8 text, avoiding pre-allocation of large `Range` vectors and staying consistent with the replace count.
    pub(super) fn count_matches(&self, text: &str) -> usize {
        let mut count = 0usize;
        let mut cursor = 0usize;
        while cursor <= text.len() {
            let Some(hit) = self.regex.find_at(text, cursor) else {
                break;
            };
            let start = hit.start();
            let end = hit.end();
            if start == end {
                cursor = next_char_boundary(text, start);
                continue;
            }
            if self.post_whole_word && !is_whole_word_match(text, start, end) {
                cursor = next_char_boundary(text, start);
                continue;
            }
            count = count.saturating_add(1);
            cursor = end;
        }
        count
    }

    /// Finds all non-empty hit byte ranges in UTF-8 text (bounded by `max_matches`).
    pub(super) fn find_ranges(&self, text: &str, max_matches: usize) -> Vec<Range<usize>> {
        let mut ranges = Vec::new();
        let mut cursor = 0usize;
        while cursor <= text.len() && ranges.len() < max_matches {
            let Some(hit) = self.regex.find_at(text, cursor) else {
                break;
            };
            let start = hit.start();
            let end = hit.end();
            if start == end {
                cursor = next_char_boundary(text, start);
                continue;
            }
            if self.post_whole_word && !is_whole_word_match(text, start, end) {
                cursor = next_char_boundary(text, start);
                continue;
            }
            ranges.push(start..end);
            cursor = end;
        }
        ranges
    }

    /// Performs a full replacement over the text, supporting regex capture group expansion (`$1`, `$0`, etc.) and CRLF line-ending preservation.
    pub(super) fn replace_all(
        &self,
        text: &str,
        replacement: &str,
        uses_crlf: bool,
    ) -> (String, usize) {
        let mut out = String::with_capacity(text.len());
        let mut last_written = 0usize;
        let mut cursor = 0usize;
        let mut count = 0usize;

        while cursor <= text.len() {
            if self.use_captures {
                let Some(caps) = self.regex.captures_at(text, cursor) else {
                    break;
                };
                let Some(whole) = caps.get(0) else {
                    break;
                };
                let start = whole.start();
                let end = whole.end();
                if start == end {
                    cursor = next_char_boundary(text, start);
                    continue;
                }
                out.push_str(&text[last_written..start]);
                let mut expanded = String::new();
                caps.expand(replacement, &mut expanded);
                push_with_line_ending(&mut out, &expanded, uses_crlf);
                last_written = end;
                cursor = end;
                count += 1;
            } else {
                let Some(hit) = self.regex.find_at(text, cursor) else {
                    break;
                };
                let start = hit.start();
                let end = hit.end();
                if start == end {
                    cursor = next_char_boundary(text, start);
                    continue;
                }
                if self.post_whole_word && !is_whole_word_match(text, start, end) {
                    cursor = next_char_boundary(text, start);
                    continue;
                }
                out.push_str(&text[last_written..start]);
                push_with_line_ending(&mut out, replacement, uses_crlf);
                last_written = end;
                cursor = end;
                count += 1;
            }
        }
        out.push_str(&text[last_written..]);
        (out, count)
    }
}

/// Sniffs the first 8 KiB of a byte stream for NUL bytes to quickly skip binary files.
pub(super) fn is_likely_binary(bytes: &[u8]) -> bool {
    let sniff_len = bytes.len().min(BINARY_SNIFF_BYTES);
    bytes[..sniff_len].contains(&0)
}

/// Builds a compact preview string centered on the hit range (CJK characters count as double-width columns), ensuring the hit word is always visible in a narrow sidebar and the UTF-8 highlight range stays strictly aligned.
pub(super) fn build_preview(
    line: &str,
    match_start: usize,
    match_end: usize,
) -> (String, Range<usize>) {
    let safe_start = clamp_to_char_boundary(line, match_start);
    let safe_end = clamp_to_char_boundary(line, match_end.max(safe_start));
    let trim_start = (line.len() - line.trim_start().len()).min(safe_start);
    let raw_end = line.trim_end().len().max(safe_end);
    let base = &line[trim_start..raw_end];
    let rel_start = safe_start.saturating_sub(trim_start);
    let rel_end = safe_end.saturating_sub(trim_start);

    if display_columns(base) <= PREVIEW_MAX_COLS
        && display_columns(&base[..rel_start]) <= PREVIEW_MAX_LEAD_COLS
    {
        return (base.to_owned(), rel_start..rel_end);
    }

    let win_start = col_offset_back(base, rel_start, PREVIEW_CONTEXT_BEFORE_COLS);
    let win_end = col_offset_forward(base, win_start, PREVIEW_MAX_COLS);
    let mut preview = String::with_capacity(PREVIEW_MAX_COLS + 8);
    let prefix_len = if win_start > 0 {
        preview.push_str("...");
        3
    } else {
        0
    };
    preview.push_str(&base[win_start..win_end]);
    if win_end < base.len() {
        preview.push_str("...");
    }
    let hl_start = prefix_len + rel_start.saturating_sub(win_start);
    let hl_end = prefix_len + rel_end.min(win_end).saturating_sub(win_start);
    let hl_start = clamp_to_char_boundary(&preview, hl_start);
    let hl_end = clamp_to_char_boundary(&preview, hl_end.max(hl_start));
    (preview, hl_start..hl_end)
}

fn char_display_width(ch: char) -> usize {
    if ch.is_ascii() {
        1
    } else if matches!(
        ch as u32,
        0x1100..=0x115F
            | 0x2E80..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x20000..=0x3FFFD
    ) {
        2
    } else {
        1
    }
}

fn display_columns(text: &str) -> usize {
    text.chars().map(char_display_width).sum()
}

fn col_offset_back(text: &str, byte_idx: usize, max_cols: usize) -> usize {
    let prefix = &text[..byte_idx];
    let mut used = 0usize;
    let mut chosen = byte_idx;
    for (idx, ch) in prefix.char_indices().rev() {
        let w = char_display_width(ch);
        if used + w > max_cols {
            break;
        }
        used += w;
        chosen = idx;
    }
    chosen
}

fn col_offset_forward(text: &str, start_byte: usize, max_cols: usize) -> usize {
    let suffix = &text[start_byte..];
    let mut used = 0usize;
    for (idx, ch) in suffix.char_indices() {
        let w = char_display_width(ch);
        if used + w > max_cols {
            return start_byte + idx;
        }
        used += w;
    }
    text.len()
}

fn clamp_to_char_boundary(text: &str, index: usize) -> usize {
    let mut i = index.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i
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

fn push_with_line_ending(out: &mut String, segment: &str, uses_crlf: bool) {
    if !uses_crlf || !segment.contains('\n') {
        out.push_str(segment);
        return;
    }
    let bytes = segment.as_bytes();
    let mut last = 0usize;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\n' && (idx == 0 || bytes[idx - 1] != b'\r') {
            out.push_str(&segment[last..idx]);
            out.push_str("\r\n");
            last = idx + 1;
        }
    }
    out.push_str(&segment[last..]);
}
