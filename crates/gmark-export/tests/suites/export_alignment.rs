// @author kongweiguang

//! Regression tests aligning the export layer (HTML/PDF/PNG) with Live-editor extended syntax:
//! - `ExportThemeColors.highlight_background` and `--vlt-highlight-bg` / `mark` / `sup` / `sub` styles
//! - Global `img` CSS inline-friendliness versus centering of sole-paragraph images/zoom containers
//! - Uniform stripping of leading YAML frontmatter and `Tag::MetadataBlock` filtering
//! - Event-level `==highlight==` -> `<mark>` (avoiding code blocks, inline code, HTML, math, URL params, `===`, `\==`)
//! - `^sup^` / `~sub~` sub/superscript export
//! - GFM bare-URL autolinking (`https://`, `www.`, Wikipedia balanced parens, CJK punctuation boundaries, leading-boundary checks)
//! - `toc.rs` reusing `gmark_markdown::slugify` to eliminate anchor drift
//! - Local relative images nested inside links (`[![alt](./badge.svg)](url)`) and relative images inlined inside tables

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use gmark_export::{
    ClipboardSelection, ExportColor, ExportColorScheme, ExportRequest, ExportTheme,
    ExportThemeColors, export_clipboard_fragment, render_chromium_pdf_html_with_base_dir,
    render_html, render_html_fragment_with_base_dir, render_html_request,
};
use gmark_markdown::slugify;
use uuid::Uuid;

const TINY_PNG: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D', b'R',
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, b'I', b'D', b'A', b'T', 0x78, 0x9c, 0x63, 0x60, 0x00, 0x02, 0x00,
    0x00, 0x05, 0x00, 0x01, 0xe9, 0xfa, 0xdc, 0xd8, 0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D',
    0xae, 0x42, 0x60, 0x82,
];

const TINY_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="#0a84ff"/></svg>"##;

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("gmark-align-{prefix}-{}", Uuid::new_v4()));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn theme_css_exposes_highlight_token_mark_scripts_and_inline_friendly_img_rules() {
    let mut theme = ExportTheme::default();
    assert_eq!(
        theme.colors.highlight_background,
        ExportThemeColors::default_highlight_background(ExportColorScheme::Dark)
    );
    theme.colors.highlight_background = ExportColor {
        red: 250,
        green: 220,
        blue: 120,
        alpha: 0.5,
    };

    let html = render_html("==重点== x^2^ H~2~O", &theme, "ThemeAlign");
    assert!(
        html.contains("--vlt-highlight-bg: rgba(250,220,120,0.500);"),
        "CSS must expose --vlt-highlight-bg from ExportThemeColors: {html}"
    );
    assert!(
        html.contains("mark {") && html.contains("var(--vlt-highlight-bg)"),
        "CSS must style <mark> with --vlt-highlight-bg: {html}"
    );
    assert!(
        html.contains("sup, sub {") && html.contains("line-height: 0;"),
        "CSS must style sup/sub with line-height: 0: {html}"
    );
    assert!(
        !html.contains("img { max-width: 100%; height: auto; display: block; margin: 1rem auto; }"),
        "global img selector must not force display: block on inline images: {html}"
    );
    assert!(
        html.contains("img { max-width: 100%; height: auto; vertical-align: middle; }"),
        "default img selector must stay inline-friendly: {html}"
    );
}

#[test]
fn yaml_frontmatter_is_stripped_cleanly_without_leaking_or_affecting_body_or_toc() {
    let md = concat!(
        "\u{feff}---\n",
        "title: 隐藏元数据\n",
        "author: kongweiguang\n",
        "note: |\n",
        "  ---\n",
        "tags: [rust, markdown]\n",
        "---\n\n",
        "[TOC]\n\n",
        "# 正文标题\n\n",
        "正文内容。\n\n",
        "---\n\n",
        "分隔线后内容。\n",
    );
    let html = render_html(md, &ExportTheme::default(), "Frontmatter");
    assert!(
        !html.contains("隐藏元数据"),
        "frontmatter title leaked: {html}"
    );
    assert!(
        !html.contains("kongweiguang"),
        "frontmatter author leaked: {html}"
    );
    assert!(!html.contains("tags:"), "frontmatter tags leaked: {html}");
    assert!(
        html.contains("<h1 id=\"正文标题\">正文标题</h1>"),
        "body heading missing: {html}"
    );
    assert!(
        html.contains("<hr />"),
        "body horizontal rule must remain: {html}"
    );
    assert!(
        html.contains("分隔线后内容。"),
        "post-hr content missing: {html}"
    );

    // Unclosed leading `---` is not valid YAML frontmatter and must not swallow the document.
    let unclosed = "---\nnot frontmatter\n\n# Still Visible\n";
    let unclosed_html = render_html(unclosed, &ExportTheme::default(), "Unclosed");
    assert!(
        unclosed_html.contains("Still Visible"),
        "unclosed --- must not hide document body: {unclosed_html}"
    );

    // CRLF + `...` closing fence must also strip cleanly.
    let crlf_dots = "---\r\ntitle: secret-meta-value\r\n...\r\n\r\n# CRLF Title\r\n";
    let crlf_html = render_html(crlf_dots, &ExportTheme::default(), "CRLF");
    assert!(
        !crlf_html.contains("secret-meta-value"),
        "CRLF frontmatter leaked: {crlf_html}"
    );
    assert!(
        crlf_html.contains("<h1 id=\"crlf-title\">CRLF Title</h1>"),
        "CRLF body heading missing: {crlf_html}"
    );
}

