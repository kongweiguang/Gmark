// @author kongweiguang

//! `OpenRouter` represents the unique file opening route, while `FormatRegistry` represents the priority-based testing mechanism. Both are tested for their functionality.

use std::error::Error;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context as _, Result, bail};
use gmark_application::{
    BoundedFileProbePort, DocumentEncoding, DocumentProbePort, DocumentReaderPort, DocumentService,
    NoopFileWatcherPort, OpenEntryPoint, OpenRouteOutcome, OpenRouter, OpenedMarkdown,
    PagedSourcePort, UnsupportedReason, is_known_unsupported_binary_extension,
};
use gmark_document_core::{
    DocumentBackendKind, DocumentCapabilities, DocumentFormat, DocumentViewId, FormatDescriptor,
    FormatId, FormatRegistry, LoadingLimits, LoadingPolicy, OpenReason, StorageClass, TextEncoding,
    ViewDescriptor,
};
use gmark_document_runtime::RegistryOpen;
use gmark_paged_document::{
    FileSource, OpenProbe, OpenStrategy, PreparedUtf8Source, ProbeOptions, prepare_utf8_source,
};

type TestResult<T = ()> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

struct CountingProbePort {
    inner: BoundedFileProbePort,
    calls: Arc<AtomicUsize>,
    forced_len: Option<u64>,
}

impl DocumentProbePort for CountingProbePort {
    fn probe_with_policy(&self, path: &Path, policy: LoadingPolicy) -> Result<OpenProbe> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut probe = self.inner.probe_with_policy(path, policy)?;
        if let Some(len) = self.forced_len {
            probe.len = len;
            probe.identity.len = len;
            if len > policy.effective_limits().max_resident_bytes {
                probe.strategy = OpenStrategy::Paged;
            }
        }
        Ok(probe)
    }
}

struct CountingReaderPort {
    read_calls: Arc<AtomicUsize>,
    readable_calls: Arc<AtomicUsize>,
}

impl DocumentReaderPort for CountingReaderPort {
    fn read_resident_from_probe(
        &self,
        path: &Path,
        probe: &OpenProbe,
        limits: LoadingLimits,
    ) -> Result<OpenedMarkdown> {
        self.read_calls.fetch_add(1, Ordering::SeqCst);
        let bytes = std::fs::read(path).with_context(|| format!("read '{}'", path.display()))?;
        let text = match std::str::from_utf8(&bytes) {
            Ok(text) => text.to_owned(),
            Err(_) => bail!("file is binary or uses an unsupported text encoding"),
        };
        Ok(OpenedMarkdown {
            text,
            encoding: DocumentEncoding::from_text_encoding(&probe.encoding),
            text_encoding: probe.encoding.clone(),
            file_identity: Some(probe.identity.clone()),
            loading_limits: limits,
        })
    }

    fn check_file_readable(&self, path: &Path) -> Result<()> {
        self.readable_calls.fetch_add(1, Ordering::SeqCst);
        File::open(path).with_context(|| format!("open '{}'", path.display()))?;
        Ok(())
    }
}

struct SyntheticPagedSourcePort {
    prepare_calls: Arc<AtomicUsize>,
}

impl PagedSourcePort for SyntheticPagedSourcePort {
    fn prepare_paged_source(&self, path: &Path, probe: &OpenProbe) -> Result<PreparedUtf8Source> {
        self.prepare_calls.fetch_add(1, Ordering::SeqCst);
        let source = FileSource::open(path)?;
        Ok(prepare_utf8_source(source, probe.encoding.clone())?)
    }
}

type BuiltRouter = (
    OpenRouter,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
);

const ALL_ENTRY_POINTS: [OpenEntryPoint; 5] = [
    OpenEntryPoint::NewWindow,
    OpenEntryPoint::WorkspaceTree,
    OpenEntryPoint::FileDrop,
    OpenEntryPoint::SessionRestore,
    OpenEntryPoint::ReopenClosedTab,
];

fn write_fixture(root: &Path, name: &str, bytes: &[u8]) -> TestResult<PathBuf> {
    let path = root.join(name);
    std::fs::write(&path, bytes)?;
    Ok(path)
}

