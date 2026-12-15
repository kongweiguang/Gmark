// @author kongweiguang

use super::*;

#[test]
fn merges_disjoint_changes() {
    let base = "a\n\nb\n\nc\n";
    assert_eq!(
        merge_three_way(base, "A\n\nb\n\nc\n", "a\n\nb\n\nC\n"),
        ThreeWayMergeOutcome::Merged("A\n\nb\n\nC\n".to_owned())
    );
}

#[test]
fn rejects_overlapping_and_adjacent_changes() {
    assert_eq!(
        merge_three_way("a\nb\nc\n", "X\nb\nc\n", "Y\nb\nc\n"),
        ThreeWayMergeOutcome::Conflict(ExternalConflictReason::OverlappingChanges)
    );
    assert_eq!(
        merge_three_way("a\nb\n", "X\nb\n", "a\nY\n"),
        ThreeWayMergeOutcome::Conflict(ExternalConflictReason::OverlappingChanges)
    );
}

#[test]
fn rejects_duplicate_line_ambiguity() {
    assert_eq!(
        merge_three_way("a\na\na\nb\n", "X\na\na\nb\n", "a\na\nY\nb\n"),
        ThreeWayMergeOutcome::Conflict(ExternalConflictReason::AmbiguousChanges)
    );
}

#[test]
fn rejects_oversized_input() {
    let large = "x\n".repeat(MAX_AUTO_MERGE_BYTES / 2 + 1);
    assert_eq!(
        merge_three_way("a\n", &large, "b\n"),
        ThreeWayMergeOutcome::Conflict(ExternalConflictReason::TooLarge)
    );
}

#[test]
fn diff_edits_round_trip() {
    let edits = diff_to_source_edits("a\nb\nc\n", "A\nb\nc\n").expect("edits");
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].range, 0..2);
    assert_eq!(edits[0].replacement.as_ref(), "A\n");
}

#[test]
fn merge_many_disjoint_hunks_stays_linear() {
    let mut base = String::new();
    let mut local = String::new();
    let mut disk = String::new();
    for index in 0..20_000 {
        base.push_str(&format!(
            "a{index}a\nc{index}c\nd{index}d\ne{index}e\ns{index}s\n"
        ));
        local.push_str(&format!(
            "L{index}L\nc{index}c\nd{index}d\ne{index}e\ns{index}s\n"
        ));
        disk.push_str(&format!(
            "a{index}a\nc{index}c\nd{index}d\nE{index}E\ns{index}s\n"
        ));
    }
    let started = std::time::Instant::now();
    let ThreeWayMergeOutcome::Merged(merged) = merge_three_way(&base, &local, &disk) else {
        panic!("expected disjoint hunks to merge");
    };
    assert!(
        started.elapsed() < std::time::Duration::from_secs(3),
        "hunk merge must not be quadratic: {:?}",
        started.elapsed()
    );
    assert!(merged.contains("L0L\nc0c\nd0d\nE0E\ns0s\n"));
    assert!(merged.contains("L19999L\nc19999c\nd19999d\nE19999E\ns19999s\n"));
}
