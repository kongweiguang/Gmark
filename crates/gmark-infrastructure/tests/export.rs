// @author kongweiguang

use std::fs;
use std::sync::atomic::AtomicBool;

use base64::{Engine as _, engine::general_purpose};
use chromiumoxide::cdp::browser_protocol::page::CaptureScreenshotFormat;
use gmark_export::{
    ExportColor, ExportColorScheme, ExportMediaDisplay, ExportMediaMode, ExportOptions,
    ExportTheme, prepare_html_resources_with_options, render_html_with_options,
};
use gmark_infrastructure::export::{
    ExportFormat, chromium_pdf_params, contains_tibetan_text, copy_export_asset_cancellable,
    file_url_from_path, png_screenshot_params, prepare_html_resources,
    render_chromium_pdf_html_with_base_dir, render_html, render_html_with_base_dir, render_pdf,
    render_pdf_cancellable, render_png, render_png_cancellable,
};
use uuid::Uuid;

fn dark_export_theme() -> ExportTheme {
    let mut theme = ExportTheme {
        color_scheme: ExportColorScheme::Dark,
        ..ExportTheme::default()
    };
    theme.colors.background = ExportColor {
        red: 41,
        green: 42,
        blue: 48,
        alpha: 1.0,
    };
    theme.colors.text = ExportColor {
        red: 255,
        green: 255,
        blue: 255,
        alpha: 1.0,
    };
    theme
}

fn light_export_theme() -> ExportTheme {
    let mut theme = ExportTheme {
        color_scheme: ExportColorScheme::Light,
        ..ExportTheme::default()
    };
    theme.colors.background = ExportColor {
        red: 255,
        green: 255,
        blue: 255,
        alpha: 1.0,
    };
    theme.colors.text = ExportColor {
        red: 0,
        green: 0,
        blue: 0,
        alpha: 1.0,
    };
    theme
}

#[test]
fn export_format_extensions_match_save_dialog_defaults() {
    assert_eq!(ExportFormat::Html.extension(), "html");
    assert_eq!(ExportFormat::Png.extension(), "png");
    assert_eq!(ExportFormat::Pdf.extension(), "pdf");
}

#[test]
fn renders_complete_html_document_with_toc_tibetan_and_extended_markdown() {
    let theme = dark_export_theme();
    let html = render_html("# Title\n\ntext", &theme, "Doc");
    assert!(html.starts_with("<!doctype html>"));
    assert!(html.contains("<html lang=\"en\">"));
    assert!(html.contains("<title>Doc</title>"));
    assert!(html.contains("<style>"));
    assert!(html.contains("--vlt-bg:"));
    assert!(html.contains("<main class=\"vlt-document\">"));
    assert!(html.contains("<h1 id=\"title\">Title</h1>"));
    assert!(html.contains("<p>text</p>"));

    assert!(contains_tibetan_text("\u{0f56}\u{0f7c}\u{0f51}"));
    assert!(!contains_tibetan_text("Chinese text"));

    let toc = render_html(
        "[TOC]\n\n# 你好 gmark\n\n## 你好 gmark\n\n```md\n[TOC]\n```",
        &theme,
        "Doc",
    );
    assert!(toc.contains("<nav class=\"gmark-toc\""));
    assert!(toc.contains("href=\"#你好-gmark\""));
    assert!(toc.contains("href=\"#你好-gmark-1\""));
    assert!(toc.contains("<h1 id=\"你好-gmark\">你好 gmark</h1>"));
    assert!(toc.contains("<h2 id=\"你好-gmark-1\">你好 gmark</h2>"));
    assert!(toc.contains("<pre><code"));

    let tibetan = render_html(
        "\u{0f56}\u{0f7c}\u{0f51}\u{0f0b}\u{0f61}\u{0f72}\u{0f42} \u{0f56}\u{0f7c}\u{0f51}\u{0f0b}\u{0f61}\u{0f72}\u{0f42} ",
        &theme,
        "Doc",
    );
    assert!(tibetan.contains("<html lang=\"bo\">"));
    assert!(tibetan.contains("\"Noto Serif Tibetan\""));
    assert!(tibetan.contains("\"Microsoft Himalaya\""));

    let extended = render_html(
        "> [!NOTE]\n> body\n\n| A | B |\n| - | - |\n| 1 | 2 |\n\n- [x] done\n\n~~old~~\n\nhello[^a]\n\n[^a]: footnote",
        &theme,
        "Doc",
    );
    assert!(extended.contains("markdown-alert-note"));
    assert!(extended.contains("<table>"));
    assert!(extended.contains("checked"));
    assert!(extended.contains("<del>old</del>"));
    assert!(extended.contains("footnote"));

    let headings = render_html("# Title\n\n## Section", &theme, "Doc");
    assert!(headings.contains("h1 { color:"));
    assert!(headings.contains("h2 { color:"));
    assert!(!headings.contains("border-bottom: 1px solid"));

    let fenced_resource = render_html(
        "```md\n[doc](spec.pdf \"gmark:resource\")\n```",
        &theme,
        "Doc",
    );
    assert!(fenced_resource.contains("gmark:resource"));
    assert!(!fenced_resource.contains("<a class=\"gmark-resource-card\""));
    assert!(!fenced_resource.contains("<div class=\"gmark-resource-card\""));

    let resource_containers = render_html(
        "- [doc](https://example.com/spec.pdf \"gmark:resource\")\n\n> [!NOTE] [clip](https://example.com/clip.mp4 \"gmark:resource;type=video\")",
        &theme,
        "Doc",
    );
    assert!(resource_containers.contains("<li><a class=\"gmark-resource-card\""));
    assert!(resource_containers.contains("<blockquote>"));
    assert!(resource_containers.contains("gmark-resource-kind\">VIDEO"));
}

