// @author kongweiguang

//! Pure zero-LSP symbol-hit filtering and direct-versus-picker planning.

use std::path::PathBuf;

use gmark_source_tools::{SourceLanguage, filter_usage_line_matches, is_likely_definition_line};

use crate::workspace::WorkspaceSearchMatch;

/// The two cross-file requests emitted by source panes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolNavigationKind {
    GoToDefinition,
    FindUsages,
}

/// A lexically filtered workspace hit. Line and column remain 1-based like workspace search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolNavigationCandidate {
    pub path: PathBuf,
    pub relative_path: String,
    pub file_name: String,
    pub line: usize,
    pub column: usize,
    pub preview: String,
    pub is_definition: bool,
}

/// Outcome of deterministic symbol planning, independent of GPUI and background timing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SymbolNavigationPlan {
    Direct(SymbolNavigationCandidate),
    Pick(Vec<SymbolNavigationCandidate>),
    NotFound,
}

/// Drops comment/string matches using the exact preview range supplied by workspace search.
#[must_use]
pub fn filter_symbol_candidates(
    language: SourceLanguage,
    symbol: &str,
    matches: &[WorkspaceSearchMatch],
) -> Vec<SymbolNavigationCandidate> {
    matches
        .iter()
        .filter_map(|hit| {
            let ranges = filter_usage_line_matches(
                language,
                &hit.preview,
                std::slice::from_ref(&hit.preview_match_range),
            );
            if ranges.is_empty() {
                return None;
            }
            let file_name = hit
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| hit.relative_path.clone());
            Some(SymbolNavigationCandidate {
                path: hit.path.clone(),
                relative_path: hit.relative_path.clone(),
                file_name,
                line: hit.line,
                column: hit.column,
                preview: hit.preview.trim().to_owned(),
                is_definition: is_likely_definition_line(language, &hit.preview, symbol),
            })
        })
        .collect()
}

/// Applies the zero-LSP definition/usage product rules to already searched workspace hits.
///
/// Exactly one likely definition jumps directly. Multiple definitions show only those definition
/// candidates; zero definitions with usages shows all filtered usages instead of failing silently.
#[must_use]
pub fn plan_symbol_navigation(
    kind: SymbolNavigationKind,
    language: SourceLanguage,
    symbol: &str,
    matches: &[WorkspaceSearchMatch],
) -> SymbolNavigationPlan {
    let candidates = filter_symbol_candidates(language, symbol, matches);
    if kind == SymbolNavigationKind::FindUsages {
        return if candidates.is_empty() {
            SymbolNavigationPlan::NotFound
        } else {
            SymbolNavigationPlan::Pick(candidates)
        };
    }

    let definitions: Vec<_> = candidates
        .iter()
        .filter(|candidate| candidate.is_definition)
        .cloned()
        .collect();
    match definitions.len() {
        1 => definitions
            .into_iter()
            .next()
            .map_or(SymbolNavigationPlan::NotFound, SymbolNavigationPlan::Direct),
        0 if candidates.is_empty() => SymbolNavigationPlan::NotFound,
        0 => SymbolNavigationPlan::Pick(candidates),
        _ => SymbolNavigationPlan::Pick(definitions),
    }
}
