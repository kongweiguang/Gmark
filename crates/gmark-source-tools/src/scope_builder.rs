// @author kongweiguang

//! Bounded scope-header types, deduplication, and extraction entrypoints for Sticky Scroll.

use std::collections::BTreeMap;

use crate::brackets::{extract_markdown_scope_headers, meaningful_scope_header};
use crate::{FoldKind, FoldRange, SourceLanguage};

/// A meaningful fold header projected for Sticky Scroll.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeHeader {
    pub start_line: usize,
    pub end_line: usize,
    pub level: usize,
    pub text: String,
}

/// Lightweight scope metadata retained during extraction so deduplication happens before
/// slicing or allocating any header text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RawScopeHeader {
    pub(crate) start_line: usize,
    pub(crate) end_line: usize,
    pub(crate) level: usize,
}

/// Hard byte cap applied to materialized scope headers before trailing whitespace is trimmed.
pub(crate) const MAX_SCOPE_HEADER_BYTES: usize = 256;

/// Inserts `candidate` into `raw` keyed by `start_line`, keeping the widest span and shallowest
/// nesting level before any line text is sliced or allocated.
pub(crate) fn insert_raw_scope_header(
    raw: &mut BTreeMap<usize, RawScopeHeader>,
    candidate: RawScopeHeader,
) {
    raw.entry(candidate.start_line)
        .and_modify(|existing| {
            if candidate.end_line > existing.end_line
                || (candidate.end_line == existing.end_line && candidate.level < existing.level)
            {
                *existing = candidate;
            }
        })
        .or_insert(candidate);
}

/// Bounds materialized header text at `MAX_SCOPE_HEADER_BYTES` on a UTF-8 char boundary.
///
/// Slices before `trim_end()` so a multi-megabyte minified line is neither copied nor scanned
/// past the cap.
pub(crate) fn truncate_scope_header_text(line: &str) -> Option<String> {
    let trimmed_start = line.trim_start();
    if trimmed_start.is_empty() {
        return None;
    }
    let slice = if trimmed_start.len() <= MAX_SCOPE_HEADER_BYTES {
        trimmed_start
    } else {
        let mut end = MAX_SCOPE_HEADER_BYTES;
        while end > 0 && !trimmed_start.is_char_boundary(end) {
            end -= 1;
        }
        trimmed_start.get(..end)?
    };
    let trimmed = slice.trim_end();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Converts deduplicated raw scope metadata into `ScopeHeader` values with bounded text slices.
///
/// Materializes after `start_line` deduplication so lines shared by hundreds of nested scopes
/// are sliced and allocated at most once.
pub(crate) fn materialize_deduped_scope_headers(
    raw: BTreeMap<usize, RawScopeHeader>,
    lines: &[&str],
) -> Vec<ScopeHeader> {
    raw.into_values()
        .filter_map(|entry| {
            let text = truncate_scope_header_text(lines.get(entry.start_line)?)?;
            Some(ScopeHeader {
                start_line: entry.start_line,
                end_line: entry.end_line,
                level: entry.level,
                text,
            })
        })
        .collect()
}

/// Projects fold starts into sticky headers using legacy generic matching plus safe import filtering.
///
/// Plain-text callers retain the historical acceptance of declaration and control-flow headers;
/// new UI code should use [`extract_scope_headers_for_language`] so directives match the active language.
pub fn extract_scope_headers(source: &str, fold_regions: &[FoldRange]) -> Vec<ScopeHeader> {
    extract_scope_headers_for_language(SourceLanguage::PlainText, source, fold_regions)
}

/// Projects only meaningful source scopes into sticky headers for `language`.
///
/// Import/include/use blocks are directives rather than enclosing semantic scopes. Filtering them
/// here keeps every caller consistent, while comment, attribute, macro-invocation, and punctuation-
/// only lines remain excluded. Unknown plain text keeps legacy behavior with cross-language import
/// filtering rather than guessing a grammar.
///
/// Deduplicates raw metadata by `start_line` before slicing header text so fallback languages
/// share the same bounded allocation behavior as tree-sitter extraction.
pub fn extract_scope_headers_for_language(
    language: SourceLanguage,
    source: &str,
    fold_regions: &[FoldRange],
) -> Vec<ScopeHeader> {
    let lines = split_lines_lf(source);
    let mut raw: BTreeMap<usize, RawScopeHeader> = BTreeMap::new();
    for fold in fold_regions {
        if matches!(fold.kind, FoldKind::Comment | FoldKind::MarkdownFence)
            || fold.start_line >= lines.len()
        {
            continue;
        }
        insert_raw_scope_header(
            &mut raw,
            RawScopeHeader {
                start_line: fold.start_line,
                end_line: fold.end_line.max(fold.start_line),
                level: fold.depth,
            },
        );
    }
    // Filter after `start_line` deduplication so rejected punctuation-only lines shared by many
    // folds are scanned by `meaningful_scope_header` at most once.
    raw.retain(|&start_line, _| {
        lines
            .get(start_line)
            .is_some_and(|line| meaningful_scope_header(language, line.trim_start()))
    });
    materialize_deduped_scope_headers(raw, &lines)
}

/// Extracts semantic Sticky Scroll headers for `source`, preferring Markdown heading stacks and
/// tree-sitter declarations over generic fold regions.
pub fn extract_scope_headers_for_source(
    language: SourceLanguage,
    source: &str,
    fold_regions: &[FoldRange],
) -> Vec<ScopeHeader> {
    if language == SourceLanguage::Markdown {
        return extract_markdown_scope_headers(source);
    }
    #[cfg(feature = "code-highlight-core")]
    if let Some(grammar) = crate::language::tree_sitter_language(language) {
        let mut parser = tree_sitter::Parser::new();
        if parser.set_language(&grammar).is_ok()
            && let Some(tree) = parser.parse(source, None)
            && let Some(headers) =
                crate::scopes_tree::extract_tree_scope_headers(language, source, &tree)
        {
            return headers;
        }
    }
    extract_scope_headers_for_language(language, source, fold_regions)
}

/// Reuses an already-parsed tree-sitter tree to project semantic Sticky Scroll headers without
/// paying for a second parse.
#[cfg(feature = "code-highlight-core")]
pub(crate) fn extract_scope_headers_for_tree(
    language: SourceLanguage,
    source: &str,
    tree: &tree_sitter::Tree,
    fold_regions: &[FoldRange],
) -> Vec<ScopeHeader> {
    if language == SourceLanguage::Markdown {
        return extract_markdown_scope_headers(source);
    }
    if let Some(headers) = crate::scopes_tree::extract_tree_scope_headers(language, source, tree) {
        return headers;
    }
    extract_scope_headers_for_language(language, source, fold_regions)
}

/// Splits source lines on `\n` (stripping trailing `\r`) to match folding line indices.
pub(crate) fn split_lines_lf(source: &str) -> Vec<&str> {
    source
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

/// Sorts scope headers by start line and collapses duplicates on the same line, keeping the
/// widest span and shallowest nesting level so UI rows never reuse a duplicate GPUI ElementId.
pub fn dedup_scope_headers(headers: &mut Vec<ScopeHeader>) {
    headers.sort_by(|left, right| {
        left.start_line
            .cmp(&right.start_line)
            .then_with(|| right.end_line.cmp(&left.end_line))
            .then_with(|| left.level.cmp(&right.level))
            .then_with(|| left.text.cmp(&right.text))
    });
    headers.dedup_by(|right, left| right.start_line == left.start_line);
}
