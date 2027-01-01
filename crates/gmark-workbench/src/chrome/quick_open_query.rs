// @author kongweiguang

//! Pure Quick Open query parsing and symbol filtering.
//!
//! Line/column targets are 1-based at the input boundary. Symbol entries retain their
//! zero-based `source_line`; conversion to navigation spots happens in the view/runtime.

use gmark_plugin_sdk::OutlineEntryContribution;

use crate::chrome::quick_open_file::{
    finish_top_scored, fuzzy_match_score_lower, lowercase_if_needed,
};

const MAX_SYMBOL_RESULTS: usize = 80;

/// A validated 1-based line and column target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineColTarget {
    pub line: usize,
    pub column: usize,
}

/// Parsed query mode; invalid `:` input remains in line mode but has no target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParsedQuickOpenQuery {
    Files {
        query: String,
        target: Option<LineColTarget>,
    },
    Line(Option<LineColTarget>),
    Symbol(String),
}

/// Active Quick Open mode shared by state, rendering, and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuickOpenMode {
    Files,
    Line(Option<LineColTarget>),
    Symbols,
}

/// Active row model used by rendering and keyboard selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuickOpenRow {
    File(usize),
    Symbol(usize),
    Line(LineColTarget),
}

/// Parses `:line[:col]`, `@symbol`, and trailing `file:line[:col]` without panicking on
/// overflow, empty fields, extra separators, or Windows drive-letter colons.
#[must_use]
pub fn parse_quick_open_query(raw: &str) -> ParsedQuickOpenQuery {
    let query = raw.trim();
    if let Some(line) = query.strip_prefix(':') {
        return ParsedQuickOpenQuery::Line(parse_line_col(line));
    }
    if let Some(symbol) = query.strip_prefix('@') {
        return ParsedQuickOpenQuery::Symbol(symbol.trim().to_owned());
    }
    let (file_query, target) = split_file_line_col(query);
    ParsedQuickOpenQuery::Files {
        query: file_query.to_owned(),
        target,
    }
}

/// Filters symbols fuzzily when queried, otherwise preserves document order for indentation.
#[must_use]
pub fn filter_symbol_entries(entries: &[OutlineEntryContribution], query: &str) -> Vec<usize> {
    let query = query.trim();
    if query.is_empty() {
        return (0..entries.len()).collect();
    }
    let query_lower = query.to_lowercase();
    let scored: Vec<(usize, i64)> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let title_lower = lowercase_if_needed(entry.title.as_ref());
            let title = title_lower.as_deref().unwrap_or(entry.title.as_ref());
            fuzzy_match_score_lower(title, &query_lower).map(|score| (index, score))
        })
        .collect();
    finish_top_scored(scored, MAX_SYMBOL_RESULTS)
}

/// Parses exactly one or two positive decimal fields; omitted columns default to one.
fn parse_line_col(raw: &str) -> Option<LineColTarget> {
    let mut fields = raw.split(':');
    let line = parse_positive(fields.next()?)?;
    let column = match (fields.next(), fields.next()) {
        (None, None) => 1,
        (Some(column), None) => parse_positive(column)?,
        _ => return None,
    };
    Some(LineColTarget { line, column })
}

/// Splits only a valid numeric suffix, leaving ordinary filenames and drive letters intact.
fn split_file_line_col(query: &str) -> (&str, Option<LineColTarget>) {
    let Some((head, last)) = query.rsplit_once(':') else {
        return (query, None);
    };
    let Some(last_number) = parse_positive(last) else {
        return (query, None);
    };
    if head.is_empty() {
        return (query, None);
    }
    if let Some((file, previous)) = head.rsplit_once(':')
        && !file.is_empty()
        && let Some(line) = parse_positive(previous)
    {
        return (
            file,
            Some(LineColTarget {
                line,
                column: last_number,
            }),
        );
    }
    (
        head,
        Some(LineColTarget {
            line: last_number,
            column: 1,
        }),
    )
}

fn parse_positive(raw: &str) -> Option<usize> {
    raw.parse::<usize>().ok().filter(|value| *value > 0)
}
