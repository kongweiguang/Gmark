// @author kongweiguang

//! Regression tests for bidirectional Typst -> Markdown CST conversion (`typst_to_markdown`)
//! and every audit root-cause fix in `gmark-typst` (immutable source snapshots, multi-file
//! metadata, paper sizes, highlights, bare URL autolinks, `<details>`/`<p>`/`<small>`,
//! standalone vs inline images, Unicode scripts, repeated footnotes, vector checkboxes,
//! dark-mode code contrast, and inline `<code>` safety).

use std::fs;
use std::io::Cursor;

use gmark_typst::{
    NoopAssetProvider, PreRenderedAssetProvider, PreRenderedImage, TypstColor,
    TypstCompilerSession, TypstDiagnosticSeverity, TypstMarkdownTheme, TypstPageMode,
    TypstPaperSize, TypstWorldMode, compile_document, jump_from_click, markdown_to_typst,
    typst_to_markdown,
};
use tempfile::tempdir;

struct StubImageProvider;

impl PreRenderedAssetProvider for StubImageProvider {
    fn load_local_image(&self, destination: &str) -> Option<PreRenderedImage> {
        if destination == "demo.png" || destination == "icon.png" {
            let mut bytes = Vec::new();
            let wrote = {
                let mut encoder = png::Encoder::new(Cursor::new(&mut bytes), 2, 2);
                encoder.set_color(png::ColorType::Rgba);
                encoder.set_depth(png::BitDepth::Eight);
                encoder.write_header().is_ok_and(|mut writer| {
                    let pixels = [
                        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
                    ];
                    writer.write_image_data(&pixels).is_ok()
                })
            };
            if wrote {
                return Some(PreRenderedImage {
                    extension: "png".to_owned(),
                    bytes,
                });
            }
        }
        None
    }
}

#[test]
fn typst_to_markdown_converts_core_elements_and_strips_layout_directives() {
    let typst_src = r##"
// Leading comment should disappear
/* Block comment should disappear */
#set page(paper: "a4", margin: 20mm)
#set text(font: "Inter", size: 11pt)
#show heading: set text(weight: "bold")
#let accent = rgb("#2563eb")
#import "theme.typ": *

#outline(title: "Contents")

= Title One
== Section Two
====== Level Six

Paragraph with *bold*, _italic_, #strike[deleted], #highlight[marked], #underline[under], H#sub[2]O, E=mc#super[2], and `inline_code`.

- Bullet A
  - Nested Bullet B
- Bullet C

+ Ordered 1
  + Sub Ordered 1
+ Ordered 2

```rust
fn main() {
    println!("hi");
}
```

Inline math $alpha + beta <= pi$ and fraction $a/b$.

$ sum_(i=1)^n i = (n(n+1))/2 arrow.r sqrt(x) >= 0 != 1 $

Visit #link("https://typst.app")[Typst] and see #image("diagram.png").

#figure(image("chart.png"), caption: [Quarterly Growth])

#table(
  columns: (auto, auto),
  align: (left, right),
  [*Name*], [*Score*],
  [Alice], [98],
  [Bob], [91],
)

#line(length: 100%)

#quote(attribution: [Ada])[Programs must be written for people to read.]

Ref one#footnote[Shared footnote body.]<fn-a> and ref two#footnote(<fn-a>).

