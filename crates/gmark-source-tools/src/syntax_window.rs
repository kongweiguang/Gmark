// @author kongweiguang

//! Bounded multiline highlight windows with explicit lexical entering state.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use crate::syntax_checkpoint::{
    LexicalLineState, advance_line_state, is_safe_window_start, leading_state_prefix,
};
use crate::{ByteRange, HighlightResult, HighlightSpan, SourceLanguage, highlight_source};

const MAX_SOURCE_SYNTAX_CONTEXT_BYTES: usize = 1024 * 1024;

/// Source rows sharing one bounded parse window. Row ranges always refer to real row bytes;
/// any synthetic continuity prefix exists only in the parse buffer before those ranges.
#[derive(Clone, Debug)]
pub struct SourceSyntaxContext {
    window: Arc<SourceSyntaxWindow>,
    row_range: Range<usize>,
}

#[derive(Debug)]
struct SourceSyntaxWindow {
    language: SourceLanguage,
    source: Arc<str>,
    highlight: HighlightResult,
    initial_state: LexicalLineState,
}

impl SourceSyntaxContext {
    /// Whether two contexts share a window and row identity.
    pub fn same_identity(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.window, &other.window) && self.row_range == other.row_range
    }

    /// Returns this row's highlights, reusing the shared parse when the row is unchanged.
    pub fn highlight(&self, current_row: &str) -> HighlightResult {
        let original_row = self
            .window
            .source
            .get(self.row_range.clone())
            .unwrap_or_default();
        if original_row == current_row {
            return slice_highlight(&self.window.highlight, self.row_range.clone());
        }

        let mut source = String::with_capacity(
            self.window
                .source
                .len()
                .saturating_sub(self.row_range.len())
                .saturating_add(current_row.len()),
        );
        source.push_str(
            self.window
                .source
                .get(..self.row_range.start)
                .unwrap_or_default(),
        );
        let row_start = source.len();
        source.push_str(current_row);
        let row_range = row_start..source.len();
        source.push_str(
            self.window
                .source
                .get(self.row_range.end..)
                .unwrap_or_default(),
        );
        let highlight =
            highlight_parse_source(self.window.language, &source, self.window.initial_state);
        slice_highlight(&highlight, row_range)
    }

    /// Highlights one row with an explicit entering lexical state.
    /// The opening delimiter is synthetic and is removed by slicing at `prefix.len()`, so a
    /// mid-comment/mid-string row starts at byte zero with no offset drift.
    pub fn highlight_with_initial_state(
        &self,
        current_row: &str,
        initial_state: LexicalLineState,
    ) -> HighlightResult {
        let prefix = leading_state_prefix(initial_state);
        let mut source = String::with_capacity(prefix.len().saturating_add(current_row.len()));
        source.push_str(&prefix);
        source.push_str(current_row);
        let row_range = prefix.len()..source.len();
        let highlight = highlight_parse_source(self.window.language, &source, initial_state);
        slice_highlight(&highlight, row_range)
    }
}

/// Backwards-compatible builder. Without prefix rows or a checkpoint, a nonzero first line is
/// safely treated as Normal; use [`build_source_syntax_contexts_with_state`] when the caller has
/// computed the entering state for a scrolled window.
pub fn build_source_syntax_contexts<'a>(
    language: SourceLanguage,
    rows: impl IntoIterator<Item = (usize, &'a str)>,
) -> BTreeMap<usize, SourceSyntaxContext> {
    build_contexts(language, rows, LexicalLineState::Normal)
}

/// Builds shared contexts with the lexical state entering the first supplied row.
/// Contiguous batches carry state across the 1 MiB split; discontinuities restart at Normal.
pub fn build_source_syntax_contexts_with_state<'a>(
    language: SourceLanguage,
    rows: impl IntoIterator<Item = (usize, &'a str)>,
    initial_state: LexicalLineState,
) -> BTreeMap<usize, SourceSyntaxContext> {
    build_contexts(language, rows, initial_state)
}

/// Builds contexts after scanning optional prefix lines. This is convenient for Resident
/// documents that do not yet have a persistent checkpoint cache.
pub fn build_source_syntax_contexts_with_prefix<'a>(
    language: SourceLanguage,
    rows: impl IntoIterator<Item = (usize, &'a str)>,
    prefix_lines: &[&str],
) -> BTreeMap<usize, SourceSyntaxContext> {
    let mut state = LexicalLineState::Normal;
    for line in prefix_lines {
        state = advance_line_state(language, state, line);
    }
    build_contexts(language, rows, state)
}

