// @author kongweiguang

//! Integration tests for Resident and >16 MiB Paged opening, editing, Undo/Redo, Save,
//! non-UTF-8 read-only protection with explicit UTF-8 conversion, external reload, and folding.

use crate::common;

use std::io::Write as _;

use gmark_application::OpenEntryPoint;
use gmark_document_core::{DocumentBackendKind, FormatId, TextEncoding};
use gmark_plugin_source::{
    SourceOpenOptions, SourcePluginFactory, SourceSurfaceConfig, SourceSurfaceView,
};
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, PaneItemHandle as _, PreparedSave,
    SaveMode,
};
use gpui::{AppContext as _, TestAppContext};
use tempfile::TempDir;

use common::init_test_app;

#[gpui::test]
fn resident_open_edit_undo_redo_and_save_roundtrip(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("notes.txt");
    std::fs::write(&path, "alpha\nbeta\ngamma\n").expect("write initial file");

    let factory = SourcePluginFactory::new(SourceOpenOptions::default());
    let (handle, visual_cx) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::open_file(
            path.clone(),
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open resident file")
    });

    // Also confirm factory creates Resident PlainText handle cleanly.
    visual_cx.update(|window, cx| {
        let item = factory
            .create_source_handle(
                DocumentOpenRequest::for_path(
                    FormatId::PLAIN_TEXT,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("factory open");
        assert_eq!(item.format_id(), FormatId::PLAIN_TEXT);
        assert_eq!(item.file_path(cx), Some(path.clone()));
        assert!(!item.is_dirty(cx));
        assert_eq!(
            item.prepare_save(SaveMode::Save, window, cx)
                .expect("prepare"),
            PreparedSave::NotDirty
        );
    });

    visual_cx.update(|_window, cx| {
        handle.update(cx, |view, cx| {
            assert_eq!(view.backend_kind(), DocumentBackendKind::Resident);
            assert!(!view.is_paged());
            assert_eq!(view.line_count(), 4);
            assert!(view.replace_document_range(0..5, "ALPHA", cx));
            assert!(view.is_dirty());
            let first = view.ensure_row_window(0).expect("row 0");
            assert_eq!(first.text.as_ref(), "ALPHA");

            assert!(view.perform_undo(cx));
            assert_eq!(
                view.ensure_row_window(0).expect("undo row 0").text.as_ref(),
                "alpha"
            );

            assert!(view.perform_redo(cx));
            assert_eq!(
                view.ensure_row_window(0).expect("redo row 0").text.as_ref(),
                "ALPHA"
            );

            assert!(matches!(
                view.prepare_save(SaveMode::Save).expect("prepare save"),
                PreparedSave::Ready { .. }
            ));
            view.execute_save(&path, false, cx).expect("save resident");
            assert!(!view.is_dirty());
        });
    });

    let disk = std::fs::read_to_string(&path).expect("read back saved file");
    assert_eq!(disk, "ALPHA\nbeta\ngamma\n");
}

#[gpui::test]
fn paged_over_16_mib_open_edit_undo_redo_and_save(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("huge.log");
    {
        let mut file = std::fs::File::create(&path).expect("create >16 MiB file");
        let line = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde\n";
        // 64 bytes * 270_336 = 17_301_504 bytes (> 16 MiB default resident threshold).
        for _ in 0..270_336 {
            file.write_all(line.as_bytes()).expect("write chunk");
        }
        file.flush().expect("flush");
    }
    assert!(std::fs::metadata(&path).expect("meta").len() > 16 * 1024 * 1024);

    let factory = SourcePluginFactory::new(SourceOpenOptions::default());
    let (item, visual_cx) = {
        let (view, visual_cx) = cx.add_window_view(|_window, cx| {
            SourceSurfaceView::open_file(
                path.clone(),
                FormatId::PLAIN_TEXT,
                Default::default(),
                None,
                SourceSurfaceConfig::default(),
                cx,
            )
            .expect("open >16 MiB paged file")
        });
        (view, visual_cx)
    };

    visual_cx.update(|_window, cx| {
        item.update(cx, |view, cx| {
            assert_eq!(view.backend_kind(), DocumentBackendKind::Paged);
            assert!(view.is_paged());
            assert!(view.line_count() >= 270_336);
            assert_eq!(
                view.status_bar_contribution()
                    .mode_label
                    .as_ref()
                    .map(AsRef::as_ref),
                Some("Paged Source")
            );
            let row0 = view.ensure_row_window(0).expect("row 0");
            assert!(row0.text.starts_with("0123456789abcdef"));

            assert!(view.replace_document_range(0..16, "PAGED_EDITED_000", cx));
            assert!(view.is_dirty());
            assert!(
                view.ensure_row_window(0)
                    .expect("edited row 0")
                    .text
                    .starts_with("PAGED_EDITED_000")
            );

            assert!(view.perform_undo(cx));
            assert!(
                view.ensure_row_window(0)
                    .expect("undone row 0")
                    .text
                    .starts_with("0123456789abcdef")
            );
            assert!(view.perform_redo(cx));

            view.execute_save(&path, false, cx)
                .expect("save paged file");
            assert!(!view.is_dirty());
        });

        // Also confirm arbitrary-format Paged fallback opens Markdown via SourcePluginFactory.
        let fallback = factory
            .create_paged_fallback_item(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("paged fallback open");
        assert_eq!(fallback.format_id(), FormatId::MARKDOWN);
        assert!(fallback.surface().read(cx).is_paged());
    });

    let mut head = [0_u8; 16];
    let mut f = std::fs::File::open(&path).expect("reopen saved paged");
    std::io::Read::read_exact(&mut f, &mut head).expect("read head");
    assert_eq!(&head, b"PAGED_EDITED_000");
}

#[gpui::test]
fn non_utf8_read_only_protection_and_explicit_utf8_conversion_gate(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("legacy_utf16.txt");
    let mut utf16_bytes = vec![0xFF_u8, 0xFE_u8];
    for unit in "hello utf16\nsecond line\n".encode_utf16() {
        utf16_bytes.extend_from_slice(&unit.to_le_bytes());
    }
    std::fs::write(&path, &utf16_bytes).expect("write utf16le file");

    let (surface, visual_cx) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::open_file(
            path.clone(),
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open utf16le file")
    });

    visual_cx.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert_eq!(view.encoding(), TextEncoding::Utf16Le);
            assert!(view.is_read_only());
            assert!(view.capabilities().read_only_forced);
            assert!(!view.capabilities().editable);
            // Editing must be blocked while read-only protection is active.
            assert!(!view.replace_document_range(0..5, "HELLO", cx));
            assert!(!view.is_dirty());

            // Explicit SaveAs without UTF-8 conversion triggers encoding confirmation gate.
            let target = dir.path().join("out.txt");
            assert!(matches!(
                view.prepare_save(SaveMode::SaveAs(target.clone()))
                    .expect("prepare save as"),
                PreparedSave::NeedsEncodingConfirmation {
                    encoding: TextEncoding::Utf16Le,
                    ..
                }
            ));

            // Explicit conversion lifts read-only lock and enables editing & UTF-8 saving.
            view.unlock_encoding_convert_to_utf8(cx)
                .expect("convert to utf8");
            assert_eq!(view.encoding(), TextEncoding::Utf8 { bom: false });
            assert!(!view.is_read_only());
            assert!(view.capabilities().editable);
            assert!(view.replace_document_range(0..5, "HELLO", cx));
            view.execute_save(&target, true, cx).expect("save as utf8");
            assert!(!view.is_dirty());
        });
    });

    let saved = std::fs::read_to_string(dir.path().join("out.txt")).expect("read utf8 out");
    assert!(saved.starts_with("HELLO utf16"));
}

