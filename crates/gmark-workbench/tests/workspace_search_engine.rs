// @author kongweiguang

//! 工作区全文检索与跨文件替换引擎单元测试：
//! 覆盖 `.gitignore` 规则栈、Include/Exclude Glob、Regex/Unicode 字节偏移、分组/截断、
//! BOM/CRLF 保持、并发修改守卫与脏标签跳过隔离。

use std::fs;
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::Duration;

use gmark_workbench::workspace::{
    GitIgnoreStack, OpenFileTabState, OpenTabReplaceState, PathFilterSet, SEARCH_MAX_RESULTS,
    WorkspaceReplaceFileError, WorkspaceSearchOptions, execute_workspace_replace,
    plan_workspace_replace, search_workspace, search_workspace_grouped,
};
use tempfile::TempDir;

#[test]
fn gitignore_stack_handles_comments_negation_anchoring_dir_only_nested_and_git() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();

    fs::create_dir_all(root.join(".git")).expect(".git");
    fs::create_dir_all(root.join("build/nested")).expect("build");
    fs::create_dir_all(root.join("sub/deep")).expect("sub");
    fs::write(
        root.join(".gitignore"),
        "\u{feff}# comment line\n\
         *.log\n\
         !important.log\n\
         build/\n\
         /only-root.txt\n\
         **/cache/*.tmp\n\
         \\#literal-hash.md\n\
         \\!literal-bang.md\n\
         temp[0-9].txt\n",
    )
    .expect("root gitignore");
    fs::write(root.join("sub/.gitignore"), "!sub-keep.log\nlocal.md\n").expect("sub gitignore");

    let mut stack = GitIgnoreStack::for_root(root);
    assert!(stack.is_ignored(&root.join(".git"), true));
    assert!(stack.is_ignored(&root.join(".git/HEAD"), false));
    assert!(stack.is_ignored(&root.join("debug.log"), false));
    assert!(!stack.is_ignored(&root.join("important.log"), false));
    assert!(stack.is_ignored(&root.join("build"), true));
    assert!(stack.is_ignored(&root.join("build/nested/out.js"), false));
    // `build/` 仅忽略目录，不忽略同名普通文件。
    assert!(!stack.is_ignored(&root.join("sub/build"), false));
    assert!(stack.is_ignored(&root.join("only-root.txt"), false));
    assert!(!stack.is_ignored(&root.join("sub/only-root.txt"), false));
    assert!(stack.is_ignored(&root.join("cache/a.tmp"), false));
    assert!(stack.is_ignored(&root.join("sub/cache/b.tmp"), false));
    assert!(stack.is_ignored(&root.join("#literal-hash.md"), false));
    assert!(stack.is_ignored(&root.join("!literal-bang.md"), false));
    assert!(stack.is_ignored(&root.join("temp7.txt"), false));
    assert!(!stack.is_ignored(&root.join("tempa.txt"), false));

    // 进入 sub/ 压入嵌套规则。
    assert!(stack.push_dir(&root.join("sub")));
    assert!(!stack.is_ignored(&root.join("sub/sub-keep.log"), false));
    assert!(stack.is_ignored(&root.join("sub/local.md"), false));
    // 嵌套规则不得泄漏到同级或父级目录。
    assert!(!stack.is_ignored(&root.join("local.md"), false));
    stack.pop();
    assert!(stack.is_ignored(&root.join("sub/sub-keep.log"), false));
}

#[test]
fn path_filter_set_matches_comma_separated_include_and_exclude_globs() {
    let filter = PathFilterSet::compile("*.md, docs/**", "dist/**, *.min.js, docs/drafts/")
        .expect("compile filter");

    assert!(filter.matches_relative_file("README.md"));
    assert!(filter.matches_relative_file("notes/todo.md"));
    assert!(filter.matches_relative_file("docs/guide/intro.txt"));
    assert!(!filter.matches_relative_file("src/main.rs"));
    assert!(!filter.matches_relative_file("dist/README.md"));
    assert!(!filter.matches_relative_file("docs/drafts/wip.md"));

    let temp = TempDir::new().expect("temp dir");
    assert!(filter.is_dir_excluded(temp.path(), &temp.path().join("dist")));
    assert!(filter.is_dir_excluded(temp.path(), &temp.path().join("docs/drafts")));
    assert!(!filter.is_dir_excluded(temp.path(), &temp.path().join("docs")));
}