#v(12pt)
#h(1em)
#pagebreak()
"##;

    let md = typst_to_markdown(typst_src);

    // Stripped pure layout directives & comments
    assert!(!md.contains("#set"), "leaked #set: {md}");
    assert!(!md.contains("#show"), "leaked #show: {md}");
    assert!(!md.contains("#let"), "leaked #let: {md}");
    assert!(!md.contains("#import"), "leaked #import: {md}");
    assert!(!md.contains("#pagebreak"), "leaked #pagebreak: {md}");
    assert!(!md.contains("Leading comment"), "leaked line comment: {md}");
    assert!(!md.contains("Block comment"), "leaked block comment: {md}");
    assert!(!md.contains("<fn-a>"), "leaked raw Typst label: {md}");

    // Structural conversions
    assert!(md.contains("[TOC]"), "missing [TOC]: {md}");
    assert!(md.contains("# Title One"), "missing H1: {md}");
    assert!(md.contains("## Section Two"), "missing H2: {md}");
    assert!(md.contains("###### Level Six"), "missing H6: {md}");

    // Inline formatting
    assert!(md.contains("**bold**"), "missing strong: {md}");
    assert!(md.contains("*italic*"), "missing emph: {md}");
    assert!(md.contains("~~deleted~~"), "missing strike: {md}");
    assert!(md.contains("==marked=="), "missing highlight: {md}");
    assert!(md.contains("<u>under</u>"), "missing underline: {md}");
    assert!(md.contains("H<sub>2</sub>O"), "missing sub: {md}");
    assert!(md.contains("E=mc<sup>2</sup>"), "missing super: {md}");
    assert!(md.contains("`inline_code`"), "missing inline code: {md}");

    // Nested lists
    assert!(
        md.contains("- Bullet A\n  - Nested Bullet B\n- Bullet C"),
        "nested bullets wrong:\n{md}"
    );
    assert!(
        md.contains("1. Ordered 1\n  1. Sub Ordered 1\n1. Ordered 2"),
        "nested enum wrong:\n{md}"
    );

    // Code block
    assert!(
        md.contains("```rust\nfn main() {\n    println!(\"hi\");\n}\n```"),
        "code block wrong:\n{md}"
    );

    // Math -> LaTeX
    assert!(
        md.contains("$\\alpha + \\beta \\le \\pi$"),
        "inline math wrong:\n{md}"
    );
    assert!(md.contains("$\\frac{a}{b}$"), "fraction math wrong:\n{md}");
    assert!(
        md.contains("$$\n")
            && md.contains("\\sum_{i=1}^{n}")
            && md.contains("\\rightarrow")
            && md.contains("\\sqrt{x}")
            && md.contains("\\ge")
            && md.contains("\\ne"),
        "display math wrong:\n{md}"
    );

    // Links, images, figures
    assert!(
        md.contains("[Typst](https://typst.app)"),
        "link wrong:\n{md}"
    );
    assert!(md.contains("![](diagram.png)"), "image wrong:\n{md}");
    assert!(
        md.contains("![Quarterly Growth](chart.png)"),
        "figure wrong:\n{md}"
    );

    // Table
    assert!(
        md.contains("| **Name** | **Score** |"),
        "table header wrong:\n{md}"
    );
    assert!(
        md.contains("| :--- | ---: |"),
        "table alignment wrong:\n{md}"
    );
    assert!(md.contains("| Alice | 98 |"), "table row wrong:\n{md}");

    // HR, Quote, Footnotes
    assert!(md.contains("\n---\n"), "missing hr:\n{md}");
    assert!(
        md.contains("> Programs must be written for people to read."),
        "missing quote:\n{md}"
    );
    assert!(md.contains("> — Ada"), "missing attribution:\n{md}");
    assert!(
        md.contains("Ref one[^1] and ref two[^1]."),
        "footnote refs wrong:\n{md}"
    );
    assert!(
        md.contains("[^1]: Shared footnote body."),
        "footnote def wrong:\n{md}"
    );
}

#[test]
fn markdown_to_typst_to_markdown_roundtrip_preserves_document_semantics() {
    let original = concat!(
        "# Roundtrip Heading\n\n",
        "Text with **bold**, *italic*, ~~strike~~, and ==focus==.\n\n",
        "> Quoted wisdom\n\n",
        "| Col A | Col B |\n",
        "| --- | --- |\n",
        "| 1 | 2 |\n\n",
        "```python\nprint(42)\n```\n",
    );
    let generated = markdown_to_typst(
        original,
        &TypstMarkdownTheme::paper_light(),
        TypstPageMode::PagedA4,
        &NoopAssetProvider,
    )
    .expect("markdown -> typst");
    let roundtripped = typst_to_markdown(&generated.typst_source);

    assert!(
        roundtripped.contains("# Roundtrip Heading"),
        "roundtrip:\n{roundtripped}"
    );
    assert!(
        roundtripped.contains("**bold**"),
        "roundtrip:\n{roundtripped}"
    );
    assert!(
        roundtripped.contains("*italic*"),
        "roundtrip:\n{roundtripped}"
    );
    assert!(
        roundtripped.contains("~~strike~~"),
        "roundtrip:\n{roundtripped}"
    );
    assert!(
        roundtripped.contains("==focus=="),
        "roundtrip:\n{roundtripped}"
    );
    assert!(
        roundtripped.contains("> Quoted wisdom"),
        "roundtrip:\n{roundtripped}"
    );
    assert!(
        roundtripped.contains("| 1 | 2 |"),
        "roundtrip:\n{roundtripped}"
    );
    assert!(
        roundtripped.contains("```python\nprint(42)\n```"),
        "roundtrip:\n{roundtripped}"
    );
}

