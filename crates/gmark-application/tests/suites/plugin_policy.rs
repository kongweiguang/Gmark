// @author kongweiguang

//! `OpenRouter` plugin startup/stop policy snapshot, degrade route, and `UnsupportedReason::PluginDisabled` unit testing.

use std::collections::BTreeSet;
use std::error::Error;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context as _, Result};
use gmark_application::{
    BoundedFileProbePort, DocumentEncoding, DocumentPluginRegistry, DocumentProbePort,
    DocumentReaderPort, DocumentService, NoopFileWatcherPort, OPEN_FAILURE_PLUGIN_ID,
    OpenRouteOutcome, OpenRouter, OpenedMarkdown, UnsupportedReason,
    is_known_unsupported_binary_extension,
};
use gmark_config::FormatDefaultModes;
use gmark_document_core::{DocumentViewId, FormatId, LoadingLimits, LoadingPolicy};
use gmark_paged_document::OpenProbe;

type TestResult<T = ()> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

struct CountingProbePort {
    inner: BoundedFileProbePort,
    calls: Arc<AtomicUsize>,
}

impl DocumentProbePort for CountingProbePort {
    fn probe_with_policy(&self, path: &Path, policy: LoadingPolicy) -> Result<OpenProbe> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.probe_with_policy(path, policy)
    }
}

struct CountingReaderPort {
    readable_calls: Arc<AtomicUsize>,
}

