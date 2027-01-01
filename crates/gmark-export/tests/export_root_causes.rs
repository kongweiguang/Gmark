// @author kongweiguang

//! Regression tests for unified export pipeline, typography/CSS fixes, fence tracking,
//! root-bounded local image resolution, preprocessing cancellation, and hex math SVG helpers.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use gmark_export::{
    ClipboardSelection, ExportBackend, ExportCancellation, ExportColor, ExportEngine, ExportLocale,
    ExportMediaDisplay, ExportMediaMode, ExportOptions, ExportRequest, ExportTheme,
    export_clipboard_fragment_with_options, prepare_html_resources_with_options,
    render_chromium_pdf_html_request, render_chromium_pdf_html_with_options,
    render_html_fragment_request, render_html_fragment_with_options, render_html_request,
    render_html_with_options, render_latex_svg_hex, render_pdf_cancellable_with_options,
    render_pdf_request, render_pdf_request_with_backend, render_png_cancellable_with_options,
    render_png_request_with_backend, resolve_local_image_path_with_root,
};
use uuid::Uuid;

const TINY_PNG: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D', b'R',
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, b'I', b'D', b'A', b'T', 0x78, 0x9c, 0x63, 0x60, 0x00, 0x02, 0x00,
    0x00, 0x05, 0x00, 0x01, 0xe9, 0xfa, 0xdc, 0xd8, 0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D',
    0xae, 0x42, 0x60, 0x82,
];

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("gmark-rc-{prefix}-{}", Uuid::new_v4()));
        fs::create_dir_all(&path).expect("create temp test dir");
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

struct CancelAfterChecks {
    remaining: AtomicUsize,
}

impl CancelAfterChecks {
    fn new(checks_before_cancel: usize) -> Self {
        Self {
            remaining: AtomicUsize::new(checks_before_cancel),
        }
    }
}

impl ExportCancellation for CancelAfterChecks {
    fn is_cancelled(&self) -> bool {
        let current = self.remaining.load(Ordering::Acquire);
        if current == 0 {
            true
        } else {
            self.remaining.fetch_sub(1, Ordering::AcqRel);
            false
        }
    }
}

struct MockTypstBackend {
    pdf_bytes: Vec<u8>,
    png_bytes: Vec<u8>,
}

impl ExportBackend for MockTypstBackend {
    fn render_pdf(
        &self,
        request: &ExportRequest<'_>,
        cancelled: &dyn ExportCancellation,
    ) -> anyhow::Result<Vec<u8>> {
        if cancelled.is_cancelled() {
            anyhow::bail!("export cancelled");
        }
        assert_eq!(request.options.engine, ExportEngine::Typst);
        Ok(self.pdf_bytes.clone())
    }

    fn render_png(
        &self,
        request: &ExportRequest<'_>,
        cancelled: &dyn ExportCancellation,
    ) -> anyhow::Result<Vec<u8>> {
        if cancelled.is_cancelled() {
            anyhow::bail!("export cancelled");
        }
        assert_eq!(request.options.engine, ExportEngine::Typst);
        Ok(self.png_bytes.clone())
    }
}

#[test]
fn typography_font_family_sanitizes_css_and_includes_cjk_and_tibetan_fallbacks() {
    let mut theme = ExportTheme::default();
    assert_eq!(theme.typography.font_family, None);

    let default_html = gmark_export::render_html("# Hello", &theme, "Doc");
    for fallback in [
        "\"PingFang SC\"",
        "\"Hiragino Sans GB\"",
        "\"Microsoft YaHei UI\"",
        "\"Noto Sans CJK SC\"",
        "\"Noto Serif Tibetan\"",
        "\"Microsoft Himalaya\"",
    ] {
        assert!(
            default_html.contains(fallback),
            "default CSS missing fallback font {fallback}"
        );
    }

    theme.typography.font_family = Some("Source Han Sans SC".to_owned());
    let custom_html = gmark_export::render_html("# Hello", &theme, "Doc");
    assert!(
        custom_html.contains("font-family: \"Source Han Sans SC\", system-ui"),
        "custom font_family must be quoted and prepended: {custom_html}"
    );

    for malicious in [
        "Evil\"; } body { display: none; } /*",
        "</style><script>alert(1)</script>",
        "Bad\nFont",
        "Bad\0Font",
    ] {
        theme.typography.font_family = Some(malicious.to_owned());
        let html = gmark_export::render_html("# Hello", &theme, "Doc");
        assert!(
            !html.contains("display: none"),
            "CSS injection leaked from {malicious:?}"
        );
        assert!(
            !html.contains("<script>alert(1)</script>"),
            "script injection leaked from {malicious:?}"
        );
        assert!(
            html.contains("font-family: system-ui,"),
            "malicious font_family should fall back to safe default chain for {malicious:?}"
        );
    }
}