fn build_router(formats: FormatRegistry, forced_len: Option<u64>) -> BuiltRouter {
    let probe_calls = Arc::new(AtomicUsize::new(0));
    let read_calls = Arc::new(AtomicUsize::new(0));
    let readable_calls = Arc::new(AtomicUsize::new(0));
    let prober = Arc::new(CountingProbePort {
        inner: BoundedFileProbePort,
        calls: Arc::clone(&probe_calls),
        forced_len,
    });
    let reader = Arc::new(CountingReaderPort {
        read_calls: Arc::clone(&read_calls),
        readable_calls: Arc::clone(&readable_calls),
    });
    let service = DocumentService::with_ports(Arc::new(NoopFileWatcherPort), prober.clone());
    let router = OpenRouter::new(formats, service, prober, reader);
    (router, probe_calls, read_calls, readable_calls)
}

#[test]
fn routes_all_builtin_formats_consistently() -> TestResult {
    let root = tempfile::tempdir()?;
    let md = write_fixture(root.path(), "doc.md", b"# Title\n")?;
    let json = write_fixture(root.path(), "data.json", br#"{"ok":true}"#)?;
    let jsonl = write_fixture(root.path(), "events.jsonl", b"{\"id\":1}\n{\"id\":2}\n")?;
    let csv = write_fixture(root.path(), "table.csv", b"a,b\n1,2\n")?;
    let tsv = write_fixture(root.path(), "table.tsv", b"a\tb\n1\t2\n")?;
    let svg = write_fixture(
        root.path(),
        "icon.svg",
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>",
    )?;
    let png = write_fixture(root.path(), "photo.png", b"\x89PNG\r\n\x1a\n")?;
    let pdf = write_fixture(root.path(), "manual.pdf", b"%PDF-1.7\n%binary\x00\x01\n")?;
    let txt = write_fixture(root.path(), "notes.txt", b"plain text\n")?;

    let (router, probe_calls, _read_calls, readable_calls) =
        build_router(FormatRegistry::builtin_default(), None);
    let policy = LoadingPolicy::default();

    let OpenRouteOutcome::Markdown(md_route) = router.prepare_open(&md, policy) else {
        return Err("expected Markdown route".into());
    };
    assert_eq!(md_route.format_id, FormatId::MARKDOWN);
    assert_eq!(md_route.plan.initial_view, DocumentViewId::markdown_live());
    assert_eq!(md_route.open.open, RegistryOpen::Inserted);

    let OpenRouteOutcome::StructuredOrSource(json_route) = router.prepare_open(&json, policy)
    else {
        return Err("expected StructuredOrSource for JSON".into());
    };
    assert_eq!(json_route.format_id, FormatId::JSON);
    assert_eq!(json_route.plan.initial_view, DocumentViewId::json_graph());

    let OpenRouteOutcome::StructuredOrSource(jsonl_route) = router.prepare_open(&jsonl, policy)
    else {
        return Err("expected StructuredOrSource for JSONL".into());
    };
    assert_eq!(jsonl_route.format_id, FormatId::JSON_LINES);
    assert_eq!(
        jsonl_route.plan.initial_view,
        DocumentViewId::json_structure()
    );

    let OpenRouteOutcome::StructuredOrSource(csv_route) = router.prepare_open(&csv, policy) else {
        return Err("expected StructuredOrSource for CSV".into());
    };
    assert_eq!(csv_route.format_id, FormatId::CSV);
    assert_eq!(
        csv_route.plan.initial_view,
        DocumentViewId::delimited_table()
    );

    let OpenRouteOutcome::StructuredOrSource(tsv_route) = router.prepare_open(&tsv, policy) else {
        return Err("expected StructuredOrSource for TSV".into());
    };
    assert_eq!(tsv_route.format_id, FormatId::TSV);
    assert_eq!(
        tsv_route.plan.initial_view,
        DocumentViewId::delimited_table()
    );

    let OpenRouteOutcome::Svg(svg_route) = router.prepare_open(&svg, policy) else {
        return Err("expected Svg route".into());
    };
    assert_eq!(svg_route.format_id, FormatId::SVG);
    assert_eq!(svg_route.plan.initial_view, DocumentViewId::svg_preview());
    assert_eq!(svg_route.open.lease_count(), 1);

    let probes_before_binary = probe_calls.load(Ordering::SeqCst);
    let OpenRouteOutcome::Image(png_route) = router.prepare_open(&png, policy) else {
        return Err("expected Image route".into());
    };
    assert_eq!(png_route.format_id, FormatId::IMAGE);
    assert_eq!(png_route.plan.initial_view, DocumentViewId::image_preview());
    assert!(png_route.capabilities.read_only_forced);
    assert_eq!(probe_calls.load(Ordering::SeqCst), probes_before_binary);
    assert_eq!(readable_calls.load(Ordering::SeqCst), 1);

    // `.pdf` is in KNOWN_UNSUPPORTED_BINARY_EXTENSIONS as a safety net when `gmark.pdf` is absent/disabled,
    // yet when the PDF plugin is enabled the full registry matches first and routes directly to Pdf preview.
    assert!(is_known_unsupported_binary_extension(&pdf));
    let OpenRouteOutcome::Pdf(pdf_route) = router.prepare_open(&pdf, policy) else {
        return Err("expected Pdf route".into());
    };
    assert_eq!(pdf_route.path, pdf);
    assert_eq!(pdf_route.format_id, FormatId::PDF);
    assert_eq!(pdf_route.plan.initial_view, DocumentViewId::pdf_preview());
    assert_eq!(
        pdf_route.capabilities,
        DocumentCapabilities::read_only_pdf()
    );
    assert_eq!(probe_calls.load(Ordering::SeqCst), probes_before_binary);
    assert_eq!(readable_calls.load(Ordering::SeqCst), 2);

    let OpenRouteOutcome::StructuredOrSource(txt_route) = router.prepare_open(&txt, policy) else {
        return Err("expected StructuredOrSource for PlainText".into());
    };
    assert_eq!(txt_route.format_id, FormatId::PLAIN_TEXT);
    assert_eq!(txt_route.plan.initial_view, DocumentViewId::source());
    Ok(())
}

#[test]
fn entry_points_route_svg_and_image_identically_and_reuse_leases() -> TestResult {
    let root = tempfile::tempdir()?;
    let svg = write_fixture(
        root.path(),
        "diagram.svg",
        b"<svg><rect width=\"10\" height=\"10\"/></svg>",
    )?;
    let jpg = write_fixture(root.path(), "cover.jpg", b"\xff\xd8\xff\xe0")?;

    let (router, _, _, _) = build_router(FormatRegistry::builtin_default(), None);
    let policy = LoadingPolicy::default();

    let mut held_svg_leases = Vec::new();
    let mut first_doc_id = None;
    for entry in ALL_ENTRY_POINTS {
        let OpenRouteOutcome::Svg(svg_route) = router.prepare_open_for(entry, &svg, policy) else {
            return Err(format!("entry {entry:?} did not route .svg to Svg").into());
        };
        assert_eq!(svg_route.plan.initial_view, DocumentViewId::svg_preview());
        if let Some(expected) = first_doc_id {
            assert_eq!(svg_route.open.document_id, expected);
            assert_eq!(svg_route.open.open, RegistryOpen::Existing);
        } else {
            first_doc_id = Some(svg_route.open.document_id);
            assert_eq!(svg_route.open.open, RegistryOpen::Inserted);
        }
        held_svg_leases.push(svg_route);

        let OpenRouteOutcome::Image(img_route) = router.prepare_open_for(entry, &jpg, policy)
        else {
            return Err(format!("entry {entry:?} did not route .jpg to Image").into());
        };
        assert_eq!(img_route.plan.initial_view, DocumentViewId::image_preview());
    }
    assert_eq!(router.document_service().watcher_count(), 1);
    assert_eq!(held_svg_leases[0].open.lease_count(), 5);
    Ok(())
}

#[test]
fn entry_points_route_pdf_consistently_without_probe() -> TestResult {
    let root = tempfile::tempdir()?;
    let pdf = write_fixture(
        root.path(),
        "spec.pdf",
        b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\x00\n",
    )?;
    let missing_pdf = root.path().join("missing.pdf");
    let (router, probe_calls, read_calls, readable_calls) =
        build_router(FormatRegistry::builtin_default(), None);
    let policy = LoadingPolicy::default();

    for (idx, entry) in ALL_ENTRY_POINTS.into_iter().enumerate() {
        let OpenRouteOutcome::Pdf(route) = router.prepare_open_for(entry, &pdf, policy) else {
            return Err(format!("entry {entry:?} did not route .pdf to Pdf").into());
        };
        assert_eq!(route.path, pdf);
        assert_eq!(route.format_id, FormatId::PDF);
        assert_eq!(route.plan.initial_view, DocumentViewId::pdf_preview());
        assert_eq!(route.capabilities, DocumentCapabilities::read_only_pdf());
        assert_eq!(readable_calls.load(Ordering::SeqCst), idx + 1);
    }

    let missing_outcome = router.prepare_open(&missing_pdf, policy);
    assert!(
        matches!(missing_outcome, OpenRouteOutcome::Failed { format_id, .. } if format_id == FormatId::PDF)
    );
    assert_eq!(probe_calls.load(Ordering::SeqCst), 0);
    assert_eq!(read_calls.load(Ordering::SeqCst), 0);
    assert_eq!(readable_calls.load(Ordering::SeqCst), 6);
    Ok(())
}

#[test]
fn degrades_files_exceeding_16_mib_to_paged_without_resident_read() -> TestResult {
    let root = tempfile::tempdir()?;
    let large_md = root.path().join("huge.md");
    let large_svg = root.path().join("huge.svg");
    std::fs::write(&large_md, b"# huge\nline 2\n")?;
    std::fs::write(&large_svg, b"<svg><g/></svg>\n")?;

    let over_16_mib = 16 * 1024 * 1024 + 1;
    let probe_calls = Arc::new(AtomicUsize::new(0));
    let read_calls = Arc::new(AtomicUsize::new(0));
    let readable_calls = Arc::new(AtomicUsize::new(0));
    let prepare_calls = Arc::new(AtomicUsize::new(0));

    struct ExactOverLimitProbe {
        calls: Arc<AtomicUsize>,
        over_len: u64,
    }
    impl DocumentProbePort for ExactOverLimitProbe {
        fn probe_with_policy(&self, path: &Path, policy: LoadingPolicy) -> Result<OpenProbe> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let source = FileSource::open(path)?;
            let identity = source.identity()?;
            Ok(OpenProbe {
                len: self.over_len,
                identity,
                options: ProbeOptions {
                    max_resident_bytes: policy.effective_limits().max_resident_bytes,
                    ..ProbeOptions::default()
                },
                format: DocumentFormat::Markdown,
                encoding: TextEncoding::Utf8 { bom: false },
                strategy: OpenStrategy::Paged,
                force_safe_source: false,
                estimated_lines: 100_000,
                estimated_structural_units: 10_000,
            })
        }
    }

    let prober = Arc::new(ExactOverLimitProbe {
        calls: Arc::clone(&probe_calls),
        over_len: over_16_mib,
    });
    let reader = Arc::new(CountingReaderPort {
        read_calls: Arc::clone(&read_calls),
        readable_calls,
    });
    let paged_port = Arc::new(SyntheticPagedSourcePort {
        prepare_calls: Arc::clone(&prepare_calls),
    });
    let service = DocumentService::with_ports(Arc::new(NoopFileWatcherPort), prober.clone());
    let router = OpenRouter::with_paged_source(
        FormatRegistry::builtin_default(),
        service,
        prober,
        reader,
        paged_port,
    );

    let outcome = router.prepare_open(&large_md, LoadingPolicy::default());
    let OpenRouteOutcome::Paged(paged) = outcome else {
        return Err("expected >16 MiB file to degrade to Paged".into());
    };
    assert_eq!(paged.plan.backend, DocumentBackendKind::Paged);
    assert_eq!(paged.plan.reason, OpenReason::ByteLimitExceeded);
    assert_eq!(paged.plan.initial_view, DocumentViewId::source());
    assert!(!paged.capabilities.supports_view_modes);
    assert_eq!(read_calls.load(Ordering::SeqCst), 0);
    assert_eq!(prepare_calls.load(Ordering::SeqCst), 1);
    assert_eq!(probe_calls.load(Ordering::SeqCst), 1);

    let svg_outcome = router.prepare_open(&large_svg, LoadingPolicy::default());
    let OpenRouteOutcome::Paged(svg_paged) = svg_outcome else {
        return Err("expected >16 MiB SVG to degrade to Paged instead of resident load".into());
    };
    assert_eq!(svg_paged.format_id, FormatId::SVG);
    assert_eq!(svg_paged.plan.backend, DocumentBackendKind::Paged);
    assert_eq!(read_calls.load(Ordering::SeqCst), 0);
    assert_eq!(prepare_calls.load(Ordering::SeqCst), 2);
    Ok(())
}

