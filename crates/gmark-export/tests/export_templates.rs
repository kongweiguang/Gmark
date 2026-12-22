// @author kongweiguang

//! Tests for structured export templates, validation safety, Chromium paper size alignment,
//! monospace font propagation, and end-to-end Typst PDF rendering with templates.

use std::sync::atomic::AtomicBool;

use gmark_export::{
    EXPORT_TEMPLATE_SCHEMA_VERSION, ExportOptions, ExportRequest, ExportTemplatePack,
    ExportTemplatePaperSize, ExportTemplateRegistry, ExportTemplateTarget, ExportTheme,
    HtmlTemplateConfig, TypstPaperSize, TypstTemplateConfig, chromium_pdf_params,
    chromium_pdf_params_for_paper, render_chromium_pdf_html_request, render_html_fragment_request,
    render_html_request, render_pdf_request, render_typst_source, validate_custom_css,
    validate_export_template, validate_heading_numbering, validate_hex_color, validate_template_id,
};

fn base_pack(id: &str, name: &str) -> ExportTemplatePack {
    ExportTemplatePack {
        schema_version: EXPORT_TEMPLATE_SCHEMA_VERSION,
        id: id.to_owned(),
        name: name.to_owned(),
        author: Some("Tester".to_owned()),
        description: Some("Structured template".to_owned()),
        target: ExportTemplateTarget::Both,
        html: None,
        typst: None,
    }
}

#[test]
fn custom_css_rejects_dangerous_constructs_and_allows_safe_css() {
    for payload in [
        "</style><script>alert(1)</script>",
        "</STYLE>",
        "<script>alert(1)</script>",
        "<!-- hidden -->",
        "@import url(https://evil.example/x.css);",
        "@IMPORT 'x.css';",
        "body { width: expression(alert(1)); }",
        "body { background: javascript:alert(1); }",
        "body { background: vbscript:msgbox(1); }",
        "body { behavior: url(x.htc); }",
        "body { -moz-binding: none; }",
        "body { background-image: url(https://tracker.example/pixel.png); }",
        "body { background-image: URL(data:image/svg+xml;utf8,<svg/>); }",
    ] {
        assert!(
            validate_custom_css(payload).is_err(),
            "expected custom_css to reject {payload:?}"
        );
    }

    let safe = ".vlt-document > h1 { letter-spacing: 0.02em; }";
    assert_eq!(
        validate_custom_css(safe).expect("safe css"),
        Some(safe.to_owned())
    );
    assert_eq!(validate_custom_css("   \n  ").expect("empty css"), None);
    assert!(validate_custom_css(&"a".repeat(32 * 1024 + 1)).is_err());
}

#[test]
fn template_id_and_hex_color_validation_match_pack_contract() {
    assert_eq!(
        validate_template_id("academic-v1.0").unwrap(),
        "academic-v1.0"
    );
    assert_eq!(validate_template_id("123_report").unwrap(), "123_report");

    for bad_id in [
        "",
        "   ",
        ".hidden",
        "trailing.",
        "bad..id",
        "../escape",
        "bad/slash",
        "bad id",
        "CON",
        "nul.json",
        "lpt1",
        &"a".repeat(65),
    ] {
        assert!(
            validate_template_id(bad_id).is_err(),
            "id {bad_id:?} must fail"
        );
    }

    assert_eq!(validate_hex_color("#1A2b3C").unwrap(), "#1a2b3c");
    for bad_color in ["1a2b3c", "#fff", "#12345678", "#zzzzzz"] {
        assert!(validate_hex_color(bad_color).is_err());
    }
}

