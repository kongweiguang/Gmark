// @author kongweiguang

//! Dedicated background `TypstWorker` tests covering incremental compilation, 120ms debouncing,
//! latest-revision preemption, zero white-screen retention on syntax errors, straight-BGRA
//! rasterization, and sandboxed `WorkspaceFile` root enforcement.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gmark_plugin_typst::{PageRenderRequest, TypstWorker, TypstWorkerEvent};
use gmark_typst::{TypstDiagnosticSeverity, TypstPreviewTone};

struct CompiledOutcome {
    revision: u64,
    document: Option<std::sync::Arc<gmark_typst::CompiledTypstDoc>>,
    pages: Vec<gmark_typst::TypstPageMeta>,
    outline: Vec<gmark_typst::TypstOutlineItem>,
    diagnostics: Vec<gmark_typst::TypstDiagnostic>,
}

fn recv_compiled(rx: &mpsc::Receiver<TypstWorkerEvent>, timeout: Duration) -> CompiledOutcome {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for Compiled event");
        match rx.recv_timeout(remaining) {
            Ok(TypstWorkerEvent::Compiled {
                revision,
                document,
                pages,
                outline,
                diagnostics,
            }) => {
                return CompiledOutcome {
                    revision,
                    document,
                    pages,
                    outline,
                    diagnostics,
                };
            }
            Ok(_) => continue,
            Err(err) => panic!("failed receiving Compiled event: {err}"),
        }
    }
}

/// If the compilation fails, the same page must be redrawn to prevent the preview from being blank after the results of the previous generation are discarded.
#[test]
fn worker_compiles_renders_straight_bgra_and_keeps_doc_on_syntax_error() {
    let (tx, rx) = mpsc::channel();
    let worker = TypstWorker::spawn_with_debounce(Duration::from_millis(20), move |ev| {
        let _ = tx.send(ev);
    });

    let valid_source = "= Introduction\n\nHello *Typst*!\n\n== Section Two\n\nSecond paragraph.";
    worker.submit_compile_immediate(1, valid_source.to_owned(), None, None);

    let first = recv_compiled(&rx, Duration::from_secs(10));
    assert_eq!(first.revision, 1);
    assert!(first.document.is_some());
    assert!(!first.pages.is_empty());
    assert_eq!(first.outline.len(), 2);
    assert_eq!(first.outline[0].title, "Introduction");
    assert_eq!(first.outline[1].title, "Section Two");
    assert!(first.diagnostics.is_empty());

    // Request straight-BGRA page render for page 0.
    worker.set_wanted_pages(vec![PageRenderRequest {
        page_index: 0,
        content_hash: first.pages[0].content_hash,
        scale_milli: 1000,
        pixels_per_pt: 1.0,
        tone: TypstPreviewTone::Paper,
    }]);
    let rendered = loop {
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(TypstWorkerEvent::PageRendered {
                page_index, bitmap, ..
            }) => break (page_index, bitmap),
            Ok(_) => continue,
            Err(err) => panic!("timed out waiting for PageRendered: {err}"),
        }
    };
    assert_eq!(rendered.0, 0);
    assert!(rendered.1.width > 0 && rendered.1.height > 0);
    assert_eq!(
        rendered.1.bgra.len(),
        (rendered.1.width as usize) * (rendered.1.height as usize) * 4
    );

    // Submit broken syntax: compilation fails with diagnostics, document is None,
    // yet worker retains the previous good document so rendering still succeeds!
    worker.submit_compile_immediate(2, "= Broken\n#let x = (1 +".to_owned(), None, None);
    let broken = recv_compiled(&rx, Duration::from_secs(10));
    assert_eq!(broken.revision, 2);
    assert!(broken.document.is_none());
    assert!(broken.pages.is_empty());
    assert!(
        broken
            .diagnostics
            .iter()
            .any(|d| d.severity == TypstDiagnosticSeverity::Error)
    );

    loop {
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(TypstWorkerEvent::PageRendered { content_hash, .. }) => {
                assert_eq!(content_hash, first.pages[0].content_hash);
                break;
            }
            Ok(_) => continue,
            Err(err) => panic!("expected unchanged page request to render again: {err}"),
        }
    }

    // Re-requesting page 0 from the retained good document still renders cleanly.
    worker.set_wanted_pages(vec![PageRenderRequest {
        page_index: 0,
        content_hash: first.pages[0].content_hash,
        scale_milli: 1500,
        pixels_per_pt: 1.5,
        tone: TypstPreviewTone::DarkInvert,
    }]);
    let rerendered = loop {
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(TypstWorkerEvent::PageRendered {
                scale_milli,
                tone,
                bitmap,
                ..
            }) => break (scale_milli, tone, bitmap),
            Ok(_) => continue,
            Err(err) => panic!("expected render from retained doc after syntax error: {err}"),
        }
    };
    assert_eq!(rerendered.0, 1500);
    assert_eq!(rerendered.1, TypstPreviewTone::DarkInvert);
    assert!(rerendered.2.width > rendered.1.width);
    // Corner background pixel in DarkInvert mode must be dark charcoal, not bright white!
    assert!(
        rerendered.2.bgra[0] < 60 && rerendered.2.bgra[1] < 60 && rerendered.2.bgra[2] < 60,
        "DarkInvert page margin should be dark charcoal, got BGRA {:?}",
        &rerendered.2.bgra[..4]
    );

    worker.shutdown();
}

