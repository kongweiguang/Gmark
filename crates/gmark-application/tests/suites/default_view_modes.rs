// @author kongweiguang

//! `OpenRouter` and `FormatDefaultModes` default to parsing mode, prioritize security degradation, and retain disk case sensitivity for regression testing.

use std::path::Path;
use std::sync::Arc;

use gmark_application::{
    BoundedFileProbePort, DocumentEncoding, DocumentReaderPort, DocumentService, OpenRouteOutcome,
    OpenRouter, OpenedMarkdown,
};
use gmark_config::FormatDefaultModes;
use gmark_document_core::{
    DocumentBackendKind, DocumentViewId, FormatRegistry, LoadingLimits, LoadingPolicy, OpenReason,
    TextEncoding,
};
use gmark_paged_document::OpenProbe;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct LocalTestReader;

impl DocumentReaderPort for LocalTestReader {
    fn read_resident_from_probe(
        &self,
        path: &Path,
        probe: &OpenProbe,
        limits: LoadingLimits,
    ) -> anyhow::Result<OpenedMarkdown> {
        let text = std::fs::read_to_string(path)?;
        Ok(OpenedMarkdown {
            text,
            encoding: DocumentEncoding::Utf8,
            text_encoding: TextEncoding::Utf8 { bom: false },
            file_identity: Some(probe.identity.clone()),
            loading_limits: limits,
        })
    }

    fn check_file_readable(&self, path: &Path) -> anyhow::Result<()> {
        let _ = std::fs::File::open(path)?;
        Ok(())
    }
}

fn build_router(modes: FormatDefaultModes) -> OpenRouter {
    OpenRouter::new(
        FormatRegistry::builtin_default(),
        DocumentService::new(),
        Arc::new(BoundedFileProbePort),
        Arc::new(LocalTestReader),
    )
    .with_default_view_modes(modes)
}

#[test]
fn open_router_resolves_initial_view_from_format_default_modes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let md = dir.path().join("README.md");
    let json = dir.path().join("data.json");
    let jsonl = dir.path().join("events.jsonl");
    let csv = dir.path().join("rows.csv");
    let tsv = dir.path().join("rows.tsv");
    let svg = dir.path().join("diagram.svg");
    let txt = dir.path().join("plain.txt");

    std::fs::write(&md, "# Hello\n")?;
    std::fs::write(&json, "{\"a\":1}\n")?;
    std::fs::write(&jsonl, "{\"a\":1}\n")?;
    std::fs::write(&csv, "a,b\n1,2\n")?;
    std::fs::write(&tsv, "a\tb\n1\t2\n")?;
    std::fs::write(&svg, "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>\n")?;
    std::fs::write(&txt, "hello world\n")?;

    let router = build_router(FormatDefaultModes {
        markdown: "split".into(),
        json: "source".into(),
        jsonl: "preview".into(),
        csv_tsv: "split".into(),
        svg: "split".into(),
        ..FormatDefaultModes::default()
    });
    let policy = LoadingPolicy::default();

    let OpenRouteOutcome::Markdown(md_route) = router.prepare_open(&md, policy) else {
        return Err("expected Markdown route".into());
    };
    assert_eq!(md_route.plan.initial_view, DocumentViewId::markdown_split());
    assert_eq!(
        md_route.open.file_path.file_name().and_then(|n| n.to_str()),
        Some("README.md"),
        "DocumentService must preserve exact on-disk README.md casing: {:?}",
        md_route.open.file_path
    );

    let OpenRouteOutcome::StructuredOrSource(json_route) = router.prepare_open(&json, policy)
    else {
        return Err("expected JSON route".into());
    };
    assert_eq!(json_route.plan.initial_view, DocumentViewId::source());

    let OpenRouteOutcome::StructuredOrSource(jsonl_route) = router.prepare_open(&jsonl, policy)
    else {
        return Err("expected JSONL route".into());
    };
    assert_eq!(jsonl_route.plan.initial_view, DocumentViewId::preview());

    let OpenRouteOutcome::StructuredOrSource(csv_route) = router.prepare_open(&csv, policy) else {
        return Err("expected CSV route".into());
    };
    assert_eq!(csv_route.plan.initial_view, DocumentViewId::split());

    let OpenRouteOutcome::StructuredOrSource(tsv_route) = router.prepare_open(&tsv, policy) else {
        return Err("expected TSV route".into());
    };
    assert_eq!(tsv_route.plan.initial_view, DocumentViewId::split());

    let OpenRouteOutcome::Svg(svg_route) = router.prepare_open(&svg, policy) else {
        return Err("expected SVG route".into());
    };
    assert_eq!(svg_route.plan.initial_view, DocumentViewId::split());

    let OpenRouteOutcome::StructuredOrSource(txt_route) = router.prepare_open(&txt, policy) else {
        return Err("expected PlainText route".into());
    };
    assert_eq!(txt_route.plan.initial_view, DocumentViewId::source());

    // The default mode of dynamic updates during runtime immediately affects the next opening, and SVG rejects live security fallback svg-preview.
    router.set_default_view_modes(FormatDefaultModes {
        markdown: "preview".into(),
        json: "live".into(),
        jsonl: "live".into(),
        csv_tsv: "live".into(),
        svg: "live".into(),
        ..FormatDefaultModes::default()
    });
    let OpenRouteOutcome::Svg(svg_live_fallback) = router.prepare_open(&svg, policy) else {
        return Err("expected SVG route after live update".into());
    };
    assert_eq!(
        svg_live_fallback.plan.initial_view,
        DocumentViewId::svg_preview()
    );
    Ok(())
}

