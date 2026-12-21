// @author kongweiguang

//! Pure zero-LSP symbol-hit filtering and direct-versus-picker planning.

use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};

use gmark_source_tools::{SourceLanguage, filter_usage_line_matches, is_likely_definition_line};
use gpui::SharedString;

use crate::workspace::{WorkspaceSearchMatch, normalize_workspace_path};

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
    /// UTF-8 byte range of the exact matched symbol inside `preview`.
    pub match_range: Option<Range<usize>>,
    /// Compact uppercase language label displayed by the anchored picker.
    pub language_badge: SharedString,
    pub is_definition: bool,
}

/// Outcome of deterministic symbol planning, independent of GPUI and background timing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SymbolNavigationPlan {
    Direct(SymbolNavigationCandidate),
    Pick(Vec<SymbolNavigationCandidate>),
    NotFound,
}

/// Returns a compact, stable badge for a candidate's source language.
///
/// The badge is derived from the path rather than the origin language so mixed-language
/// workspaces remain readable in one picker.
#[must_use]
pub fn symbol_language_badge(path: &Path) -> SharedString {
    let language = SourceLanguage::for_path(path);
    let badge = match language {
        SourceLanguage::Rust => "RS".to_owned(),
        SourceLanguage::JavaScript | SourceLanguage::JavaScriptJsx => "JS".to_owned(),
        SourceLanguage::TypeScript | SourceLanguage::TypeScriptTsx => "TS".to_owned(),
        SourceLanguage::Json => "JSON".to_owned(),
        SourceLanguage::JsonLines => "JSONL".to_owned(),
        SourceLanguage::Markdown => "MD".to_owned(),
        SourceLanguage::Bash => "SH".to_owned(),
        SourceLanguage::C => "C".to_owned(),
        SourceLanguage::Cpp => "C++".to_owned(),
        SourceLanguage::CSharp => "CS".to_owned(),
        SourceLanguage::Css => "CSS".to_owned(),
        SourceLanguage::Go => "GO".to_owned(),
        SourceLanguage::Html => "HTML".to_owned(),
        SourceLanguage::Java => "JAVA".to_owned(),
        SourceLanguage::Php => "PHP".to_owned(),
        SourceLanguage::Python => "PY".to_owned(),
        SourceLanguage::Ruby => "RB".to_owned(),
        SourceLanguage::Yaml => "YAML".to_owned(),
        SourceLanguage::Toml => "TOML".to_owned(),
        SourceLanguage::Sql => "SQL".to_owned(),
        SourceLanguage::Lua => "LUA".to_owned(),
        SourceLanguage::Swift => "SWIFT".to_owned(),
        SourceLanguage::PowerShell => "PS".to_owned(),
        SourceLanguage::Containerfile => "DOCKER".to_owned(),
        SourceLanguage::Mermaid => "MMD".to_owned(),
        SourceLanguage::Typst => "TYP".to_owned(),
        SourceLanguage::Kotlin => "KT".to_owned(),
        SourceLanguage::Zig => "ZIG".to_owned(),
        SourceLanguage::Scala => "SCALA".to_owned(),
        SourceLanguage::Protobuf => "PROTO".to_owned(),
        SourceLanguage::GraphQL => "GQL".to_owned(),
        SourceLanguage::Diff => "DIFF".to_owned(),
        SourceLanguage::Xml => "XML".to_owned(),
        SourceLanguage::Scss => "SCSS".to_owned(),
        SourceLanguage::Vue => "VUE".to_owned(),
        SourceLanguage::Svelte => "SVELTE".to_owned(),
        SourceLanguage::Nix => "NIX".to_owned(),
        SourceLanguage::Batch => "BAT".to_owned(),
        SourceLanguage::Ini => "INI".to_owned(),
        SourceLanguage::PlainText => path
            .extension()
            .and_then(|extension| extension.to_str())
            .filter(|extension| !extension.is_empty())
            .map(str::to_ascii_uppercase)
            .unwrap_or_else(|| "TXT".to_owned()),
    };
    SharedString::from(badge)
}

/// Drops comment/string matches using the exact preview range supplied by workspace search.
/// Duplicate canonical file+line+column hits collapse before product planning.
#[must_use]
pub fn filter_symbol_candidates(
    language: SourceLanguage,
    symbol: &str,
    matches: &[WorkspaceSearchMatch],
) -> Vec<SymbolNavigationCandidate> {
    let mut seen = HashSet::new();
    matches
        .iter()
        .filter_map(|hit| {
            let ranges = filter_usage_line_matches(
                language,
                &hit.preview,
                std::slice::from_ref(&hit.preview_match_range),
            );
            let match_range = ranges.into_iter().next()?;
            let normalized_path = normalize_workspace_path(&hit.path);
            let dedup_key = candidate_dedup_key(hit, &normalized_path);
            if !seen.insert(dedup_key) {
                return None;
            }
            let (preview, match_range) = trim_preview_preserving_range(&hit.preview, match_range);
            let file_name = normalized_path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| hit.relative_path.clone());
            Some(SymbolNavigationCandidate {
                language_badge: symbol_language_badge(&normalized_path),
                path: normalized_path,
                relative_path: hit.relative_path.replace('\\', "/"),
                file_name,
                line: hit.line,
                column: hit.column,
                preview,
                match_range: Some(match_range),
                is_definition: is_likely_definition_line(language, &hit.preview, symbol),
            })
        })
        .collect()
}

/// Applies the zero-LSP definition/usage product rules to already searched workspace hits.
///
/// Exactly one likely definition jumps directly, while multiple definitions show only those
/// candidates. Definition requests with zero definitions return `NotFound`; usage requests still
/// show every filtered usage candidate.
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
        0 => SymbolNavigationPlan::NotFound,
        _ => SymbolNavigationPlan::Pick(definitions),
    }
}

/// Uses the canonical path where available, with a normalized relative-path fallback for
/// synthetic or not-yet-created hits. Windows path identity is case-insensitive.
fn candidate_dedup_key(
    hit: &WorkspaceSearchMatch,
    normalized_path: &Path,
) -> (String, usize, usize) {
    let mut path = normalized_path.to_string_lossy().replace('\\', "/");
    if path.is_empty() {
        path = hit.relative_path.replace('\\', "/");
    }
    if cfg!(windows) {
        path = path.to_lowercase();
    }
    (path, hit.line, hit.column)
}

/// Trims only whitespace outside the match, then translates the UTF-8 range into the new string.
/// This keeps the highlighted token exact even for synthetic hits with surrounding whitespace.
fn trim_preview_preserving_range(
    preview: &str,
    match_range: Range<usize>,
) -> (String, Range<usize>) {
    let leading = preview.len().saturating_sub(preview.trim_start().len());
    let trailing = preview.trim_end().len();
    let start = leading.min(match_range.start);
    let end = trailing.max(match_range.end).min(preview.len());
    let adjusted = match_range.start.saturating_sub(start)..match_range.end.saturating_sub(start);
    (preview[start..end].to_owned(), adjusted)
}

#[cfg(test)]
mod tests {
    use super::trim_preview_preserving_range;

    #[test]
    fn trimming_preserves_utf8_match_range() {
        let (preview, range) = trim_preview_preserving_range("  let target = 1;  ", 6..12);
        assert_eq!(preview, "let target = 1;");
        assert_eq!(&preview[range], "target");
    }
}