#[test]
fn highlight_conversion_handles_prose_and_ignores_code_html_math_urls_triple_equals_and_escapes() {
    let md = concat!(
        "普通==高亮==和==**加粗高亮**==以及==含 `code` 高亮==。\n\n",
        "不该高亮：===三等号===、====、== 两端有空格 ==、a == b。\n\n",
        "转义开头：\\==转义开头==。\n\n",
        "转义结尾：==转义结尾\\==。\n\n",
        "双反斜杠后高亮：\\\\==真高亮==。\n\n",
        "实体不高亮：&equals;&equals;实体文本&equals;&equals;。\n\n",
        "交叉嵌套安全：==**交叉未闭合==**。\n\n",
        "行内代码：`==not_mark==`。\n\n",
        "URL 参数：https://example.com/search?a==1&b==2 与 <https://example.com/?token=YWJj==&next=ZGVm==>。\n\n",
        "HTML 属性：<span title=\"==keep_attr==\">safe</span>。\n\n",
        "行内公式：$a == b == c$。\n\n",
        "```rust\n",
        "let ok = a == b && c == d;\n",
        "```\n",
    );
    let html = render_html_fragment_with_base_dir(md, &ExportTheme::default(), None);

    assert!(
        html.contains("<mark>高亮</mark>"),
        "plain highlight missing: {html}"
    );
    assert!(
        html.contains("<mark><strong>加粗高亮</strong></mark>"),
        "nested bold highlight missing: {html}"
    );
    assert!(
        html.contains("<mark>含 <code>code</code> 高亮</mark>"),
        "highlight containing inline code missing: {html}"
    );
    assert!(
        html.contains("===三等号==="),
        "triple equals corrupted: {html}"
    );
    assert!(html.contains("====、"), "quad equals corrupted: {html}");
    assert!(
        html.contains("转义开头：==转义开头==。") && !html.contains("<mark>转义开头</mark>"),
        "escaped opening \\== must stay literal: {html}"
    );
    assert!(
        html.contains("转义结尾：==转义结尾==。") && !html.contains("<mark>转义结尾</mark>"),
        "escaped closing \\== must stay literal: {html}"
    );
    assert!(
        html.contains("双反斜杠后高亮：\\<mark>真高亮</mark>。"),
        "escaped backslash before == must still highlight: {html}"
    );
    assert!(
        html.contains("实体不高亮：==实体文本==。") && !html.contains("<mark>实体文本</mark>"),
        "HTML entity &equals; must not trigger highlight: {html}"
    );
    assert!(
        !html.contains("<mark><strong>交叉未闭合</mark></strong>"),
        "cross-nested markers must never produce malformed HTML: {html}"
    );
    assert!(
        html.contains("== 两端有空格 ==") && !html.contains("<mark> 两端有空格 </mark>"),
        "spaced == must not highlight: {html}"
    );
    assert!(
        html.contains("<code>==not_mark==</code>"),
        "inline code must not highlight: {html}"
    );
    assert!(
        html.contains("href=\"https://example.com/search?a==1&amp;b==2\"")
            && !html.contains("<mark>1&amp;b</mark>"),
        "bare URL query params must not highlight: {html}"
    );
    assert!(
        html.contains("href=\"https://example.com/?token=YWJj==&amp;next=ZGVm==\""),
        "bracketed autolink query params must not highlight: {html}"
    );
    assert!(
        html.contains("title=\"==keep_attr==\""),
        "HTML attribute must not highlight: {html}"
    );
    assert!(
        html.contains("let ok = a == b &amp;&amp; c == d;"),
        "code block must not highlight: {html}"
    );
}

