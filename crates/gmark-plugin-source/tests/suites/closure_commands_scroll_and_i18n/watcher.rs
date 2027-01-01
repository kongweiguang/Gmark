// @author kongweiguang

use super::*;

/// After refreshing without any external conflicts, the Source caret and scroll position are retained, and the old conflict modal is not displayed.
#[gpui::test]
fn watcher_clean_reload_preserves_source_cursor_and_scroll(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("notes.rs");
    let mut baseline = String::new();
    for index in 0..50 {
        if index == 45 {
            baseline.push_str("    three();\n");
        } else {
            baseline.push_str(&format!("    line_{index}();\n"));
        }
    }
    let baseline = baseline.as_str();
    std::fs::write(&path, baseline).expect("write baseline");
    let (surface, visual) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::open_file(
            path.clone(),
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open source")
    });
    let three_offset = baseline.find("three();").expect("three offset") as u64;
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            let state = WorkspaceSessionPaneViewState {
                selection: Some(WorkspaceSessionSelection::from_source_selection(
                    SourceSelection::collapsed(three_offset, SourceAffinity::After),
                )),
                scroll_x: Some(0.0),
                scroll_y: Some(-120.0),
                view_mode: Some("source".to_owned()),
                ..Default::default()
            };
            view.restore_view_state(&state, cx);
        });
    });
    visual.run_until_parked();
    let before_line = visual.read(|cx| surface.read(cx).active_line());
    assert_eq!(before_line, 45);
    let handle = visual.read(|cx| surface.read(cx).document().handle());
    let prefix = "// 新增首行\n";
    std::fs::write(&path, format!("{prefix}{baseline}")).expect("external disk insert");
    process_external_change(&handle, &path, None, &BoundedFileProbePort)
        .expect("process external reload");
    for _ in 0..3 {
        visual.executor().advance_clock(Duration::from_millis(40));
        visual.run_until_parked();
    }
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            let first = view.ensure_row_window(0).expect("reloaded row 0");
            assert_eq!(first.text.as_ref(), "// 新增首行");
            assert!(!view.has_external_conflict());
            assert_eq!(view.active_line(), before_line + 1);
            let state = view.serialize_view_state(cx);
            assert!(
                (state.scroll_y.unwrap_or(0.0) + 120.0).abs() < 1.0,
                "scroll offset should be preserved: {:?}",
                state.scroll_y
            );
            assert_eq!(
                view.document().selection().head.byte_offset,
                three_offset + prefix.len() as u64
            );
        });
    });
}