#[test]
fn typography_font_family_exports_vscode_and_chinese_comma_stacks() {
    for raw in [
        "Liga SFMono Nerd Font,'LXGW WenKai Mono Medium', monospace",
        "Liga SFMono Nerd Font，'LXGW WenKai Mono Medium'，monospace",
    ] {
        let mut theme = ExportTheme::default();
        theme.typography.font_family = Some(raw.to_owned());
        theme.typography.mono_font_family = Some(raw.to_owned());
        let html = gmark_export::render_html("# Hello\n\n`code`", &theme, "Doc");
        assert!(
            html.contains(
                r#"font-family: "Liga SFMono Nerd Font", "LXGW WenKai Mono Medium", monospace, system-ui"#
            ),
            "body CSS font-family stack should split cleanly for {raw:?}: {html}"
        );
        assert!(
            html.contains(
                r#"font-family: "Liga SFMono Nerd Font", "LXGW WenKai Mono Medium", monospace, "SFMono-Regular""#
            ),
            "mono CSS font-family stack should split cleanly for {raw:?}: {html}"
        );
    }
}

#[test]
fn typography_font_family_tolerates_dangling_quotes_and_skips_only_bad_segments() {
    let mut theme = ExportTheme::default();
    theme.typography.font_family =
        Some("Liga SFMono Nerd Font, 'LXGW WenKai Mono Medium".to_owned());
    let html = gmark_export::render_html("# Hello", &theme, "Doc");
    assert!(
        html.contains(
            r#"font-family: "Liga SFMono Nerd Font", "LXGW WenKai Mono Medium", system-ui"#
        ),
        "dangling quote must not drop valid font stack: {html}"
    );

    let oversized = "A".repeat(140);
    theme.typography.font_family = Some(format!(
        "Arial; background: url(evil), {oversized}, \"Good Sans, 'Fallback Mono"
    ));
    let mixed_html = gmark_export::render_html("# Hello", &theme, "Doc");
    assert!(
        mixed_html.contains(r#"font-family: "Good Sans", "Fallback Mono", system-ui"#),
        "invalid/oversized segment must be skipped without dropping valid fonts: {mixed_html}"
    );
    assert!(!mixed_html.contains("url(evil)"));
    assert!(!mixed_html.contains(&oversized));

    theme.typography.font_family = Some("Arial; background: url(evil)".to_owned());
    let blocked_html = gmark_export::render_html("# Hello", &theme, "Doc");
    assert!(blocked_html.contains("font-family: system-ui,"));
    assert!(!blocked_html.contains("url(evil)"));
}

#[test]
fn theme_css_fixes_comment_background_and_pdf_print_pagination_rules() {
    let theme = ExportTheme::default();
    let html = gmark_export::render_html("<!-- note -->", &theme, "Doc");
    assert!(
        html.contains(".vlt-comment { white-space: pre-wrap; padding: 0; border: 0; background-color: var(--vlt-comment-bg);"),
        ".vlt-comment must honor --vlt-comment-bg instead of transparent"
    );

    let pdf_html = gmark_export::render_chromium_pdf_html_with_base_dir(
        "# H1\n\n| A |\n|-|\n| 1 |",
        &theme,
        "Doc",
        None,
    );
    let print_section = pdf_html
        .split("@media print")
        .nth(1)
        .expect("print media block");
    assert!(
        !print_section.contains("table, blockquote, pre"),
        "print CSS must NOT apply break-inside: avoid to entire table/pre blocks: {print_section}"
    );
    assert!(
        print_section.contains(
            r#"tr, figure, blockquote, blockquote[class*="markdown-alert-"], .vlt-math, .vlt-mermaid { break-inside: avoid; }"#
        ),
        "print CSS must keep break-inside: avoid on atomic elements: {print_section}"
    );
    assert!(
        print_section.contains("h1, h2, h3, h4, h5, h6 { break-after: avoid; }"),
        "print CSS must keep headings attached to following content: {print_section}"
    );
}

#[test]
fn export_request_threads_locale_engine_and_pluggable_typst_backend() {
    assert_eq!(ExportEngine::default(), ExportEngine::Typst);
    assert_eq!(ExportOptions::default().engine, ExportEngine::Typst);

    let dir = TempDir::new("locale-pipeline");
    fs::write(dir.path().join("spec.pdf"), b"%PDF-1.4").expect("write pdf");
    let md =
        "[Spec](./spec.pdf)\n\n[Missing](./missing.pdf)\n\n[Bad](vbscript:x \"gmark:resource\")\n";
    let theme = ExportTheme::default();
    let options = ExportOptions {
        media_display: ExportMediaDisplay {
            image: ExportMediaMode::Inline,
            video_audio: ExportMediaMode::Card,
            file: ExportMediaMode::Card,
        },
        locale: ExportLocale::EnUs,
        allowed_root: None,
        engine: ExportEngine::Typst,
        ..ExportOptions::default()
    };

    let html = render_html_with_options(md, &theme, "Doc", Some(dir.path()), &options);
    let pdf_html =
        render_chromium_pdf_html_with_options(md, &theme, "Doc", Some(dir.path()), &options);
    let fragment = render_html_fragment_with_options(md, &theme, Some(dir.path()), &options);
    let clipboard = export_clipboard_fragment_with_options(
        ClipboardSelection::Markdown {
            markdown: md.to_owned(),
        },
        &theme,
        Some(dir.path()),
        &options,
    );

    for rendered in [&html, &pdf_html, &fragment, &clipboard.html] {
        assert!(
            rendered.contains(">Ready<"),
            "missing English Ready: {rendered}"
        );
        assert!(
            rendered.contains(">Missing<"),
            "missing English Missing: {rendered}"
        );
        assert!(
            rendered.contains(">Unsupported protocol<"),
            "missing English Unsupported protocol: {rendered}"
        );
        assert!(
            !rendered.contains("就绪"),
            "leaked Chinese 就绪: {rendered}"
        );
        assert!(
            !rendered.contains("文件不存在"),
            "leaked Chinese 文件不存在: {rendered}"
        );
    }

    let prepared = prepare_html_resources_with_options(
        md,
        Some(dir.path()),
        &dir.path().join("out.html"),
        &AtomicBool::new(false),
        None,
        &options,
    )
    .expect("prepare resources with options.locale");
    assert!(prepared.markdown.contains(">Ready<"));
    assert!(!prepared.markdown.contains("就绪"));
    prepared.cleanup_created();

    let request = ExportRequest::new(md, &theme, "Doc")
        .with_base_path(Some(dir.path()))
        .with_options(options);
    let not_cancelled = AtomicBool::new(false);
    let html_req = render_html_request(&request, &not_cancelled).expect("html request");
    let pdf_html_req =
        render_chromium_pdf_html_request(&request, &not_cancelled).expect("pdf html request");
    let frag_req = render_html_fragment_request(&request, &not_cancelled).expect("frag request");
    assert!(html_req.contains(">Ready<"));
    assert!(pdf_html_req.contains(">Ready<"));
    assert!(frag_req.contains(">Ready<"));

    // Explicitly passing `None` backend returns a clear diagnostic error.
    let unconfigured = render_pdf_request_with_backend(&request, None, &not_cancelled)
        .expect_err("explicit None Typst backend must return explicit error");
    assert!(
        unconfigured.to_string().contains("Typst"),
        "expected Typst error, got: {unconfigured}"
    );

    // Default `render_pdf_request` uses the wired pure-Rust Typst backend to produce real PDF bytes.
    let real_typst_pdf =
        render_pdf_request(&request, &not_cancelled).expect("default Typst PDF export");
    assert!(
        real_typst_pdf.starts_with(b"%PDF-"),
        "default Typst backend must emit a valid PDF header"
    );

    // With a plugged-in backend, Typst requests route directly to the backend.
    let backend = MockTypstBackend {
        pdf_bytes: b"%PDF-1.7\n".to_vec(),
        png_bytes: TINY_PNG.to_vec(),
    };
    assert_eq!(
        render_pdf_request_with_backend(&request, Some(&backend), &not_cancelled).expect("pdf"),
        b"%PDF-1.7\n"
    );
    assert_eq!(
        render_png_request_with_backend(&request, Some(&backend), &not_cancelled).expect("png"),
        TINY_PNG
    );
}

#[test]
fn preprocessing_honors_cooperative_cancellation_before_browser_launch() {
    let theme = ExportTheme::default();
    let md = concat!(
        "$$\n\\frac{1}{2}\n$$\n\n",
        "$$\n\\frac{3}{4}\n$$\n\n",
        "```mermaid\nflowchart LR\nA --> B\n```\n\n",
        "```mermaid\nflowchart TD\nC --> D\n```\n",
    );
    let request = ExportRequest::new(md, &theme, "CancelTest").with_engine(ExportEngine::Browser);

    // Cancel mid-preprocessing (after a few checks, well before browser launch).
    let mid_cancel = CancelAfterChecks::new(3);
    let err = render_html_request(&request, &mid_cancel).expect_err("should cancel during rewrite");
    assert_eq!(err.to_string(), "export cancelled");

    let pdf_cancel = CancelAfterChecks::new(3);
    let pdf_err = render_pdf_cancellable_with_options(
        md,
        &theme,
        "CancelTest",
        None,
        &ExportOptions::default(),
        &pdf_cancel,
    )
    .expect_err("PDF export should cancel during preprocessing");
    assert_eq!(pdf_err.to_string(), "export cancelled");

    let png_cancel = CancelAfterChecks::new(3);
    let png_err = render_png_cancellable_with_options(
        md,
        &theme,
        "CancelTest",
        None,
        &ExportOptions::default(),
        &png_cancel,
    )
    .expect_err("PNG export should cancel during preprocessing");
    assert_eq!(png_err.to_string(), "export cancelled");
}

#[test]
fn mermaid_rewriter_respects_outer_non_mermaid_code_fences() {
    let theme = ExportTheme::default();
    let md = concat!(
        "````markdown\n",
        "```mermaid\n",
        "flowchart LR\n",
        "A --> B\n",
        "```\n",
        "````\n\n",
        "~~~markdown\n",
        "```mermaid\n",
        "sequenceDiagram\n",
        "Alice->>Bob: hi\n",
        "```\n",
        "~~~\n\n",
        "```mermaid\n",
        "flowchart LR\n",
        "Real --> Diagram\n",
        "```\n",
    );
    let html = gmark_export::render_html(md, &theme, "FenceTest");
    assert_eq!(
        html.matches("class=\"vlt-mermaid\"").count(),
        1,
        "only the top-level mermaid block should render; fenced examples must stay code: {html}"
    );
    assert!(
        html.contains("flowchart LR\nA --&gt; B") || html.contains("```mermaid"),
        "nested mermaid example code must remain intact: {html}"
    );
}

#[test]
fn scaled_standalone_images_inline_in_single_pass_and_reject_unsafe_urls() {
    let dir = TempDir::new("scaled-img");
    fs::write(dir.path().join("photo.png"), TINY_PNG).expect("write png");

    let md = concat!(
        "![Local](photo.png){width=60%}\n\n",
        "![Danger](javascript:alert(1)){width=50%}\n",
    );
    let html = gmark_export::render_html_with_base_dir(
        md,
        &ExportTheme::default(),
        "Scaled",
        Some(dir.path()),
    );
    assert!(
        html.contains("<img src=\"data:image/png;base64,")
            && html.contains("style=\"zoom: 100%; width: 60%;\""),
        "scaled local image must inline directly: {html}"
    );
    assert!(
        !html.to_ascii_lowercase().contains("javascript:"),
        "unsafe scaled image URL must never survive into HTML: {html}"
    );
}

#[test]
fn allowed_root_permits_bounded_parent_traversal_and_blocks_escapes_and_symlinks() {
    let outer = TempDir::new("img-root-outer");
    let workspace = outer.path().join("workspace");
    let docs = workspace.join("docs");
    let assets = workspace.join("assets");
    fs::create_dir_all(&docs).expect("create docs");
    fs::create_dir_all(&assets).expect("create assets");

    let asset_logo = assets.join("logo.png");
    let outside_secret = outer.path().join("secret.png");
    fs::write(&asset_logo, TINY_PNG).expect("write workspace asset");
    fs::write(&outside_secret, TINY_PNG).expect("write outside secret");

    // 1. Without allowed_root, `../assets/logo.png` is strictly rejected.
    assert_eq!(
        resolve_local_image_path_with_root("../assets/logo.png", Some(&docs), None),
        None
    );

    // 2. With allowed_root = workspace, `../assets/logo.png` resolves cleanly and inlines.
    let resolved =
        resolve_local_image_path_with_root("../assets/logo.png", Some(&docs), Some(&workspace));
    assert_eq!(
        resolved,
        Some(fs::canonicalize(&asset_logo).expect("canonical asset"))
    );

    let theme = ExportTheme::default();
    let request = ExportRequest::new("![Logo](../assets/logo.png)", &theme, "RootTest")
        .with_base_path(Some(&docs))
        .with_allowed_root(Some(&workspace));
    let html = render_html_request(&request, &AtomicBool::new(false)).expect("render with root");
    assert!(
        html.contains("data:image/png;base64,"),
        "bounded parent-relative image inside allowed_root must inline: {html}"
    );

    // 3. Escaping above allowed_root is rejected even with allowed_root set.
    for blocked in [
        "../../secret.png",
        "../../workspace/assets/logo.png",
        "%2e%2e%2fassets%2flogo.png",
        "../assets%2flogo.png",
    ] {
        assert_eq!(
            resolve_local_image_path_with_root(blocked, Some(&docs), Some(&workspace)),
            None,
            "path {blocked:?} must be rejected"
        );
    }

    // 4. Symlink / junction directory inside workspace pointing outside is rejected.
    let linked_dir = workspace.join("linked");
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &linked_dir.to_string_lossy(),
                &outer.path().to_string_lossy(),
            ])
            .status()
            .expect("mklink /J");
        assert!(status.success());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outer.path(), &linked_dir).expect("symlink dir");
    }

    assert_eq!(
        resolve_local_image_path_with_root("../linked/secret.png", Some(&docs), Some(&workspace)),
        None,
        "junction/symlink directory inside allowed_root must be rejected"
    );
    assert_eq!(
        resolve_local_image_path_with_root(
            "../linked/../assets/logo.png",
            Some(&docs),
            Some(&workspace)
        ),
        None,
        "path traversing a symlink component before .. must be rejected"
    );
}

