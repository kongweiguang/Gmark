// @author kongweiguang

//! File candidates, cached lowercase fuzzy filtering, and unified OpenRouter routing for Quick Open.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gmark_application::{OpenEntryPoint, OpenRouteOutcome, OpenRouter};
use gmark_document_core::{FormatId, LoadingPolicy};
use gpui::{App, SharedString, Window};

const MAX_QUICK_OPEN_RESULTS: usize = 80;

/// Unified open callback: the host forwards `(path, entry_point)` to its only OpenRouter.
pub type QuickOpenCallback =
    Arc<dyn Fn(PathBuf, OpenEntryPoint, &mut Window, &mut App) + Send + Sync>;

/// QuickOpen file candidate description.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickOpenCandidate {
    pub path: PathBuf,
    pub relative_path: SharedString,
    pub display_name: SharedString,
    pub format_id: Option<FormatId>,
}

/// Pre-lowercased optional keys cached once per Quick Open session to avoid
/// allocating two lowercased `String`s per candidate on every keystroke.
#[derive(Clone, Debug, Default)]
pub(super) struct CandidateSearchKey {
    display_name_lower: Option<String>,
    relative_path_lower: Option<String>,
}

impl CandidateSearchKey {
    /// Captures a lowercased copy only when the original string contains uppercase chars.
    pub(super) fn from_candidate(candidate: &QuickOpenCandidate) -> Self {
        Self {
            display_name_lower: lowercase_if_needed(candidate.display_name.as_ref()),
            relative_path_lower: lowercase_if_needed(candidate.relative_path.as_ref()),
        }
    }

    fn display_name<'a>(&'a self, candidate: &'a QuickOpenCandidate) -> &'a str {
        self.display_name_lower
            .as_deref()
            .unwrap_or(candidate.display_name.as_ref())
    }

    fn relative_path<'a>(&'a self, candidate: &'a QuickOpenCandidate) -> &'a str {
        self.relative_path_lower
            .as_deref()
            .unwrap_or(candidate.relative_path.as_ref())
    }
}

impl QuickOpenCandidate {
    /// Builds a candidate with a normalized workspace-relative display path.
    #[must_use]
    pub fn from_path(path: PathBuf, workspace_root: Option<&Path>) -> Self {
        let display_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let relative = workspace_root
            .and_then(|root| path.strip_prefix(root).ok())
            .unwrap_or(path.as_path());
        let relative_lossy = relative.to_string_lossy();
        let relative_path = if relative_lossy.contains('\\') {
            relative_lossy.replace('\\', "/")
        } else {
            relative_lossy.into_owned()
        };
        Self {
            path,
            relative_path: relative_path.into(),
            display_name: display_name.into(),
            format_id: None,
        }
    }
}

/// Routes a Quick Open file through the host's unified OpenRouter.
#[must_use]
pub fn route_quick_open_file(
    router: &OpenRouter,
    path: &Path,
    policy: LoadingPolicy,
) -> OpenRouteOutcome {
    router.prepare_open_for(OpenEntryPoint::WorkspaceTree, path, policy)
}

/// Fuzzy-filters files, weighting filename matches above path matches.
///
/// Computes `query_lower` once, short-circuits empty queries in O(min(N, K)), and uses
/// partial selection (`select_nth_unstable_by`) before sorting only the top results.
#[must_use]
pub fn filter_quick_open_candidates(candidates: &[QuickOpenCandidate], query: &str) -> Vec<usize> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return (0..candidates.len().min(MAX_QUICK_OPEN_RESULTS)).collect();
    }
    let query_lower = trimmed.to_lowercase();
    let scored = candidates
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let name_lower = lowercase_if_needed(item.display_name.as_ref());
            let path_lower = lowercase_if_needed(item.relative_path.as_ref());
            let name = name_lower.as_deref().unwrap_or(item.display_name.as_ref());
            let path = path_lower.as_deref().unwrap_or(item.relative_path.as_ref());
            score_candidate_lower(name, path, &query_lower).map(|score| (index, score))
        })
        .collect::<Vec<_>>();
    finish_top_scored(scored, MAX_QUICK_OPEN_RESULTS)
}

/// Filters candidates using pre-lowercased session keys with zero per-candidate heap allocations.
pub(super) fn filter_quick_open_candidates_with_keys(
    candidates: &[QuickOpenCandidate],
    keys: &[CandidateSearchKey],
    query: &str,
) -> Vec<usize> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return (0..candidates.len().min(MAX_QUICK_OPEN_RESULTS)).collect();
    }
    let query_lower = trimmed.to_lowercase();
    let scored = candidates
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let (name, path) = if let Some(key) = keys.get(index) {
                (key.display_name(item), key.relative_path(item))
            } else {
                (item.display_name.as_ref(), item.relative_path.as_ref())
            };
            score_candidate_lower(name, path, &query_lower).map(|score| (index, score))
        })
        .collect::<Vec<_>>();
    finish_top_scored(scored, MAX_QUICK_OPEN_RESULTS)
}

fn score_candidate_lower(name_lower: &str, path_lower: &str, query_lower: &str) -> Option<i64> {
    let name_score = fuzzy_match_score_lower(name_lower, query_lower).map(|s| s + 2_000);
    let path_score = fuzzy_match_score_lower(path_lower, query_lower);
    match (name_score, path_score) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

/// Same ranking formula as `command_palette_catalog::fuzzy_match_score`, operating on
/// pre-lowercased strings so interactive filtering allocates zero times per candidate.
pub(super) fn fuzzy_match_score_lower(haystack_lower: &str, query_lower: &str) -> Option<i64> {
    if query_lower.is_empty() {
        return Some(0);
    }
    let len_penalty = i64::try_from(haystack_lower.len()).unwrap_or(i64::MAX / 4);
    if haystack_lower.starts_with(query_lower) {
        return Some(10_000 - len_penalty);
    }
    if let Some(pos) = haystack_lower.find(query_lower) {
        let pos_penalty = i64::try_from(pos).unwrap_or(i64::MAX / 4);
        return Some(7_500 - pos_penalty - len_penalty);
    }
    let mut wanted_iter = query_lower.chars();
    let mut wanted = wanted_iter.next()?;
    let mut score = 0_i64;
    let mut previous = None;
    for (index, ch) in haystack_lower.chars().enumerate() {
        if ch != wanted {
            continue;
        }
        score += 100;
        if previous == Some(index.saturating_sub(1)) {
            score += 60;
        }
        previous = Some(index);
        if let Some(next) = wanted_iter.next() {
            wanted = next;
        } else {
            return Some(score - len_penalty);
        }
    }
    None
}

/// Selects and orders the top `limit` entries in O(N + limit log limit) with identical tie-breaking.
pub(super) fn finish_top_scored(mut scored: Vec<(usize, i64)>, limit: usize) -> Vec<usize> {
    if scored.len() > limit {
        scored.select_nth_unstable_by(limit, |left, right| {
            right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0))
        });
        scored.truncate(limit);
    }
    scored.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    scored.into_iter().map(|(index, _)| index).collect()
}

pub(super) fn lowercase_if_needed(text: &str) -> Option<String> {
    text.chars()
        .any(char::is_uppercase)
        .then(|| text.to_lowercase())
}

#[cfg(test)]
#[path = "../../tests/unit/workspace_quick_open.rs"]
mod tests;