/// The source watch automatically merges the updated text with the restored copy. After undoing, the files are not immediately recombined in the same disk.
#[gpui::test]
fn watcher_source_auto_merge_keeps_recovery_and_undo_does_not_remerge(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("merge.txt");
    let baseline = "alpha\n\nbeta\n\ngamma\n\ndelta\n\nepsilon\n";
    std::fs::write(&path, baseline).expect("write baseline");
    let recovery_dir = dir.path().join("recovery");
    let recorded_events: Arc<Mutex<Vec<PaneItemEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&recorded_events);
    let sink: PaneItemEventSink = Arc::new(move |event, _window, _cx| {
        if let Ok(mut guard) = sink_events.lock() {
            guard.push(event);
        }
    });
    let (surface, visual) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::open_file(
            path.clone(),
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig {
                recovery_dir: Some(recovery_dir.clone()),
                event_sink: Some(sink),
                ..SourceSurfaceConfig::default()
            },
            cx,
        )
        .expect("open source")
    });
    let handle = visual.read(|cx| surface.read(cx).document().handle());
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(0..5, "ALPHA", cx));
        });
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let journal = visual.read(|cx| surface.read(cx).document().recovery_state().journal_path());
        if journal.is_some_and(|path| path.exists()) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "recovery journal was not created"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    std::fs::write(&path, "alpha\n\nbeta\n\ngamma\n\ndelta\n\nEPSILON\n").expect("disk merge");
    process_external_change(&handle, &path, None, &BoundedFileProbePort)
        .expect("process external merge");
    for _ in 0..3 {
        visual.executor().advance_clock(Duration::from_millis(40));
        visual.run_until_parked();
    }
    visual.update(|window, cx| {
        surface.update(cx, |view, cx| view.flush_pending_pane_events(window, cx));
    });
    visual.run_until_parked();
    visual.update(|_window, cx| {
        surface.update(cx, |view, _cx| {
            let bytes = view
                .document()
                .read_range(0..view.document().len())
                .expect("read merged");
            let text = String::from_utf8(bytes).expect("utf8");
            assert!(text.contains("ALPHA") && text.contains("EPSILON"));
            assert!(view.is_dirty());
            assert!(!view.has_external_conflict());
        });
        surface
            .read(cx)
            .document()
            .recovery_state()
            .flush_and_confirm(Duration::from_secs(2))
            .expect("flush recovered merged copy");
    });
    assert!(
        !recorded_events
            .lock()
            .expect("events")
            .iter()
            .any(|event| matches!(
                event,
                PaneItemEvent::RequestOverlay {
                    request: OverlayRequest::OpenCustomModal { kind, .. },
                    ..
                } if kind.as_ref() == "external_conflict"
            )),
        "watcher auto-merge must not open legacy conflict modal"
    );
    let recovered = gmark_document_runtime::load_resident_recovery_documents(&recovery_dir)
        .expect("scan recovery");
    assert!(
        recovered
            .iter()
            .any(|doc| doc.source.contains("ALPHA") && doc.source.contains("EPSILON")),
        "source recovery copy must keep merged content"
    );
    assert!(
        recovered
            .iter()
            .any(|doc| doc.source.contains("ALPHA") && !doc.source.contains("EPSILON")),
        "source pre-merge local version must remain recoverable"
    );
    visual.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.document().undo().expect("undo merge"));
            view.sync_from_shared_document(cx);
            let bytes = view
                .document()
                .read_range(0..view.document().len())
                .expect("read undone");
            let text = String::from_utf8(bytes).expect("utf8");
            assert!(text.contains("ALPHA") && !text.contains("EPSILON"));
            assert!(view.is_dirty());
        });
    });
    process_external_change(&handle, &path, None, &BoundedFileProbePort)
        .expect("recheck external after undo");
    for _ in 0..3 {
        visual.executor().advance_clock(Duration::from_millis(40));
        visual.run_until_parked();
    }
    visual.read(|cx| {
        let view = surface.read(cx);
        let bytes = view
            .document()
            .read_range(0..view.document().len())
            .expect("read after recheck");
        let text = String::from_utf8(bytes).expect("utf8");
        assert!(text.contains("ALPHA") && !text.contains("EPSILON"));
        assert!(!view.has_external_conflict());
    });

    // After external writes are completed and match the current version of the manuscript, the individual copies that were previously separate will no longer represent content that needs to be restored.
    std::fs::write(&path, "ALPHA\n\nbeta\n\ngamma\n\ndelta\n\nepsilon\n")
        .expect("write identical content");
    process_external_change(&handle, &path, None, &BoundedFileProbePort)
        .expect("resolve identical external content");
    for _ in 0..3 {
        visual.executor().advance_clock(Duration::from_millis(40));
        visual.run_until_parked();
    }
    visual.update(|_window, cx| {
        surface
            .read(cx)
            .document()
            .recovery_state()
            .flush_and_confirm(Duration::from_secs(2))
            .expect("flush resolved recovery");
    });
    let recovered = gmark_document_runtime::load_resident_recovery_documents(&recovery_dir)
        .expect("scan resolved recovery");
    assert!(
        recovered.is_empty(),
        "resolved document must not retain stale recovery copies"
    );
}

