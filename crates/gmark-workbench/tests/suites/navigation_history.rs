// @author kongweiguang

//! Pure-domain tests for edit-aware navigation history and bounded back/forward travel.

use std::path::{Path, PathBuf};

use gmark_workbench::{
    MAX_NAVIGATION_SPOTS, NAVIGATION_FAR_LINES, NavigationHistory, NavigationSpot,
};

fn spot(path: &str, line: usize) -> NavigationSpot {
    NavigationSpot {
        path: Some(PathBuf::from(path)),
        line,
        column: 0,
    }
}

#[test]
fn initial_small_motion_and_far_or_cross_file_jumps_have_distinct_semantics() {
    assert_eq!(
        NavigationHistory::MAX_NAVIGATION_SPOTS,
        MAX_NAVIGATION_SPOTS
    );
    assert_eq!(
        NavigationHistory::NAVIGATION_FAR_LINES,
        NAVIGATION_FAR_LINES
    );
    let mut history = NavigationHistory::new();
    assert!(history.current().is_none());
    assert!(!history.can_go_back());
    assert!(!history.can_go_forward());

    history.observe(spot("a.rs", 0), 1, false);
    assert_eq!(history.current(), Some(&spot("a.rs", 0)));
    assert_eq!(history.len(), 1);

    history.observe(spot("a.rs", NAVIGATION_FAR_LINES - 1), 1, false);
    assert_eq!(history.len(), 1, "small motion updates in place");
    assert_eq!(
        history.current().map(|spot| spot.line),
        Some(NAVIGATION_FAR_LINES - 1)
    );
    assert!(!history.can_go_back());

    history.observe(spot("a.rs", NAVIGATION_FAR_LINES * 2), 1, false);
    assert_eq!(history.len(), 2, "a far jump pushes an entry");
    assert!(history.can_go_back());
    assert_eq!(
        history.go_back(),
        Some(spot("a.rs", NAVIGATION_FAR_LINES - 1)),
        "back returns to the last actual small-motion position"
    );
    assert_eq!(
        history.go_forward(),
        Some(spot("a.rs", NAVIGATION_FAR_LINES * 2))
    );

    history.observe(spot("b.rs", 0), 1, false);
    assert_eq!(history.len(), 3, "a file change pushes an entry");
    assert_eq!(history.current(), Some(&spot("b.rs", 0)));
}

#[test]
fn exactly_ten_lines_is_a_jump_while_nine_lines_is_coalesced() {
    let mut history = NavigationHistory::new();
    history.observe(spot("a.rs", 0), 1, false);
    history.observe(spot("a.rs", 9), 1, false);
    assert_eq!(history.len(), 1);
    history.observe(spot("a.rs", 19), 1, false);
    assert_eq!(history.len(), 2, "the threshold is inclusive");
    assert_eq!(history.go_back(), Some(spot("a.rs", 9)));
}

#[test]
fn edit_revision_changes_update_in_place_but_forced_jumps_do_not() {
    let mut history = NavigationHistory::new();
    history.observe(spot("a.rs", 2), 10, false);
    history.observe(spot("a.rs", 30), 11, false);
    assert_eq!(history.len(), 1, "edit-induced motion is coalesced");
    assert_eq!(history.current().map(|spot| spot.line), Some(30));

    history.observe(spot("a.rs", 31), 11, false);
    assert_eq!(history.len(), 1, "small motion remains in place");
    history.record_jump(spot("a.rs", 31));
    assert_eq!(
        history.len(),
        1,
        "identical forced spots are not duplicated"
    );
    history.record_jump(spot("a.rs", 50));
    assert_eq!(history.len(), 2, "a distinct forced jump is retained");
}

#[test]
fn new_jump_truncates_forward_entries_and_capacity_drops_oldest() {
    let mut history = NavigationHistory::new();
    history.record_jump(spot("a.rs", 0));
    history.record_jump(spot("a.rs", 20));
    history.record_jump(spot("b.rs", 0));
    assert_eq!(history.go_back(), Some(spot("a.rs", 20)));
    assert_eq!(history.go_back(), Some(spot("a.rs", 0)));
    assert_eq!(history.go_forward(), Some(spot("a.rs", 20)));
    history.record_jump(spot("c.rs", 0));
    assert!(
        !history.can_go_forward(),
        "new jump truncates forward history"
    );
    assert_eq!(history.go_back(), Some(spot("a.rs", 20)));

    let mut bounded = NavigationHistory::new();
    for line in 0..(MAX_NAVIGATION_SPOTS + 10) {
        bounded.record_jump(spot("many.rs", line));
    }
    assert_eq!(bounded.len(), MAX_NAVIGATION_SPOTS);
    assert_eq!(
        bounded.current().map(|spot| spot.line),
        Some(MAX_NAVIGATION_SPOTS + 9)
    );
    let mut lines = Vec::new();
    while let Some(previous) = bounded.go_back() {
        lines.push(previous.line);
    }
    assert_eq!(lines.len(), MAX_NAVIGATION_SPOTS - 1);
    assert_eq!(lines.last(), Some(&10));
    assert!(!bounded.can_go_back());
}

#[test]
fn relocate_updates_files_and_directory_descendants_and_clear_resets_everything() {
    let mut history = NavigationHistory::new();
    history.observe(spot("workspace/src/old.rs", 4), 7, false);
    history.record_jump(spot("workspace/src/nested/new.rs", 8));
    history.record_jump(spot("workspace/other.rs", 1));
    history.relocate(Path::new("workspace/src"), Path::new("workspace/lib"));

    assert_eq!(
        history.spots()[0].path.as_deref(),
        Some(Path::new("workspace/lib/old.rs"))
    );
    assert_eq!(
        history.spots()[1].path.as_deref(),
        Some(Path::new("workspace/lib/nested/new.rs"))
    );
    assert_eq!(
        history.spots()[2].path.as_deref(),
        Some(Path::new("workspace/other.rs"))
    );
    history.relocate(
        Path::new("workspace/other.rs"),
        Path::new("workspace/renamed.rs"),
    );
    assert_eq!(
        history.current().and_then(|spot| spot.path.as_deref()),
        Some(Path::new("workspace/renamed.rs"))
    );

    history.clear();
    assert!(history.is_empty());
    assert!(history.current().is_none());
    assert!(!history.can_go_back());
    assert!(!history.can_go_forward());
    history.observe(spot("fresh.rs", 0), 1, false);
    assert_eq!(history.len(), 1, "clear also resets revision tracking");
}

/// Forced pointer checkpoints remain distinct below the keyboard-motion threshold, and a
/// repeated click at the current spot cannot erase the available forward branch.
#[test]
fn forced_click_pairs_are_distinct_and_duplicate_clicks_preserve_forward_history() {
    let a = NavigationSpot {
        path: Some(PathBuf::from("a.rs")),
        line: 2,
        column: 4,
    };
    let b = NavigationSpot {
        path: Some(PathBuf::from("a.rs")),
        line: 5,
        column: 2,
    };
    let mut history = NavigationHistory::new();
    history.record_jump(a.clone());
    history.record_jump(b.clone());
    assert_eq!(history.len(), 2, "nearby forced clicks are distinct");
    assert_eq!(history.go_back(), Some(a.clone()));
    assert_eq!(history.go_forward(), Some(b.clone()));

    assert_eq!(history.go_back(), Some(a.clone()));
    history.record_jump(a.clone());
    assert_eq!(history.len(), 2, "the same click target is not duplicated");
    assert!(
        history.can_go_forward(),
        "a duplicate click must not truncate the forward branch"
    );
    assert_eq!(history.go_forward(), Some(b));
}