#[test]
fn superscript_subscript_and_strikethrough_export_consistently() {
    let md = concat!(
        "公式 x^2^ + y^n+1^，化学式 H~2~O，中文^上标^，以及 ~~删除线~~ 和 `x^2^`。\n\n",
        "转义：x\\^2\\^ 与 H\\~2\\~O；URL：https://example.com/a~1~b 与 [文档](https://example.com/x^2^)。\n",
    );
    let html = render_html_fragment_with_base_dir(md, &ExportTheme::default(), None);

    assert!(html.contains("x<sup>2</sup>"), "x^2^ missing: {html}");
    assert!(html.contains("y<sup>n+1</sup>"), "y^n+1^ missing: {html}");
    assert!(html.contains("H<sub>2</sub>O"), "H~2~O missing: {html}");
    assert!(
        html.contains("中文<sup>上标</sup>"),
        "unicode sup missing: {html}"
    );
    assert!(
        html.contains("<del>删除线</del>"),
        "strikethrough broken: {html}"
    );
    assert!(
        html.contains("<code>x^2^</code>"),
        "inline code sup corrupted: {html}"
    );
    assert!(
        html.contains("转义：x^2^ 与 H~2~O"),
        "escaped sup/sub must stay literal: {html}"
    );
    assert!(
        html.contains("<a href=\"https://example.com/a~1~b\">https://example.com/a~1~b</a>"),
        "bare URL with ~1~ must not become subscript: {html}"
    );
    assert!(
        html.contains("href=\"https://example.com/x%5E2%5E\"")
            || html.contains("href=\"https://example.com/x^2^\""),
        "markdown link URL with ^2^ must stay intact: {html}"
    );
}

#[test]
fn bare_url_autolinks_match_gfm_and_cjk_boundaries() {
    let md = concat!(
        "访问 https://github.com/kongweiguang/gmark。\n\n",
        "官网（详见 www.example.com/docs）和参考 https://en.wikipedia.org/wiki/Markdown_(markup_language)，以及 (https://en.wikipedia.org/wiki/Rust_(programming_language))!\n\n",
        "本地服务 http://localhost:3000/api；高亮链接 ==https://example.org/mark==。\n\n",
        "避免嵌套：[visit https://nested.test](https://outer.test) 与 <a href=\"https://raw.test\">https://raw.test</a>。\n\n",
        "不应自动链接：foohttps://example.com、a/www.example.com、www.、www..com、www.bad_host.com、`https://code.example.com`。\n",
    );
    let html = render_html_fragment_with_base_dir(md, &ExportTheme::default(), None);

    assert!(
        html.contains("<a href=\"https://github.com/kongweiguang/gmark\">https://github.com/kongweiguang/gmark</a>。"),
        "https bare URL with trailing Chinese period failed: {html}"
    );
    assert!(
        html.contains("（详见 <a href=\"https://www.example.com/docs\">www.example.com/docs</a>）"),
        "www bare URL inside Chinese parens failed: {html}"
    );
    assert!(
        html.contains("<a href=\"https://en.wikipedia.org/wiki/Markdown_(markup_language)\">https://en.wikipedia.org/wiki/Markdown_(markup_language)</a>，"),
        "Wikipedia balanced parens with Chinese comma failed: {html}"
    );
    assert!(
        html.contains("(<a href=\"https://en.wikipedia.org/wiki/Rust_(programming_language)\">https://en.wikipedia.org/wiki/Rust_(programming_language)</a>)!"),
        "parenthesized Wikipedia URL failed: {html}"
    );
    assert!(
        html.contains("<a href=\"http://localhost:3000/api\">http://localhost:3000/api</a>；"),
        "localhost bare URL failed: {html}"
    );
    assert!(
        html.contains(
            "<mark><a href=\"https://example.org/mark\">https://example.org/mark</a></mark>"
        ),
        "highlighted bare URL failed: {html}"
    );
    assert!(
        html.contains("<a href=\"https://outer.test\">visit https://nested.test</a>"),
        "bare URL inside Markdown link must not create nested <a>: {html}"
    );
    assert!(
        html.contains("href=\"https://raw.test\"")
            && html.contains(">https://raw.test</a>")
            && !html.contains("><a href=\"https://raw.test\""),
        "bare URL inside raw HTML <a> must not create nested <a>: {html}"
    );
    assert!(
        !html.contains("href=\"https://example.com\"") && html.contains("foohttps://example.com"),
        "foohttps:// must not autolink: {html}"
    );
    assert!(
        !html.contains("href=\"https://www.example.com\"") && html.contains("a/www.example.com"),
        "a/www. must not autolink: {html}"
    );
    assert!(
        !html.contains("href=\"https://www.bad_host.com\""),
        "www domain with underscore in last two segments must not autolink: {html}"
    );
    assert!(
        html.contains("<code>https://code.example.com</code>"),
        "code span URL must not autolink: {html}"
    );
}