#[test]
fn blocks_known_binary_containers_and_probed_binary_payloads() -> TestResult {
    let root = tempfile::tempdir()?;
    let zip = write_fixture(root.path(), "archive.zip", b"PK\x03\x04binary")?;
    let exe = write_fixture(root.path(), "tool.exe", b"MZ\x90\x00\x03\x00")?;
    let disguised_bin = write_fixture(
        root.path(),
        "fake.txt",
        b"abc\x00\x00\x00\x01\x02\x03\x00def",
    )?;

    let (router, probe_calls, read_calls, _) =
        build_router(FormatRegistry::builtin_default(), None);
    let policy = LoadingPolicy::default();

    for (path, expected_ext) in [(&zip, "zip"), (&exe, "exe")] {
        let outcome = router.prepare_open(path, policy);
        assert!(matches!(
            outcome,
            OpenRouteOutcome::Unsupported {
                reason: UnsupportedReason::KnownBinaryContainer,
                ref extension,
                ..
            } if extension == expected_ext
        ));
    }
    assert_eq!(probe_calls.load(Ordering::SeqCst), 0);
    assert_eq!(read_calls.load(Ordering::SeqCst), 0);

    let bin_outcome = router.prepare_open(&disguised_bin, policy);
    assert!(matches!(
        bin_outcome,
        OpenRouteOutcome::Unsupported {
            reason: UnsupportedReason::BinaryContentProbed(_),
            ..
        }
    ));
    assert_eq!(probe_calls.load(Ordering::SeqCst), 1);
    assert_eq!(read_calls.load(Ordering::SeqCst), 0);
    Ok(())
}

