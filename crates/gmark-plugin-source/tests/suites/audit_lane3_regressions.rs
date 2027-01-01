// @author kongweiguang

//! Lane 3 audit regression tests for `gmark-plugin-source`:
//! - P0-1: `document:overwrite_disk` succeeds after real external disk mutation and refreshes `FileIdentity`;
//! - P0-3: `document:keep_original_encoding` unlocks read-only protection and saves back in original UTF-16LE;
//! - P0-4: >50,000-line Paged file window rebalancing & vertical scrollbar drag;
//! - P1-1: Multi-line block comment syntax highlighting preserves context across lines;
//! - P1-4: `replace_all` atomic Undo, `replace_current` advancement, and read-only `open_replace` guard;
//! - P1-5 & P2-3: Paged honest line-ending / language / folding state, `normalize_line_endings_by_name` dirty,
//!   `unlock_encoding_convert_to_utf8` respecting `explicit_read_only`, and `format_on_save` failure hygiene.

use crate::common;

use std::path::Path;
use std::sync::atomic::AtomicUsize;

use gmark_application::OpenEntryPoint;
use gmark_config::EditorSettingsState;
use gmark_document::{FormatId, LoadingPolicy, TextEncoding};
use gmark_plugin_source::highlight::compute_highlight_batch;
use gmark_plugin_source::{
    SourceOpenOptions, SourcePluginFactory, SourceSurfaceConfig, SourceSurfaceView, i18n,
};
use gmark_source_tools::{SourceLanguage, TokenClass};
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, PaneItemHandle as _,
};
use gpui::{Modifiers, MouseButton, TestAppContext, point, px, size};
use tempfile::TempDir;

use common::init_test_app;

fn read_all_doc_text(view: &SourceSurfaceView) -> String {
    let len = view.document().len();
    let bytes = view.document().read_range(0..len).expect("read doc bytes");
    String::from_utf8(bytes).expect("utf8 doc")
}

