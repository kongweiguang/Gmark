// @author kongweiguang

//! Wave 0 spike and full Markdown-to-Typst integration tests verifying real `ratex-svg`
//! `#rrggbb` math SVGs, Mermaid-style `<text>` SVGs, CJK/Tibetan text, GFM tables,
//! 5 callout types, footnotes, `[TOC]`, local PNG images, resource cards, safe HTML,
//! and valid PDF + long-image PNG outputs.

use std::io::Cursor;

use gmark_typst::{
    NoopAssetProvider, NoopCancellation, PngExportOptions, PreRenderedAssetProvider,
    PreRenderedImage, PreRenderedMathSvg, ResourceCardInfo, TypstDiagnosticSeverity,
    TypstMarkdownTheme, TypstPageMode, TypstWorldMode, compile_document,
    default_body_font_families, export_long_png, export_pdf, markdown_to_typst,
};

struct TestAssetProvider;

impl PreRenderedAssetProvider for TestAssetProvider {
    fn render_math_svg(&self, latex: &str, display_mode: bool) -> Option<PreRenderedMathSvg> {
        let parsed = ratex_parser::parse(latex).ok()?;
        let layout = ratex_layout::layout(&parsed, &ratex_layout::LayoutOptions::default());
        let display_list = ratex_layout::to_display_list(&layout);
        let font_size = if display_mode { 16.0 } else { 14.0 };
        let svg = ratex_svg::render_to_svg(
            &display_list,
            &ratex_svg::SvgOptions {
                font_size,
                padding: 4.0,
                embed_glyphs: true,
                ..ratex_svg::SvgOptions::default()
            },
        )
        .replace("rgba(0,0,0,1)", "#1d1f23")
        .replace("rgba(0, 0, 0, 1)", "#1d1f23");

        let total_height = (layout.height + layout.depth).max(0.001);
        let depth_ratio = (layout.depth / total_height).clamp(0.0, 0.5) as f32;
        Some(PreRenderedMathSvg {
            svg,
            depth_ratio,
            height_em: Some(1.35),
        })
    }

    fn render_mermaid_svg(&self, _source: &str) -> Option<String> {
        Some(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="240" height="80" viewBox="0 0 240 80">
  <rect x="8" y="16" width="84" height="44" rx="6" fill="#eff6ff" stroke="#2563eb" stroke-width="1.5"/>
  <text x="50" y="42" text-anchor="middle" font-family="sans-serif" font-size="13" fill="#1d1f23">Input</text>
  <path d="M92 38 L142 38" stroke="#1d1f23" stroke-width="1.5"/>
  <rect x="148" y="16" width="84" height="44" rx="6" fill="#ecfdf5" stroke="#059669" stroke-width="1.5"/>
  <text x="190" y="42" text-anchor="middle" font-family="sans-serif" font-size="13" fill="#1d1f23">Typst</text>
</svg>"##
                .to_owned(),
        )
    }

    fn load_local_image(&self, destination: &str) -> Option<PreRenderedImage> {
        if destination == "demo.png" {
            Some(PreRenderedImage {
                extension: "png".to_owned(),
                bytes: tiny_test_png(),
            })
        } else {
            None
        }
    }

    fn resolve_resource_card(&self, line: &str) -> Option<ResourceCardInfo> {
        if line.trim() == "[Design Spec](spec.pdf)" {
            Some(ResourceCardInfo {
                kind_label: "PDF".to_owned(),
                title: "Design Spec".to_owned(),
                subtitle: "spec.pdf".to_owned(),
                status: "Ready".to_owned(),
                href: None,
            })
        } else {
            None
        }
    }
}

fn tiny_test_png() -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(Cursor::new(&mut bytes), 2, 2);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        let pixels = [
            37, 99, 235, 255, 5, 150, 105, 255, 217, 119, 6, 255, 220, 38, 38, 255,
        ];
        writer.write_image_data(&pixels).expect("png data");
    }
    bytes
}

#[test]
fn wave0_markdown_to_typst_renders_math_mermaid_cjk_tibetan_tables_callouts_pdf_and_png() {
    let markdown = r#"# GMark Typst 引擎测试 — བོད་ཡིག

[TOC]

## 1. Mixed Typography & Inline Formatting

中文段落、English text、以及藏文 བོད་ཡིག་དཔེ་གཞི། with **bold**, *italic*, ~~strike~~, `inline_code`, H~2~O, E=mc^2^, inline math $\frac{a+b}{c}$ and footnote[^fn1].

Press <kbd>Ctrl</kbd>+<kbd>P</kbd><br/>and see <a href="https://typst.app">Typst</a> or <script>alert(1)</script>safe.

## 2. Display Math & Mermaid

$$
\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}
$$

