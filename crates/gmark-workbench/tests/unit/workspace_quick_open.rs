// @author kongweiguang

//! Unit tests for cached lowercase Quick Open filtering and top-K ranking equivalence.

use std::path::Path;

use crate::chrome::command_palette_catalog::fuzzy_match_score;

use super::*;

fn sample_candidates(count: usize) -> Vec<QuickOpenCandidate> {
    (0..count)
        .map(|i| {
            let path = PathBuf::from(format!("repo/dir_{}/File_{i:03}.md", i % 5));
            QuickOpenCandidate::from_path(path, Some(Path::new("repo")))
        })
        .collect()
}

#[test]
fn empty_query_caps_at_limit_and_cached_keys_match_uncached_ranking() {
    let candidates = sample_candidates(120);
    let keys: Vec<CandidateSearchKey> = candidates
        .iter()
        .map(CandidateSearchKey::from_candidate)
        .collect();

    let empty = filter_quick_open_candidates(&candidates, "   ");
    let empty_cached = filter_quick_open_candidates_with_keys(&candidates, &keys, "");
    assert_eq!(empty.len(), MAX_QUICK_OPEN_RESULTS);
    assert_eq!(empty, (0..MAX_QUICK_OPEN_RESULTS).collect::<Vec<_>>());
    assert_eq!(empty, empty_cached);

    for query in ["File_042", "f04", "dir_3/File", "md", "nonexistent_zzz"] {
        let uncached = filter_quick_open_candidates(&candidates, query);
        let cached = filter_quick_open_candidates_with_keys(&candidates, &keys, query);
        assert_eq!(cached, uncached, "mismatch for query '{query}'");
    }
}

#[test]
fn fuzzy_match_score_lower_matches_command_palette_scoring_exactly() {
    for (haystack, query) in [
        ("README.md", "read"),
        ("docs/Guide/Intro.md", "dgi"),
        ("WorkspaceSidebarView.rs", "wsview"),
        ("alpha.txt", "beta"),
        ("CaseSensitive.MD", ""),
    ] {
        let expected = fuzzy_match_score(haystack, query);
        let actual = fuzzy_match_score_lower(&haystack.to_lowercase(), &query.to_lowercase());
        assert_eq!(actual, expected, "haystack='{haystack}', query='{query}'");
    }
}