#[test]
fn force_safe_source_and_paged_limit_override_default_view_modes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let md = dir.path().join("large.md");
    let svg = dir.path().join("large.svg");
    std::fs::write(&md, "# Heading\n".repeat(32))?;
    std::fs::write(&svg, "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>\n")?;

    let router = build_router(FormatDefaultModes {
        markdown: "preview".into(),
        json: "split".into(),
        jsonl: "split".into(),
        csv_tsv: "split".into(),
        svg: "split".into(),
        ..FormatDefaultModes::default()
    });

    let safe_policy = LoadingPolicy {
        max_resident_bytes: None,
        force_safe_source: true,
    };
    let OpenRouteOutcome::Paged(safe_md) = router.prepare_open(&md, safe_policy) else {
        return Err("force_safe_source must degrade to Paged route".into());
    };
    assert_eq!(safe_md.plan.backend, DocumentBackendKind::Paged);
    assert_eq!(safe_md.plan.reason, OpenReason::ForcedSafeSource);
    assert_eq!(safe_md.plan.initial_view, DocumentViewId::source());

    let OpenRouteOutcome::Paged(safe_svg) = router.prepare_open(&svg, safe_policy) else {
        return Err("force_safe_source must degrade SVG to Paged route".into());
    };
    assert_eq!(safe_svg.plan.backend, DocumentBackendKind::Paged);
    assert_eq!(safe_svg.plan.initial_view, DocumentViewId::source());

    let tiny_limit_policy = LoadingPolicy {
        max_resident_bytes: Some(16),
        force_safe_source: false,
    };
    let OpenRouteOutcome::Paged(over_limit_md) = router.prepare_open(&md, tiny_limit_policy) else {
        return Err("file exceeding max_resident_bytes must degrade to Paged route".into());
    };
    assert_eq!(over_limit_md.plan.backend, DocumentBackendKind::Paged);
    assert_eq!(over_limit_md.plan.reason, OpenReason::ByteLimitExceeded);
    assert_eq!(over_limit_md.plan.initial_view, DocumentViewId::source());
    Ok(())
}

#[test]
fn ico_routes_to_image_instead_of_unsupported_binary_container() -> TestResult {
    let dir = tempfile::tempdir()?;
    let ico = dir.path().join("app.ico");
    std::fs::write(&ico, [0x00, 0x00, 0x01, 0x00, 0x01, 0x00])?;

    let router = build_router(FormatDefaultModes::default());
    let outcome = router.prepare_open(&ico, LoadingPolicy::default());
    let OpenRouteOutcome::Image(route) = outcome else {
        return Err(format!("expected .ico to route to Image, got {outcome:?}").into());
    };
    assert_eq!(route.plan.initial_view, DocumentViewId::image_preview());
    Ok(())
}

#[test]
fn pdf_routes_to_pdf_preview_even_under_force_safe_source() -> TestResult {
    let dir = tempfile::tempdir()?;
    let pdf = dir.path().join("guide.pdf");
    std::fs::write(&pdf, b"%PDF-1.7\n%binary\x00\x01\n")?;

    let router = build_router(FormatDefaultModes::default());
    let safe_policy = LoadingPolicy {
        max_resident_bytes: Some(8),
        force_safe_source: true,
    };
    let outcome = router.prepare_open(&pdf, safe_policy);
    let OpenRouteOutcome::Pdf(route) = outcome else {
        return Err(format!("expected .pdf to route to Pdf, got {outcome:?}").into());
    };
    assert_eq!(route.plan.backend, DocumentBackendKind::Resident);
    assert_eq!(route.plan.initial_view, DocumentViewId::pdf_preview());
    Ok(())
}
