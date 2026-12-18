// @author kongweiguang

use gmark_source_tools::{
    FoldKind, IncrementalFoldParser, SourceLanguage, fold_ranges, fold_ranges_in_window,
};

#[test]
fn delimiter_folding_uses_real_byte_coordinates_and_ignores_strings() {
    let source = "fn main() {\n    let label = \"界 }\";\n    if true {\n        println!(\"ok\");\n    }\n}\n";
    let ranges = fold_ranges_in_window(SourceLanguage::Rust, source, 100, 10);
    let outer_start = source
        .find('{')
        .and_then(|offset| u64::try_from(offset).ok())
        .unwrap_or(0)
        + 100;
    let outer_end = source
        .rfind('}')
        .and_then(|offset| u64::try_from(offset.saturating_add(1)).ok())
        .unwrap_or(0)
        + 100;
    assert!(ranges.iter().any(|range| {
        range.kind == FoldKind::Delimiter
            && range.byte_range.start() == outer_start
            && range.byte_range.end() == outer_end
            && range.start_line == 10
            && range.end_line == 15
    }));
    assert!(ranges.iter().any(|range| {
        range.kind == FoldKind::Delimiter && range.start_line == 12 && range.end_line == 14
    }));
}

#[test]
fn markdown_headings_and_fences_are_foldable_without_a_grammar() {
    let source = "# Intro\ntext\n```rust\nfn main() {}\n```\n## Detail\nmore\n";
    let ranges = fold_ranges(SourceLanguage::Markdown, source);
    assert!(ranges.iter().any(|range| {
        range.kind == FoldKind::MarkdownHeading && range.start_line == 0 && range.end_line == 6
    }));
    assert!(ranges.iter().any(|range| {
        range.kind == FoldKind::MarkdownFence && range.start_line == 2 && range.end_line == 4
    }));
}

#[test]
fn markdown_ordered_list_heading_folds_within_its_list_item() {
    let source = concat!(
        "1. ## 实现线程的方式有哪些?\n",
        "   - 继承Thread类\n",
        "   - 实现Runnable接口\n",
        "2. 兄弟项\n",
        "3.**通过线程池**\n",
        "4.## 使用Executors 创建线程池\n",
        "# 顶层标题\n",
        "顶层内容\n",
    );
    let ranges = fold_ranges(SourceLanguage::Markdown, source);
    let list_heading = ranges
        .iter()
        .find(|range| range.kind == FoldKind::MarkdownHeading && range.start_line == 0)
        .expect("list-nested ordered heading should fold");
    assert_eq!(list_heading.end_line, 2);

    let top_heading = ranges
        .iter()
        .find(|range| range.kind == FoldKind::MarkdownHeading && range.start_line == 6)
        .expect("subsequent top-level heading should retain its own fold range");
    assert_eq!(top_heading.end_line, 7);
    assert!(
        !ranges.iter().any(|range| {
            range.kind == FoldKind::MarkdownHeading && (3..=5).contains(&range.start_line)
        }),
        "sibling items and non-list `4.##` must not become headings"
    );
}

#[test]
fn markdown_unordered_and_body_headings_scope_to_items() {
    let source = concat!(
        "- ## Title\n",
        "  child\n",
        "  - nested\n",
        "    deep\n",
        "- sibling\n",
        "# Top\n",
        "tail\n",
    );
    let ranges = fold_ranges(SourceLanguage::Markdown, source);
    let unordered = ranges
        .iter()
        .find(|range| range.kind == FoldKind::MarkdownHeading && range.start_line == 0)
        .expect("unordered list heading should fold");
    assert_eq!(unordered.end_line, 3);

    let body_source = concat!(
        "1. 段落\n",
        "\n",
        "   ## 子标题\n",
        "   子内容\n",
        "\n",
        "2. 下一项\n",
        "3. 最后一项\n",
    );
    let body_ranges = fold_ranges(SourceLanguage::Markdown, body_source);
    let body_heading = body_ranges
        .iter()
        .find(|range| range.kind == FoldKind::MarkdownHeading && range.start_line == 2)
        .expect("indented list-item body heading should fold");
    assert_eq!(body_heading.end_line, 4);
    assert!(
        !body_ranges
            .iter()
            .any(|range| { range.kind == FoldKind::MarkdownHeading && range.start_line >= 5 }),
        "sibling list items must stay outside the heading fold"
    );
}