#[test]
fn worker_debounce_preempts_stale_revisions() {
    let (tx, rx) = mpsc::channel();
    let worker = TypstWorker::spawn_with_debounce(Duration::from_millis(80), move |ev| {
        let _ = tx.send(ev);
    });

    // Rapidly submit revisions 1..=5 inside the debounce window; only revision 5 should compile.
    for rev in 1..=5_u64 {
        worker.submit_compile_debounced(rev, format!("= Revision {rev}"), None, None);
    }

    let compiled = recv_compiled(&rx, Duration::from_secs(10));
    assert_eq!(compiled.revision, 5);
    assert!(compiled.document.is_some());
    assert!(compiled.diagnostics.is_empty());
    assert_eq!(compiled.outline[0].title, "Revision 5");

    worker.shutdown();
}

#[test]
fn worker_workspace_sandbox_allows_local_include_and_blocks_untitled_disk_read() {
    let dir = tempfile::tempdir().expect("tempdir");
    let helper_path = dir.path().join("helper.typ");
    let main_path = dir.path().join("main.typ");
    std::fs::write(&helper_path, "= Included Heading\n\nBody from helper.").expect("write helper");
    let source = "#include \"helper.typ\"";
    std::fs::write(&main_path, source).expect("write main");

    let (tx, rx) = mpsc::channel();
    let worker = TypstWorker::spawn_with_debounce(Duration::from_millis(10), move |ev| {
        let _ = tx.send(ev);
    });

    // Untitled (root_dir = None) must forbid disk reads.
    worker.submit_compile_immediate(1, source.to_owned(), None, None);
    let untitled = recv_compiled(&rx, Duration::from_secs(10));
    assert!(untitled.document.is_none());
    assert!(!untitled.diagnostics.is_empty());

    // Saved workspace file with root_dir succeeds cleanly.
    worker.submit_compile_immediate(
        2,
        source.to_owned(),
        Some(dir.path().to_path_buf()),
        Some(main_path.clone()),
    );
    let saved = recv_compiled(&rx, Duration::from_secs(10));
    assert!(saved.document.is_some());
    assert!(saved.diagnostics.is_empty());
    assert!(!saved.pages.is_empty());
    assert_eq!(saved.outline.len(), 1);
    assert_eq!(saved.outline[0].title, "Included Heading");

    // Unsaved in-memory shadow overlay for sibling helper.typ updates preview without writing disk!
    let mut shadows = HashMap::new();
    shadows.insert(
        helper_path,
        "= Unsaved Shadow Heading\n\nLive edit from sibling tab.".to_owned(),
    );
    worker.submit_compile_immediate_with_shadows(
        3,
        source.to_owned(),
        Some(dir.path().to_path_buf()),
        Some(main_path),
        shadows,
        false,
    );
    let shadowed = recv_compiled(&rx, Duration::from_secs(10));
    assert!(shadowed.document.is_some());
    assert!(shadowed.diagnostics.is_empty());
    assert_eq!(shadowed.outline.len(), 1);
    assert_eq!(shadowed.outline[0].title, "Unsaved Shadow Heading");

    worker.shutdown();
}

#[test]
fn worker_identical_wanted_pages_does_not_discard_in_flight_render() {
    let (tx, rx) = mpsc::channel();
    let worker = TypstWorker::spawn_with_debounce(Duration::from_millis(10), move |ev| {
        let _ = tx.send(ev);
    });

    worker.submit_compile_immediate(1, "= Render Stability\n\nContent.".to_owned(), None, None);
    let compiled = recv_compiled(&rx, Duration::from_secs(10));
    assert_eq!(compiled.pages.len(), 1);

    let req = vec![PageRenderRequest {
        page_index: 0,
        content_hash: compiled.pages[0].content_hash,
        scale_milli: 1500,
        pixels_per_pt: 1.5,
        tone: TypstPreviewTone::Paper,
    }];

    // Spam identical wanted requests (simulating 60Hz repaints while render is in flight).
    worker.set_wanted_pages(req.clone());
    for _ in 0..8 {
        worker.set_wanted_pages(req.clone());
    }

    let mut rendered_count = 0usize;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(TypstWorkerEvent::PageRendered {
                page_index,
                scale_milli,
                bitmap,
                ..
            }) => {
                assert_eq!(page_index, 0);
                assert_eq!(scale_milli, 1500);
                assert!(bitmap.width > 0 && bitmap.height > 0);
                rendered_count += 1;
                break;
            }
            Ok(_) => continue,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(err) => panic!("unexpected channel disconnect: {err}"),
        }
    }
    assert_eq!(
        rendered_count, 1,
        "in-flight render must complete without being discarded"
    );

    // Identical re-submission after completion must NOT trigger duplicate re-renders.
    worker.set_wanted_pages(req);
    assert!(
        rx.recv_timeout(Duration::from_millis(150)).is_err(),
        "idempotent wanted_pages must not wake worker or re-render"
    );

    worker.shutdown();
}