#[gpui::test]
fn external_change_reload_and_json_folding_and_formatting(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("config.json");
    std::fs::write(&path, "{\"a\":1,\"b\":[1,2]}\n").expect("write json");

    let (surface, visual_cx) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::open_file(
            path.clone(),
            FormatId::JSON,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open json")
    });

    // Trigger built-in JSON formatting via DocumentCommand.
    visual_cx.update(|window, cx| {
        surface.update(cx, |view, cx| {
            assert_eq!(
                view.dispatch_document_command(DocumentCommand::FormatDocument, window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
    visual_cx.run_until_parked();

    visual_cx.update(|_window, cx| {
        surface.update(cx, |view, cx| {
            assert!(
                view.line_count() > 2,
                "formatted JSON should span multiple lines"
            );
            assert!(view.is_dirty());

            // Simulate external disk update and reload.
            std::fs::write(&path, "{\n  \"reloaded\": true\n}\n").expect("overwrite on disk");
            view.set_external_conflict(true, cx);
            assert!(view.has_external_conflict());
            view.reload_from_disk(cx).expect("reload from disk");
            assert!(!view.has_external_conflict());
            assert!(!view.is_dirty());
            assert!(
                view.ensure_row_window(1)
                    .expect("reloaded line 1")
                    .text
                    .contains("reloaded")
            );
        });
    });
    visual_cx.run_until_parked();

    // Folding should discover the root JSON object and collapse/expand cleanly.
    visual_cx.update(|window, cx| {
        surface.update(cx, |view, cx| {
            assert!(
                !view.fold_projection().regions().is_empty(),
                "expected fold region on multi-line JSON"
            );
            let before_vis = view.fold_projection().visible_line_count();
            let _ = view.dispatch_document_command(DocumentCommand::CollapseAllFolds, window, cx);
            assert!(view.fold_projection().visible_line_count() < before_vis);
            let _ = view.dispatch_document_command(DocumentCommand::ExpandAllFolds, window, cx);
            assert_eq!(view.fold_projection().visible_line_count(), before_vis);
        });
    });

    // Verify zero-reshape syntax highlight pipeline compiles and runs under both feature profiles.
    let _ = cx.update(|cx| {
        cx.new(|cx| {
            SourceSurfaceView::new_untitled(
                FormatId::PLAIN_TEXT,
                "fn main() {}\n",
                SourceSurfaceConfig::default(),
                cx,
            )
            .expect("untitled")
        })
    });
}