#[test]
fn format_registry_priority_override_controls_open_router() -> TestResult {
    let root = tempfile::tempdir()?;
    let custom_file = root.path().join("custom.txt");
    std::fs::write(&custom_file, b"key=value\n")?;

    let custom_id = FormatId::new("custom_kv");
    let custom_view = DocumentViewId::new("kv-inspector");
    let mut formats = FormatRegistry::builtin_default();
    formats.register(FormatDescriptor {
        id: custom_id.clone(),
        label: std::borrow::Cow::Borrowed("Custom KV"),
        extensions: std::borrow::Cow::Owned(vec![std::borrow::Cow::Borrowed("txt")]),
        priority: 250,
        storage_class: StorageClass::SourceBacked,
        supports_paged_fallback: true,
        default_view: custom_view.clone(),
        allowed_views: vec![ViewDescriptor::source()],
        default_capabilities: DocumentCapabilities::structured(),
        legacy_document_format: Some(DocumentFormat::PlainText),
    })?;

    let (router, _, _, _) = build_router(formats, None);
    let outcome = router.prepare_open(&custom_file, LoadingPolicy::default());
    let OpenRouteOutcome::StructuredOrSource(route) = outcome else {
        return Err(
            "expected high-priority custom format to take precedence over PlainText".into(),
        );
    };
    assert_eq!(route.format_id, custom_id);
    assert_eq!(route.plan.initial_view, custom_view);
    assert!(route.capabilities.supports_view_modes);
    Ok(())
}