#[test]
fn bare_url_autolinks_handle_localhost_braces_and_isolated_semicolon() {
    let md = concat!(
        "本地接口 http://localhost:3000/api; 以及 https://LOCALHOST。\n\n",
        "花括号包裹：{https://example.com} 与配平模板 {https://example.com/items/{id}}。\n\n",
        "孤立分号：https://example.com/docs; 后续内容。\n\n",
        "拒绝非法域名：www.localhost、www.localhost:3000、https://bad_domain.com、http://localhost:abc。\n",
    );
    let html = render_html_fragment_with_base_dir(md, &ExportTheme::default(), None);

    assert!(
        html.contains("<a href=\"http://localhost:3000/api\">http://localhost:3000/api</a>;"),
        "localhost with port and isolated trailing ASCII semicolon failed: {html}"
    );
    assert!(
        html.contains("<a href=\"https://LOCALHOST\">https://LOCALHOST</a>。"),
        "case-insensitive https://LOCALHOST bare URL failed: {html}"
    );
    assert!(
        html.contains("{<a href=\"https://example.com\">https://example.com</a>}"),
        "braced bare URL must not swallow trailing closing brace: {html}"
    );
    assert!(
        html.contains(
            "{<a href=\"https://example.com/items/%7Bid%7D\">https://example.com/items/{id}</a>}"
        ) || html.contains(
            "{<a href=\"https://example.com/items/{id}\">https://example.com/items/{id}</a>}"
        ),
        "balanced braces inside URL must be preserved while outer brace is trimmed: {html}"
    );
    assert!(
        html.contains(
            "<a href=\"https://example.com/docs\">https://example.com/docs</a>; 后续内容。"
        ),
        "isolated trailing ASCII semicolon must be stripped from bare URL: {html}"
    );
    assert!(
        !html.contains("href=\"https://www.localhost\"")
            && !html.contains("href=\"https://www.localhost:3000\"")
            && html.contains("www.localhost、www.localhost:3000"),
        "www.localhost must remain rejected: {html}"
    );
    assert!(
        !html.contains("href=\"https://bad_domain.com\"")
            && html.contains("https://bad_domain.com"),
        "http(s) domain with underscore in last two segments must be rejected: {html}"
    );
    assert!(
        !html.contains("href=\"http://localhost:abc\"") && html.contains("http://localhost:abc"),
        "non-numeric port on localhost must be rejected: {html}"
    );
}

#[test]
fn toc_heading_ids_reuse_gmark_markdown_slugify_without_drift() {
    let headings = [
        "1. 快速上手（基础）",
        "API & Architecture — v2.0",
        "==重点== 章节",
    ];
    let md = format!(
        "[TOC]\n\n# {}\n\n## {}\n\n## {}\n",
        headings[0], headings[1], headings[2]
    );
    let html = render_html(&md, &ExportTheme::default(), "SlugAlign");

    let expected_0 = slugify(headings[0]);
    let expected_1 = slugify(headings[1]);
    let expected_2 = slugify("重点 章节");

    assert!(
        html.contains(&format!("href=\"#{expected_0}\""))
            && html.contains(&format!("<h1 id=\"{expected_0}\">")),
        "CJK punctuation heading slug drifted (expected {expected_0}): {html}"
    );
    assert!(
        html.contains(&format!("href=\"#{expected_1}\""))
            && html.contains(&format!("<h2 id=\"{expected_1}\">")),
        "ASCII punctuation heading slug drifted (expected {expected_1}): {html}"
    );
    assert!(
        html.contains(&format!("href=\"#{expected_2}\""))
            && html.contains(&format!("<h2 id=\"{expected_2}\">")),
        "highlighted heading slug drifted (expected {expected_2}): {html}"
    );
}