#[test]
fn heading_numbering_rejects_typst_injection_and_text_fields_escape_safely() {
    assert_eq!(
        validate_heading_numbering("1.1").unwrap(),
        Some("1.1".to_owned())
    );
    assert_eq!(
        validate_heading_numbering("I.A.").unwrap(),
        Some("I.A.".to_owned())
    );
    assert_eq!(validate_heading_numbering("none").unwrap(), None);
    assert_eq!(validate_heading_numbering("").unwrap(), None);

    for bad in [
        "#panic(\"x\")",
        "1.1\" + #eval()",
        "1.{1}",
        "1;2",
        "1\\n2",
        "1\n2",
        "1.1.1.1.1.1.1.1.1",
        "...",
    ] {
        assert!(
            validate_heading_numbering(bad).is_err(),
            "heading_numbering {bad:?} must be rejected"
        );
    }

    let mut pack = base_pack("escape-check", "Escape Check");
    pack.html = Some(HtmlTemplateConfig {
        header_text: Some("<script>alert(\"x\")</script>".to_owned()),
        footer_text: Some("Footer \"quoted\" \\ slash".to_owned()),
        show_page_numbers: Some(true),
        ..HtmlTemplateConfig::default()
    });
    pack.typst = Some(TypstTemplateConfig {
        header_text: Some("Header \"quoted\" #eval(1) \\ path".to_owned()),
        footer_text: Some("Footer \"end\" #panic(\"boom\")".to_owned()),
        show_page_numbers: Some(true),
        heading_numbering: Some("1.1".to_owned()),
        ..TypstTemplateConfig::default()
    });

    let resolved = validate_export_template(&pack).expect("valid template");
    let theme = ExportTheme::default();
    let request =
        ExportRequest::new("# Title\n\nBody.", &theme, "Doc").with_template(Some(resolved));
    let not_cancelled = AtomicBool::new(false);

    let html = render_html_request(&request, &not_cancelled).expect("html render");
    assert!(html.contains("&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt;"));
    assert!(!html.contains("<script>alert"));

    let pdf_html =
        render_chromium_pdf_html_request(&request, &not_cancelled).expect("pdf html render");
    assert!(pdf_html.contains(r#"@top-right { content: "<script>alert(\"x\")</script>";"#));
    assert!(pdf_html.contains(r#"@bottom-left { content: "Footer \"quoted\" \\ slash";"#));
    assert!(pdf_html.contains(r#"counter(page) " / " counter(pages)"#));
    assert!(!pdf_html.contains("<header class=\"gmark-template-header\">"));

    // Clipboard fragment must stay completely untouched by templates.
    let fragment = render_html_fragment_request(&request, &not_cancelled).expect("fragment");
    assert!(!fragment.contains("gmark-template-header"));
    assert!(!fragment.contains("gmark-template-footer"));
    assert!(!fragment.contains("Footer"));

    let typ_src = render_typst_source(&request, &not_cancelled).expect("typst source");
    assert!(typ_src.contains(r#"header: align(right, text(size: 8.5pt, fill:"#));
    assert!(typ_src.contains(r#"Header \"quoted\" #eval(1) \\ path"#));
    assert!(typ_src.contains(r#"Footer \"end\" #panic(\"boom\")"#));
    assert!(typ_src.contains(r#"#set heading(numbering: "1.1")"#));
}

#[test]
fn paper_size_matches_across_chromium_css_and_cdp_inches() {
    let theme = ExportTheme::default();
    let not_cancelled = AtomicBool::new(false);

    for (paper, css_size, (w, h)) in [
        (TypstPaperSize::A4, "A4", (8.27, 11.69)),
        (TypstPaperSize::Letter, "letter", (8.5, 11.0)),
        (TypstPaperSize::A5, "A5", (5.83, 8.27)),
    ] {
        let params = chromium_pdf_params_for_paper(paper);
        assert_eq!(params.paper_width, Some(w));
        assert_eq!(params.paper_height, Some(h));
        assert_eq!(
            ExportTemplatePaperSize::from_typst_paper_size(paper).inches(),
            (w, h)
        );

        let request = ExportRequest::new("# Hello", &theme, "Doc").with_paper_size(paper);
        let pdf_html =
            render_chromium_pdf_html_request(&request, &not_cancelled).expect("pdf html");
        assert!(
            pdf_html.contains(&format!("@page {{ size: {css_size}; margin: 15mm; }}")),
            "missing @page size {css_size} in {pdf_html}"
        );
        assert!(
            pdf_html.contains(r#"blockquote[class*="markdown-alert-"]"#),
            "expected markdown-alert selector in @media print"
        );
        assert!(
            !pdf_html.contains(".vlt-callout {"),
            "stale .vlt-callout selector must be gone"
        );
    }

    let default_params = chromium_pdf_params();
    assert_eq!(default_params.paper_width, Some(8.27));
    assert_eq!(default_params.paper_height, Some(11.69));
}

#[test]
fn mono_font_family_propagates_from_theme_and_template_override() {
    let mut theme = ExportTheme::default();
    theme.typography.mono_font_family = Some("Cascadia Code".to_owned());
    let not_cancelled = AtomicBool::new(false);

    let req = ExportRequest::new("`code`", &theme, "Doc");
    let html = render_html_request(&req, &not_cancelled).expect("html");
    assert!(
        html.contains(r#"font-family: "Cascadia Code", "SFMono-Regular""#),
        "theme mono_font_family missing from HTML CSS"
    );
    let typ_src = render_typst_source(&req, &not_cancelled).expect("typst source");
    assert!(
        typ_src.contains(r#"#show raw: set text(font: ("Cascadia Code""#),
        "theme mono_font_family missing from Typst preamble: {typ_src}"
    );

    let mut pack = base_pack("mono-override", "Mono Override");
    pack.html = Some(HtmlTemplateConfig {
        mono_font_family: Some("JetBrains Mono".to_owned()),
        ..HtmlTemplateConfig::default()
    });
    pack.typst = Some(TypstTemplateConfig {
        mono_font_family: Some("Fira Code".to_owned()),
        ..TypstTemplateConfig::default()
    });
    let tpl = validate_export_template(&pack).expect("valid");
    let overridden = req.with_template(Some(tpl));

    let html2 = render_html_request(&overridden, &not_cancelled).expect("html");
    assert!(html2.contains(r#"font-family: "JetBrains Mono", "SFMono-Regular""#));

    let typ_src2 = render_typst_source(&overridden, &not_cancelled).expect("typst source");
    assert!(
        typ_src2.contains(r#"#show raw: set text(font: ("Fira Code""#),
        "template mono_font_family must override theme: {typ_src2}"
    );
}

#[test]
fn registry_isolates_invalid_templates_and_tracks_diagnostics() {
    let mut registry = ExportTemplateRegistry::new();
    let valid = base_pack("clean-report", "Clean Report");
    registry.register(&valid).expect("register valid");
    assert_eq!(registry.len(), 1);
    assert!(registry.diagnostics().is_empty());

    let mut invalid = valid.clone();
    invalid.html = Some(HtmlTemplateConfig {
        custom_css: Some("</style><script>bad()</script>".to_owned()),
        body_font_size_px: Some(999.0),
        ..HtmlTemplateConfig::default()
    });
    let errs = registry
        .register(&invalid)
        .expect_err("must reject invalid");
    assert!(errs.len() >= 2);
    assert_eq!(registry.diagnostics().len(), errs.len());
    // Original valid template remains intact.
    assert!(registry.get("clean-report").is_some());
    assert_eq!(registry.summaries().len(), 1);
    assert!(!registry.summaries()[0].builtin);

    assert!(registry.remove("clean-report"));
    assert!(registry.is_empty());
}

#[test]
fn target_filtering_applies_only_matching_pipeline_section() {
    let mut pack = base_pack("html-only", "HTML Only");
    pack.target = ExportTemplateTarget::Html;
    pack.html = Some(HtmlTemplateConfig {
        header_text: Some("HTML Header".to_owned()),
        ..HtmlTemplateConfig::default()
    });
    pack.typst = Some(TypstTemplateConfig {
        header_text: Some("Should Not Appear In Typst".to_owned()),
        paper_size: Some(ExportTemplatePaperSize::A5),
        ..TypstTemplateConfig::default()
    });
    let tpl = validate_export_template(&pack).expect("valid");
    let theme = ExportTheme::default();
    let req = ExportRequest::new("# Hello", &theme, "Doc")
        .with_options(ExportOptions::default().with_template(Some(tpl)));
    let not_cancelled = AtomicBool::new(false);

    let html = render_html_request(&req, &not_cancelled).expect("html");
    assert!(html.contains("HTML Header"));

    let typ_src = render_typst_source(&req, &not_cancelled).expect("typst source");
    assert!(!typ_src.contains("Should Not Appear In Typst"));
    assert!(typ_src.contains(r#"paper: "a4""#));
}

#[test]
fn structured_template_compiles_real_typst_pdf_end_to_end() {
    let mut pack = base_pack("academic-letter", "Academic Letter");
    pack.typst = Some(TypstTemplateConfig {
        paper_size: Some(ExportTemplatePaperSize::Letter),
        margin_x_mm: Some(20.0),
        margin_y_mm: Some(18.0),
        mono_font_family: Some("Consolas".to_owned()),
        body_font_size_pt: Some(10.0),
        line_height_em: Some(1.45),
        justify: Some(true),
        heading_numbering: Some("1.1".to_owned()),
        header_text: Some("Draft \"v1\" #1 — Confidential".to_owned()),
        footer_text: Some("GMark Export".to_owned()),
        show_page_numbers: Some(true),
        accent_color: Some("#2563eb".to_owned()),
        background_color: Some("#ffffff".to_owned()),
        text_color: Some("#111827".to_owned()),
        ..TypstTemplateConfig::default()
    });
    let tpl = validate_export_template(&pack).expect("valid academic template");
    let theme = ExportTheme::default();
    let md = "# Introduction\n\nBody paragraph with `inline_code()` and a [link](https://example.com).\n\n## Details\n\nSecond section.\n";
    let req = ExportRequest::new(md, &theme, "Academic").with_template(Some(tpl));
    let not_cancelled = AtomicBool::new(false);

    let typ_src = render_typst_source(&req, &not_cancelled).expect("typst source");
    assert!(typ_src.contains(r#"paper: "us-letter""#));
    assert!(typ_src.contains("justify: true"));
    assert!(typ_src.contains(r#"#set heading(numbering: "1.1")"#));
    assert!(typ_src.contains(r##"rgb("#2563eb")"##));
    assert!(typ_src.contains(r##"rgb("#ffffff")"##));
    assert!(typ_src.contains(r##"rgb("#111827")"##));

    let pdf_bytes =
        render_pdf_request(&req, &not_cancelled).expect("compile structured template PDF");
    assert!(pdf_bytes.starts_with(b"%PDF-"), "expected valid PDF header");
    assert!(pdf_bytes.len() > 1000, "expected non-trivial PDF output");
}

#[test]
fn parse_hex_color_rejects_multibyte_utf8_and_invalid_lengths_without_panicking() {
    use gmark_export::parse_hex_color;

    assert!(parse_hex_color("#1a2B3c").is_some());
    for invalid in [
        "", "中文", "#中文", "#🚀a", "#123", "#12345", "#1234567", "#zzzzzz", "123456",
    ] {
        assert_eq!(
            parse_hex_color(invalid),
            None,
            "parse_hex_color({invalid:?}) must return None without panicking"
        );
    }
}

#[test]
fn html_page_max_width_applies_to_header_footer_and_strips_cleanly_in_pdf() {
    let mut pack = base_pack("wide-doc", "Wide Doc");
    pack.html = Some(HtmlTemplateConfig {
        page_max_width_px: Some(1280.0),
        header_text: Some("Top Header".to_owned()),
        footer_text: Some("Bottom Footer".to_owned()),
        ..HtmlTemplateConfig::default()
    });
    let tpl = validate_export_template(&pack).expect("valid wide template");
    let theme = ExportTheme::default();
    let req = ExportRequest::new("# Hello", &theme, "Wide").with_template(Some(tpl));
    let cancel = AtomicBool::new(false);

    let html = render_html_request(&req, &cancel).expect("standalone html");
    assert!(
        html.contains(
            ".gmark-template-header, .gmark-template-footer { width: min(100% - 48px, 1280px);"
        ),
        "template header/footer must honor html.page_max_width_px: {html}"
    );

    let pdf_html = render_chromium_pdf_html_request(&req, &cancel).expect("chromium pdf html");
    assert!(
        !pdf_html.contains("min(100% - 48px, 1280px)"),
        "print CSS must strip screen-width clamping for arbitrary max_width: {pdf_html}"
    );
    assert!(
        pdf_html.contains(".gmark-template-header, .gmark-template-footer { width: auto; max-width: none; margin: 0;"),
        "print CSS must reset template chrome width/margins: {pdf_html}"
    );
}

#[test]
fn typst_template_color_overrides_render_math_and_mermaid_cleanly() {
    let mut pack = base_pack("dark-override", "Dark Override");
    pack.target = ExportTemplateTarget::Typst;
    pack.typst = Some(TypstTemplateConfig {
        background_color: Some("#0f172a".to_owned()),
        text_color: Some("#f8fafc".to_owned()),
        accent_color: Some("#38bdf8".to_owned()),
        ..TypstTemplateConfig::default()
    });
    let tpl = validate_export_template(&pack).expect("valid dark template");
    let mut light_theme = ExportTheme {
        color_scheme: gmark_export::ExportColorScheme::Light,
        ..ExportTheme::default()
    };
    light_theme.colors.background = gmark_export::ExportColor::opaque(255, 255, 255);
    light_theme.colors.text = gmark_export::ExportColor::opaque(17, 24, 39);

    let md = "# Dark Template\n\nMath $E = mc^2$:\n\n```mermaid\nflowchart LR\n  A[One] --> B[Two]\n```\n";
    let req = ExportRequest::new(md, &light_theme, "Dark").with_template(Some(tpl));
    let cancel = AtomicBool::new(false);

    let pdf = render_pdf_request(&req, &cancel).expect("dark template PDF with math and mermaid");
    assert!(pdf.starts_with(b"%PDF-"));
    assert!(pdf.len() > 1000);
}