#[test]
fn search_unicode_case_folding_bom_crlf_and_preview_match_ranges_align_exactly() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();

    // 含 UTF-8 BOM、CRLF、中文与 `İ`（旧 `to_lowercase()` 会膨胀字符与字节数导致偏移漂移）以及 Unicode 大小写折叠。
    let raw = "\u{feff}你好İ世界 Café 结尾\r\n第二行 foo() 与 foobar\r\n";
    let file_path = root.join("docs/unicode.md");
    fs::create_dir_all(file_path.parent().expect("parent")).expect("mkdir");
    fs::write(&file_path, raw.as_bytes()).expect("write");

    let outcome = search_workspace_grouped(
        root,
        "café",
        &WorkspaceSearchOptions::default(),
        false,
        &AtomicBool::new(false),
    )
    .expect("search");

    assert_eq!(outcome.total_matches, 1);
    assert_eq!(outcome.groups.len(), 1);
    assert_eq!(outcome.groups[0].file_name, "unicode.md");
    assert_eq!(outcome.groups[0].directory, "docs");

    let hit = &outcome.matches[0];
    assert_eq!(hit.line, 1);
    // "你好İ世界 " 共 6 个字符，因此 Café 位于第 7 列（1-based，已剥离 BOM 且不受 `İ` 大小写膨胀影响）。
    assert_eq!(hit.column, 7);
    assert_eq!(&raw[hit.byte_range.clone()], "Café");
    assert_eq!(&hit.preview[hit.preview_match_range.clone()], "Café");

    // 字面全词匹配支持非词字符后缀 `foo()` 且不误命中 `foobar`。
    let word_hits = search_workspace(
        root,
        "foo()",
        WorkspaceSearchOptions {
            whole_word: true,
            ..WorkspaceSearchOptions::default()
        },
        false,
        &AtomicBool::new(false),
    )
    .expect("whole word");
    assert_eq!(word_hits.len(), 1);
    assert_eq!(word_hits[0].line, 2);
    assert_eq!(&raw[word_hits[0].byte_range.clone()], "foo()");
}

#[test]
fn search_regex_mode_invalid_pattern_zero_length_and_gitignore_toggle() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();

    fs::write(root.join(".gitignore"), "ignored.md\n").expect("gitignore");
    fs::write(root.join("ignored.md"), "date 2026-04-12\n").expect("ignored");
    fs::write(root.join("notes.md"), "date 2026-04-12 and 2025-01-01\n").expect("notes");

    // 默认开启 respect_gitignore，忽略 ignored.md。
    let regex_opts = WorkspaceSearchOptions {
        regex: true,
        ..WorkspaceSearchOptions::default()
    };
    let outcome = search_workspace_grouped(
        root,
        r"\d{4}-\d{2}-\d{2}",
        &regex_opts,
        false,
        &AtomicBool::new(false),
    )
    .expect("regex search");
    assert_eq!(outcome.groups.len(), 1);
    assert_eq!(outcome.total_matches, 2);
    assert_eq!(outcome.groups[0].file_name, "notes.md");

    // 关闭 respect_gitignore 后两个文件均被检索。
    let no_ignore = WorkspaceSearchOptions {
        regex: true,
        respect_gitignore: false,
        ..WorkspaceSearchOptions::default()
    };
    let outcome_all = search_workspace_grouped(
        root,
        r"\d{4}-\d{2}-\d{2}",
        &no_ignore,
        false,
        &AtomicBool::new(false),
    )
    .expect("regex search no ignore");
    assert_eq!(outcome_all.groups.len(), 2);
    assert_eq!(outcome_all.total_matches, 3);

    // 零长度正则不得死循环或产生空命中。
    let zero_len = search_workspace_grouped(root, "^", &regex_opts, false, &AtomicBool::new(false))
        .expect("zero len regex");
    assert!(zero_len.matches.is_empty());

    // 非法正则返回清晰错误而非 panic。
    let err = search_workspace_grouped(
        root,
        "[unclosed",
        &regex_opts,
        false,
        &AtomicBool::new(false),
    )
    .expect_err("invalid regex");
    assert!(!err.is_empty());
}

