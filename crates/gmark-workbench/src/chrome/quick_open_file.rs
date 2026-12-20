// @author kongweiguang

//! File candidates, fuzzy filtering, and unified OpenRouter routing for Quick Open.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gmark_application::{OpenEntryPoint, OpenRouteOutcome, OpenRouter};
use gmark_document_core::{FormatId, LoadingPolicy};
use gpui::{App, SharedString, Window};

use crate::chrome::command_palette_catalog::fuzzy_match_score;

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
        let relative_path = relative.to_string_lossy().replace('\\', "/");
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
#[must_use]
pub fn filter_quick_open_candidates(candidates: &[QuickOpenCandidate], query: &str) -> Vec<usize> {
    let trimmed = query.trim();
    let mut scored = candidates
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            if trimmed.is_empty() {
                return Some((index, 0_i64));
            }
            let name_score =
                fuzzy_match_score(item.display_name.as_ref(), trimmed).map(|s| s + 2_000);
            let path_score = fuzzy_match_score(item.relative_path.as_ref(), trimmed);
            let best = match (name_score, path_score) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            }?;
            Some((index, best))
        })
        .collect::<Vec<_>>();
    scored.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    scored.truncate(MAX_QUICK_OPEN_RESULTS);
    scored.into_iter().map(|(index, _)| index).collect()
}
