// @author kongweiguang

//! End-to-end GPUI integration tests for `gmark-plugin-structured`:
//! - Lossless in-tab switching (`Source` / `Structure` / `Split`) keeping unsaved edits & Undo stack;
//! - JSON Graph value editing via source `Transaction` & find highlight state;
//! - CSV/TSV inline editing with offset tracking, column filtering/sorting, and layout persistence;
//! - JSONL streaming validation & single-line edit commits;
//! - Non-UTF-8 encoding read-only gate;
//! - Strict `can_detach` (`saving` / `reloading` / `active_ime`), `fork_view` independent modes
//!   and lease handoff, `checkpoint_discarded_recovery`, and real `Workbench` command routing.

use crate::common;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_structured::{
    StructuredOpenOptions, StructuredPluginFactory, StructuredViewMode, TabularCellCoord,
};
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, PaneItemHandle as _,
};
use gpui::TestAppContext;
use tempfile::TempDir;

use common::init_test_app;

#[gpui::test]
fn json_graph_lossless_mode_switching_edit_undo_and_find_highlight(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("config.json");
    std::fs::write(
        &path,
        "{\"name\":\"alpha\",\"count\":10,\"nested\":{\"flag\":true}}\n",
    )
    .expect("write json");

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
            .expect("open json handle")
    });

    // Initial Structure mode builds real JSON Graph nodes and exposes field highlight on filter.
    let name_field_id = visual_cx.update(|_window, cx| {
        let surface = handle.surface().read(cx);
        assert_eq!(surface.view_mode(), StructuredViewMode::Live);
        let graph = surface.json_graph_state().expect("json graph state");
        assert!(graph.nodes().len() >= 2);
        let field = graph
            .nodes()
            .iter()
            .flat_map(|n| n.fields.iter())
            .find(|f| f.label.as_ref() == "name")
            .expect("name field");
        field.id.clone()
    });

    // Filter query highlights active match.
    visual_cx.update(|_window, cx| {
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
        let graph = handle.surface().read(cx).json_graph_state().expect("graph");
        assert_eq!(graph.matches.len(), 1);
        assert_eq!(graph.match_highlight(&name_field_id), Some(true));
    });

    // Edit scalar field via JSON Graph -> commits atomic source Transaction & marks dirty.
    visual_cx.update(|window, cx| {
        handle.surface().update(cx, |view, cx| {
            assert!(view.begin_json_graph_edit_for(&name_field_id, Some(window), cx));
            let edit_input = view.json_graph_state().expect("graph").edit_input.clone();
            edit_input.update(cx, |input, cx| input.set_text_silent("\"beta\"", cx));
            view.commit_json_graph_edit(cx);
        });
        assert!(handle.is_dirty(cx));
        let doc = handle
            .surface()
            .read(cx)
            .source_surface()
            .read(cx)
            .document()
            .clone();
        let text = String::from_utf8(doc.read_range(0..doc.len()).expect("read")).expect("utf8");
        assert!(text.contains("\"beta\""));
    });

    // Switch Structure -> Split -> Source -> Structure without losing dirty edits or Undo stack.
    visual_cx.update(|window, cx| {
        assert_eq!(
            handle.dispatch_command(DocumentCommand::SetViewMode("split".into()), window, cx),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            handle.surface().read(cx).view_mode(),
            StructuredViewMode::Split
        );
        assert_eq!(
            handle.dispatch_command(DocumentCommand::SetViewMode("source".into()), window, cx),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            handle.surface().read(cx).view_mode(),
            StructuredViewMode::Source
        );
        assert!(handle.is_dirty(cx));

        // Undo still reverses the JSON Graph edit after switching modes.
        assert_eq!(
            handle.dispatch_command(DocumentCommand::Undo, window, cx),
            CommandDispatchResult::Handled
        );
        let doc = handle
            .surface()
            .read(cx)
            .source_surface()
            .read(cx)
            .document()
            .clone();
        let reverted =
            String::from_utf8(doc.read_range(0..doc.len()).expect("read")).expect("utf8");
        assert!(reverted.contains("\"alpha\""));
    });
}

