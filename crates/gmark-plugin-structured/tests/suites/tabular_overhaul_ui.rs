// @author kongweiguang

//! Phase 2 GPUI UI tests for CSV/TSV tables: header/body pixel alignment under custom widths +
//! pinned column + horizontal scroll offset, conditional horizontal scrollbar rendering,
//! single-step atomic Undo for column/row mutations, and read-only-aware bilingual context menus.

use crate::common;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_source::SharedSourceDocument;
use gmark_plugin_structured::tabular::{
    TABULAR_CELL_WIDTH, TABULAR_ROW_NUMBER_WIDTH, TabularCellCoord,
};
use gmark_plugin_structured::{
    StructuredOpenOptions, StructuredPluginFactory, StructuredSurfaceConfig, StructuredSurfaceView,
    StructuredViewMode,
};
use gmark_ui::i18n::I18nManager;
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, PaneItemHandle as _,
};
use gpui::{TestAppContext, px, size};
use tempfile::TempDir;

use common::init_test_app;

fn read_all_bytes(doc: &SharedSourceDocument) -> Vec<u8> {
    doc.read_range(0..doc.len()).expect("read doc bytes")
}

#[gpui::test]
fn gpui_pinned_column_custom_widths_scroll_alignment_scrollbar_and_atomic_undo(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let wide_path = dir.path().join("wide.csv");
    std::fs::write(
        &wide_path,
        "id,c1,c2,c3,c4,c5,c6\n1,a1,b1,c1,d1,e1,f1\n2,a2,b2,c2,d2,e2,f2\n",
    )
    .expect("write wide csv");

    let (view, visual_cx) = cx.add_window_view(|_window, cx| {
        let (doc, probe) =
            SharedSourceDocument::open_path(&wide_path, FormatId::CSV, Default::default(), None)
                .expect("open wide csv");
        StructuredSurfaceView::new_from_shared(
            doc,
            probe,
            FormatId::CSV,
            Some(wide_path.clone()),
            StructuredSurfaceConfig {
                initial_mode: StructuredViewMode::Live,
                ..Default::default()
            },
            cx,
        )
    });

    visual_cx.simulate_resize(size(px(720.0), px(520.0)));
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    visual_cx.run_until_parked();

    // Pin col 0, customize col 0 = 120px and col 2 = 220px, and scroll horizontally by 95px.
    visual_cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.tabular_toggle_pin_first_column(cx);
            v.tabular_set_column_width(0, 120.0, cx);
            v.tabular_set_column_width(2, 220.0, cx);
            v.tabular_set_horizontal_scroll(95.0, cx);
        });
        let _ = window.draw(cx);
    });
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    // Horizontal scrollbar must appear because wide table overflows 720px viewport.
    assert!(
        visual_cx
            .debug_bounds("structured-tabular-hscrollbar")
            .is_some(),
        "horizontal scrollbar must render when max_scroll_x > 1.0"
    );

    // Pinned col 0 header & cell stay right beside row-number gutter at width 120px with 0px drift.
    let rownum = visual_cx
        .debug_bounds("tabular-header-rownum")
        .expect("rownum bounds");
    let hdr0 = visual_cx
        .debug_bounds("tabular-header-0")
        .expect("pinned header 0");
    let cell0 = visual_cx
        .debug_bounds("tabular-cell-0-0")
        .expect("pinned cell 0");
    assert!((f32::from(hdr0.size.width) - 120.0).abs() <= 0.5);
    assert!(
        (f32::from(hdr0.origin.x) - (f32::from(rownum.origin.x) + TABULAR_ROW_NUMBER_WIDTH)).abs()
            <= 0.5
    );
    assert!((f32::from(hdr0.origin.x) - f32::from(cell0.origin.x)).abs() <= 0.5);

    // Scrolled col 2 header & data cell must also stay pixel-aligned at width 220px.
    let hdr2 = visual_cx
        .debug_bounds("tabular-header-2")
        .expect("scrolled header 2");
    let cell2 = visual_cx
        .debug_bounds("tabular-cell-0-2")
        .expect("scrolled cell 2");
    assert!((f32::from(hdr2.size.width) - 220.0).abs() <= 0.5);
    assert!((f32::from(cell2.size.width) - 220.0).abs() <= 0.5);
    assert!(
        (f32::from(hdr2.origin.x) - f32::from(cell2.origin.x)).abs() <= 0.5,
        "scrolled header col 2 X ({:?}) must match data cell X ({:?})",
        hdr2.origin.x,
        cell2.origin.x
    );

    // Atomic insert column + single Undo restores the entire table cleanly.
    let before_csv = visual_cx.update(|_window, cx| {
        let doc = view.read(cx).source_surface().read(cx).document().clone();
        String::from_utf8(read_all_bytes(&doc)).expect("utf8")
    });
    visual_cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            assert!(v.tabular_insert_column(1, true, cx));
            // Old col 2 width (220px) shifted cleanly to col 3!
            let tab = v.tabular_state().expect("tabular");
            assert_eq!(tab.model.column_count(), 8);
            assert_eq!(tab.model.column_width(3, 16.0), 220.0);
        });
        view.update(cx, |v, cx| {
            assert_eq!(
                v.dispatch_document_command(DocumentCommand::Undo, window, cx),
                CommandDispatchResult::Handled
            );
        });
        let doc = view.read(cx).source_surface().read(cx).document().clone();
        assert_eq!(
            String::from_utf8(read_all_bytes(&doc)).expect("utf8"),
            before_csv,
            "single Ctrl+Z Undo must revert entire column insertion atomically"
        );
    });

    // Atomic delete column + single Undo restores cleanly.
    visual_cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            assert!(v.tabular_delete_column(1, cx));
            assert_eq!(v.tabular_state().expect("tabular").model.column_count(), 6);
        });
        view.update(cx, |v, cx| {
            assert_eq!(
                v.dispatch_document_command(DocumentCommand::Undo, window, cx),
                CommandDispatchResult::Handled
            );
        });
        let doc = view.read(cx).source_surface().read(cx).document().clone();
        assert_eq!(
            String::from_utf8(read_all_bytes(&doc)).expect("utf8"),
            before_csv,
            "single Ctrl+Z Undo must revert entire column deletion atomically"
        );
    });
}