#[test]
fn render_latex_svg_hex_emits_hex_color_and_depth_metrics() {
    let color = ExportColor::opaque(0x1d, 0x1f, 0x23);
    let rendered = render_latex_svg_hex(r"\frac{a+b}{c+d}", color, 16.0).expect("render latex");
    assert!(rendered.svg.contains("<svg"), "expected svg root");
    assert!(
        rendered.svg.contains("#1d1f23"),
        "expected hex color #1d1f23 in svg: {}",
        rendered.svg
    );
    assert!(
        !rendered.svg.contains("rgba(0,0,0,1)") && !rendered.svg.contains("rgba(0, 0, 0, 1)"),
        "raw rgba black must be recolored to hex"
    );
    assert!(rendered.width_em > 0.0);
    assert!(rendered.height_em > 0.0);
    assert!(rendered.depth_em > 0.0);
    assert!(
        rendered.total_height_em > rendered.height_em + rendered.depth_em + 0.5,
        "total_height_em ({}) must include 2*padding/font_size on top of height_em ({}) + depth_em ({})",
        rendered.total_height_em,
        rendered.height_em,
        rendered.depth_em
    );
    assert!(
        rendered.baseline_em > rendered.depth_em + 0.2,
        "baseline_em ({}) must include bottom padding/font_size on top of depth_em ({})",
        rendered.baseline_em,
        rendered.depth_em
    );
    assert!(
        ((rendered.baseline_em / rendered.total_height_em) - f64::from(rendered.depth_ratio)).abs()
            < 1e-4,
        "depth_ratio must match baseline_em / total_height_em"
    );
    assert!(
        rendered.depth_ratio > 0.0 && rendered.depth_ratio < 1.0,
        "depth_ratio should be strictly within (0, 1), got {}",
        rendered.depth_ratio
    );
}