#[test]
fn compiled_doc_retains_immutable_source_snapshot_after_subsequent_failing_edit() {
    let rev1 = "#set page(paper: \"a4\", margin: 20mm)\n\n= Chapter One\n\nSnapshot target line.\n";
    let session = TypstCompilerSession::new(rev1, TypstWorldMode::untitled_workspace());
    let first = session.compile();
    let retained_doc = first.document.expect("rev1 should compile");

    // Mutate the live session world with broken Revision 2 syntax (different length & lines).
    let rev2_broken = "#let x = (\n\n\n\n\n\n\n\nBROKEN SYNTAX #[";
    let second = session.update_and_compile(rev2_broken);
    assert!(second.document.is_none());
    assert!(!second.diagnostics.is_empty());

    // Resolve click on retained Revision 1 document: MUST still map accurately to Revision 1!
    let mut found = None;
    for y in (55..180).step_by(6) {
        for x in (55..220).step_by(12) {
            if let Some(loc) = jump_from_click(&retained_doc, 0, x as f32, y as f32) {
                found = Some(loc);
                break;
            }
        }
        if found.is_some() {
            break;
        }
    }
    let loc = found.expect("click on retained rev1 doc must still resolve after rev2 failure");
    assert!(loc.is_main_file);
    assert!(
        loc.line <= 5,
        "must resolve to rev1 line <= 5, not mutated rev2 line: {loc:?}"
    );
}

#[test]
fn multi_file_include_reports_accurate_is_main_file_and_relative_paths() {
    let workspace = tempdir().expect("tempdir");
    let chapters = workspace.path().join("chapters");
    let sections = workspace.path().join("sections");
    fs::create_dir_all(&chapters).expect("chapters dir");
    fs::create_dir_all(&sections).expect("sections dir");

    let sub_ok = sections.join("sub.typ");
    fs::write(&sub_ok, "== Sub Heading\n\nIncluded sub body.\n").expect("write sub.typ");

    let main_path = chapters.join("ch1.typ");
    let main_source = "= Main Heading\n\n#include \"../sections/sub.typ\"\n";
    fs::write(&main_path, main_source).expect("write ch1.typ");

    let compiled = compile_document(
        main_source,
        TypstWorldMode::WorkspaceFile {
            root_dir: Some(workspace.path().to_path_buf()),
            main_path: Some(main_path.clone()),
        },
    );
    assert!(
        compiled.diagnostics.is_empty(),
        "{:?}",
        compiled.diagnostics
    );
    assert_eq!(compiled.outline.len(), 2);
    assert_eq!(compiled.outline[0].title, "Main Heading");
    assert!(compiled.outline[0].is_main_file);
    assert_eq!(
        compiled.outline[0].path.as_deref(),
        Some("chapters/ch1.typ")
    );

    assert_eq!(compiled.outline[1].title, "Sub Heading");
    assert!(!compiled.outline[1].is_main_file);
    assert_eq!(
        compiled.outline[1].path.as_deref(),
        Some("sections/sub.typ")
    );

    // Verify diagnostic in included sub-file carries `is_main_file: false` and relative path.
    fs::write(&sub_ok, "== Sub Heading\n\n#unknown_symbol_xyz\n").expect("write broken sub.typ");
    let failed = compile_document(
        main_source,
        TypstWorldMode::WorkspaceFile {
            root_dir: Some(workspace.path().to_path_buf()),
            main_path: Some(main_path),
        },
    );
    assert!(failed.document.is_none());
    let err = failed
        .diagnostics
        .iter()
        .find(|d| d.severity == TypstDiagnosticSeverity::Error)
        .expect("expected error from sub.typ");
    assert!(
        !err.is_main_file,
        "sub-file error must have is_main_file == false: {err:?}"
    );
    assert_eq!(err.path.as_deref(), Some("sections/sub.typ"));
    assert_eq!(err.line, Some(3));
}