/// For the source watch, conflicts are silently ignored, and local editing and recovery logs are retained. No old-style modal dialogs are displayed.
#[gpui::test]
fn watcher_source_conflict_is_silent_and_preserves_recovery(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("conflict.txt");
    std::fs::write(&path, "one\n\ntwo\n\nthree\n").expect("write baseline");
    let recovery_dir = dir.path().join("recovery");
    let recorded_events: Arc<Mutex<Vec<PaneItemEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&recorded_events);
    let sink: PaneItemEventSink = Arc::new(move |event, _window, _cx| {
        if let Ok(mut guard) = sink_events.lock() {
            guard.push(event);
        }
    });
    let (surface, visual) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::open_file(
            path.clone(),
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig {
                recovery_dir: Some(recovery_dir.clone()),
                event_sink: Some(sink),
                ..SourceSurfaceConfig::default()
            },
            cx,
        )
        .expect("open source")
    });
    let handle = visual.read(|cx| surface.read(cx).document().handle());
    visual.update(|window, cx| {
        surface.update(cx, |view, cx| {
            assert!(view.replace_document_range(0..3, "LOCAL", cx));
            let focus = view.focus_handle(cx);
            window.focus(&focus, cx);
            assert!(focus.is_focused(window));
        });
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let journal = visual.read(|cx| surface.read(cx).document().recovery_state().journal_path());
        if journal.is_some_and(|path| path.exists()) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "recovery journal was not created"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    std::fs::write(&path, "DISK\n\ntwo\n\nthree\n").expect("disk conflict");
    process_external_change(&handle, &path, None, &BoundedFileProbePort)
        .expect("process external conflict");
    for _ in 0..3 {
        visual.executor().advance_clock(Duration::from_millis(40));
        visual.run_until_parked();
    }
    visual.update(|window, cx| {
        surface.update(cx, |view, cx| {
            view.flush_pending_pane_events(window, cx);
            assert!(view.has_external_conflict());
            assert!(view.external_conflict_reason().is_some());
            assert!(view.is_dirty());
            let focus = view.focus_handle(cx);
            assert!(focus.is_focused(window), "conflict must preserve focus");
            let bytes = view
                .document()
                .read_range(0..view.document().len())
                .expect("read local");
            let text = String::from_utf8(bytes).expect("utf8");
            assert!(text.contains("LOCAL") && !text.contains("DISK"));
        });
    });
    visual.run_until_parked();
    assert!(
        !recorded_events
            .lock()
            .expect("events")
            .iter()
            .any(|event| matches!(
                event,
                PaneItemEvent::RequestOverlay {
                    request: OverlayRequest::OpenCustomModal { kind, .. },
                    ..
                } if kind.as_ref() == "external_conflict"
            )),
        "watcher conflict must not open legacy modal"
    );
    visual.update(|_window, cx| {
        surface
            .read(cx)
            .document()
            .recovery_state()
            .flush_and_confirm(Duration::from_secs(2))
            .expect("flush conflict recovery");
    });
    let recovered = gmark_document_runtime::load_resident_recovery_documents(&recovery_dir)
        .expect("scan recovery");
    assert!(recovered.iter().any(|doc| doc.source.contains("LOCAL")));

    // After the disk returns to its baseline state, any conflicts are resolved. Local edits, dirty states, and recovery logs are all retained.
    std::fs::write(&path, "one\n\ntwo\n\nthree\n").expect("disk reverted to baseline");
    process_external_change(&handle, &path, None, &BoundedFileProbePort)
        .expect("process reverted external change");
    for _ in 0..3 {
        visual.executor().advance_clock(Duration::from_millis(40));
        visual.run_until_parked();
    }
    visual.update(|window, cx| {
        surface.update(cx, |view, cx| {
            view.flush_pending_pane_events(window, cx);
            assert!(!view.has_external_conflict());
            assert!(view.is_dirty());
            let bytes = view
                .document()
                .read_range(0..view.document().len())
                .expect("read local after resolution");
            let text = String::from_utf8(bytes).expect("utf8");
            assert!(text.contains("LOCAL") && !text.contains("DISK"));
        });
        surface
            .read(cx)
            .document()
            .recovery_state()
            .flush_and_confirm(Duration::from_secs(2))
            .expect("flush recovery after resolution");
    });
    let recovered = gmark_document_runtime::load_resident_recovery_documents(&recovery_dir)
        .expect("scan recovery after resolution");
    assert!(recovered.iter().any(|doc| doc.source.contains("LOCAL")));
}

/// Even if there are ordinary save I/O errors, they should still be visible in the editor's error messages.
#[gpui::test]
fn source_ordinary_save_io_error_remains_visible(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("plain.txt");
    std::fs::write(&path, "plain\n").expect("write plain");
    let factory = SourcePluginFactory::new(SourceOpenOptions::default());
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);
    let handle = visual_cx.update(|_window, cx| {
        factory
            .create_source_handle(
                DocumentOpenRequest::for_path(
                    FormatId::PLAIN_TEXT,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open source handle")
    });
    let target_dir = dir.path().join("target-as-directory");
    std::fs::create_dir_all(&target_dir).expect("create directory target");
    visual_cx.update(|_window, cx| {
        handle.surface().update(cx, |view, cx| {
            assert!(view.replace_document_range(0..0, "DIRTY ", cx));
            assert!(
                view.execute_save(&target_dir, false, cx).is_err(),
                "writing over a directory must fail"
            );
            assert!(
                view.error_message()
                    .is_some_and(|message| !message.as_ref().is_empty()),
                "ordinary Source I/O error must remain visible"
            );
        });
    });
}