```mermaid
flowchart LR
  Input --> Typst
```

## 3. GFM Table & Lists

| Feature | Status | Score |
| :--- | :---: | ---: |
| PDF Export | Ready | 100 |
| Long PNG | Ready | 99 |

- Unordered item
  1. Nested ordered one
  2. Nested ordered two
- [x] Checked task
- [ ] Pending task

## 4. Callouts & Quote

> Standard blockquote with *emphasis*.

> [!NOTE]
> Helpful note callout.

> [!TIP]
> Practical tip callout.

> [!IMPORTANT]
> Crucial important callout.

> [!WARNING]
> Careful warning callout.

> [!CAUTION]
> High-risk caution callout.

## 5. Code, Images, Details, and Resource Cards

```rust
fn main() {
    // Typst special chars inside code: #let $x$ [a] "quoted"
    println!("hello");
}
```

![Demo Image](demo.png){width=40%}

[Design Spec](spec.pdf)

<details>
<summary>More Info</summary>
Expanded details body for static print output.
</details>

---

[^fn1]: Footnote explanation rendered by Typst.
"#;

    let mut theme = TypstMarkdownTheme::paper_light();
    // Verify unsafe font_family string cannot inject Typst code.
    theme.font_family = Some("Inter\", size: 99pt); #panic(\"injected".to_owned());

    let output = markdown_to_typst(markdown, &theme, TypstPageMode::PagedA4, &TestAssetProvider)
        .expect("markdown_to_typst should succeed");

    // Math SVGs + Mermaid SVG + Local PNG should all be registered as virtual assets.
    assert!(output.virtual_assets.len() >= 4);
    assert!(!output.typst_source.contains("alert(1)"));

    let compiled = compile_document(
        &output.typst_source,
        TypstWorldMode::OfflineExport {
            virtual_assets: output.virtual_assets.clone(),
        },
    );
    let errors = compiled
        .diagnostics
        .iter()
        .filter(|d| d.severity == TypstDiagnosticSeverity::Error)
        .collect::<Vec<_>>();
    assert!(
        errors.is_empty(),
        "Markdown-generated Typst produced errors: {errors:?}\n---SOURCE---\n{}",
        output.typst_source
    );
    let doc = compiled.document.expect("compiled Markdown document");
    assert!(doc.page_count() >= 1);
    assert!(compiled.outline.len() >= 6);

    // Verify full cross-platform CJK + Tibetan font chain is present in portable defaults.
    let portable_chain = default_body_font_families(None);
    assert!(portable_chain.iter().any(|f| f == "PingFang SC"));
    assert!(portable_chain.iter().any(|f| f == "Microsoft YaHei UI"));
    assert!(portable_chain.iter().any(|f| f == "Noto Sans CJK SC"));
    assert!(portable_chain.iter().any(|f| f == "Microsoft Himalaya"));
    assert!(portable_chain.iter().any(|f| f == "Kailasa"));
    assert!(portable_chain.iter().any(|f| f == "Noto Serif Tibetan"));

    let pdf = export_pdf(&doc).expect("PDF export from Markdown should succeed");
    assert!(pdf.starts_with(b"%PDF-"));
    assert!(
        pdf.windows(b"/Outlines".len())
            .any(|window| window == b"/Outlines")
    );

    // Also verify LongImage (960pt = 1280 CSS px, height: auto) at 144 ppi (2x -> 1920px wide).
    let long_output = markdown_to_typst(
        markdown,
        &TypstMarkdownTheme::paper_light(),
        TypstPageMode::long_image_default(),
        &TestAssetProvider,
    )
    .expect("long-image markdown_to_typst should succeed");
    let long_compiled = compile_document(
        &long_output.typst_source,
        TypstWorldMode::OfflineExport {
            virtual_assets: long_output.virtual_assets,
        },
    );
    assert!(
        long_compiled.diagnostics.is_empty(),
        "long-image diagnostics: {:?}",
        long_compiled.diagnostics
    );
    let long_doc = long_compiled.document.expect("long-image document");
    assert_eq!(long_doc.page_count(), 1);

    let long_png = export_long_png(&long_doc, &PngExportOptions::default(), &NoopCancellation)
        .expect("long PNG export should succeed");
    assert!(long_png.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(long_png.width, 1920);
    assert!(long_png.height > 400);
}