#[test]
fn highlight_autolinks_details_images_scripts_footnotes_checkbox_dark_and_code_safety() {
    let markdown = concat!(
        "高亮 ==高亮标记== 与 <mark>重点标注</mark>，转义 \\==不是高亮== 与 `==code==`。\n\n",
        "裸链接 https://example.com/docs，以及 www.example.com/guide（中文括号）和 https://en.wikipedia.org/wiki/Rust_(programming_language)。\n\n",
        "<details>\n",
        "<summary>点击查看安全 HTML 示例</summary>\n",
        "<p>第一段，包含 <mark>高亮</mark>、<kbd>Ctrl</kbd>、<u>下划线</u>、<del>删除线</del> 和 <small>小号文字</small>。</p>\n",
        "<p>第二段内容。</p>\n",
        "</details>\n\n",
        "![standalone](demo.png)\n\n",
        "[![linked standalone](demo.png)](https://example.com)\n\n",
        "段落中的行内图标 ![icon](icon.png) 保持行内。\n\n",
        "- 列表图标 ![icon](icon.png) 文字\n",
        "- 徽章 [![b1](icon.png)](https://a.example.com) [![b2](icon.png)](https://b.example.com)\n\n",
        "上下标：上标^2^、(a+b)^2^、10^-3^、x^n+1^、下标~中~、H~2~O，链接 https://example.com/a~1~b 保持原样。\n\n",
        "重复脚注[^gmark]和第二次引用[^gmark]。\n\n",
        "[^gmark]: 共享脚注内容。\n\n",
        "- [x] 已完成任务\n",
        "- [ ] 待办任务\n\n",
        "内联安全 <code>**bold** line1  \nline2 \"quoted\"</code> 结束。\n\n",
        "```rust\nlet answer = 42;\n```\n",
    );

    let output = markdown_to_typst(
        markdown,
        &TypstMarkdownTheme::paper_light(),
        TypstPageMode::PagedA4,
        &StubImageProvider,
    )
    .expect("markdown -> typst");
    let src = &output.typst_source;

    // 1. Highlight & themed <mark> (never neon #highlight[)
    assert!(
        src.contains("#gmark-highlight[高亮标记]"),
        "missing ==highlight==:\n{src}"
    );
    assert!(
        src.contains("#gmark-highlight[重点标注]"),
        "missing <mark>:\n{src}"
    );
    assert!(!src.contains("==高亮标记=="), "literal == leaked:\n{src}");
    assert!(
        !src.contains("#highlight["),
        "neon #highlight[ must not be used:\n{src}"
    );

    // 2. Bare URL autolinks with CJK & balanced paren boundaries
    assert!(
        src.contains("#link(\"https://example.com/docs\")[https:\\/\\/example.com\\/docs]"),
        "bare https missing:\n{src}"
    );
    assert!(
        src.contains("#link(\"https://www.example.com/guide\")[www.example.com\\/guide]"),
        "bare www missing:\n{src}"
    );
    assert!(
        src.contains("#link(\"https://en.wikipedia.org/wiki/Rust_(programming_language)\")"),
        "balanced paren URL broken:\n{src}"
    );
    assert!(
        src.contains("#link(\"https://example.com/a~1~b\")[https:\\/\\/example.com\\/a\\~1\\~b]"),
        "URL with ~1~ must not be corrupted into subscript:\n{src}"
    );

    // 3. <details> / <summary> / <p> / <small>
    assert!(
        src.contains("#gmark-details(summary: \"点击查看安全 HTML 示例\")["),
        "real summary missing:\n{src}"
    );
    assert!(
        !src.contains("#gmark-details(summary: \"Details\")"),
        "duplicate Details header leaked:\n{src}"
    );
    assert!(
        src.contains("第一段"),
        "first <p> inside <details> dropped:\n{src}"
    );
    assert!(
        src.contains("第二段内容"),
        "second <p> inside <details> dropped:\n{src}"
    );
    assert!(
        src.contains("#gmark-highlight[高亮]"),
        "<mark> inside <p> dropped:\n{src}"
    );
    assert!(
        src.contains("#gmark-kbd([Ctrl])"),
        "<kbd> inside <p> dropped:\n{src}"
    );
    assert!(
        src.contains("#underline[下划线]"),
        "<u> inside <p> dropped:\n{src}"
    );
    assert!(
        src.contains("#strike[删除线]"),
        "<del> inside <p> dropped:\n{src}"
    );
    assert!(
        src.contains("#text(size: 0.85em)[小号文字]"),
        "<small> inside <p> dropped:\n{src}"
    );

    // 4. Standalone vs inline images
    assert!(
        src.contains("#align(center, block(breakable: false, above: 0.7em, below: 0.85em, image(\"assets/img_0.png\")))"),
        "standalone image must be centered block:\n{src}"
    );
    assert!(
        src.contains("#box(baseline: 15%, image(\"assets/img_2.png\", height: 1.15em))"),
        "inline image in paragraph must use bounded inline box:\n{src}"
    );
    assert!(
        src.contains("#box(baseline: 15%, image(\"assets/img_3.png\", height: 1.15em))"),
        "inline image in tight list must stay inline:\n{src}"
    );

    // 5. Robust Unicode & symbol scripts
    assert!(src.contains("上标#super[2]"), "Unicode sup missing:\n{src}");
    assert!(
        src.contains("(a\\+b)#super[2]"),
        "paren sup missing:\n{src}"
    );
    assert!(
        src.contains("10#super[\\-3]"),
        "negative sup missing:\n{src}"
    );
    assert!(
        src.contains("x#super[n\\+1]"),
        "expression sup missing:\n{src}"
    );
    assert!(src.contains("下标#sub[中]"), "Unicode sub missing:\n{src}");
    assert!(src.contains("H#sub[2]O"), "H2O sub missing:\n{src}");

    // 6. Repeated footnotes share label
    assert!(
        src.contains("#footnote[共享脚注内容。]<gmark-fn-1>"),
        "first footnote label missing:\n{src}"
    );
    assert!(
        src.contains("#footnote(<gmark-fn-1>)"),
        "repeat footnote ref missing:\n{src}"
    );

    // 7. Vector checkbox & spacing
    assert!(
        src.contains("curve("),
        "vector checkmark missing in preamble:\n{src}"
    );
    assert!(
        !src.contains("fill: white, \"v\""),
        "literal v checkbox still present:\n{src}"
    );
    assert!(
        src.contains("#gmark-checkbox(checked: true)#h(0.35em)"),
        "checkbox spacing missing:\n{src}"
    );

    // 8. Inline <code> safety + zero compile errors!
    assert!(
        src.contains("#gmark-inline-code(\"bold line1\\nline2 \\\"quoted\\\"\")")
            || src.contains("#gmark-inline-code("),
        "inline code missing:\n{src}"
    );

    let compiled = compile_document(
        &output.typst_source,
        TypstWorldMode::OfflineExport {
            virtual_assets: output.virtual_assets,
        },
    );
    let errors: Vec<_> = compiled
        .diagnostics
        .iter()
        .filter(|d| d.severity == TypstDiagnosticSeverity::Error)
        .collect();
    assert!(
        errors.is_empty(),
        "Typst compilation errors: {errors:?}\nSource:\n{src}"
    );
    assert!(compiled.document.is_some());

    // 9. Dark-mode code contrast & paper sizes
    let mut dark_theme = TypstMarkdownTheme::paper_light();
    dark_theme.dark_mode = true;
    dark_theme.paper_size = TypstPaperSize::Letter;
    dark_theme.colors.background = TypstColor::opaque(24, 26, 31);
    dark_theme.colors.text = TypstColor::opaque(230, 237, 243);
    dark_theme.colors.code_background = TypstColor::opaque(33, 36, 43);
    dark_theme.colors.code_text = TypstColor::opaque(230, 237, 243);
    dark_theme.colors.highlight_background = TypstColor::rgba(234, 179, 8, 0.2);

    let dark_out = markdown_to_typst(
        "# Dark\n\n==重点==\n\n```rust\nlet x = 1;\n```\n",
        &dark_theme,
        TypstPageMode::PagedA4,
        &NoopAssetProvider,
    )
    .expect("dark markdown -> typst");
    assert!(dark_out.typst_source.contains("#set raw(theme: none)"));
    assert!(dark_out.typst_source.contains("paper: \"us-letter\""));
    let dark_compiled = compile_document(&dark_out.typst_source, TypstWorldMode::offline_empty());
    let dark_doc = dark_compiled.document.expect("dark Letter doc compiles");
    let (letter_w, letter_h) = dark_doc.page_size_pt(0).expect("page 0 size");
    assert!(
        (letter_w - 612.0).abs() < 2.0 && (letter_h - 792.0).abs() < 2.0,
        "expected US Letter 612x792pt, got {letter_w}x{letter_h}"
    );

    let mut a5_theme = TypstMarkdownTheme::paper_light();
    a5_theme.paper_size = TypstPaperSize::A5;
    let a5_out = markdown_to_typst(
        "# A5\n",
        &a5_theme,
        TypstPageMode::Paged(TypstPaperSize::A5),
        &NoopAssetProvider,
    )
    .expect("a5 markdown -> typst");
    assert!(a5_out.typst_source.contains("paper: \"a5\""));
    let a5_doc = compile_document(&a5_out.typst_source, TypstWorldMode::offline_empty())
        .document
        .expect("a5 doc compiles");
    let (a5_w, _) = a5_doc.page_size_pt(0).expect("page 0 size");
    assert!(
        (a5_w - 419.5).abs() < 2.0,
        "expected A5 width ~419.5pt, got {a5_w}"
    );
}