fn build_contexts<'a>(
    language: SourceLanguage,
    rows: impl IntoIterator<Item = (usize, &'a str)>,
    initial_state: LexicalLineState,
) -> BTreeMap<usize, SourceSyntaxContext> {
    let mut contexts = BTreeMap::new();
    let mut source = String::new();
    let mut ranges: Vec<(usize, Range<usize>)> = Vec::new();
    let mut previous_line = None;
    let mut state = initial_state;
    let mut batch_initial_state = initial_state;

    for (line, text) in rows {
        let is_contiguous = previous_line.is_none_or(|previous| line == previous + 1);
        if !is_contiguous {
            state = LexicalLineState::Normal;
        }
        let separator_len = usize::from(!ranges.is_empty());
        let exceeds_budget = !ranges.is_empty()
            && source
                .len()
                .saturating_add(separator_len)
                .saturating_add(text.len())
                > MAX_SOURCE_SYNTAX_CONTEXT_BYTES;
        if !is_contiguous || exceeds_budget {
            flush_context(
                language,
                &mut source,
                &mut ranges,
                &mut contexts,
                batch_initial_state,
            );
            batch_initial_state = state;
        }
        if ranges.is_empty() {
            batch_initial_state = state;
        } else {
            source.push('\n');
        }
        let start = source.len();
        source.push_str(text);
        ranges.push((line, start..source.len()));
        state = advance_line_state(language, state, text);
        previous_line = Some(line);
    }
    flush_context(
        language,
        &mut source,
        &mut ranges,
        &mut contexts,
        batch_initial_state,
    );
    contexts
}

fn flush_context(
    language: SourceLanguage,
    source: &mut String,
    ranges: &mut Vec<(usize, Range<usize>)>,
    contexts: &mut BTreeMap<usize, SourceSyntaxContext>,
    initial_state: LexicalLineState,
) {
    if ranges.is_empty() {
        return;
    }
    let prefix = leading_state_prefix(initial_state);
    let prefix_len = prefix.len();
    let mut parse_source = String::with_capacity(prefix_len.saturating_add(source.len()));
    parse_source.push_str(&prefix);
    parse_source.push_str(source.as_str());
    let shared_source = Arc::<str>::from(parse_source);
    let highlight = highlight_parse_source(language, &shared_source, initial_state);
    let window = Arc::new(SourceSyntaxWindow {
        language,
        source: shared_source,
        highlight,
        initial_state,
    });
    for (line, row_range) in ranges.drain(..) {
        let row_range = (row_range.start + prefix_len)..(row_range.end + prefix_len);
        contexts.insert(
            line,
            SourceSyntaxContext {
                window: Arc::clone(&window),
                row_range,
            },
        );
    }
    source.clear();
}

fn highlight_parse_source(
    language: SourceLanguage,
    source: &str,
    initial_state: LexicalLineState,
) -> HighlightResult {
    let primary = highlight_source(language, source);
    if is_safe_window_start(initial_state) {
        return primary;
    }
    let lexical = crate::lexical_fallback::highlight_lexical_source(language, source);
    if lexical.is_empty() {
        return primary;
    }
    if primary.spans.is_empty() {
        return HighlightResult {
            language,
            spans: lexical,
            engine: crate::HighlightEngine::LexicalFallback,
        };
    }
    HighlightResult {
        language,
        spans: merge_protected_spans(primary.spans, &lexical),
        engine: primary.engine,
    }
}

/// Keeps parser tokens outside lexical comment/string regions, while making the protected
/// region authoritative inside it. Uses an O(N + M) two-pointer sweep over sorted spans so
/// large files with thousands of comments/strings stay linear instead of quadratic.
fn merge_protected_spans(
    mut primary: Vec<HighlightSpan>,
    lexical: &[HighlightSpan],
) -> Vec<HighlightSpan> {
    let mut protected: Vec<HighlightSpan> = lexical
        .iter()
        .filter(|span| {
            matches!(
                span.class,
                crate::TokenClass::Comment | crate::TokenClass::String
            )
        })
        .cloned()
        .collect();
    if protected.is_empty() {
        return primary;
    }

    if !is_sorted_by_start(&primary) {
        primary.sort_by_key(|span| (span.range.start(), span.range.end()));
    }
    if !is_sorted_by_start(&protected) {
        protected.sort_by_key(|span| (span.range.start(), span.range.end()));
    }

    let mut merged = Vec::with_capacity(primary.len() + protected.len());
    let mut p_idx = 0usize;
    let mut prot_idx = 0usize;
    while p_idx < primary.len() || prot_idx < protected.len() {
        match (primary.get(p_idx), protected.get(prot_idx)) {
            (Some(cand), Some(region)) => {
                // 受保护区间完全在候选之前：直接输出受保护区间并推进。
                if region.range.end() <= cand.range.start() {
                    push_dedup(&mut merged, region.clone());
                    prot_idx += 1;
                } else if cand.range.end() <= region.range.start() {
                    // 候选完全在受保护区间之前，与后续受保护区间均不可能重叠。
                    push_dedup(&mut merged, cand.clone());
                    p_idx += 1;
                } else {
                    // 存在重叠：丢弃候选，保留受保护区间作为权威。
                    p_idx += 1;
                }
            }
            (Some(cand), None) => {
                push_dedup(&mut merged, cand.clone());
                p_idx += 1;
            }
            (None, Some(region)) => {
                push_dedup(&mut merged, region.clone());
                prot_idx += 1;
            }
            (None, None) => break,
        }
    }
    merged
}