#[test]
fn search_sets_truncated_flag_and_windows_long_line_previews() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();

    let mut big = String::new();
    for i in 0..(SEARCH_MAX_RESULTS + 25) {
        big.push_str(&format!("line {i} needle\n"));
    }
    fs::write(root.join("many.md"), big).expect("many");

    let outcome = search_workspace_grouped(
        root,
        "needle",
        &WorkspaceSearchOptions::default(),
        false,
        &AtomicBool::new(false),
    )
    .expect("search");
    assert_eq!(outcome.total_matches, SEARCH_MAX_RESULTS);
    assert!(outcome.truncated);

    // 超长行命中窗口化并保持精确高亮区间。
    let long_dir = TempDir::new().expect("long dir");
    let prefix = "a".repeat(120);
    let suffix = "b".repeat(200);
    fs::write(
        long_dir.path().join("long.md"),
        format!("{prefix}TARGET_TOKEN{suffix}\n"),
    )
    .expect("long");
    let long_outcome = search_workspace_grouped(
        long_dir.path(),
        "TARGET_TOKEN",
        &WorkspaceSearchOptions::default(),
        false,
        &AtomicBool::new(false),
    )
    .expect("long search");
    let hit = &long_outcome.matches[0];
    assert!(hit.preview.starts_with("..."));
    assert!(hit.preview.ends_with("..."));
    assert_eq!(
        &hit.preview[hit.preview_match_range.clone()],
        "TARGET_TOKEN"
    );

    // CJK 双倍宽前缀应按显示列宽裁切，保证窄侧栏中命中词立即可见不被挤出右侧。
    let cjk_dir = TempDir::new().expect("cjk dir");
    fs::write(
        cjk_dir.path().join("cjk.md"),
        "这是一段非常长的前导中文说明文字用来测试侧栏宽度限制TARGET_CJK后续内容\n",
    )
    .expect("cjk");
    let cjk_outcome = search_workspace_grouped(
        cjk_dir.path(),
        "TARGET_CJK",
        &WorkspaceSearchOptions::default(),
        false,
        &AtomicBool::new(false),
    )
    .expect("cjk search");
    let cjk_hit = &cjk_outcome.matches[0];
    assert!(cjk_hit.preview.starts_with("..."));
    assert_eq!(
        &cjk_hit.preview[cjk_hit.preview_match_range.clone()],
        "TARGET_CJK"
    );
    // 前导 "..." (3) + <= 10 列宽的 CJK (<= 5 个汉字 = <= 15 字节) => 匹配起始字符位置极靠前。
    assert!(
        cjk_hit.preview[..cjk_hit.preview_match_range.start]
            .chars()
            .count()
            <= 10
    );
}

#[test]
fn replace_preserves_bom_crlf_supports_regex_captures_and_skips_dirty_tabs() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();

    let bom_crlf = root.join("bom_crlf.md");
    let lf_file = root.join("plain.md");
    let dirty_file = root.join("dirty.md");

    fs::write(&bom_crlf, b"\xEF\xBB\xBFkey=10\r\nother=20\r\n").expect("bom crlf");
    fs::write(&lf_file, "alpha=1\nbeta=2\n").expect("lf");
    fs::write(&dirty_file, "unsaved=99\n").expect("dirty");

    let options = WorkspaceSearchOptions {
        regex: true,
        ..WorkspaceSearchOptions::default()
    };
    let open_tabs = vec![
        OpenTabReplaceState {
            path: bom_crlf.clone(),
            dirty: false,
        },
        OpenTabReplaceState {
            path: dirty_file.clone(),
            dirty: true,
        },
    ];

    let plan = plan_workspace_replace(
        root,
        &[bom_crlf.clone(), lf_file.clone(), dirty_file.clone()],
        r"(\w+)=(\d+)",
        "$2:$1",
        &options,
        &open_tabs,
    )
    .expect("plan");

    assert_eq!(plan.targets.len(), 2);
    assert_eq!(plan.total_matches, 4);
    assert_eq!(plan.skipped_dirty.len(), 1);
    assert!(
        plan.targets
            .iter()
            .any(|t| t.tab_state == OpenFileTabState::OpenClean)
    );
    assert!(
        plan.targets
            .iter()
            .any(|t| t.tab_state == OpenFileTabState::Closed)
    );

    let report = execute_workspace_replace(&plan);
    assert!(report.errors.is_empty());
    assert!(report.conflicts.is_empty());
    assert_eq!(report.replaced_files.len(), 2);
    assert_eq!(report.total_replacements, 4);
    assert_eq!(report.skipped_dirty.len(), 1);

    // 验证 BOM 与 CRLF 严格保留。
    let updated_bom = fs::read(&bom_crlf).expect("read bom");
    assert_eq!(updated_bom, b"\xEF\xBB\xBF10:key\r\n20:other\r\n");

    // 验证 LF 严格保留。
    let updated_lf = fs::read_to_string(&lf_file).expect("read lf");
    assert_eq!(updated_lf, "1:alpha\n2:beta\n");

    // 验证脏文件绝未被写入。
    let untouched_dirty = fs::read_to_string(&dirty_file).expect("read dirty");
    assert_eq!(untouched_dirty, "unsaved=99\n");

    // 验证目录内无残留临时文件。
    let leftovers: Vec<_> = fs::read_dir(root)
        .expect("read_dir")
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".gmark-replace-")
        })
        .collect();
    assert!(leftovers.is_empty());
}

