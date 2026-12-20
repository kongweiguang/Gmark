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
/// region authoritative inside it. This covers grammars that only highlight template
/// interpolation or otherwise omit a synthetic multiline delimiter's capture.
fn merge_protected_spans(
    primary: Vec<HighlightSpan>,
    lexical: &[HighlightSpan],
) -> Vec<HighlightSpan> {
    let protected: Vec<HighlightSpan> = lexical
        .iter()
        .filter(|span| {
            matches!(
                span.class,
                crate::TokenClass::Comment | crate::TokenClass::String
            )
        })
        .cloned()
        .collect();
    let mut merged: Vec<HighlightSpan> = primary
        .into_iter()
        .filter(|candidate| {
            !protected.iter().any(|region| {
                candidate.range.start() < region.range.end()
                    && region.range.start() < candidate.range.end()
            })
        })
        .collect();
    merged.extend(protected);
    merged.sort_by_key(|span| (span.range.start(), span.range.end()));
    merged.dedup_by(|right, left| right.range == left.range && right.class == left.class);
    merged
}

fn slice_highlight(highlight: &HighlightResult, range: Range<usize>) -> HighlightResult {
    let spans = highlight
        .spans
        .iter()
        .filter_map(|span| {
            let start = usize::try_from(span.range.start()).ok()?.max(range.start);
            let end = usize::try_from(span.range.end()).ok()?.min(range.end);
            let local_start = u64::try_from(start.saturating_sub(range.start)).ok()?;
            let local_end = u64::try_from(end.saturating_sub(range.start)).ok()?;
            let range = (start < end)
                .then(|| ByteRange::new(local_start, local_end))?
                .ok()?;
            Some(HighlightSpan {
                range,
                class: span.class,
            })
        })
        .collect();
    HighlightResult {
        language: highlight.language,
        spans,
        engine: highlight.engine,
    }
}