#[gpui::test]
fn overwrite_disk_succeeds_after_real_external_modification_and_refreshes_identity(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("conflict.txt");
    std::fs::write(&path, "original line 1\noriginal line 2\n").expect("write initial");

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
            .expect("open file")
    });

    // Mutate local buffer, then genuinely overwrite the file on disk with a different length
    // so the base FileIdentity becomes stale (previously caused 100% failure on overwrite_disk).
    visual_cx.update(|_window, cx| {
        handle.surface().update(cx, |view, cx| {
            assert!(view.replace_document_range(0..8, "LOCAL_V1", cx));
            view.set_external_conflict(true, cx);
        });
    });
    std::fs::write(
        &path,
        "EXTERNALLY MODIFIED CONTENT THAT CHANGES LENGTH AND MTIME\n",
    )
    .expect("external disk write");

    visual_cx.update(|window, cx| {
        assert_eq!(
            handle.dispatch_command(
                DocumentCommand::Custom("document:overwrite_disk".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
    });
    visual_cx.run_until_parked();
    visual_cx.update(|_window, cx| {
        assert!(
            !handle.has_external_conflict(cx),
            "overwrite_disk must clear conflict flag on success"
        );
        assert!(
            !handle.is_dirty(cx),
            "overwrite_disk must clear dirty flag on success"
        );
    });
    assert_eq!(
        std::fs::read_to_string(&path).expect("read overwritten disk"),
        "LOCAL_V1 line 1\noriginal line 2\n"
    );

    // Subsequent normal Save must also succeed because FileIdentity was refreshed!
    visual_cx.update(|window, cx| {
        handle.surface().update(cx, |view, cx| {
            assert!(view.replace_document_range(0..8, "LOCAL_V2", cx));
        });
        assert_eq!(
            handle.dispatch_command(DocumentCommand::Save, window, cx),
            CommandDispatchResult::Handled
        );
    });
    visual_cx.run_until_parked();
    visual_cx.update(|_window, cx| {
        assert!(!handle.is_dirty(cx));
    });
    assert_eq!(
        std::fs::read_to_string(&path).expect("read second save"),
        "LOCAL_V2 line 1\noriginal line 2\n"
    );
}

#[gpui::test]
fn keep_original_encoding_unlocks_and_persists_utf16le_while_explicit_ro_stays_locked(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("legacy_utf16.txt");
    let mut utf16 = vec![0xFFu8, 0xFEu8];
    for unit in "hello\n".encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    std::fs::write(&path, &utf16).expect("write utf16le");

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
            .expect("open utf16")
    });

    visual_cx.update(|window, cx| {
        assert!(handle.capabilities(cx).read_only_forced);
        assert_eq!(handle.encoding(cx), TextEncoding::Utf16Le);

        assert_eq!(
            handle.dispatch_command(
                DocumentCommand::Custom("document:keep_original_encoding".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        assert!(
            !handle.capabilities(cx).read_only_forced,
            "keep_original_encoding must unlock encoding read-only gate"
        );
        assert_eq!(
            handle.encoding(cx),
            TextEncoding::Utf16Le,
            "keep_original_encoding must preserve original encoding"
        );

        handle.surface().update(cx, |view, cx| {
            assert!(view.replace_document_range(0..5, "WORLD", cx));
        });
        assert_eq!(
            handle.dispatch_command(DocumentCommand::Save, window, cx),
            CommandDispatchResult::Handled
        );
    });
    visual_cx.run_until_parked();
    visual_cx.update(|_window, cx| {
        assert!(!handle.is_dirty(cx));
    });

    let bytes = std::fs::read(&path).expect("read saved utf16");
    assert!(bytes.starts_with(&[0xFF, 0xFE]));
    let units: Vec<u16> = bytes[2..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    assert_eq!(String::from_utf16(&units).expect("decode utf16"), "WORLD\n");

    // Verify unlock_encoding_convert_to_utf8 respects explicit_read_only.
    let ro_handle = visual_cx.update(|window, cx| {
        let ro = factory
            .create_source_handle(
                DocumentOpenRequest::for_path(
                    FormatId::PLAIN_TEXT,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("reopen utf16");
        ro.surface().update(cx, |view, cx| {
            view.set_read_only(true, cx);
        });
        assert_eq!(
            ro.dispatch_command(
                DocumentCommand::Custom("document:convert_encoding_utf8".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        ro
    });
    visual_cx.read(|cx| {
        assert_eq!(ro_handle.encoding(cx), TextEncoding::Utf8 { bom: false });
        assert!(
            ro_handle.surface().read(cx).is_read_only(),
            "converting encoding must never clear explicit read-only mode"
        );
    });
}

#[gpui::test]
fn large_paged_file_vertical_scrollbar_drag_and_honest_state(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("big_export.csv");
    let mut content = String::with_capacity(55_000 * 14);
    for idx in 0..55_000 {
        content.push_str(&format!("row,{idx}\r\n"));
    }
    std::fs::write(&path, &content).expect("write 55k csv");

    let policy = LoadingPolicy {
        force_safe_source: true,
        ..LoadingPolicy::default()
    };
    let (view, visual_cx) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::open_file(
            path.clone(),
            FormatId::PLAIN_TEXT,
            policy,
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open paged csv")
    });

    visual_cx.simulate_resize(size(px(520.0), px(360.0)));
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
        let _ = window.draw(cx);
    });

    visual_cx.read(|cx| {
        let surface = view.read(cx);
        assert!(surface.is_paged());
        assert!(!surface.capabilities().supports_folding);
        assert_eq!(surface.document().line_ending_label(), "CRLF");
        assert_eq!(
            i18n::format_language_label_for_path(
                FormatId::PLAIN_TEXT,
                Some(Path::new("big_export.csv")),
                SourceLanguage::PlainText,
            ),
            "CSV"
        );
    });

    assert!(
        visual_cx.debug_bounds("source-paged-mode-banner").is_some(),
        "Paged mode must display concise top info banner"
    );

    let vbar = visual_cx
        .debug_bounds("source-vertical-scrollbar")
        .expect("55k-line file must render vertical scrollbar");
    let start_pos = point(vbar.center().x, vbar.top() + px(12.0));
    let end_pos = point(vbar.center().x, vbar.bottom() - px(8.0));
    visual_cx.simulate_mouse_down(start_pos, MouseButton::Left, Modifiers::none());
    visual_cx.read(|cx| {
        assert!(
            view.read(cx).is_dragging_vertical_scrollbar(),
            "mouse down on vertical scrollbar must enter drag state"
        );
    });
    visual_cx.simulate_mouse_move(end_pos, Some(MouseButton::Left), Modifiers::none());
    visual_cx.simulate_mouse_up(end_pos, MouseButton::Left, Modifiers::none());
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
        assert!(!view.read(cx).is_dragging_vertical_scrollbar());
        assert!(
            view.read(cx).source_list_origin() > 0,
            "dragging vertical scrollbar to bottom of 55k-line file must slide 50k list origin: got {}",
            view.read(cx).source_list_origin()
        );
    });
}

#[test]
fn multiline_highlight_batch_preserves_block_comment_context_across_lines() {
    let lines = vec![
        (0usize, "/* start of comment".to_owned()),
        (1usize, "   middle comment line".to_owned()),
        (2usize, "   end of comment */".to_owned()),
        (3usize, "fn after() {}".to_owned()),
    ];
    let cancel = AtomicUsize::new(0);
    let batch = compute_highlight_batch(Some("rust"), 1, &lines, &cancel).expect("highlight batch");
    let middle_spans = batch.spans.get(&1).expect("middle line highlighted");
    assert!(
        middle_spans
            .spans
            .iter()
            .any(|span| span.class == TokenClass::Comment),
        "line inside multi-line /* ... */ block comment must keep Comment highlight: {:?}",
        middle_spans.spans
    );
}

#[gpui::test]
fn replace_all_is_single_undo_replace_current_advances_and_ro_guards_replace_bar(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let (view, visual_cx) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            "foo alpha\nfoo beta\nfoo gamma\n",
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("new untitled")
    });

    visual_cx.update(|window, cx| {
        view.update(cx, |surface, cx| {
            surface.open_replace(window, cx);
            assert!(surface.is_replace_visible());
            surface.set_search_query("foo", cx);
            surface.set_replace_text("bar", cx);
            assert_eq!(surface.search_results().len(), 3);

            // Replace match #1 (second match) -> selection must stay at match #1 ("foo gamma"), not reset to 0!
            surface.find_next(cx);
            assert_eq!(surface.search_selected(), 1);
            surface.replace_current(cx);
            assert_eq!(surface.search_results().len(), 2);
            assert_eq!(
                surface.search_selected(),
                1,
                "replace_current must advance to next match instead of jumping back to index 0"
            );

            // Undo back to 3 matches, then test replace_all in ONE single Undo transaction.
            assert_eq!(
                surface.dispatch_document_command(DocumentCommand::Undo, window, cx),
                CommandDispatchResult::Handled
            );
            surface.set_search_query("foo", cx);
            assert_eq!(surface.search_results().len(), 3);
            let replaced = surface.replace_all(cx);
            assert_eq!(replaced, 3);
            assert_eq!(
                read_all_doc_text(surface),
                "bar alpha\nbar beta\nbar gamma\n"
            );
            assert_eq!(
                surface.dispatch_document_command(DocumentCommand::Undo, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                read_all_doc_text(surface),
                "foo alpha\nfoo beta\nfoo gamma\n",
                "replace_all must undo all replacements in a single Undo step"
            );

            // Read-only mode must prevent expanding replace row.
            surface.set_read_only(true, cx);
            surface.open_replace(window, cx);
            assert!(
                !surface.is_replace_visible(),
                "read-only mode must not expose replace row"
            );
        });
    });
}

#[gpui::test]
fn normalize_line_endings_marks_dirty_and_format_on_save_failure_stays_clean(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let json_path = dir.path().join("broken.json");
    std::fs::write(&json_path, "{\"a\":}\n").expect("write broken json");

    let cfg = SourceSurfaceConfig {
        editor_settings: Some(EditorSettingsState {
            format_on_save: true,
            ..EditorSettingsState::default()
        }),
        ..SourceSurfaceConfig::default()
    };
    let (view, visual_cx) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::open_file(
            json_path.clone(),
            FormatId::JSON,
            LoadingPolicy::default(),
            None,
            cfg,
            cx,
        )
        .expect("open broken json")
    });

    visual_cx.update(|window, cx| {
        view.update(cx, |surface, cx| {
            // Attempting Save with format_on_save on invalid JSON must not corrupt or dirty document.
            let _ = surface.dispatch_document_command(DocumentCommand::Save, window, cx);
            assert_eq!(read_all_doc_text(surface), "{\"a\":}\n");
            assert!(!surface.is_dirty());

            // normalize_line_endings_by_name on LF text -> CRLF must mark document dirty and update line ending!
            surface.normalize_line_endings_by_name("CRLF", cx);
            assert!(
                surface.is_dirty(),
                "line ending conversion must mark document dirty"
            );
            assert_eq!(surface.document().line_ending_label(), "CRLF");
        });
    });
}