#[test]
fn inline_images_linked_badges_and_table_images_inline_without_block_wrapping() {
    let dir = TempDir::new("inline-badges");
    let workspace = dir.path().join("workspace");
    let docs = workspace.join("docs");
    let assets = workspace.join("assets");
    fs::create_dir_all(&docs).expect("create docs");
    fs::create_dir_all(&assets).expect("create assets");
    fs::write(docs.join("badge.svg"), TINY_SVG).expect("write badge svg");
    fs::write(docs.join("icon.png"), TINY_PNG).expect("write icon png");
    fs::write(assets.join("logo.svg"), TINY_SVG).expect("write logo svg");

    let md = concat!(
        "行内图 ![icon](./icon.png) 与链接徽章 [![badge](./badge.svg)](https://github.com/kongweiguang/gmark) 同行。\n\n",
        "[![b1](./badge.svg)](https://a.test) [![b2](../assets/logo.svg)](https://b.test)\n\n",
        "![standalone](./icon.png)\n\n",
        "[![standalone-linked](./badge.svg)](https://c.test)\n\n",
        "| 图标 | 徽章 |\n|---|---|\n| ![cell](./icon.png) | [![cell-badge](./badge.svg)](https://d.test) |\n",
    );

    let theme = ExportTheme::default();
    let request = ExportRequest::new(md, &theme, "Images")
        .with_base_path(Some(&docs))
        .with_allowed_root(Some(&workspace));
    let html = render_html_request(&request, &AtomicBool::new(false)).expect("render html");

    assert!(
        !html.contains("src=\"./badge.svg\"")
            && !html.contains("src=\"./icon.png\"")
            && !html.contains("src=\"../assets/logo.svg\""),
        "all local relative images (inline, linked, parent-relative, table) must be inlined: {html}"
    );
    assert_eq!(
        html.matches("data:image/svg+xml;base64,").count(),
        5,
        "expected 5 inlined SVG badges/logos: {html}"
    );
    assert_eq!(
        html.matches("data:image/png;base64,").count(),
        3,
        "expected 3 inlined PNG icons: {html}"
    );
    assert_eq!(
        html.matches("class=\"gmark-image-block\"").count(),
        2,
        "only the 2 genuine standalone image paragraphs should get .gmark-image-block: {html}"
    );
    assert!(
        html.contains("<p>行内图 <img ") && html.contains("<p><a href=\"https://a.test\"><img "),
        "inline image paragraphs and multi-badge rows must stay plain <p>: {html}"
    );
}

#[test]
fn pdf_html_clipboard_and_scaled_image_container_share_aligned_pipeline() {
    let dir = TempDir::new("shared-pipeline");
    fs::write(dir.path().join("photo.png"), TINY_PNG).expect("write png");

    let md = concat!(
        "---\n",
        "title: HiddenMeta\n",
        "---\n\n",
        "==要点== x^2^ H~2~O https://example.com\n\n",
        "![Scaled](./photo.png){width=50%}\n",
    );
    let theme = ExportTheme::default();
    let pdf_html = render_chromium_pdf_html_with_base_dir(md, &theme, "PdfAlign", Some(dir.path()));
    let clipboard = export_clipboard_fragment(
        ClipboardSelection::Markdown {
            markdown: md.to_owned(),
        },
        &theme,
        Some(dir.path()),
    );

    assert!(
        !pdf_html.contains("HiddenMeta"),
        "PDF HTML leaked frontmatter"
    );
    assert!(
        pdf_html.contains("--vlt-highlight-bg:"),
        "PDF CSS missing highlight token"
    );
    assert!(
        pdf_html.contains("<mark>要点</mark>"),
        "PDF HTML missing <mark>"
    );
    assert!(pdf_html.contains("x<sup>2</sup>"), "PDF HTML missing <sup>");
    assert!(
        pdf_html.contains("H<sub>2</sub>O"),
        "PDF HTML missing <sub>"
    );
    assert!(
        pdf_html.contains("<a href=\"https://example.com\">https://example.com</a>"),
        "PDF HTML missing bare URL autolink"
    );
    assert!(
        pdf_html.contains("<div class=\"gmark-scaled-image\"><img src=\"data:image/png;base64,"),
        "scaled standalone image must use .gmark-scaled-image block container: {pdf_html}"
    );
    assert!(
        !clipboard.html.contains("HiddenMeta"),
        "clipboard HTML leaked frontmatter"
    );
    assert!(
        clipboard.html.contains("<mark>要点</mark>"),
        "clipboard HTML missing <mark>"
    );
}
