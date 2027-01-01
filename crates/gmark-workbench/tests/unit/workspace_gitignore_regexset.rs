// @author kongweiguang

//! Regression tests ensuring `RegexSet`-accelerated `.gitignore` & `PathFilterSet` keep exact
//! Git last-matching-rule, negation, dir-only, anchored, and nested-frame semantics.

use std::path::{Path, PathBuf};

use super::*;

/// Naive sequential reference evaluator matching the pre-`RegexSet` contract.
struct ReferenceFrame {
    base_dir: PathBuf,
    rules: Vec<(bool, bool, bool, Regex)>,
}

fn build_reference_frame(base_dir: &Path, content: &str) -> ReferenceFrame {
    let mut rules = Vec::new();
    for raw_line in content.strip_prefix('\u{feff}').unwrap_or(content).lines() {
        let line = trim_unescaped_trailing_spaces(raw_line.trim_end_matches('\r'));
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut pattern = line.as_str();
        let mut negated = false;
        if let Some(rest) = pattern.strip_prefix('!') {
            negated = true;
            pattern = rest;
        }
        if pattern.is_empty() {
            continue;
        }
        let mut dir_only = false;
        if let Some(rest) = pattern.strip_suffix('/') {
            dir_only = true;
            pattern = rest;
        }
        if pattern.is_empty() {
            continue;
        }
        let anchored = if let Some(rest) = pattern.strip_prefix('/') {
            pattern = rest;
            true
        } else {
            pattern.contains('/')
        };
        if pattern.is_empty() {
            continue;
        }
        let regex_source = format!("^{}$", glob_to_regex_body(pattern));
        if let Ok(re) = compile_glob_regex(&regex_source, pattern) {
            rules.push((negated, dir_only, anchored, re));
        }
    }
    ReferenceFrame {
        base_dir: normalize_workspace_path(base_dir),
        rules,
    }
}

fn reference_entry_ignored(frames: &[ReferenceFrame], path: &Path, is_dir: bool) -> bool {
    let Some(basename) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let mut ignored = false;
    for frame in frames {
        let Some(rel) = strip_workspace_prefix(&frame.base_dir, path) else {
            continue;
        };
        let rel_slash = rel.to_string_lossy().replace('\\', "/");
        if rel_slash.is_empty() {
            continue;
        }
        for (negated, dir_only, anchored, re) in &frame.rules {
            if *dir_only && !is_dir {
                continue;
            }
            let hit = if *anchored {
                re.is_match(&rel_slash)
            } else {
                re.is_match(basename)
            };
            if hit {
                ignored = !*negated;
            }
        }
    }
    ignored
}