#[test]
fn markdown_indented_code_is_not_a_list_or_heading() {
    let source = concat!("    - x\n", "      ## y\n", "\n", "# Real\n", "body\n");
    let ranges = fold_ranges(SourceLanguage::Markdown, source);
    assert!(
        !ranges
            .iter()
            .any(|range| { range.kind == FoldKind::MarkdownHeading && range.start_line < 3 }),
        "4-space indented list-like lines must remain indented code"
    );
    let real = ranges
        .iter()
        .find(|range| range.kind == FoldKind::MarkdownHeading && range.start_line == 3)
        .expect("real heading after indented code should fold");
    assert_eq!(real.end_line, 4);
}

#[test]
fn markdown_indented_fence_line_does_not_suppress_following_heading() {
    let source = concat!("    ```\n", "\n", "## Real Heading\n", "body\n");
    let ranges = fold_ranges(SourceLanguage::Markdown, source);
    assert!(
        !ranges
            .iter()
            .any(|range| { range.kind == FoldKind::MarkdownFence && range.start_line == 0 }),
        "4-space indented backticks are indented code, not a fence"
    );
    let real = ranges
        .iter()
        .find(|range| range.kind == FoldKind::MarkdownHeading && range.start_line == 2)
        .expect("heading after indented code fence line should fold");
    assert_eq!(real.end_line, 3);
}

#[test]
fn markdown_list_marker_fence_excludes_code_headings() {
    let source = concat!(
        "- ```md\n",
        "  ## code\n",
        "  ```\n",
        "# Real Heading\n",
        "body\n"
    );
    let ranges = fold_ranges(SourceLanguage::Markdown, source);
    assert!(
        !ranges
            .iter()
            .any(|range| { range.kind == FoldKind::MarkdownHeading && range.start_line == 1 }),
        "fence content after a list marker must not become a list heading"
    );
    assert!(ranges.iter().any(|range| {
        range.kind == FoldKind::MarkdownFence && range.start_line == 0 && range.end_line == 2
    }));
    let real = ranges
        .iter()
        .find(|range| range.kind == FoldKind::MarkdownHeading && range.start_line == 3)
        .expect("heading after list-item fence should fold");
    assert_eq!(real.end_line, 4);
}

#[test]
fn markdown_fences_and_task_items_do_not_produce_headings() {
    let source = concat!(
        "```md\n",
        "## Fake Heading\n",
        "1. ## Fake List Heading\n",
        "```\n",
        "- [ ] ## Task text is paragraph\n",
        "- [x] another task\n",
        "# Real Heading\n",
        "body\n",
    );
    let ranges = fold_ranges(SourceLanguage::Markdown, source);
    assert!(ranges.iter().any(|range| {
        range.kind == FoldKind::MarkdownFence && range.start_line == 0 && range.end_line == 3
    }));
    assert!(
        !ranges.iter().any(|range| {
            range.kind == FoldKind::MarkdownHeading && (1..=2).contains(&range.start_line)
        }),
        "fenced code headings must be ignored"
    );
    assert!(
        !ranges.iter().any(|range| {
            range.kind == FoldKind::MarkdownHeading && (4..=5).contains(&range.start_line)
        }),
        "task-list text after a marker is paragraph content, not a heading"
    );
    let real = ranges
        .iter()
        .find(|range| range.kind == FoldKind::MarkdownHeading && range.start_line == 6)
        .expect("real heading after task items should fold");
    assert_eq!(real.end_line, 7);
}

#[test]
fn indentation_fallback_folds_python_blocks() {
    let source = "def greet():\n    if ready:\n        return 'ok'\n    return 'later'\n";
    let ranges = fold_ranges(SourceLanguage::Python, source);
    assert!(ranges.iter().any(|range| {
        range.kind == FoldKind::Indentation && range.start_line == 0 && range.end_line == 3
    }));
    assert!(ranges.iter().any(|range| {
        range.kind == FoldKind::Indentation && range.start_line == 1 && range.end_line == 2
    }));
}

