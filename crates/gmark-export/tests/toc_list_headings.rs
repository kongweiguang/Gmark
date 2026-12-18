// @author kongweiguang

//! Regression tests for Issue #20: headings nested in list items must share one
//! `pulldown-cmark` heading source across TOC entries, anchors, and rendered HTML.

use gmark_export::{ExportTheme, render_html};

#[test]
fn list_nested_headings_are_in_toc_and_receive_matching_ids() {
    let markdown = concat!(
        "[TOC]\n\n",
        "1. ## 实现线程的方式有哪些?\n\n",
        "   - 子项\n\n",
        "- ## Another *Title*\n",
    );
    let html = render_html(markdown, &ExportTheme::default(), "Toc");

    assert!(html.contains("<nav class=\"gmark-toc\""));
    assert!(html.contains("href=\"#实现线程的方式有哪些\""));
    assert!(html.contains("<h2 id=\"实现线程的方式有哪些\">实现线程的方式有哪些?</h2>"));
    assert!(html.contains("href=\"#another-title\""));
    assert!(html.contains("<h2 id=\"another-title\">Another <em>Title</em></h2>"));
}

#[test]
fn fenced_code_with_list_heading_syntax_is_not_in_toc() {
    let markdown = concat!(
        "[TOC]\n\n",
        "```md\n",
        "1. ## Fake List Heading\n",
        "```\n\n",
        "## Real Heading\n",
    );
    let html = render_html(markdown, &ExportTheme::default(), "Fence");

    assert!(!html.contains("href=\"#fake-list-heading\""));
    assert!(!html.contains("id=\"fake-list-heading\""));
    assert!(html.contains("href=\"#real-heading\""));
    assert!(html.contains("<h2 id=\"real-heading\">Real Heading</h2>"));
}

#[test]
fn task_list_item_heading_text_does_not_add_toc_entry_or_steal_ids() {
    let markdown = concat!("[TOC]\n\n", "- [ ] ## Task text\n\n", "## Real Heading\n");
    let html = render_html(markdown, &ExportTheme::default(), "Task");

    assert!(!html.contains("href=\"#task-text\""));
    assert!(!html.contains("id=\"task-text\""));
    assert!(!html.contains("<h2>Task text</h2>"));
    assert!(html.contains("href=\"#real-heading\""));
    assert!(html.contains("<h2 id=\"real-heading\">Real Heading</h2>"));
}

#[test]
fn raw_html_heading_does_not_receive_markdown_heading_id() {
    let markdown = concat!("[TOC]\n\n", "<h2>Raw</h2>\n\n", "## Real Heading\n");
    let html = render_html(markdown, &ExportTheme::default(), "RawHtml");

    assert!(html.contains("<h2>Raw</h2>"));
    assert!(!html.contains("<h2 id=\"real-heading\">Raw</h2>"));
    assert!(html.contains("<h2 id=\"real-heading\">Real Heading</h2>"));
    assert_eq!(html.matches("id=\"real-heading\"").count(), 1);
    assert_eq!(html.matches(r#"<li class="gmark-toc-level-"#).count(), 1);
}

#[test]
fn heading_inline_math_is_preserved_in_toc_title_and_slug() {
    let markdown = r#"[TOC]

## Energy $E=mc^2$
"#;
    let html = render_html(markdown, &ExportTheme::default(), "MathToc");

    assert!(html.contains("href=\"#energy-emc2\""));
    assert!(html.contains(">Energy $E=mc^2$</a>"));
    assert!(html.contains("<h2 id=\"energy-emc2\">Energy <span class=\"vlt-inline-math\">"));
    assert_eq!(html.matches(r#"<li class="gmark-toc-level-"#).count(), 1);
}

#[test]
fn indented_code_toc_marker_is_not_rewritten() {
    let markdown = r#"    [TOC]

[TOC]

# Real Heading
"#;
    let html = render_html(markdown, &ExportTheme::default(), "IndentedToc");

    assert!(html.contains("<pre><code>[TOC]"));
    assert_eq!(html.matches("class=\"gmark-toc\"").count(), 1);
    assert!(html.contains("href=\"#real-heading\""));
    assert!(html.contains("<h1 id=\"real-heading\">Real Heading</h1>"));
}

#[test]
fn issue20_snippet_renders_clean_html_with_list_heading_emphasis_and_toc() {
    let markdown = concat!(
        "[TOC]\n\n",
        "1. ## 实现线程的方式有哪些?\n",
        ",**继承Thread类**,\n",
        "实**现Runnable接口**,\n",
        "3.**通过线程池**\n",
        "4.## 使用Executors 创建线程池\n",
    );
    let html = render_html(markdown, &ExportTheme::default(), "Issue20");

    assert!(html.contains("<h2 id=\"实现线程的方式有哪些\">实现线程的方式有哪些?</h2>"));
    assert!(html.contains("<strong>继承Thread类</strong>"));
    assert!(html.contains("<strong>现Runnable接口</strong>"));
    assert!(html.contains("<strong>通过线程池</strong>"));
    assert!(html.contains("4.## 使用Executors 创建线程池"));
    assert!(!html.contains("href=\"#使用executors"));
    assert!(!html.contains("<h2>使用Executors"));
    assert_eq!(html.matches("class=\"gmark-toc-level-").count(), 1);
    assert_eq!(html.matches("<h2 id=").count(), 1);
}

#[test]
fn duplicate_heading_slugs_avoid_natural_suffix_collisions() {
    let markdown = "## A\n\n1. ## A\n\n## A-1\n";
    let html = render_html(markdown, &ExportTheme::default(), "SlugCollision");

    assert!(html.contains("<h2 id=\"a\">A</h2>"));
    assert!(html.contains("<h2 id=\"a-1\">A</h2>"));
    assert!(html.contains("<h2 id=\"a-2\">A-1</h2>"));
    assert_eq!(html.matches("id=\"a\"").count(), 1);
    assert_eq!(html.matches("id=\"a-1\"").count(), 1);
    assert_eq!(html.matches("id=\"a-2\"").count(), 1);
}

#[test]
fn toc_marker_without_blank_line_does_not_swallow_following_heading() {
    let markdown = "[TOC]\n## A\n";
    let html = render_html(markdown, &ExportTheme::default(), "TocBoundary");

    assert_eq!(html.matches("class=\"gmark-toc\"").count(), 1);
    assert!(html.contains("href=\"#a\""));
    assert!(html.contains("<h2 id=\"a\">A</h2>"));
    let nav = html
        .find("<nav class=\"gmark-toc\"")
        .expect("toc nav should render");
    let heading = html
        .find("<h2 id=\"a\">A</h2>")
        .expect("heading after toc marker should render");
    assert!(nav < heading);
}