#[test]
fn issue20_list_nested_headings_and_cjk_emphasis_compile_in_typst() {
    let markdown = concat!(
        "[TOC]\n\n",
        "1. ## 实现线程的方式有哪些?\n\n",
        "   ,**继承Thread类**,\n",
        "   实**现Runnable接口**\n",
        "   3.**通过线程池**\n",
        "   4.## 使用Executors 创建线程池\n\n",
        "- ## Title\n\n",
        "  - nested item\n\n",
        "## After Lists\n\n",
        "Tail paragraph.\n",
    );
    let output = markdown_to_typst(
        markdown,
        &TypstMarkdownTheme::paper_light(),
        TypstPageMode::PagedA4,
        &NoopAssetProvider,
    )
    .expect("list-nested headings should convert without panicking");

    assert!(
        output
            .typst_source
            .contains("#heading(level: 2)[实现线程的方式有哪些?]")
    );
    assert!(output.typst_source.contains("#heading(level: 2)[Title]"));
    assert!(output.typst_source.contains("#strong[继承Thread类]"));
    assert!(output.typst_source.contains("#strong[现Runnable接口]"));
    assert!(output.typst_source.contains("#strong[通过线程池]"));

    let compiled = compile_document(&output.typst_source, TypstWorldMode::offline_empty());
    let errors = compiled
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == TypstDiagnosticSeverity::Error)
        .collect::<Vec<_>>();
    assert!(
        errors.is_empty(),
        "Issue #20 Markdown generated broken Typst: {errors:?}\n---SOURCE---\n{}",
        output.typst_source
    );
    assert!(compiled.document.is_some());
    assert!(
        compiled
            .outline
            .iter()
            .any(|item| item.level == 2 && item.title == "实现线程的方式有哪些?")
    );
    assert!(compiled.outline.iter().any(|item| item.title == "Title"));
    assert!(
        !compiled
            .outline
            .iter()
            .any(|item| item.title.contains("Executors")),
        "`4.##` lacks list-marker whitespace and must not become a heading: {:?}",
        compiled.outline
    );
}

#[test]
fn noop_asset_provider_produces_compilable_fallbacks() {
    let md = "# Fallback\n\nInline $x^2$ and:\n\n$$\na + b = c\n$$\n\n```mermaid\ngraph TD\nA-->B\n```\n\n![Missing](missing.png)\n";
    let out = markdown_to_typst(
        md,
        &TypstMarkdownTheme::paper_light(),
        TypstPageMode::PagedA4,
        &NoopAssetProvider,
    )
    .expect("fallback conversion should succeed");
    let compiled = compile_document(&out.typst_source, TypstWorldMode::offline_empty());
    assert!(
        compiled.document.is_some(),
        "fallback Typst should compile cleanly: {:?}",
        compiled.diagnostics
    );
}

#[test]
fn cyclic_footnotes_and_footnote_inside_details_compile_cleanly() {
    let md = r#"Self cycle[^self] and mutual cycle[^a].

<details>
<summary>Notes</summary>

Inside details with footnote[^inner] and <b>inline HTML[^inner]</b>.

</details>

After details paragraph.

[^self]: Points back to [^self].
[^a]: Points to [^b].
[^b]: Points back to [^a].
[^inner]: Footnote body with <i>unclosed tag.
"#;
    let out = markdown_to_typst(
        md,
        &TypstMarkdownTheme::paper_light(),
        TypstPageMode::PagedA4,
        &NoopAssetProvider,
    )
    .expect("cyclic footnotes must not overflow stack");

    assert!(out.typst_source.contains("After details paragraph."));
    assert!(out.typst_source.contains("#footnote["));
    let compiled = compile_document(&out.typst_source, TypstWorldMode::offline_empty());
    let errors = compiled
        .diagnostics
        .iter()
        .filter(|d| d.severity == TypstDiagnosticSeverity::Error)
        .collect::<Vec<_>>();
    assert!(
        errors.is_empty(),
        "expected zero Typst errors: {errors:?}\n---SOURCE---\n{}",
        out.typst_source
    );
    assert!(compiled.document.is_some());
}

#[test]
fn suppressed_single_token_iframe_object_embed_do_not_truncate_document() {
    let md = r#"Before media.

<iframe src="https://example.com/embed"></iframe>

<object data="movie.swf">fallback</object>

<embed src="plugin.swf" type="application/x-shockwave-flash">

Trailing visible paragraph after unsafe media tags.
"#;
    let out = markdown_to_typst(
        md,
        &TypstMarkdownTheme::paper_light(),
        TypstPageMode::PagedA4,
        &NoopAssetProvider,
    )
    .expect("markdown_to_typst should succeed");

    assert!(
        out.typst_source
            .contains("Trailing visible paragraph after unsafe media tags."),
        "document was truncated after suppressed tags:\n{}",
        out.typst_source
    );
    assert!(!out.typst_source.contains("example.com/embed"));
    assert!(!out.typst_source.contains("movie.swf"));
    assert!(!out.typst_source.contains("plugin.swf"));

    let compiled = compile_document(&out.typst_source, TypstWorldMode::offline_empty());
    assert!(
        compiled.document.is_some() && compiled.diagnostics.is_empty(),
        "unexpected diagnostics: {:?}",
        compiled.diagnostics
    );
}