impl DocumentReaderPort for CountingReaderPort {
    fn read_resident_from_probe(
        &self,
        path: &Path,
        probe: &OpenProbe,
        limits: LoadingLimits,
    ) -> Result<OpenedMarkdown> {
        let text = std::fs::read_to_string(path)?;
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

fn build_router_from_plugins() -> (OpenRouter, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let probe_calls = Arc::new(AtomicUsize::new(0));
    let readable_calls = Arc::new(AtomicUsize::new(0));
    let prober = Arc::new(CountingProbePort {
        inner: BoundedFileProbePort,
        calls: Arc::clone(&probe_calls),
    });
    let reader = Arc::new(CountingReaderPort {
        readable_calls: Arc::clone(&readable_calls),
    });
    let service = DocumentService::with_ports(Arc::new(NoopFileWatcherPort), prober.clone());
    let registry = DocumentPluginRegistry::builtin_default();
    let router = OpenRouter::from_plugin_registry(&registry, service, prober, reader);
    (router, probe_calls, readable_calls)
}

fn disabled_set(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

fn write_file(dir: &Path, name: &str, content: &[u8]) -> TestResult<PathBuf> {
    let path = dir.join(name);
    std::fs::write(&path, content)?;
    Ok(path)
}

#[test]
fn disabling_typst_and_structured_degrades_source_backed_files_to_plain_text() -> TestResult {
    let dir = tempfile::tempdir()?;
    let typ = write_file(dir.path(), "doc.typ", b"= Hello Typst\n")?;
    let json = write_file(dir.path(), "data.json", br#"{"a":1}"#)?;
    let jsonl = write_file(dir.path(), "events.jsonl", b"{\"a\":1}\n")?;
    let ndjson = write_file(dir.path(), "events.ndjson", b"{\"a\":2}\n")?;
    let csv = write_file(dir.path(), "rows.csv", b"a,b\n1,2\n")?;
    let tsv = write_file(dir.path(), "rows.tsv", b"a\tb\n1\t2\n")?;
    let tab = write_file(dir.path(), "rows.tab", b"a\tb\n3\t4\n")?;

    let (router, _, _) = build_router_from_plugins();
    let initial_rev = router.policy_snapshot().revision;
    let rev = router.set_disabled_plugins(disabled_set(&["gmark.typst", "gmark.structured"]));
    assert!(rev > initial_rev);
    assert!(!router.is_plugin_enabled("gmark.typst"));
    assert!(!router.is_plugin_enabled("gmark.structured"));
    assert_eq!(
        router.effective_format_for_plugin_format(&FormatId::TYPST),
        Some(FormatId::PLAIN_TEXT)
    );
    assert_eq!(
        router.effective_format_for_plugin_format(&FormatId::JSON),
        Some(FormatId::PLAIN_TEXT)
    );
    // Legacy `"jsonl"` alias must normalize to `JSON_LINES` and cannot bypass `gmark.structured` disablement.
    assert_eq!(
        router.effective_format_for_plugin_format(&FormatId::from_owned("jsonl".to_owned())),
        Some(FormatId::PLAIN_TEXT)
    );
    assert_eq!(
        router.effective_format_for_plugin_format(&FormatId::from_owned("JSONL".to_owned())),
        Some(FormatId::PLAIN_TEXT)
    );

    let policy = LoadingPolicy::default();
    for path in [&typ, &json, &jsonl, &ndjson, &csv, &tsv, &tab] {
        let OpenRouteOutcome::StructuredOrSource(route) = router.prepare_open(path, policy) else {
            return Err(format!("expected plain text degradation for {}", path.display()).into());
        };
        assert_eq!(route.format_id, FormatId::PLAIN_TEXT);
        assert_eq!(route.plan.initial_view, DocumentViewId::source());
    }
    Ok(())
}

#[test]
fn disabling_media_and_pdf_degrades_svg_and_blocks_binaries_without_disk_probe() -> TestResult {
    let dir = tempfile::tempdir()?;
    let svg = write_file(
        dir.path(),
        "icon.svg",
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>",
    )?;
    let png = write_file(dir.path(), "photo.png", b"\x89PNG\r\n\x1a\n")?;
    let jpg = write_file(dir.path(), "photo.jpg", b"\xff\xd8\xff\xe0")?;
    let ico = write_file(dir.path(), "app.ico", &[0x00, 0x00, 0x01, 0x00])?;
    let pdf = write_file(dir.path(), "manual.pdf", b"%PDF-1.7\n")?;

    let (router, probe_calls, readable_calls) = build_router_from_plugins();
    router.set_disabled_plugins(disabled_set(&["gmark.media", "gmark.pdf"]));
    assert_eq!(
        router.effective_format_for_plugin_format(&FormatId::SVG),
        Some(FormatId::PLAIN_TEXT)
    );
    assert_eq!(
        router.effective_format_for_plugin_format(&FormatId::IMAGE),
        None
    );
    assert_eq!(
        router.effective_format_for_plugin_format(&FormatId::PDF),
        None
    );

    let policy = LoadingPolicy::default();
    for (path, expected_plugin, expected_format) in [
        (&png, "gmark.media", FormatId::IMAGE),
        (&jpg, "gmark.media", FormatId::IMAGE),
        (&ico, "gmark.media", FormatId::IMAGE),
        (&pdf, "gmark.pdf", FormatId::PDF),
    ] {
        let outcome = router.prepare_open(path, policy);
        match outcome {
            OpenRouteOutcome::Unsupported { reason, .. } => {
                assert_eq!(
                    reason,
                    UnsupportedReason::PluginDisabled {
                        plugin_id: expected_plugin.to_owned(),
                        format_id: expected_format.clone(),
                    }
                );
                assert_eq!(reason.code(), "plugin_disabled");
                assert!(reason.to_string().contains(expected_plugin));
            }
            other => {
                return Err(format!(
                    "expected PluginDisabled for {}, got {other:?}",
                    path.display()
                )
                .into());
            }
        }
    }
    assert_eq!(probe_calls.load(Ordering::SeqCst), 0);
    assert_eq!(readable_calls.load(Ordering::SeqCst), 0);

    let OpenRouteOutcome::StructuredOrSource(svg_route) = router.prepare_open(&svg, policy) else {
        return Err("expected .svg to degrade to plain text when gmark.media is disabled".into());
    };
    assert_eq!(svg_route.format_id, FormatId::PLAIN_TEXT);
    assert_eq!(svg_route.plan.initial_view, DocumentViewId::source());
    assert_eq!(probe_calls.load(Ordering::SeqCst), 1);
    Ok(())
}

#[test]
fn core_plugins_cannot_be_disabled_and_reenabling_restores_routing() -> TestResult {
    let dir = tempfile::tempdir()?;
    let md = write_file(dir.path(), "note.md", b"# Hello\n")?;
    let txt = write_file(dir.path(), "plain.txt", b"hello\n")?;
    let pdf = write_file(dir.path(), "book.pdf", b"%PDF-1.7\n")?;

    let (router, _, _) = build_router_from_plugins();
    let rev1 = router.update_policy(
        disabled_set(&[
            "gmark.markdown",
            "gmark.source",
            "gmark.settings",
            OPEN_FAILURE_PLUGIN_ID,
            "gmark.pdf",
            "unknown.plugin",
        ]),
        FormatDefaultModes {
            markdown: "split".into(),
            ..FormatDefaultModes::default()
        },
    );
    let snapshot = router.policy_snapshot();
    assert_eq!(snapshot.revision, rev1);
    assert_eq!(snapshot.disabled_plugins, disabled_set(&["gmark.pdf"]));
    assert!(router.is_plugin_enabled("gmark.markdown"));
    assert!(router.is_plugin_enabled("gmark.source"));
    assert!(router.is_plugin_enabled("gmark.settings"));
    assert!(router.is_plugin_enabled(OPEN_FAILURE_PLUGIN_ID));
    assert!(!router.is_plugin_enabled("gmark.pdf"));

    let policy = LoadingPolicy::default();
    let OpenRouteOutcome::Markdown(md_route) = router.prepare_open(&md, policy) else {
        return Err("markdown core plugin must remain enabled".into());
    };
    assert_eq!(md_route.plan.initial_view, DocumentViewId::markdown_split());
    assert!(matches!(
        router.prepare_open(&txt, policy),
        OpenRouteOutcome::StructuredOrSource(_)
    ));
    assert!(matches!(
        router.prepare_open(&pdf, policy),
        OpenRouteOutcome::Unsupported {
            reason: UnsupportedReason::PluginDisabled { .. },
            ..
        }
    ));

    let rev2 = router.set_disabled_plugins(BTreeSet::new());
    assert_eq!(rev2, rev1 + 1);
    assert!(router.is_plugin_enabled("gmark.pdf"));
    assert!(matches!(
        router.prepare_open(&pdf, policy),
        OpenRouteOutcome::Pdf(_)
    ));
    Ok(())
}

#[test]
fn pdf_and_ico_are_known_unsupported_binary_extensions() {
    assert!(is_known_unsupported_binary_extension(Path::new("a.pdf")));
    assert!(is_known_unsupported_binary_extension(Path::new("A.PDF")));
    assert!(is_known_unsupported_binary_extension(Path::new("icon.ico")));
    assert!(is_known_unsupported_binary_extension(Path::new("ICON.ICO")));
    assert!(!is_known_unsupported_binary_extension(Path::new(
        "icon.svg"
    )));
}
