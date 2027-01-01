// @author kongweiguang

//! Unit tests for `rayon`-parallelized workspace search: determinism, cancellation,
//! truncation accuracy, `.gitignore`/glob filtering, binary/oversized skip, and BOM offsets.

use std::fs;
use std::sync::atomic::AtomicBool;

use tempfile::TempDir;

use super::*;

#[test]
fn parallel_search_returns_deterministic_sorted_results_across_chunks() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    fs::create_dir_all(root.join("docs")).expect("docs dir");
    for i in 0..140 {
        fs::write(
            root.join(format!("docs/file_{i:03}.md")),
            format!("header\nneedle_{i:03} line\n"),
        )
        .expect("write doc");
    }

    let options = WorkspaceSearchOptions::default();
    let run_one =
        search_workspace_grouped(root, "needle_", &options, false, &AtomicBool::new(false))
            .expect("first search");
    let run_two =
        search_workspace_grouped(root, "needle_", &options, false, &AtomicBool::new(false))
            .expect("second search");

    assert_eq!(run_one.total_matches, 140);
    assert!(!run_one.truncated);
    assert_eq!(run_one.groups.len(), 140);
    assert_eq!(
        run_one, run_two,
        "parallel search must be strictly deterministic"
    );

    let rels: Vec<&str> = run_one
        .matches
        .iter()
        .map(|m| m.relative_path.as_str())
        .collect();
    let mut sorted = rels.clone();
    sorted.sort();
    assert_eq!(rels, sorted);
}

#[test]
fn parallel_search_truncates_accurately_and_deterministically() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    for i in 0..80 {
        let mut content = String::new();
        for line in 0..10 {
            content.push_str(&format!("hit_{i:02}_{line}\n"));
        }
        fs::write(root.join(format!("f_{i:02}.txt")), content).expect("write file");
    }

    let options = WorkspaceSearchOptions::default();
    let outcome = search_workspace_grouped(root, "hit_", &options, false, &AtomicBool::new(false))
        .expect("truncated search");
    let outcome_again =
        search_workspace_grouped(root, "hit_", &options, false, &AtomicBool::new(false))
            .expect("truncated search repeat");

    assert_eq!(outcome.total_matches, SEARCH_MAX_RESULTS);
    assert_eq!(outcome.matches.len(), SEARCH_MAX_RESULTS);
    assert!(outcome.truncated);
    assert_eq!(outcome, outcome_again);
    // First 50 files x 10 lines = 500 exact matches in order.
    assert_eq!(outcome.matches[0].relative_path, "f_00.txt");
    assert_eq!(
        outcome.matches[SEARCH_MAX_RESULTS - 1].relative_path,
        "f_49.txt"
    );

    // Exactly SEARCH_MAX_RESULTS with no extra match must report truncated == false.
    let exact_temp = TempDir::new().expect("exact temp");
    let exact_content = "exact_token\n".repeat(SEARCH_MAX_RESULTS);
    fs::write(exact_temp.path().join("exact.txt"), exact_content).expect("exact file");
    let exact_outcome = search_workspace_grouped(
        exact_temp.path(),
        "exact_token",
        &options,
        false,
        &AtomicBool::new(false),
    )
    .expect("exact search");
    assert_eq!(exact_outcome.total_matches, SEARCH_MAX_RESULTS);
    assert!(!exact_outcome.truncated);
}

#[test]
fn parallel_search_honors_cancellation_gitignore_binary_oversized_and_bom() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    fs::create_dir_all(root.join(".git")).expect(".git");
    fs::create_dir_all(root.join("ignored_dir")).expect("ignored dir");
    fs::write(root.join(".gitignore"), "ignored_dir/\n*.log\n").expect("gitignore");
    fs::write(root.join(".git/config"), "magic_token").expect("git file");
    fs::write(root.join("ignored_dir/skip.md"), "magic_token").expect("ignored dir file");
    fs::write(root.join("skip.log"), "magic_token").expect("ignored log");

    // Binary file containing NUL in first 8 KiB followed by query text.
    let mut binary = vec![0u8; 64];
    binary.extend_from_slice(b"magic_token");
    fs::write(root.join("bin.dat"), binary).expect("binary");

    // Oversized file exceeding SEARCH_MAX_FILE_BYTES.
    let big_file = root.join("huge.txt");
    let f = File::create(&big_file).expect("huge file");
    f.set_len(SEARCH_MAX_FILE_BYTES + 1).expect("set len");

    // UTF-8 BOM + CRLF file that MUST match with exact byte range.
    let bom_path = root.join("visible.md");
    fs::write(&bom_path, "\u{feff}intro\r\nhello magic_token world\r\n").expect("bom file");

    let options = WorkspaceSearchOptions::default();

    // Cancelled before start returns empty immediately.
    let cancelled = AtomicBool::new(true);
    let aborted = search_workspace_grouped(root, "magic_token", &options, true, &cancelled)
        .expect("cancelled search");
    assert!(aborted.matches.is_empty());
    assert!(!aborted.truncated);

    // Normal search finds only visible.md with exact BOM-adjusted byte_range.
    let outcome =
        search_workspace_grouped(root, "magic_token", &options, true, &AtomicBool::new(false))
            .expect("search");
    assert_eq!(outcome.total_matches, 1);
    assert!(!outcome.truncated);
    let hit = &outcome.matches[0];
    assert_eq!(hit.relative_path, "visible.md");
    assert_eq!(hit.line, 2);
    assert_eq!(hit.column, 7);
    let raw = fs::read_to_string(&bom_path).expect("read bom");
    assert_eq!(&raw[hit.byte_range.clone()], "magic_token");
    assert_eq!(&hit.preview[hit.preview_match_range.clone()], "magic_token");
}
