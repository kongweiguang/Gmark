// @author kongweiguang

//! Tests for structured template fields on `TypstMarkdownTheme` and preamble sanitization.

use gmark_typst::{
    NoopAssetProvider, TypstMarkdownTheme, TypstPageMode, TypstPaperSize, TypstWorldMode,
    compile_document, export_pdf, markdown_to_typst,
};

#[test]
fn default_preamble_remains_compact_with_15mm_margin_and_unjustified_text() {
    let theme = TypstMarkdownTheme::paper_light();
    let out = markdown_to_typst(
        "# Default\n\nParagraph.\n",
        &theme,
        TypstPageMode::Paged(TypstPaperSize::A4),
        &NoopAssetProvider,
    )
    .expect("default markdown_to_typst");
    assert!(out.typst_source.contains("margin: 15mm"));
    assert!(out.typst_source.contains("justify: false,"));
    assert!(!out.typst_source.contains("#set heading(numbering:"));
    assert!(!out.typst_source.contains("header:"));
    assert!(!out.typst_source.contains("footer:"));
}

#[test]
fn direct_theme_ignores_unsafe_heading_numbering_and_escapes_running_text() {
    let mut theme = TypstMarkdownTheme::paper_light();
    theme.margin_x_pt = Some(50.0);
    theme.margin_y_pt = Some(60.0);
    theme.justify = Some(true);
    theme.heading_numbering = Some("1.1\" #panic()".to_owned());
    theme.header_text = Some("Top \"quoted\" \\ #eval(1)".to_owned());
    theme.footer_text = Some("Bottom \"text\"".to_owned());
    theme.show_page_numbers = Some(true);

    let out = markdown_to_typst(
        "# Section\n\nContent.\n",
        &theme,
        TypstPageMode::Paged(TypstPaperSize::A4),
        &NoopAssetProvider,
    )
    .expect("markdown_to_typst with direct theme");
    assert!(
        out.typst_source
            .contains("margin: (x: 50.00pt, y: 60.00pt)")
    );
    assert!(out.typst_source.contains("justify: true,"));
    assert!(
        !out.typst_source.contains("#set heading(numbering:"),
        "unsafe heading_numbering must be ignored"
    );
    assert!(out.typst_source.contains(r#"Top \"quoted\" \\ #eval(1)"#));
    assert!(out.typst_source.contains(r#"Bottom \"text\""#));

    let compiled = compile_document(&out.typst_source, TypstWorldMode::offline_empty());
    let doc = compiled
        .document
        .expect("direct theme with escaped running text must compile cleanly");
    let pdf = export_pdf(&doc).expect("export pdf");
    assert!(pdf.starts_with(b"%PDF-"));
}