fn is_sorted_by_start(spans: &[HighlightSpan]) -> bool {
    spans.windows(2).all(|pair| {
        (pair[0].range.start(), pair[0].range.end()) <= (pair[1].range.start(), pair[1].range.end())
    })
}

fn push_dedup(out: &mut Vec<HighlightSpan>, span: HighlightSpan) {
    if let Some(last) = out.last()
        && last.range == span.range
        && last.class == span.class
    {
        return;
    }
    out.push(span);
}

/// 使用二分查找将整窗高亮结果按 O(log N + K) 裁剪到单行字节区间。
fn slice_highlight(highlight: &HighlightResult, range: Range<usize>) -> HighlightResult {
    let Ok(range_start) = u64::try_from(range.start) else {
        return HighlightResult {
            language: highlight.language,
            spans: Vec::new(),
            engine: highlight.engine,
        };
    };
    let Ok(range_end) = u64::try_from(range.end) else {
        return HighlightResult {
            language: highlight.language,
            spans: Vec::new(),
            engine: highlight.engine,
        };
    };
    let first = highlight
        .spans
        .partition_point(|span| span.range.end() <= range_start);
    let mut spans = Vec::new();
    for span in &highlight.spans[first..] {
        if span.range.start() >= range_end {
            break;
        }
        let Ok(raw_start) = usize::try_from(span.range.start()) else {
            continue;
        };
        let Ok(raw_end) = usize::try_from(span.range.end()) else {
            continue;
        };
        let start = raw_start.max(range.start);
        let end = raw_end.min(range.end);
        if start >= end {
            continue;
        }
        let (Ok(local_start), Ok(local_end)) = (
            u64::try_from(start.saturating_sub(range.start)),
            u64::try_from(end.saturating_sub(range.start)),
        ) else {
            continue;
        };
        if let Ok(local_range) = ByteRange::new(local_start, local_end) {
            spans.push(HighlightSpan {
                range: local_range,
                class: span.class,
            });
        }
    }
    HighlightResult {
        language: highlight.language,
        spans,
        engine: highlight.engine,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HighlightEngine, TokenClass};

    fn span(start: u64, end: u64, class: TokenClass) -> HighlightSpan {
        HighlightSpan {
            range: ByteRange::new(start, end).expect("valid span"),
            class,
        }
    }

    #[test]
    fn merge_protected_spans_drops_overlapping_primary_and_keeps_order() {
        let primary = vec![
            span(0, 3, TokenClass::Keyword),
            span(4, 12, TokenClass::Variable),
            span(14, 16, TokenClass::Number),
            span(18, 22, TokenClass::Function),
            span(25, 30, TokenClass::Operator),
        ];
        let lexical = vec![
            span(5, 10, TokenClass::Comment),
            span(15, 20, TokenClass::String),
            span(21, 24, TokenClass::Keyword), // 非受保护类别应忽略
        ];
        let merged = merge_protected_spans(primary, &lexical);
        assert_eq!(
            merged,
            vec![
                span(0, 3, TokenClass::Keyword),
                span(5, 10, TokenClass::Comment),
                span(15, 20, TokenClass::String),
                span(25, 30, TokenClass::Operator),
            ]
        );
    }

    #[test]
    fn slice_highlight_binary_searches_and_clips_boundaries() {
        let highlight = HighlightResult {
            language: SourceLanguage::Rust,
            engine: HighlightEngine::TreeSitter,
            spans: vec![
                span(0, 4, TokenClass::Keyword),
                span(4, 10, TokenClass::Function),
                span(12, 18, TokenClass::String),
                span(20, 25, TokenClass::Comment),
            ],
        };
        let sliced = slice_highlight(&highlight, 6..15);
        assert_eq!(
            sliced.spans,
            vec![
                span(0, 4, TokenClass::Function),
                span(6, 9, TokenClass::String),
            ]
        );
        assert!(slice_highlight(&highlight, 10..12).spans.is_empty());
        assert!(slice_highlight(&highlight, 100..120).spans.is_empty());
    }
}