#[test]
fn binary_read_only_missing_file_returns_failed_without_probe() -> TestResult {
    let root = tempfile::tempdir()?;
    let missing_png = root.path().join("missing.png");
    let (router, probe_calls, _, readable_calls) =
        build_router(FormatRegistry::builtin_default(), None);

    let outcome = router.prepare_open(&missing_png, LoadingPolicy::default());
    assert!(
        matches!(outcome, OpenRouteOutcome::Failed { format_id, .. } if format_id == FormatId::IMAGE)
    );
    assert_eq!(probe_calls.load(Ordering::SeqCst), 0);
    assert_eq!(readable_calls.load(Ordering::SeqCst), 1);
    Ok(())
}

#[test]
fn directory_path_returns_clear_failure_without_probing_or_double_wrapping() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (router, probe_calls, read_calls, readable_calls) =
        build_router(FormatRegistry::builtin_default(), None);

    let OpenRouteOutcome::Failed {
        path,
        format_id,
        message,
    } = router.prepare_open(dir.path(), LoadingPolicy::default())
    else {
        return Err("expected OpenRouteOutcome::Failed for directory path".into());
    };
    assert_eq!(path, dir.path());
    assert_eq!(format_id, FormatId::OPEN_FAILURE);
    assert_eq!(message, "cannot open directory as a document file");
    assert!(!message.contains("document open failed: document open failed:"));
    assert_eq!(probe_calls.load(Ordering::SeqCst), 0);
    assert_eq!(read_calls.load(Ordering::SeqCst), 0);
    assert_eq!(readable_calls.load(Ordering::SeqCst), 0);
    Ok(())
}

#[test]
fn missing_text_file_failure_never_duplicates_prefix_or_os_error() -> TestResult {
    let dir = tempfile::tempdir()?;
    let missing = dir.path().join("does-not-exist.md");
    let (router, _, _, _) = build_router(FormatRegistry::builtin_default(), None);

    let OpenRouteOutcome::Failed { message, .. } =
        router.prepare_open(&missing, LoadingPolicy::default())
    else {
        return Err("expected OpenRouteOutcome::Failed for missing markdown file".into());
    };
    assert_eq!(
        message.matches("document open failed:").count(),
        1,
        "duplicate prefix: {message}"
    );
    assert!(
        message.matches("os error").count() <= 1,
        "duplicate os error: {message}"
    );
    Ok(())
}