#[test]
fn keyword_and_html_fallbacks_do_not_require_a_grammar() {
    let cases = [
        (SourceLanguage::Bash, "if true; then\n  echo ok\nfi\n"),
        (SourceLanguage::Mermaid, "subgraph A\n  X --> Y\nend\n"),
        (SourceLanguage::Ruby, "def answer\n  42\nend\n"),
        (SourceLanguage::Html, "<div>\n  <span>x</span>\n</div>\n"),
    ];
    for (language, source) in cases {
        assert!(
            !fold_ranges(language, source).is_empty(),
            "{language:?} should retain a structural fallback"
        );
    }
}

#[test]
fn incremental_parser_keeps_the_full_document_fallback_contract() {
    let mut parser = IncrementalFoldParser::default();
    let initial = "fn main() {\n  run();\n}\n";
    assert!(!parser.parse(7, SourceLanguage::Rust, initial).is_empty());
    assert!(!parser.last_parse_was_incremental());

    let edited = "fn main() {\n  run_twice();\n}\n";
    assert!(!parser.parse(7, SourceLanguage::Rust, edited).is_empty());
    #[cfg(feature = "code-highlight-core")]
    assert!(parser.last_parse_was_incremental());

    assert!(!parser.parse(8, SourceLanguage::Rust, edited).is_empty());
    assert!(!parser.last_parse_was_incremental());
}

#[test]
fn markdown_blockquote_list_heading_folds_inside_container() {
    let source = "> 1. ## Title\n>    body\n\noutside\n";
    let ranges = fold_ranges(SourceLanguage::Markdown, source);
    let heading = ranges
        .iter()
        .find(|range| range.kind == FoldKind::MarkdownHeading && range.start_line == 0)
        .expect("heading nested in a blockquote list should fold");
    assert_eq!(heading.end_line, 1);
    assert!(
        !ranges
            .iter()
            .any(|range| range.kind == FoldKind::MarkdownHeading && range.start_line > 0),
        "outside text after the blockquote must not become a heading"
    );
}

#[test]
fn markdown_unterminated_list_fence_closes_at_list_boundary() {
    let source = "1. ## A\n   ```\n   code\n# Outside\ntext\n";
    let ranges = fold_ranges(SourceLanguage::Markdown, source);
    let list_heading = ranges
        .iter()
        .find(|range| range.kind == FoldKind::MarkdownHeading && range.start_line == 0)
        .expect("list heading before the fence should fold");
    assert_eq!(list_heading.end_line, 2);
    let outside = ranges
        .iter()
        .find(|range| range.kind == FoldKind::MarkdownHeading && range.start_line == 3)
        .expect("heading after the list boundary should fold");
    assert_eq!(outside.end_line, 4);
    assert!(ranges.iter().any(|range| {
        range.kind == FoldKind::MarkdownFence && range.start_line == 1 && range.end_line == 2
    }));
}

#[test]
fn markdown_setext_headings_fold_sections() {
    for source in ["Title\n---\nbody\n", "Title\n===\nbody\n"] {
        let ranges = fold_ranges(SourceLanguage::Markdown, source);
        let heading = ranges
            .iter()
            .find(|range| range.kind == FoldKind::MarkdownHeading && range.start_line == 0)
            .unwrap_or_else(|| panic!("setext heading should fold for {source:?}"));
        assert_eq!(heading.end_line, 2);
    }
}

#[test]
fn markdown_empty_and_tab_atx_headings_inside_lists_fold() {
    for source in ["1. ##\n   body\n", "1. ##\tTitle\n   body\n"] {
        let ranges = fold_ranges(SourceLanguage::Markdown, source);
        let heading = ranges
            .iter()
            .find(|range| range.kind == FoldKind::MarkdownHeading && range.start_line == 0)
            .unwrap_or_else(|| panic!("list ATX heading should fold for {source:?}"));
        assert_eq!(heading.end_line, 1);
    }
}