#[test]
fn inline_math_total_height_accounts_for_padding_and_prevents_micro_scaling() {
    let color = ExportColor::opaque(0x1d, 0x1f, 0x23);
    for expr in [
        r"E = mc^2",
        r"S = \pi r^2",
        r"y = \beta_0 + \beta_1 x + \varepsilon",
    ] {
        let rendered = render_latex_svg_hex(expr, color, 16.0).expect("render inline expr");
        let scaled_height = rendered.total_height_em * 1.12;
        assert!(
            scaled_height >= 1.45,
            "inline expr `{expr}` scaled SVG height ({scaled_height:.2}em) must include padding so glyphs stay body-sized"
        );
        assert!(
            rendered.baseline_em > 0.30,
            "inline expr `{expr}` baseline_em ({:.2}em) must include bottom SVG padding",
            rendered.baseline_em
        );
    }
}

#[test]
fn typst_default_backend_renders_markdown_with_math_mermaid_and_native_typst_docs() {
    use gmark_export::{
        render_png_request, render_typst_doc_pdf, render_typst_doc_png, render_typst_doc_svg,
        render_typst_source,
    };

    let theme = ExportTheme::default();
    let md = concat!(
        "---\n",
        "title: Hidden Frontmatter\n",
        "tags:\n",
        "  - secret-tag\n",
        "---\n\n",
        "# Typst Integration Test\n\n",
        "Inline math $a^2 + b^2 = c^2$ and CJK 中文排版。\n\n",
        "$$\n\\frac{1}{2} + \\frac{1}{3} = \\frac{5}{6}\n$$\n\n",
        "```mermaid\nflowchart LR\n  A[Start] --> B[End]\n```\n",
    );
    let request = ExportRequest::new(md, &theme, "Integration");
    let cancel = AtomicBool::new(false);

    let pdf = render_pdf_request(&request, &cancel).expect("Typst default PDF export");
    assert!(pdf.starts_with(b"%PDF-"));

    let png = render_png_request(&request, &cancel).expect("Typst default PNG export");
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));

    let typ_src = render_typst_source(&request, &cancel).expect("Markdown -> .typ source");
    assert!(typ_src.contains("#heading(level: 1)[Typst Integration Test]"));
    assert!(
        !typ_src.contains("Hidden Frontmatter") && !typ_src.contains("secret-tag"),
        "YAML frontmatter must not leak into exported .typ source"
    );

    let native_typ = "= Native Doc\n\nHello Typst 0.15.\n";
    let doc_pdf = render_typst_doc_pdf(native_typ, None, None, &cancel).expect("native Typst PDF");
    assert!(doc_pdf.starts_with(b"%PDF-"));
    let doc_png = render_typst_doc_png(native_typ, None, None, &cancel).expect("native Typst PNG");
    assert!(doc_png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let doc_svgs = render_typst_doc_svg(native_typ, None, None, &cancel).expect("native Typst SVG");
    assert_eq!(doc_svgs.len(), 1);
    assert!(doc_svgs[0].contains("<svg"));
}