#[test]
fn nested_and_mismatched_inline_html_tags_and_code_remain_balanced() {
    let md = "Code with tags: <code><b>a#b\"c</b></code> and crossed: <kbd><b>x</kbd></b> and trailing text.\n";
    let out = markdown_to_typst(
        md,
        &TypstMarkdownTheme::paper_light(),
        TypstPageMode::PagedA4,
        &NoopAssetProvider,
    )
    .expect("markdown_to_typst should succeed");

    assert!(out.typst_source.contains("trailing text."));
    let compiled = compile_document(&out.typst_source, TypstWorldMode::offline_empty());
    assert!(
        compiled.document.is_some() && compiled.diagnostics.is_empty(),
        "unbalanced inline HTML produced diagnostics: {:?}\n---SOURCE---\n{}",
        compiled.diagnostics,
        out.typst_source
    );
}

#[test]
fn yaml_frontmatter_is_stripped_while_body_horizontal_rules_remain() {
    let md = "\u{feff}---\ntitle: Gmark 渲染总览\ntags:\n  - markdown\n  - gfm\nformula: $E=mc^2$\n---\n\n# Real Title\n\nBody paragraph.\n\n---\n\nAfter rule.\n";
    let out = markdown_to_typst(
        md,
        &TypstMarkdownTheme::paper_light(),
        TypstPageMode::PagedA4,
        &NoopAssetProvider,
    )
    .expect("markdown_to_typst should succeed with YAML frontmatter");

    assert!(
        !out.typst_source.contains("Gmark 渲染总览"),
        "YAML frontmatter title must not leak into Typst output:\n{}",
        out.typst_source
    );
    assert!(
        !out.typst_source.contains("tags:"),
        "YAML frontmatter keys must not leak into Typst output:\n{}",
        out.typst_source
    );
    assert!(out.typst_source.contains("#heading(level: 1)[Real Title]"));
    assert!(out.typst_source.contains("#gmark-hr"));
    assert!(out.typst_source.contains("After rule."));

    let compiled = compile_document(&out.typst_source, TypstWorldMode::offline_empty());
    assert!(
        compiled.document.is_some() && compiled.diagnostics.is_empty(),
        "frontmatter-stripped document must compile cleanly: {:?}",
        compiled.diagnostics
    );

    // Also verify `...` YAML frontmatter closer is stripped cleanly.
    let dot_md = "---\nauthor: test\n...\n\n# Dot Closer\n";
    let dot_out = markdown_to_typst(
        dot_md,
        &TypstMarkdownTheme::paper_light(),
        TypstPageMode::PagedA4,
        &NoopAssetProvider,
    )
    .expect("markdown_to_typst should support `...` frontmatter closer");
    assert!(!dot_out.typst_source.contains("author: test"));
    assert!(
        dot_out
            .typst_source
            .contains("#heading(level: 1)[Dot Closer]")
    );
}

#[test]
fn inline_math_emits_exact_em_baseline_and_generous_height_clamp() {
    struct TallInlineMathProvider;
    impl PreRenderedAssetProvider for TallInlineMathProvider {
        fn render_math_svg(&self, _latex: &str, display_mode: bool) -> Option<PreRenderedMathSvg> {
            assert!(!display_mode);
            Some(PreRenderedMathSvg {
                svg: "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\"><rect width=\"24\" height=\"24\"/></svg>".to_owned(),
                depth_ratio: 0.35,
                height_em: Some(3.60),
            })
        }
    }

    let out = markdown_to_typst(
        "Formula $\\frac{a}{b}$ inline.\n",
        &TypstMarkdownTheme::paper_light(),
        TypstPageMode::PagedA4,
        &TallInlineMathProvider,
    )
    .expect("inline math should convert cleanly");

    assert!(
        out.typst_source.contains("height: 3.60em"),
        "inline math height must not be prematurely capped at 3.0em:\n{}",
        out.typst_source
    );
    assert!(
        out.typst_source.contains("baseline: 1.26em"),
        "inline math baseline must align in exact em units (3.60 * 0.35 = 1.26em):\n{}",
        out.typst_source
    );
}
