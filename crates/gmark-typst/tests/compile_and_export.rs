// @author kongweiguang

//! End-to-end compilation, PDF/SVG/PNG export, BGRA conversion, OOM guard,
//! cancellation, incremental session, and click-to-source jump tests.

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};

use gmark_typst::{
    NoopCancellation, PngExportOptions, TypstCompilerSession, TypstDiagnosticSeverity, TypstError,
    TypstWorldMode, compile_document, export_long_png, export_pdf, export_pdf_cancellable,
    export_png_pages, export_svg_pages, export_svg_pages_cancellable, jump_from_click,
    premultiplied_rgba_to_straight_bgra, premultiplied_rgba_to_straight_rgba, render_page_rgba,
    render_page_straight_bgra, shared_fonts,
};

const SAMPLE_DOC: &str = r#"
#set page(paper: "a4", margin: 20mm)

= Introduction

Hello Typst 0.15.1 from GMark.

== Details

Paragraph with *bold* and _italic_ content.

#pagebreak()

= Second Page

Content on page two for incremental hashing.
"#;

#[test]
fn shared_fonts_initializes_once_and_discovers_families() {
    let first = shared_fonts();
    let second = shared_fonts();
    assert!(std::sync::Arc::ptr_eq(&first, &second));
    assert!(first.family_count() > 0);
}