#[test]
fn sanitizes_raw_html_comments_styles_and_scripts_for_export() {
    let theme = dark_export_theme();
    let comment = render_html("<!--\n<strong>not html</strong>\n-->", &theme, "Doc");
    assert!(comment.contains("class=\"vlt-comment\""));
    assert!(comment.contains(".vlt-comment { white-space: pre-wrap; padding: 0; border: 0; background-color: var(--vlt-comment-bg);"));
    assert!(comment.contains("&lt;strong&gt;not html&lt;/strong&gt;"));

    let fenced = render_html("```\n<!--\nnot a comment block\n-->\n```", &theme, "Doc");
    assert!(!fenced.contains("class=\"vlt-comment\""));

    let raw = render_html("<script>alert(1)</script>", &theme, "Doc");
    assert!(raw.contains("class=\"vlt-raw-html\""));
    assert!(!raw.contains("<script>alert(1)</script>"));

    let nested = render_html(
        "<div>safe<script>alert(1)</script>tail</div>",
        &theme,
        "Doc",
    );
    assert!(nested.contains("<div>safe"));
    assert!(nested.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(nested.contains("tail</div>"));

    let styled = render_html(
        "<span style=\"color:blue; background-image:url(javascript:bad); background-color:#ff0; font-size:120%\">x</span>",
        &theme,
        "Doc",
    );
    assert!(styled.contains(
        "style=\"color: rgba(0,0,255,1.000); background-color: rgba(255,255,0,1.000); font-size: 120%;\""
    ));
    assert!(!styled.contains("background-image"));

    let escaped = render_html("# A & B", &theme, "A & <B>");
    assert!(escaped.contains("<title>A &amp; &lt;B&gt;</title>"));
    assert!(escaped.contains("<h1 id=\"a-b\">A &amp; B</h1>"));

    let scripts = render_html("x^2^ and H~2~O", &theme, "Doc");
    assert!(scripts.contains("x<sup>2</sup>"));
    assert!(scripts.contains("H<sub>2</sub>O"));

    let ignored = render_html("`x^2^ H~2~O` \\^2^ \\~2~ ~~old~~", &theme, "Doc");
    assert!(!ignored.contains("<sup>2</sup>"));
    assert!(!ignored.contains("<sub>2</sub>"));
    assert!(ignored.contains("<del>old</del>"));
}

#[test]
fn exports_math_mermaid_and_dark_mermaid_palette() {
    let theme = dark_export_theme();
    let math = render_html("$$\n\\frac{1}{2}\n$$", &theme, "Doc");
    assert!(math.contains("class=\"vlt-math\""));
    assert!(math.contains("<svg"));

    let inline = render_html("before $x^2$ after", &theme, "Doc");
    assert!(inline.contains("class=\"vlt-inline-math\""));
    assert!(inline.contains("<svg"));

    let escaped_inline = render_html("`$x$` and \\$y$", &theme, "Doc");
    assert!(!escaped_inline.contains("class=\"vlt-inline-math\""));

    let invalid_math = render_html("$$\n\\frac{a}\n$$", &theme, "Doc");
    assert!(invalid_math.contains("class=\"vlt-math-error\""));
    assert!(!invalid_math.contains("class=\"vlt-math\"><svg"));

    let mermaid = render_html("```mermaid\nflowchart LR\nA --> B\n```", &theme, "Doc");
    assert!(mermaid.contains("class=\"vlt-mermaid\""));
    let encoded = mermaid
        .split_once("data:image/svg+xml;base64,")
        .expect("Mermaid SVG data URI")
        .1
        .split('"')
        .next()
        .expect("Mermaid SVG payload");
    let svg = String::from_utf8(general_purpose::STANDARD.decode(encoded).unwrap()).unwrap();
    assert!(svg.contains("#292a30"));
    assert!(svg.contains("#ffffff"));
    assert!(!svg.contains("#333333"));

    let invalid_mermaid = render_html(
        "```mermaid\nnot a real mermaid diagram ::::\n```",
        &theme,
        "Doc",
    );
    assert!(invalid_mermaid.contains("class=\"vlt-mermaid-error\""));
    assert!(!invalid_mermaid.contains("data:image/svg+xml;base64,"));
}

#[test]
fn exports_local_scaled_and_standalone_images_and_keeps_missing_paths() {
    let theme = dark_export_theme();
    let root = std::env::temp_dir().join(format!("gmark-infra-export-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("diagram.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1 1\"></svg>",
    )
    .unwrap();
    fs::write(root.join("diagram.png"), [137, 80, 78, 71]).unwrap();

    let local = render_html_with_base_dir("![diagram](diagram.svg)", &theme, "Doc", Some(&root));
    assert!(local.contains("data:image/svg+xml;base64,"));
    assert!(!local.contains("src=\"diagram.svg\""));

    let scaled_md = "![diagram][asset]{width=80%}\n\n[asset]: diagram.svg \"Caption\"";
    let html = render_html_with_base_dir(scaled_md, &theme, "Doc", Some(&root));
    let pdf_html = render_chromium_pdf_html_with_base_dir(scaled_md, &theme, "Doc", Some(&root));
    for output in [&html, &pdf_html] {
        assert!(output.contains("<img src=\"data:image/svg+xml;base64,"));
        assert!(output.contains("alt=\"diagram\""));
        assert!(output.contains("title=\"Caption\""));
        assert!(output.contains("style=\"zoom: 100%; width: 80%;\""));
    }

    let standalone = render_html_with_base_dir(
        "<img src=\"diagram.png\" alt=\"diagram\" style=\"color:red; zoom:80%; width:10px\" />",
        &theme,
        "Doc",
        Some(&root),
    );
    assert!(standalone.contains("<img src=\"data:image/png;base64,"));
    assert!(standalone.contains("style=\"zoom: 80%;\""));
    assert!(!standalone.contains("color:red"));

    let missing = render_html_with_base_dir("![diagram](missing.png)", &theme, "Doc", Some(&root));
    assert!(missing.contains("src=\"missing.png\""));
    assert!(!missing.contains("data:image/png;base64,"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn prepares_export_resources_encodes_hrefs_handles_collisions_and_cancellation() {
    let root = std::env::temp_dir().join(format!("gmark-infra-res-{}", Uuid::new_v4()));
    fs::create_dir_all(root.join("a")).unwrap();
    fs::create_dir_all(root.join("b")).unwrap();
    fs::create_dir_all(root.join("note.assets")).unwrap();
    fs::write(root.join("a/demo.pdf"), b"existing").unwrap();
    fs::write(root.join("b/demo.pdf"), b"different").unwrap();
    fs::write(root.join("note.assets/demo.pdf"), b"existing").unwrap();
    let encoded_name = "需求 #1.pdf";
    fs::write(root.join(encoded_name), b"pdf").unwrap();

    let markdown = format!(
        "[A](./a/demo.pdf \"gmark:resource\")\n\n[B](./b/demo.pdf \"gmark:resource\")\n\n[需求](<./{encoded_name}> \"gmark:resource\")\n\n[在线](https://example.com/spec.pdf \"gmark:resource\")"
    );
    let cancelled = AtomicBool::new(false);
    let prepared =
        prepare_html_resources(&markdown, Some(&root), &root.join("note.html"), &cancelled)
            .unwrap();
    assert!(prepared.markdown.contains("gmark-resource-card"));
    assert!(prepared.markdown.contains("note.assets/demo.pdf"));
    assert!(prepared.markdown.contains("note.assets/demo1.pdf"));
    assert!(prepared.markdown.contains("%20%231.pdf"));
    assert!(prepared.markdown.contains("https://example.com/spec.pdf"));
    assert_eq!(
        fs::read(root.join("note.assets/demo1.pdf")).unwrap(),
        b"different"
    );
    prepared.cleanup_created();
    assert!(root.join("note.assets/demo.pdf").is_file());
    assert!(!root.join("note.assets/demo1.pdf").exists());

    let source = root.join("source.pdf");
    let target = root.join("target.pdf");
    fs::write(&source, b"new").unwrap();
    let pre_cancelled = AtomicBool::new(true);
    assert_eq!(
        copy_export_asset_cancellable(&source, &target, &pre_cancelled)
            .unwrap_err()
            .to_string(),
        "export cancelled"
    );
    assert!(!target.exists());
    fs::write(&target, b"keep").unwrap();
    assert!(copy_export_asset_cancellable(&source, &target, &AtomicBool::new(false)).is_err());
    assert_eq!(fs::read(&target).unwrap(), b"keep");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn prepares_and_renders_standard_markdown_media_links_alongside_legacy_samples() {
    let root = std::env::temp_dir().join(format!("gmark-infra-std-media-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("clip.mp4"), b"video").unwrap();
    fs::write(root.join("doc.pdf"), b"pdf").unwrap();

    let markdown =
        "[Clip](./clip.mp4)\n\n[Doc](./doc.pdf)\n\n[Legacy](./doc.pdf \"gmark:resource\")";
    let cancelled = AtomicBool::new(false);
    let output = root.join("standard.html");

    let prepared = prepare_html_resources(markdown, Some(&root), &output, &cancelled).unwrap();
    assert!(root.join("standard.assets/clip.mp4").is_file());
    assert!(root.join("standard.assets/doc.pdf").is_file());
    assert!(!prepared.markdown.contains("gmark:resource"));
    assert!(prepared.markdown.contains("gmark-resource-kind\">VIDEO"));
    assert!(
        prepared
            .markdown
            .contains("[Doc](./standard.assets/doc.pdf)")
    );
    assert!(prepared.markdown.contains("gmark-resource-kind\">FILE"));
    prepared.cleanup_created();

    let inline_options = ExportOptions {
        media_display: ExportMediaDisplay {
            image: ExportMediaMode::Inline,
            video_audio: ExportMediaMode::Inline,
            file: ExportMediaMode::Card,
        },
        ..ExportOptions::default()
    };
    let prepared_inline = prepare_html_resources_with_options(
        "[Clip](./clip.mp4)\n\n[Doc](./doc.pdf)",
        Some(&root),
        &output,
        &cancelled,
        None,
        &inline_options,
    )
    .unwrap();
    let html = render_html_with_options(
        &prepared_inline.markdown,
        &dark_export_theme(),
        "Media",
        Some(&root),
        &inline_options,
    );
    assert!(html.contains(
        "<video controls preload=\"metadata\" src=\"./standard.assets/clip.mp4\"></video>"
    ));
    assert!(html.contains("gmark-resource-kind\">FILE"));
    prepared_inline.cleanup_created();

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn png_and_pdf_export_parameters_cancellation_and_print_layout_match_contract() {
    let light = light_export_theme();
    let pdf_html = render_chromium_pdf_html_with_base_dir(
        "# Title\n\n```mermaid\nflowchart LR\nA --> B\n```\n\n$$\nx^2\n$$",
        &light,
        "Doc",
        None,
    );
    assert!(pdf_html.contains("color-scheme: light;"));
    assert!(pdf_html.contains("@page"));
    assert!(pdf_html.contains("size: A4"));
    assert!(pdf_html.contains("margin: 15mm"));
    assert!(pdf_html.contains("box-shadow: none;"));
    assert!(!pdf_html.contains("width: min(100% - 48px, 920px);"));

    let png_params = png_screenshot_params();
    assert_eq!(png_params.full_page, Some(true));
    assert_eq!(png_params.omit_background, None);
    assert_eq!(
        png_params.cdp_params.format,
        Some(CaptureScreenshotFormat::Png)
    );

    let pdf_params = chromium_pdf_params();
    assert_eq!(pdf_params.print_background, Some(true));
    assert_eq!(pdf_params.prefer_css_page_size, Some(true));
    assert_eq!(pdf_params.margin_top, Some(0.0));

    let url = file_url_from_path(&std::env::temp_dir().join("gmark pdf test.html")).unwrap();
    assert_eq!(url.scheme(), "file");
    assert!(url.as_str().contains("gmark%20pdf%20test.html"));

    let cancelled = AtomicBool::new(true);
    assert_eq!(
        render_png_cancellable("# Title", &light, "Doc", None, &cancelled)
            .unwrap_err()
            .to_string(),
        "export cancelled"
    );
    assert_eq!(
        render_pdf_cancellable("# Title", &light, "Doc", None, &cancelled)
            .unwrap_err()
            .to_string(),
        "export cancelled"
    );

    if let Err(error) = render_png("# Title", &light, "Doc", None) {
        let message = error.to_string();
        assert!(
            message.contains("Chromium")
                || message.contains("Chrome")
                || message.contains("CHROME"),
            "unexpected PNG export error: {message}"
        );
    }
    if let Err(error) = render_pdf("# Title", &light, "Doc", None) {
        let message = error.to_string();
        assert!(
            message.contains("Chromium")
                || message.contains("Chrome")
                || message.contains("CHROME"),
            "unexpected PDF export error: {message}"
        );
    }
}

#[test]
fn infrastructure_export_wrappers_forward_unified_request_locale_and_allowed_root() {
    let root = std::env::temp_dir().join(format!("gmark-infra-unified-{}", Uuid::new_v4()));
    let docs = root.join("docs");
    let assets = root.join("assets");
    fs::create_dir_all(&docs).unwrap();
    fs::create_dir_all(&assets).unwrap();
    fs::write(assets.join("pic.png"), [137, 80, 78, 71]).unwrap();
    fs::write(docs.join("spec.pdf"), b"%PDF-1.4").unwrap();

    let options = ExportOptions {
        media_display: ExportMediaDisplay {
            image: ExportMediaMode::Inline,
            video_audio: ExportMediaMode::Card,
            file: ExportMediaMode::Card,
        },
        locale: gmark_infrastructure::export::ExportLocale::EnUs,
        allowed_root: Some(root.clone()),
        engine: gmark_infrastructure::export::ExportEngine::Typst,
        ..ExportOptions::default()
    };
    let theme = light_export_theme();
    let md = "![Pic](../assets/pic.png)\n\n[Spec](./spec.pdf)\n\n[Missing](./missing.pdf)\n";

    let frag = gmark_infrastructure::export::render_clipboard_fragment_with_options(
        md,
        &theme,
        Some(&docs),
        &options,
    );
    assert!(frag.contains("data:image/png;base64,"));
    assert!(frag.contains(">Ready<"));
    assert!(frag.contains(">Missing<"));
    assert!(!frag.contains("就绪"));
    assert!(!frag.contains("文件不存在"));

    let request = gmark_infrastructure::export::ExportRequest::new(md, &theme, "Unified")
        .with_base_path(Some(&docs))
        .with_options(options);
    let html = gmark_infrastructure::export::render_html_request(&request, &AtomicBool::new(false))
        .unwrap();
    assert!(html.contains("data:image/png;base64,"));
    assert!(html.contains(">Ready<"));
    assert!(!html.contains("就绪"));

    let _ = fs::remove_dir_all(&root);
}
