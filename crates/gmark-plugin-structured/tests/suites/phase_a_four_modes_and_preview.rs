// @author kongweiguang

//! Phase A External Testing: The structured plugins (JSON / JSONL / CSV / TSV) are fully functional in all 4 modes, and the `Preview` end-to-end system is in a read-only state.

use crate::common;

use gmark_application::OpenEntryPoint;
use gmark_document_core::{DocumentMode, FormatId};
use gmark_plugin_sdk::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, ExportPayload, PaneItemHandle as _,
};
use gmark_plugin_structured::{
    SortDirection, StructuredOpenOptions, StructuredPluginFactory, StructuredViewMode,
    TabularCellCoord,
};
use gpui::TestAppContext;
use tempfile::TempDir;

use common::init_test_app;

#[gpui::test]
fn all_four_structured_formats_expose_live_source_split_preview_modes(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let cases = [
        (FormatId::JSON, "sample.json", "{\"a\":1}\n"),
        (
            FormatId::JSON_LINES,
            "sample.jsonl",
            "{\"a\":1}\n{\"a\":2}\n",
        ),
        (FormatId::CSV, "sample.csv", "name,score\nAlice,90\n"),
        (FormatId::TSV, "sample.tsv", "name\tscore\nBob\t80\n"),
    ];

    let factory = StructuredPluginFactory::new(StructuredOpenOptions::default());
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);

    for (format_id, filename, body) in cases {
        let path = dir.path().join(filename);
        std::fs::write(&path, body).expect("write fixture");
        visual_cx.update(|window, cx| {
            let handle = factory
                .create_structured_handle(
                    DocumentOpenRequest::for_path(
                        format_id.clone(),
                        path.clone(),
                        OpenEntryPoint::WorkspaceTree,
                    ),
                    cx,
                )
                .expect("open structured doc");

            let modes: Vec<DocumentMode> = handle
                .available_modes(cx)
                .into_iter()
                .map(|opt| opt.mode)
                .collect();
            assert_eq!(
                modes,
                vec![
                    DocumentMode::Live,
                    DocumentMode::Source,
                    DocumentMode::Split,
                    DocumentMode::Preview,
                ],
                "format {format_id} must expose all 4 modes"
            );
            assert_eq!(handle.active_mode(cx), Some(DocumentMode::Live));

            for target in [
                DocumentMode::Source,
                DocumentMode::Split,
                DocumentMode::Preview,
                DocumentMode::Live,
            ] {
                assert_eq!(
                    handle.dispatch_command(
                        DocumentCommand::SetViewMode(target.as_str().to_owned()),
                        window,
                        cx,
                    ),
                    CommandDispatchResult::Handled
                );
                assert_eq!(handle.active_mode(cx), Some(target));
            }
        });
    }
}

