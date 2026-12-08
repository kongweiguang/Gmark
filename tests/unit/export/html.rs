// @author kongweiguang

use std::path::Path;

use crate::theme::{Theme, export_theme};
use base64::{Engine as _, engine::general_purpose};

fn render_html(markdown: &str, theme: &Theme, title: &str) -> String {
    gmark_infrastructure::export::render_html(markdown, &export_theme(theme), title)
}

fn render_chromium_pdf_html_with_base_dir(
    markdown: &str,
    theme: &Theme,
    title: &str,
    base_dir: Option<&Path>,
) -> String {
    gmark_infrastructure::export::render_chromium_pdf_html_with_base_dir(
        markdown,
        &export_theme(theme),
        title,
        base_dir,
    )
}

#[test]
fn emits_pdf_compatible_theme_css_from_default_gpui_theme() {
    let html = render_html("# Title\n\ntext", &Theme::default_theme(), "Doc");

    assert!(!html.contains("hsla("));
    assert!(html.contains("color-scheme: dark;"));
    assert!(html.contains("--vlt-bg: rgba(41,42,48,1.000);"));
    assert!(html.contains("html { background-color: var(--vlt-bg); color: var(--vlt-text); }"));
    assert!(html.contains("background-color: var(--vlt-code-bg);"));
    assert!(html.contains("border: 1px solid;\n  border-color: var(--vlt-border);"));
    assert!(html.contains(
        "blockquote.markdown-alert-note { background-color: var(--vlt-callout-note-bg); border-color: var(--vlt-callout-note-border); }"
    ));
    assert!(!html.contains("background: var("));
    assert!(!html.contains("border-left-color:"));
}

#[test]
fn light_theme_exports_light_color_scheme_and_print_frames() {
    let html = render_html("# Title\n\ntext", &Theme::light_theme(), "Doc");

    assert!(html.contains("color-scheme: light;"));
    assert!(html.contains("--vlt-bg: rgba(255,255,255,1.000);"));
    assert!(html.contains("--vlt-text: rgba(0,0,0,1.000);"));
    assert!(html.contains("--vlt-link: rgba(0,122,255,1.000);"));
    assert!(html.contains("--vlt-code-bg: rgba(245,245,245,1.000);"));
    assert!(!html.contains("color-scheme: dark;"));

    let pdf_html = render_chromium_pdf_html_with_base_dir(
        "# Title\n\ntext",
        &Theme::light_theme(),
        "Doc",
        None,
    );
    assert!(pdf_html.contains("color-scheme: light;"));
    assert!(pdf_html.contains("background-color: var(--vlt-bg);"));
    assert!(pdf_html.contains("border: 0;"));
    assert!(pdf_html.contains("outline: 0;"));
    assert!(pdf_html.contains("box-shadow: none;"));
    assert!(!pdf_html.contains("color-scheme: dark;"));
}

#[test]
fn dark_gpui_theme_adapter_maps_mermaid_palette_colors() {
    let html = render_html(
        "```mermaid\nflowchart LR\nA --> B\n```",
        &Theme::default_theme(),
        "Doc",
    );
    let encoded = html
        .split_once("data:image/svg+xml;base64,")
        .expect("Mermaid SVG data URI")
        .1
        .split('"')
        .next()
        .expect("Mermaid SVG payload");
    let svg = String::from_utf8(
        general_purpose::STANDARD
            .decode(encoded)
            .expect("base64 Mermaid SVG"),
    )
    .expect("UTF-8 Mermaid SVG");

    assert!(svg.contains("#292a30"));
    assert!(svg.contains("#ffffff"));
    assert!(!svg.contains("#333333"));
}