#[test]
fn single_pass_pipeline_preserves_comments_math_toc_and_blocks_slot_spoofing() {
    let md = concat!(
        "[TOC]\n\n",
        "# Energy $E=mc^2$\n\n",
        "<!-- plain comment with <tag> -->\n\n",
        "<!--GMKBLK0X0Z-->\n\n",
        "Body with $a+b$ and `literal $c+d$`.\n",
    );
    let html = gmark_export::render_html(md, &ExportTheme::default(), "SinglePass");
    assert!(
        html.contains(r##"<a href="#energy-emc2">Energy $E=mc^2$</a>"##)
            || (html.contains("Energy $E=mc^2$</a>") && html.contains("gmark-toc")),
        "TOC must keep original inline math source text: {html}"
    );
    assert!(
        html.contains("class=\"vlt-inline-math\""),
        "inline math must render as SVG span in body and heading: {html}"
    );
    assert!(
        html.contains("<code>literal $c+d$</code>"),
        "inline code span must not be rewritten as math: {html}"
    );
    assert!(
        html.contains(
            "<pre class=\"vlt-comment\">&lt;!-- plain comment with &lt;tag&gt; --&gt;</pre>"
        ),
        "visible comment must be escaped directly without base64 artifacts: {html}"
    );
    assert!(
        !html.contains("gmark-comment:"),
        "legacy base64 comment prefix must not leak: {html}"
    );
    let without_user_literal = html.replace("&lt;!--GMKBLK0X0Z--&gt;", "");
    assert!(
        !without_user_literal.contains("GMKINL") && !without_user_literal.contains("GMKBLK"),
        "internal slot sentinels must never leak into final HTML: {without_user_literal}"
    );
}