#[test]
fn replace_literal_mode_does_not_expand_dollar_and_detects_concurrent_disk_change() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();

    let stable = root.join("stable.md");
    let raced = root.join("raced.md");
    fs::write(&stable, "price foo here\n").expect("stable");
    fs::write(&raced, "price foo here\n").expect("raced");

    let plan = plan_workspace_replace(
        root,
        &[stable.clone(), raced.clone()],
        "foo",
        "$100",
        &WorkspaceSearchOptions::default(),
        &[],
    )
    .expect("plan");

    // 模拟规划后执行前外部进程修改了 raced.md。
    thread::sleep(Duration::from_millis(20));
    fs::write(&raced, "external edit foo changed len\n").expect("concurrent write");

    let report = execute_workspace_replace(&plan);
    assert_eq!(report.replaced_files.len(), 1);
    assert_eq!(report.conflicts.len(), 1);
    assert!(matches!(
        report.errors.as_slice(),
        [WorkspaceReplaceFileError::ConcurrentModification { .. }]
    ));

    // 字面替换保留 `$100`，未误展开为正则捕获组。
    assert_eq!(
        fs::read_to_string(&stable).expect("stable"),
        "price $100 here\n"
    );
    // 发生并发变动的文件保持外部写入内容不被覆盖。
    assert_eq!(
        fs::read_to_string(&raced).expect("raced"),
        "external edit foo changed len\n"
    );
}

#[test]
fn search_and_symbol_navigation_always_exclude_git_and_worktrees_metadata() {
    use gmark_source_tools::SourceLanguage;
    use gmark_workbench::{SymbolNavigationKind, SymbolNavigationPlan, plan_symbol_navigation};

    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    for directory in [".git", ".worktrees/alpha", "nested/.worktrees/beta", "src"] {
        fs::create_dir_all(root.join(directory)).expect("metadata fixture directory");
    }
    for file in [
        ".git/target.rs",
        ".worktrees/alpha/target.rs",
        "nested/.worktrees/beta/target.rs",
        "src/visible.rs",
    ] {
        fs::write(root.join(file), "fn target() {}\n").expect("metadata fixture source");
    }

    let outcome = search_workspace_grouped(
        root,
        "target",
        &WorkspaceSearchOptions {
            respect_gitignore: false,
            ..WorkspaceSearchOptions::default()
        },
        true,
        &AtomicBool::new(false),
    )
    .expect("metadata exclusion search");
    assert_eq!(outcome.matches.len(), 1);
    assert_eq!(outcome.matches[0].relative_path, "src/visible.rs");

    let plan = plan_symbol_navigation(
        SymbolNavigationKind::GoToDefinition,
        SourceLanguage::Rust,
        "target",
        &outcome.matches,
    );
    match plan {
        SymbolNavigationPlan::Direct(candidate) => {
            assert_eq!(candidate.relative_path, "src/visible.rs");
        }
        other => panic!("expected only the visible definition, got {other:?}"),
    }
}