#[test]
fn regexset_matches_reference_across_negation_dir_only_anchored_and_nested_frames() {
    let root = Path::new("repo");
    let sub = root.join("sub");
    let deep = sub.join("deep");

    let root_rules = "\
# comment
*.log
!important.log
/important.log
build/
docs/**/*.tmp
/root_only.txt
!build/
build
";
    let sub_rules = "\
!*.log
local.log
!build/
sub_only/
";
    let deep_rules = "\
!local.log
**/*.bak
";

    let mut stack = GitIgnoreStack::new(root);
    assert!(stack.push_rules(root, root_rules));
    assert!(stack.push_rules(&sub, sub_rules));
    assert!(stack.push_rules(&deep, deep_rules));

    let ref_frames = vec![
        build_reference_frame(root, root_rules),
        build_reference_frame(&sub, sub_rules),
        build_reference_frame(&deep, deep_rules),
    ];

    let cases: Vec<(&str, bool)> = vec![
        ("a.log", false),
        ("important.log", false),
        ("root_only.txt", false),
        ("sub/root_only.txt", false),
        ("build", false),
        ("build", true),
        ("docs/a/b.tmp", false),
        ("docs/b.tmp", false),
        ("other/b.tmp", false),
        ("sub/a.log", false),
        ("sub/local.log", false),
        ("sub/important.log", false),
        ("sub/build", false),
        ("sub/build", true),
        ("sub/sub_only", false),
        ("sub/sub_only", true),
        ("sub/deep/local.log", false),
        ("sub/deep/cache.bak", false),
        ("sub/deep/nested/cache.bak", false),
        ("sub/deep/normal.md", false),
        ("readme.md", false),
    ];

    for (rel, is_dir) in cases {
        let full = root.join(rel);
        let normalized_full = normalize_workspace_path(&full);
        let expected = reference_entry_ignored(&ref_frames, &normalized_full, is_dir);
        let actual = stack.is_entry_ignored(&full, is_dir);
        assert_eq!(
            actual, expected,
            "mismatch for path='{rel}', is_dir={is_dir}"
        );
    }

    // Specific semantic assertions.
    assert!(stack.is_entry_ignored(&root.join("important.log"), false));
    assert!(!stack.is_entry_ignored(&root.join("sub/important.log"), false));
    assert!(stack.is_entry_ignored(&root.join("build"), false));
    assert!(stack.is_entry_ignored(&root.join("build"), true));
    assert!(!stack.is_entry_ignored(&root.join("sub/build"), true));
    assert!(stack.is_entry_ignored(&root.join("sub/build"), false));
    assert!(!stack.is_entry_ignored(&root.join("sub/deep/local.log"), false));
    assert!(stack.is_entry_ignored(&root.join("sub/local.log"), false));
}

#[test]
fn large_rule_frame_preserves_last_match_semantics_and_invalid_rule_fallback() {
    let root = Path::new("workspace");
    let mut rules = String::new();
    for i in 0..250 {
        rules.push_str(&format!("gen_{i}_*.tmp\n"));
    }
    rules.push_str("!gen_123_keep.tmp\n");
    rules.push_str("gen_200_*\n");
    rules.push_str("!gen_200_safe.md\n");
    rules.push_str("invalid_[z-a]\n");
    rules.push_str("tail_drop.bin\n");

    let mut stack = GitIgnoreStack::new(root);
    assert!(stack.push_rules(root, &rules));

    assert!(stack.is_entry_ignored(&root.join("gen_0_abc.tmp"), false));
    assert!(!stack.is_entry_ignored(&root.join("gen_123_keep.tmp"), false));
    assert!(stack.is_entry_ignored(&root.join("gen_200_drop.md"), false));
    assert!(!stack.is_entry_ignored(&root.join("gen_200_safe.md"), false));
    assert!(stack.is_entry_ignored(&root.join("tail_drop.bin"), false));
    assert!(!stack.is_entry_ignored(&root.join("normal_doc.md"), false));
}

#[test]
fn path_filter_set_regexset_handles_includes_excludes_and_dir_pruning() {
    let filter = PathFilterSet::compile("*.md, docs/**", "dist/**, *.min.js").expect("compile");
    assert!(!filter.is_empty());
    assert!(filter.matches_relative_file("README.md"));
    assert!(filter.matches_relative_file("docs/guide/intro.txt"));
    assert!(!filter.matches_relative_file("src/main.rs"));
    assert!(!filter.matches_relative_file("docs/app.min.js"));
    assert!(!filter.matches_relative_file("dist/docs/out.md"));
    assert!(filter.is_dir_excluded(Path::new("repo"), &Path::new("repo").join("dist")));
    assert!(!filter.is_dir_excluded(Path::new("repo"), &Path::new("repo").join("docs")));

    let empty = PathFilterSet::compile("", "").expect("empty");
    assert!(empty.is_empty());
    assert!(empty.matches_relative_file("anything.rs"));
    assert!(!empty.is_dir_excluded(Path::new("repo"), &Path::new("repo").join("dist")));
}

#[test]
fn is_ignored_checks_ancestor_directories() {
    let root = Path::new("repo");
    let mut stack = GitIgnoreStack::new(root);
    assert!(stack.push_rules(root, "target/\n!keep.txt\n"));
    assert!(stack.is_ignored(&root.join("target/debug/keep.txt"), false));
    assert!(!stack.is_ignored(&root.join("src/keep.txt"), false));
}