#[test]
fn compile_and_export_pdf_svg_png_preserve_outline_and_signatures() {
    let compiled = compile_document(SAMPLE_DOC, TypstWorldMode::offline_empty());
    assert!(
        compiled.diagnostics.is_empty(),
        "unexpected diagnostics: {:?}",
        compiled.diagnostics
    );
    let doc = compiled.document.expect("document should compile");
    assert_eq!(doc.page_count(), 2);
    assert_eq!(compiled.pages.len(), 2);
    assert_ne!(
        compiled.pages[0].content_hash,
        compiled.pages[1].content_hash
    );

    assert_eq!(compiled.outline.len(), 3);
    assert_eq!(compiled.outline[0].level, 1);
    assert_eq!(compiled.outline[0].title, "Introduction");
    assert_eq!(compiled.outline[0].page_index, 0);
    assert!(compiled.outline[0].source_line.is_some());
    assert_eq!(compiled.outline[1].level, 2);
    assert_eq!(compiled.outline[1].title, "Details");
    assert_eq!(compiled.outline[2].level, 1);
    assert_eq!(compiled.outline[2].title, "Second Page");
    assert_eq!(compiled.outline[2].page_index, 1);

    let pdf_bytes = export_pdf(&doc).expect("PDF export should succeed");
    assert!(pdf_bytes.starts_with(b"%PDF-"));
    // Typst's Krilla PDF backend writes `/Outlines` for document heading bookmarks.
    assert!(
        pdf_bytes
            .windows(b"/Outlines".len())
            .any(|window| window == b"/Outlines"),
        "expected PDF bookmarks (/Outlines) in exported PDF"
    );

    let svgs = export_svg_pages(&doc).expect("SVG export should succeed");
    assert_eq!(svgs.len(), 2);
    for svg in &svgs {
        assert!(svg.contains("<svg"));
        assert!(svg.contains("</svg>"));
    }

    let png_pages = export_png_pages(&doc, &PngExportOptions::default(), &NoopCancellation)
        .expect("paged PNG export should succeed");
    assert_eq!(png_pages.len(), 2);
    for page in &png_pages {
        assert!(page.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(page.width > 0 && page.height > 0);
        let decoder = png::Decoder::new(Cursor::new(&page.png_bytes));
        let reader = decoder.read_info().expect("valid PNG header");
        assert_eq!(reader.info().width, page.width);
        assert_eq!(reader.info().height, page.height);
    }

    let long_png = export_long_png(
        &doc,
        &PngExportOptions {
            ppi: 72.0,
            page_gap_pt: 8.0,
            ..PngExportOptions::default()
        },
        &NoopCancellation,
    )
    .expect("stitched long PNG export should succeed");
    assert!(long_png.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(long_png.height > png_pages[0].height / 2);
}

#[test]
fn premultiplied_rgba_to_straight_bgra_prevents_swap_and_dark_fringe() {
    let premul = [
        255, 0, 0, 255, // opaque red
        0, 0, 0, 0, // fully transparent
        64, 32, 16, 128, // ~50% alpha premultiplied: straight ~(128, 64, 32, 128)
    ];
    let bgra = premultiplied_rgba_to_straight_bgra(&premul);
    assert_eq!(&bgra[0..4], &[0, 0, 255, 255]);
    assert_eq!(&bgra[4..8], &[0, 0, 0, 0]);
    assert_eq!(&bgra[8..12], &[32, 64, 128, 128]);

    let rgba = premultiplied_rgba_to_straight_rgba(&premul);
    assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);
    assert_eq!(&rgba[4..8], &[0, 0, 0, 0]);
    assert_eq!(&rgba[8..12], &[128, 64, 32, 128]);

    let compiled = compile_document(
        "#set page(width: 40pt, height: 40pt, fill: rgb(\"#ff0000\"))\n",
        TypstWorldMode::offline_empty(),
    );
    let doc = compiled.document.expect("red square should compile");
    let rendered_rgba = render_page_rgba(&doc, 0, 1.0).expect("RGBA render");
    let rendered_bgra = render_page_straight_bgra(&doc, 0, 1.0).expect("BGRA render");
    assert_eq!(rendered_rgba.width, rendered_bgra.width);
    assert_eq!(rendered_rgba.height, rendered_bgra.height);
    assert_eq!(&rendered_rgba.rgba[0..4], &[255, 0, 0, 255]);
    assert_eq!(&rendered_bgra.bgra[0..4], &[0, 0, 255, 255]);
}

#[test]
fn png_oom_guard_steps_down_scale_and_rejects_oversized_documents() {
    let compiled = compile_document(
        "#set page(width: 200pt, height: 200pt)\nHello",
        TypstWorldMode::offline_empty(),
    );
    let doc = compiled.document.expect("document should compile");

    // At 2.0x => 400x400 = 160_000 px (exceeds 100_000).
    // At 1.5x => 300x300 = 90_000 px (fits!).
    let stepped_15 = export_long_png(
        &doc,
        &PngExportOptions {
            ppi: 144.0,
            max_pixels: 100_000,
            max_edge: 4096,
            ..PngExportOptions::default()
        },
        &NoopCancellation,
    )
    .expect("should step down from 2.0x to 1.5x");
    assert!((stepped_15.applied_scale - 1.5).abs() < 0.01);
    assert_eq!(stepped_15.width, 300);

    // At 1.5x => 90_000 px (exceeds 50_000), at 1.0x => 200x200 = 40_000 px (fits!).
    let stepped_10 = export_long_png(
        &doc,
        &PngExportOptions {
            ppi: 144.0,
            max_pixels: 50_000,
            max_edge: 4096,
            ..PngExportOptions::default()
        },
        &NoopCancellation,
    )
    .expect("should step down to 1.0x");
    assert!((stepped_10.applied_scale - 1.0).abs() < 0.01);
    assert_eq!(stepped_10.width, 200);

    // Even 1.0x exceeds 10_000 px => returns RenderTooLarge without panicking.
    let err = export_long_png(
        &doc,
        &PngExportOptions {
            ppi: 144.0,
            max_pixels: 10_000,
            max_edge: 4096,
            ..PngExportOptions::default()
        },
        &NoopCancellation,
    )
    .expect_err("oversized document must return RenderTooLarge");
    assert!(matches!(err, TypstError::RenderTooLarge { .. }));
}

#[test]
fn cancellation_is_honored_across_exports() {
    let compiled = compile_document(SAMPLE_DOC, TypstWorldMode::offline_empty());
    let doc = compiled.document.expect("document should compile");
    let flag = AtomicBool::new(true);

    assert!(matches!(
        export_pdf_cancellable(&doc, &flag),
        Err(TypstError::Cancelled)
    ));
    assert!(matches!(
        export_svg_pages_cancellable(&doc, &flag),
        Err(TypstError::Cancelled)
    ));
    assert!(matches!(
        export_png_pages(&doc, &PngExportOptions::default(), &flag),
        Err(TypstError::Cancelled)
    ));
    assert!(matches!(
        export_long_png(&doc, &PngExportOptions::default(), &flag),
        Err(TypstError::Cancelled)
    ));

    flag.store(false, Ordering::Release);
    assert!(export_pdf_cancellable(&doc, &flag).is_ok());
}

#[test]
fn incremental_session_and_diagnostics_report_line_and_column() {
    let session =
        TypstCompilerSession::new("= Hello\n\nBody text.", TypstWorldMode::offline_empty());
    let first = session.compile();
    assert!(first.document.is_some());
    let initial_hash = first.pages[0].content_hash;

    let updated = session.update_and_compile("= Hello\n\nChanged body text.");
    assert!(updated.document.is_some());
    assert_ne!(updated.pages[0].content_hash, initial_hash);

    let broken = session.update_and_compile("= Hello\n\n#unknown_symbol_xyz");
    assert!(broken.document.is_none());
    let err = broken
        .diagnostics
        .iter()
        .find(|d| d.severity == TypstDiagnosticSeverity::Error)
        .expect("should report unknown variable error");
    assert_eq!(err.line, Some(3));
    assert!(err.col.is_some());
    assert!(err.span_range.is_some());
}

#[test]
fn jump_from_click_maps_rendered_text_back_to_source() {
    let source = "#set page(width: 240pt, height: 120pt, margin: 10pt)\n#set text(size: 16pt)\nClickable Heading Text";
    let compiled = compile_document(source, TypstWorldMode::offline_empty());
    let doc = compiled.document.expect("document should compile");

    let mut found = None;
    for y in [14.0_f32, 18.0, 22.0, 26.0] {
        for x in [15.0_f32, 30.0, 50.0, 80.0] {
            if let Some(loc) = jump_from_click(&doc, 0, x, y) {
                found = Some(loc);
                break;
            }
        }
        if found.is_some() {
            break;
        }
    }

    let location = found.expect("click on rendered text should resolve to a source location");
    assert_eq!(location.line, 3);
    assert!(location.byte_offset < source.len());
}