#[gpui::test]
fn gpui_narrow_table_hides_scrollbar_and_context_menu_respects_preview_and_locale(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let narrow_path = dir.path().join("narrow.csv");
    std::fs::write(&narrow_path, "a,b\n1,2\n3,4\n").expect("write narrow csv");

    let (_view, visual_cx) = cx.add_window_view(|_window, cx| {
        let (doc, probe) =
            SharedSourceDocument::open_path(&narrow_path, FormatId::CSV, Default::default(), None)
                .expect("open narrow csv");
        StructuredSurfaceView::new_from_shared(
            doc,
            probe,
            FormatId::CSV,
            Some(narrow_path.clone()),
            StructuredSurfaceConfig::default(),
            cx,
        )
    });

    visual_cx.simulate_resize(size(px(800.0), px(500.0)));
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    // 2 cols * 160 + 52 = 372px < 800px -> horizontal scrollbar MUST NOT appear, and header ends at 372px.
    assert!(
        visual_cx
            .debug_bounds("structured-tabular-hscrollbar")
            .is_none(),
        "horizontal scrollbar must be hidden when all columns fit inside viewport"
    );
    let header_strip = visual_cx
        .debug_bounds("structured-tabular-header")
        .expect("narrow header bounds");
    assert!(
        (f32::from(header_strip.size.width)
            - (TABULAR_ROW_NUMBER_WIDTH + 2.0 * TABULAR_CELL_WIDTH))
            .abs()
            <= 1.0
    );

    // Check context menu entries in zh-CN (Live vs Preview) and command execution.
    let factory = StructuredPluginFactory::new(StructuredOpenOptions::default());
    let handle = visual_cx.update(|_window, cx| {
        factory
            .create_structured_handle(
                DocumentOpenRequest::for_path(
                    FormatId::CSV,
                    narrow_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open handle")
    });

    visual_cx.update(|window, cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        let cell = TabularCellCoord {
            record: Some(0),
            column: 1,
        };
        let live_entries = handle
            .surface()
            .read(cx)
            .build_tabular_context_menu_entries(cell, cx);
        assert!(
            live_entries
                .iter()
                .any(|e| e.id.as_ref() == "tabular-ctx-insert-row-above" && !e.disabled)
        );
        assert!(
            live_entries
                .iter()
                .any(|e| e.id.as_ref() == "tabular-ctx-insert-row-below" && !e.disabled)
        );
        assert!(
            live_entries
                .iter()
                .any(|e| e.id.as_ref() == "tabular-ctx-delete-row" && !e.disabled && e.danger)
        );
        assert!(
            live_entries
                .iter()
                .any(|e| e.id.as_ref() == "tabular-ctx-insert-col-left" && !e.disabled)
        );
        assert!(
            live_entries
                .iter()
                .any(|e| e.id.as_ref() == "tabular-ctx-insert-col-right" && !e.disabled)
        );
        assert!(
            live_entries
                .iter()
                .any(|e| e.id.as_ref() == "tabular-ctx-delete-col" && !e.disabled && e.danger)
        );
        assert!(
            live_entries
                .iter()
                .any(|e| e.id.as_ref() == "tabular-ctx-autofit-col" && !e.disabled)
        );
        assert!(
            live_entries
                .iter()
                .any(|e| e.id.as_ref() == "tabular-ctx-reset-col-width" && !e.disabled)
        );
        assert!(live_entries.iter().any(|e| {
            e.id.as_ref() == "tabular-ctx-toggle-pin"
                && !e.disabled
                && e.label.as_ref() == "冻结首列"
        }));

        // Execute Insert Row Below via context menu command.
        let insert_cmd = live_entries
            .iter()
            .find(|e| e.id.as_ref() == "tabular-ctx-insert-row-below")
            .and_then(|e| e.command.clone())
            .expect("insert row cmd");
        assert_eq!(
            handle.dispatch_command(insert_cmd, window, cx),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            handle
                .surface()
                .read(cx)
                .tabular_state()
                .expect("tabular")
                .model
                .total_record_count(),
            3
        );

        // Preview mode must disable all mutating entries while keeping view/copy actions enabled.
        handle.surface().update(cx, |s, cx| {
            s.set_view_mode(StructuredViewMode::Preview, cx);
        });
        let preview_entries = handle
            .surface()
            .read(cx)
            .build_tabular_context_menu_entries(cell, cx);
        for mutating_id in [
            "tabular-ctx-edit",
            "tabular-ctx-insert-row-above",
            "tabular-ctx-insert-row-below",
            "tabular-ctx-delete-row",
            "tabular-ctx-insert-col-left",
            "tabular-ctx-insert-col-right",
            "tabular-ctx-delete-col",
        ] {
            assert!(
                preview_entries
                    .iter()
                    .any(|e| e.id.as_ref() == mutating_id && e.disabled),
                "Preview mode must disable {mutating_id}"
            );
        }
        for view_id in [
            "tabular-ctx-copy",
            "tabular-ctx-autofit-col",
            "tabular-ctx-reset-col-width",
            "tabular-ctx-toggle-pin",
        ] {
            assert!(
                preview_entries
                    .iter()
                    .any(|e| e.id.as_ref() == view_id && !e.disabled),
                "Preview mode must keep non-mutating {view_id} enabled"
            );
        }
        I18nManager::init_with_language_id(cx, "en-US");
    });
}