#[gpui::test]
fn json_preview_mode_blocks_mutations_but_allows_select_copy_search_collapse_and_zoom(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("config.json");
    let raw = "{\"name\":\"alpha\",\"nested\":{\"flag\":true}}\n";
    std::fs::write(&path, raw).expect("write json");

    let factory = StructuredPluginFactory::new(StructuredOpenOptions::default());
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);

    let handle = visual_cx.update(|_window, cx| {
        factory
            .create_structured_handle(
                DocumentOpenRequest::for_path(
                    FormatId::JSON,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open json")
    });

    visual_cx.update(|window, cx| {
        assert_eq!(
            handle.dispatch_command(
                DocumentCommand::SetViewMode("preview".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );

        let caps = handle.capabilities(cx);
        assert!(!caps.editable);
        assert!(!caps.replaceable);
        assert!(caps.searchable);
        assert!(caps.supports_view_modes);
        assert!(handle.status_bar_contribution(cx).read_only);

        // Write commands are strictly intercepted in Preview mode.
        for write_cmd in [
            DocumentCommand::Undo,
            DocumentCommand::Redo,
            DocumentCommand::Replace,
            DocumentCommand::FormatDocument,
            DocumentCommand::NormalizeLineEndings("lf".to_owned()),
        ] {
            assert_eq!(
                handle.dispatch_command(write_cmd, window, cx),
                CommandDispatchResult::Ignored
            );
        }

        let (root_id, field_id) = {
            let graph = handle.surface().read(cx).json_graph_state().expect("graph");
            let root_id = graph.nodes()[0].id.clone();
            let field_id = graph.nodes()[0]
                .fields
                .iter()
                .find(|f| f.label.as_ref() == "name")
                .expect("name field")
                .id
                .clone();
            (root_id, field_id)
        };

        // Direct edit attempt is blocked in Preview mode.
        handle.surface().update(cx, |view, cx| {
            assert!(!view.begin_json_graph_edit_for(&field_id, Some(window), cx));
        });
        assert!(!handle.is_dirty(cx));

        // Selection, copy, export_payload, collapse, zoom, and search all work in Preview mode.
        handle.surface().update(cx, |view, cx| {
            view.select_json_graph_item(field_id.clone(), cx);
            assert!(view.copy_json_graph_item(&field_id, cx));
            let zoom_before = view.json_graph_state().expect("graph").zoom;
            view.json_graph_adjust_zoom(0.25, cx);
            assert!(view.json_graph_state().expect("graph").zoom > zoom_before);
            view.toggle_json_graph_collapse(root_id.as_str(), cx);
            assert!(
                view.json_graph_state()
                    .expect("graph")
                    .collapsed
                    .contains(root_id.as_str())
            );
        });
        assert_eq!(
            handle.export_payload(true, cx),
            Some(ExportPayload::PlainText("\"alpha\"".to_owned()))
        );
        assert_eq!(handle.export_payload(false, cx), None);
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("\"alpha\"".to_owned())
        );

        let filter = handle
            .surface()
            .read(cx)
            .json_graph_state()
            .expect("graph")
            .filter_input
            .clone();
        filter.update(cx, |input, cx| input.set_text("alpha", cx));
    });

    visual_cx.update(|_window, cx| {
        assert_eq!(
            handle
                .surface()
                .read(cx)
                .json_graph_state()
                .expect("graph")
                .matches
                .len(),
            1
        );
        assert!(!handle.is_dirty(cx));
    });
}

#[gpui::test]
fn csv_and_jsonl_preview_block_edits_while_allowing_sort_filter_copy_and_split_ratio(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let csv_path = dir.path().join("scores.csv");
    std::fs::write(&csv_path, "name,score\nBob,80\nAlice,95\n").expect("write csv");
    let jsonl_path = dir.path().join("events.jsonl");
    std::fs::write(&jsonl_path, "{\"id\":1}\n{\"id\":2}\n").expect("write jsonl");

    let factory = StructuredPluginFactory::new(StructuredOpenOptions::default());
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);

    visual_cx.update(|window, cx| {
        let csv = factory
            .create_structured_handle(
                DocumentOpenRequest::for_path(
                    FormatId::CSV,
                    csv_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open csv");
        assert_eq!(
            csv.dispatch_command(
                DocumentCommand::SetViewMode("preview".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );

        let cell = TabularCellCoord {
            record: Some(0),
            column: 0,
        };
        csv.surface().update(cx, |view, cx| {
            // Selecting and clicking again in Preview never opens cell edit.
            view.tabular_select_or_edit_cell(cell, window, cx);
            view.tabular_select_or_edit_cell(cell, window, cx);
            assert!(
                view.tabular_state()
                    .expect("tabular")
                    .editing_cell
                    .is_none()
            );
            // Header double-click does not open header rename in Preview.
            view.tabular_handle_header_click(0, 2, window, cx);
            assert!(
                view.tabular_state()
                    .expect("tabular")
                    .editing_cell
                    .is_none()
            );
            // Sorting works in Preview.
            view.tabular_set_sort(0, SortDirection::Ascending, cx);
            assert_eq!(
                view.tabular_state()
                    .expect("tabular")
                    .model
                    .sort
                    .map(|s| s.direction),
                Some(SortDirection::Ascending)
            );
        });
        // Context menu edit is disabled, copy is enabled and works.
        let entries = csv
            .surface()
            .read(cx)
            .build_tabular_context_menu_entries(cell, cx);
        assert!(
            entries
                .iter()
                .any(|e| e.id.as_ref() == "tabular-ctx-edit" && e.disabled)
        );
        assert!(
            entries
                .iter()
                .any(|e| e.id.as_ref() == "tabular-ctx-copy" && !e.disabled)
        );
        assert_eq!(
            csv.dispatch_command(
                DocumentCommand::Custom("structured:tabular:edit_cell:0:0".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Ignored
        );
        assert_eq!(
            csv.dispatch_command(
                DocumentCommand::Custom("structured:tabular:copy_cell:0:0".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("Bob".to_owned())
        );

        // Split mode preserves clamped ratio via serialize_view_state.
        csv.surface().update(cx, |view, cx| {
            view.set_view_mode(StructuredViewMode::Split, cx);
            view.set_split_ratio(0.66, cx);
        });
        let saved = csv.serialize_view_state(cx);
        assert_eq!(saved.view_mode.as_deref(), Some("split"));
        assert!((saved.split_ratio.expect("split ratio") - 0.66).abs() < 0.001);

        // JSONL Preview blocks editing while allowing copy and filter.
        let jsonl = factory
            .create_structured_handle(
                DocumentOpenRequest::for_path(
                    FormatId::JSON_LINES,
                    jsonl_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open jsonl");
        assert_eq!(
            jsonl.dispatch_command(
                DocumentCommand::SetViewMode("preview".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        jsonl.surface().update(cx, |view, cx| {
            view.jsonl_select_or_edit_record(1, window, cx);
            view.jsonl_select_or_edit_record(1, window, cx);
            assert!(
                view.json_lines_state()
                    .expect("jsonl")
                    .editing_record
                    .is_none()
            );
            assert!(!view.begin_jsonl_record_edit(1, Some(window), cx));
        });
        assert_eq!(
            jsonl.dispatch_command(
                DocumentCommand::Custom("structured:jsonl:edit_record:1".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Ignored
        );
        assert_eq!(
            jsonl.dispatch_command(
                DocumentCommand::Custom("structured:jsonl:copy_json:1".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("{\"id\":2}".to_owned())
        );
        assert_eq!(
            jsonl.export_payload(true, cx),
            Some(ExportPayload::PlainText("{\"id\":2}".to_owned()))
        );
        assert!(!csv.is_dirty(cx));
        assert!(!jsonl.is_dirty(cx));
    });
}

/// Ensures `Live` and `Preview` omit soft-wrap status fields and reject `ToggleSoftWrap`,
/// while `Source` and `Split` continue exposing and toggling the underlying source surface.
#[gpui::test]
fn structured_soft_wrap_hidden_and_unsupported_outside_source_and_split(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("wrap.csv");
    std::fs::write(&path, "a,b\n1,2\n").expect("write csv");

    let factory = StructuredPluginFactory::new(StructuredOpenOptions::default());
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);

    let handle = visual_cx.update(|_window, cx| {
        factory
            .create_structured_handle(
                DocumentOpenRequest::for_path(FormatId::CSV, path, OpenEntryPoint::WorkspaceTree),
                cx,
            )
            .expect("open csv")
    });

    visual_cx.update(|window, cx| {
        let initial_wrap = handle
            .surface()
            .read(cx)
            .source_surface()
            .read(cx)
            .soft_wrap_enabled();

        for mode in ["live", "preview"] {
            assert_eq!(
                handle.dispatch_command(DocumentCommand::SetViewMode(mode.to_owned()), window, cx),
                CommandDispatchResult::Handled
            );
            let status = handle.status_bar_contribution(cx);
            assert_eq!(status.soft_wrap, None, "mode {mode} must hide soft_wrap");
            assert!(
                !status.can_toggle_soft_wrap,
                "mode {mode} must disable can_toggle_soft_wrap"
            );
            assert!(
                matches!(
                    handle.dispatch_command(DocumentCommand::ToggleSoftWrap, window, cx),
                    CommandDispatchResult::Unsupported(_)
                ),
                "mode {mode} must reject ToggleSoftWrap"
            );
            assert_eq!(
                handle
                    .surface()
                    .read(cx)
                    .source_surface()
                    .read(cx)
                    .soft_wrap_enabled(),
                initial_wrap,
                "mode {mode} must not mutate hidden source_surface"
            );
        }

        // Source and Split expose and toggle soft wrap.
        assert_eq!(
            handle.dispatch_command(
                DocumentCommand::SetViewMode("source".to_owned()),
                window,
                cx
            ),
            CommandDispatchResult::Handled
        );
        let source_status = handle.status_bar_contribution(cx);
        assert_eq!(source_status.soft_wrap, Some(initial_wrap));
        assert!(source_status.can_toggle_soft_wrap);
        assert_eq!(
            handle.dispatch_command(DocumentCommand::ToggleSoftWrap, window, cx),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            handle.status_bar_contribution(cx).soft_wrap,
            Some(!initial_wrap)
        );

        assert_eq!(
            handle.dispatch_command(DocumentCommand::SetViewMode("split".to_owned()), window, cx),
            CommandDispatchResult::Handled
        );
        let split_status = handle.status_bar_contribution(cx);
        assert_eq!(split_status.soft_wrap, Some(!initial_wrap));
        assert!(split_status.can_toggle_soft_wrap);
        assert_eq!(
            handle.dispatch_command(DocumentCommand::ToggleSoftWrap, window, cx),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            handle.status_bar_contribution(cx).soft_wrap,
            Some(initial_wrap)
        );
    });
}