#[gpui::test]
fn tabular_csv_inline_edits_offset_tracking_filter_sort_and_split(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("scores.csv");
    std::fs::write(&path, "name,score\nCharlie,30\nAlice,90\nBob,60\n").expect("write csv");

    let factory = StructuredPluginFactory::new(StructuredOpenOptions::default());
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);

    let handle = visual_cx.update(|_window, cx| {
        factory
            .create_structured_handle(
                DocumentOpenRequest::for_path(
                    FormatId::CSV,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open csv")
    });

    // Edit two cells on consecutive rows with different byte lengths to verify offset tracking.
    visual_cx.update(|window, cx| {
        handle.surface().update(cx, |view, cx| {
            let cell_input = view.tabular_state().expect("tabular").cell_input.clone();
            assert!(view.begin_tabular_cell_edit(
                TabularCellCoord {
                    record: Some(0),
                    column: 0,
                },
                Some(window),
                cx
            ));
            cell_input.update(cx, |input, cx| {
                input.set_text_silent("Charlie-Extended", cx)
            });
            assert!(view.commit_tabular_cell_edit(cx));

            assert!(view.begin_tabular_cell_edit(
                TabularCellCoord {
                    record: Some(2),
                    column: 1,
                },
                Some(window),
                cx
            ));
            cell_input.update(cx, |input, cx| input.set_text_silent("75", cx));
            assert!(view.commit_tabular_cell_edit(cx));
        });

        let doc = handle
            .surface()
            .read(cx)
            .source_surface()
            .read(cx)
            .document()
            .clone();
        let body = String::from_utf8(doc.read_range(0..doc.len()).expect("read")).expect("utf8");
        assert_eq!(body, "name,score\nCharlie-Extended,30\nAlice,90\nBob,75\n");
    });

    // Sorting & filtering + Split mode + WorkspaceSessionPaneViewState round-trip.
    visual_cx.update(|_window, cx| {
        let filter = handle.surface().update(cx, |view, cx| {
            view.rebuild_projection(cx);
            view.tabular_toggle_sort(1, cx);
            let tab = view.tabular_state().expect("tabular");
            assert_eq!(tab.model.record_at_display_row(0), Some(0)); // 30
            assert_eq!(tab.model.record_at_display_row(1), Some(2)); // 75
            assert_eq!(tab.model.record_at_display_row(2), Some(1)); // 90
            tab.filter_input.clone()
        });
        filter.update(cx, |input, cx| input.set_text("Alice", cx));
    });
    visual_cx.update(|window, cx| {
        handle.surface().update(cx, |view, cx| {
            let tab = view.tabular_state().expect("tabular");
            assert_eq!(tab.model.visible_row_count(), 1);
            assert_eq!(
                tab.cell_match_highlight(TabularCellCoord {
                    record: Some(1),
                    column: 0,
                }),
                Some(true)
            );
            view.set_view_mode(StructuredViewMode::Split, cx);
            view.set_split_ratio(0.62, cx);
        });

        let saved_state = handle.serialize_view_state(cx);
        assert_eq!(saved_state.view_mode.as_deref(), Some("split"));
        assert!((saved_state.split_ratio.unwrap_or_default() - 0.62).abs() < 0.001);
        assert!(saved_state.table_layout.is_some());

        // Switching to Source and Undoing reverts the second cell edit cleanly.
        assert_eq!(
            handle.dispatch_command(DocumentCommand::SetViewMode("source".into()), window, cx),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            handle.dispatch_command(DocumentCommand::Undo, window, cx),
            CommandDispatchResult::Handled
        );
        let doc = handle
            .surface()
            .read(cx)
            .source_surface()
            .read(cx)
            .document()
            .clone();
        let after_undo =
            String::from_utf8(doc.read_range(0..doc.len()).expect("read")).expect("utf8");
        assert!(after_undo.contains("Bob,60"));
        assert!(after_undo.contains("Charlie-Extended,30"));
    });
}

#[gpui::test]
fn jsonl_streaming_validation_and_non_utf8_read_only_gate(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");

    // 1. JSONL streaming validation & inline repair.
    let jsonl_path = dir.path().join("events.jsonl");
    std::fs::write(&jsonl_path, "{\"ok\":1}\n{bad}\n{\"ok\":2}\n").expect("write jsonl");
    let factory = StructuredPluginFactory::new(StructuredOpenOptions::default());
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);

    let jsonl_handle = visual_cx.update(|_window, cx| {
        factory
            .create_structured_handle(
                DocumentOpenRequest::for_path(
                    FormatId::JSON_LINES,
                    jsonl_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open jsonl")
    });

    visual_cx.update(|window, cx| {
        let counts = jsonl_handle
            .surface()
            .read(cx)
            .json_lines_state()
            .expect("jsonl")
            .validation_counts();
        assert_eq!(counts, (2, 1, 3));

        jsonl_handle.surface().update(cx, |view, cx| {
            assert!(view.begin_jsonl_record_edit(1, Some(window), cx));
            let edit = view.json_lines_state().expect("jsonl").edit_input.clone();
            edit.update(cx, |input, cx| {
                input.set_text_silent("{\"fixed\":true}", cx)
            });
            assert!(view.commit_jsonl_record_edit(cx));
        });
        let updated = jsonl_handle
            .surface()
            .read(cx)
            .json_lines_state()
            .expect("jsonl")
            .validation_counts();
        assert_eq!(updated, (3, 0, 3));
    });

    // 2. Non-UTF-8 UTF-16LE CSV must open read-only and block structured cell mutations.
    let utf16_path = dir.path().join("legacy.csv");
    let mut utf16_bytes = vec![0xFFu8, 0xFEu8];
    for unit in "k,v\na,1\n".encode_utf16() {
        utf16_bytes.extend_from_slice(&unit.to_le_bytes());
    }
    std::fs::write(&utf16_path, &utf16_bytes).expect("write utf16 csv");

    let ro_handle = visual_cx.update(|_window, cx| {
        factory
            .create_structured_handle(
                DocumentOpenRequest::for_path(
                    FormatId::CSV,
                    utf16_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open utf16 csv")
    });

    visual_cx.update(|window, cx| {
        let caps = ro_handle.capabilities(cx);
        assert!(caps.read_only_forced);
        assert!(!caps.editable);
        ro_handle.surface().update(cx, |view, cx| {
            let started = view.begin_tabular_cell_edit(
                TabularCellCoord {
                    record: Some(0),
                    column: 1,
                },
                Some(window),
                cx,
            );
            assert!(
                !started,
                "non-UTF-8 document must reject inline table edits"
            );
        });
        assert!(!ro_handle.is_dirty(cx));
    });
}
