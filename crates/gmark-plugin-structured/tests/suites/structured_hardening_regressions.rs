// @author kongweiguang

//! End-to-end hardening regression suite for `gmark-plugin-structured`:
//! - P0-1: strict total-order CSV/TSV cell comparator (no `sort_by` panic on mixed types);
//! - P0-2: RFC 4180 multiline CSV cell preservation + JSONL single-line compaction & optimistic lock;
//! - P0-3: unified `SourceSurfaceView::replace_document_range` writes emitting `DirtyChanged`;
//! - P0-4: UTF-8 BOM compatibility across CSV/JSONL/JSON;
//! - P0-5: Live Undo focus retention, filter Escape clearing, blur auto-commit, CSV override filter;
//! - P1/P2: JSON format, with the ability to edit JSON data of any structure. Supports pan/zoom
//!   functionality. Includes full search functionality, along with support for blank lines in the
//!   search results. CSV format is also supported, along with multi-line data formats. Preview mode
//!   allows for read-only navigation between pages. Typography scaling is available in ranges of
//!   10–40px and 100–300%. Additionally, localizable text content is supported, without the use of
//!   traditional "chart-based" labels.

use crate::common;

use std::cmp::Ordering;
use std::sync::{Arc, Mutex};

use gmark_document_core::{
    DerivedProjectionProvider as _, DerivedProjectionRequest, FormatId, ProjectionCancellation,
};
use gmark_plugin_source::SharedSourceDocument;
use gmark_plugin_structured::json_graph::CardTypographyMetrics;
use gmark_plugin_structured::json_lines::render::jsonl_row_height_px;
use gmark_plugin_structured::projections::{
    JsonLinesProjectionProvider, JsonLinesProjectionSnapshot,
};
use gmark_plugin_structured::tabular::{
    compare_cell_values, tabular_cell_width_px, tabular_row_height_px,
};
use gmark_plugin_structured::{
    SortDirection, StructuredSurfaceConfig, StructuredSurfaceView, StructuredViewMode,
    TabularCellCoord, TabularModel, i18n,
};
use gmark_ui::i18n::I18nManager;
use gmark_workbench::workspace::build_jump_line_command;
use gmark_workbench::{CommandDispatchResult, DocumentCommand, PaneItemEvent, PaneItemEventSink};
use gpui::{
    Focusable as _, Modifiers, MouseButton, PinchEvent, ScrollDelta, ScrollEvent, TestAppContext,
    TouchPhase, point, px, size,
};

struct NeverCancelled;

impl ProjectionCancellation for NeverCancelled {
    fn is_cancelled(&self) -> bool {
        false
    }
}

fn create_view<'a>(
    cx: &'a mut TestAppContext,
    format_id: FormatId,
    content: &str,
    mode: StructuredViewMode,
    sink: Option<PaneItemEventSink>,
) -> (
    gpui::Entity<StructuredSurfaceView>,
    &'a mut gpui::VisualTestContext,
) {
    let (doc, probe) =
        SharedSourceDocument::new_untitled(format_id.clone(), content).expect("create shared doc");
    let config = StructuredSurfaceConfig {
        initial_mode: mode,
        event_sink: sink,
        ..StructuredSurfaceConfig::default()
    };
    cx.add_window_view(move |_window, cx| {
        StructuredSurfaceView::new_from_shared(doc, probe, format_id, None, config, cx)
    })
}

#[test]
fn tabular_sort_strict_total_order_never_panics_on_mixed_numbers_text_and_blanks() {
    let samples = [
        "2", "10", "1a", "", "NaN", "inf", "-inf", "-5", "100", "É", "é", "abc", "0", "-0", "  ",
        "2.5",
    ];
    for &a in &samples {
        assert_eq!(compare_cell_values(a, a), Ordering::Equal);
        for &b in &samples {
            let ab = compare_cell_values(a, b);
            let ba = compare_cell_values(b, a);
            assert_eq!(ab, ba.reverse(), "antisymmetry failed for ({a:?}, {b:?})");
            for &c in &samples {
                let bc = compare_cell_values(b, c);
                let ac = compare_cell_values(a, c);
                if ab == Ordering::Less && bc == Ordering::Less {
                    assert_eq!(
                        ac,
                        Ordering::Less,
                        "transitivity failed for ({a:?}, {b:?}, {c:?})"
                    );
                }
            }
        }
    }

    let mut csv = String::from("idx,val\n");
    for (idx, s) in samples.iter().enumerate() {
        csv.push_str(&format!("{idx},{s}\n"));
    }
    let mut model = TabularModel::new(b',');
    model
        .rebuild_from_bytes(csv.into_bytes().into())
        .expect("rebuild mixed csv");
    model.set_sort(1, SortDirection::Ascending);
    let first = model
        .cell_value(TabularCellCoord {
            record: model.record_at_display_row(0),
            column: 1,
        })
        .expect("first sorted cell");
    assert_eq!(first, "-5");
    model.set_sort(1, SortDirection::Descending);
    assert_eq!(model.visible_row_count(), samples.len());
}

#[gpui::test]
async fn tabular_multiline_cell_bom_has_headers_override_filter_and_jump_line(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let bom_csv = "\u{feff}name,notes\nAlice,\"line1\nline2\"\nBob,hello\n";
    let events: Arc<Mutex<Vec<PaneItemEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&events);
    let sink: PaneItemEventSink = Arc::new(move |ev, _, _| {
        sink_events.lock().expect("lock").push(ev);
    });
    let (view, visual) = create_view(
        cx,
        FormatId::CSV,
        bom_csv,
        StructuredViewMode::Live,
        Some(sink),
    );
    visual.simulate_resize(size(px(900.0), px(520.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));

    // UTF-8 BOM stripped cleanly from column 0 header.
    view.read_with(visual, |v, _| {
        assert_eq!(v.tabular_state().unwrap().model.headers()[0], "name");
    });

    // Opening a multiline cell preserves `\n` losslessly; committing unchanged skips writeback.
    visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            let coord = TabularCellCoord {
                record: Some(0),
                column: 1,
            };
            assert!(v.begin_tabular_cell_edit(coord, Some(window), cx));
            let text = v
                .tabular_state()
                .unwrap()
                .cell_input
                .read(cx)
                .text()
                .to_owned();
            assert_eq!(text, "line1\nline2");
            assert!(
                !v.commit_tabular_cell_edit(cx),
                "no-op commit on multiline cell must skip writeback"
            );
            assert!(!v.source_surface().read(cx).is_dirty());
        });
    });

    // Editing a cell emits DirtyChanged and immediately reflects in CSV filtering.
    visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            let coord = TabularCellCoord {
                record: Some(1),
                column: 1,
            };
            assert!(v.begin_tabular_cell_edit(coord, Some(window), cx));
            v.tabular_state()
                .unwrap()
                .cell_input
                .update(cx, |input, cx| input.set_text_silent("fresh_token", cx));
            assert!(v.commit_tabular_cell_edit(cx));
            assert!(v.source_surface().read(cx).is_dirty());
            assert!(v.tabular_state().is_some());
        });
        let _ = window.draw(cx);
    });
    visual.run_until_parked();
    assert!(
        events
            .lock()
            .expect("lock")
            .iter()
            .any(|e| matches!(e, PaneItemEvent::DirtyChanged { dirty: true, .. })),
        "tabular commit must emit PaneItemEvent::DirtyChanged"
    );

    // Filter must find newly edited value and NOT match deleted old value "hello".
    visual.update(|_window, cx| {
        let filter = view.read(cx).tabular_state().unwrap().filter_input.clone();
        filter.update(cx, |input, cx| input.set_text("fresh_token", cx));
    });
    visual.run_until_parked();
    view.read_with(visual, |v, _| {
        assert_eq!(v.tabular_state().unwrap().model.visible_row_count(), 1);
    });
    visual.update(|_window, cx| {
        let filter = view.read(cx).tabular_state().unwrap().filter_input.clone();
        filter.update(cx, |input, cx| input.set_text("hello", cx));
    });
    visual.run_until_parked();
    view.read_with(visual, |v, _| {
        assert_eq!(v.tabular_state().unwrap().model.visible_row_count(), 0);
    });
    visual.update(|_window, cx| {
        let filter = view.read(cx).tabular_state().unwrap().filter_input.clone();
        filter.update(cx, |input, cx| input.set_text("", cx));
    });
    visual.run_until_parked();

    // Multiline CSV jump_to_workspace_line: line 1 -> header, lines 2&3 -> record 0, line 4 -> record 1.
    visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            let _ = v.dispatch_document_command(build_jump_line_command(1), window, cx);
            assert_eq!(
                v.tabular_state().unwrap().selected_cell.unwrap().record,
                None
            );
            let _ = v.dispatch_document_command(build_jump_line_command(3), window, cx);
            assert_eq!(
                v.tabular_state().unwrap().selected_cell.unwrap().record,
                Some(0)
            );
            let _ = v.dispatch_document_command(build_jump_line_command(4), window, cx);
            assert_eq!(
                v.tabular_state().unwrap().selected_cell.unwrap().record,
                Some(1)
            );

            // Toggle has_headers off: header row becomes record 0 (total records increases by 1).
            let before = v.tabular_state().unwrap().model.total_record_count();
            v.tabular_toggle_has_headers(cx);
            assert!(!v.tabular_state().unwrap().model.has_headers);
            assert_eq!(
                v.tabular_state().unwrap().model.total_record_count(),
                before + 1
            );
        });
    });
}

#[test]
fn jsonl_bom_blank_lines_and_full_search_on_sample_jsonl() {
    let sample = concat!(
        "\u{feff}{\"id\":1,\"kind\":\"markdown\",\"title\":\"完整渲染总览\",\"status\":\"done\"}\n",
        "\n",
        "   \n",
        "{\"id\":3,\"kind\":\"math\",\"title\":\"数学公式\",\"status\":\"ready\",\"tags\":[\"latex\"]}\n",
        "{\"id\":4,\"kind\":\"diagram\",\"title\":\"Mermaid 图表\",\"status\":\"ready\",\"tags\":[\"flow\"]}\n",
    );
    let doc = common::MemorySnapshot::new(sample, 1);
    let provider = JsonLinesProjectionProvider::new();
    let req = DerivedProjectionRequest {
        document_epoch: 1,
        revision: 1,
        generation: 1,
        root: None,
        item_limit: 100,
    };
    let raw = provider
        .build(&doc, &req, &NeverCancelled)
        .expect("build jsonl with BOM and blank lines");
    let snap = raw
        .as_any()
        .downcast_ref::<JsonLinesProjectionSnapshot>()
        .expect("downcast");
    assert_eq!(snap.total_records, 3);
    assert_eq!(snap.valid_records, 3);
    assert_eq!(
        snap.invalid_records, 0,
        "blank lines must not count as Invalid"
    );
    assert_eq!(snap.records()[0].line_number, 1);
    assert_eq!(snap.records()[1].line_number, 4);
    assert!(snap.records()[1].search_text.contains("数学公式"));
    assert!(snap.records()[2].search_text.contains("Mermaid"));
}

#[gpui::test]
async fn jsonl_single_line_compaction_optimistic_lock_and_dirty_event(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let body = "{\"id\":1,\"title\":\"alpha\"}\n{\"id\":2,\"title\":\"beta\"}\n";
    let events: Arc<Mutex<Vec<PaneItemEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&events);
    let sink: PaneItemEventSink = Arc::new(move |ev, _, _| {
        sink_events.lock().expect("lock").push(ev);
    });
    let (view, visual) = create_view(
        cx,
        FormatId::JSON_LINES,
        body,
        StructuredViewMode::Live,
        Some(sink),
    );
    visual.simulate_resize(size(px(900.0), px(500.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));

    // Pasting multi-line pretty JSON compacts into a single valid line (never splits record).
    visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            assert!(v.begin_jsonl_record_edit(0, Some(window), cx));
            v.json_lines_state()
                .unwrap()
                .edit_input
                .update(cx, |input, cx| {
                    input.set_text_silent("{\n  \"id\": 1,\n  \"title\": \"updated\"\n}", cx)
                });
            assert!(v.commit_jsonl_record_edit(cx));
        });
        let _ = window.draw(cx);
    });
    visual.run_until_parked();
    view.read_with(visual, |v, cx| {
        let doc = v.source_surface().read(cx).document();
        let text = String::from_utf8(doc.read_range(0..doc.len()).unwrap()).unwrap();
        assert_eq!(text.lines().count(), 2, "JSONL must stay strictly 2 lines");
        assert!(text.starts_with("{\"id\":1,\"title\":\"updated\"}\n"));
    });
    assert!(
        events
            .lock()
            .expect("lock")
            .iter()
            .any(|e| matches!(e, PaneItemEvent::DirtyChanged { dirty: true, .. }))
    );

    // Optimistic lock: concurrent source edit invalidates open JSONL edit session.
    visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            assert!(v.begin_jsonl_record_edit(1, Some(window), cx));
            v.json_lines_state()
                .unwrap()
                .edit_input
                .update(cx, |input, cx| {
                    input.set_text_silent("{\"id\":2,\"title\":\"stale\"}", cx)
                });
            // Simulate concurrent modification in source pane.
            assert!(
                v.source_surface()
                    .update(cx, |src, cx| { src.replace_document_range(0..1, "{", cx) })
            );
            assert!(
                !v.commit_jsonl_record_edit(cx),
                "stale revision must block JSONL overwrite"
            );
            assert!(v.json_lines_state().unwrap().error.is_some());
        });
    });
}

#[gpui::test]
async fn json_graph_empty_doc_type_replacement_pan_zoom_undo_focus_and_preview_boundary(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    // 1. Empty JSON doc renders empty state cleanly with parse_error == None.
    let (empty_view, empty_visual) = create_view(
        cx,
        FormatId::JSON,
        "\u{feff}  \n",
        StructuredViewMode::Live,
        None,
    );
    empty_view.read_with(empty_visual, |v, _| {
        let graph = v.json_graph_state().expect("graph");
        assert!(graph.parse_error.is_none());
        assert!(graph.snapshot.is_none());
    });

    // 2. Arbitrary JSON type replacement (`null -> {"k":[1]}`), Live Undo keeps focus on surface.
    let (view, visual) = create_view(
        cx,
        FormatId::JSON,
        "{\"owner\":null,\"nested\":{\"a\":1}}",
        StructuredViewMode::Live,
        None,
    );
    visual.update(|_window, cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        assert!(!i18n::json_graph_nodes_tooltip(cx).contains("图谱"));
    });
    visual.simulate_resize(size(px(900.0), px(600.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));

    visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            let owner_id = v.json_graph_state().unwrap().nodes()[0].fields[0]
                .id
                .clone();
            assert!(v.begin_json_graph_edit_for(&owner_id, Some(window), cx));
            v.json_graph_state()
                .unwrap()
                .edit_input
                .update(cx, |input, cx| input.set_text_silent("{\"k\":[1]}", cx));
            v.commit_json_graph_edit(cx);
            assert!(v.json_graph_state().unwrap().edit_error.is_none());
            assert!(v.source_surface().read(cx).is_dirty());

            // Live Undo must restore focus to StructuredSurfaceView (not unmounted SourceLine).
            assert_eq!(
                v.dispatch_document_command(DocumentCommand::Undo, window, cx),
                CommandDispatchResult::Handled
            );
            assert!(
                v.focus_handle(cx).is_focused(window),
                "Live Undo must keep keyboard focus on StructuredSurfaceView"
            );
        });
    });

    // 3. Canvas drag pan and Ctrl+wheel zoom move camera & zoom.
    visual.update(|_window, cx| {
        view.update(cx, |v, cx| {
            let before_x = v.json_graph_state().unwrap().camera_x;
            let before_zoom = v.json_graph_state().unwrap().zoom;
            v.json_graph_begin_pan_drag(point(px(100.0), px(100.0)), cx);
            v.json_graph_update_pan_drag(point(px(160.0), px(130.0)), Some(MouseButton::Left), cx);
            v.json_graph_end_pan_drag(cx);
            assert!((v.json_graph_state().unwrap().camera_x - (before_x + 60.0)).abs() < 0.5);

            let wheel = ScrollEvent {
                position: point(px(300.0), px(250.0)),
                delta: ScrollDelta::Pixels(point(px(0.0), px(40.0))),
                modifiers: Modifiers {
                    control: true,
                    ..Modifiers::default()
                },
                ..ScrollEvent::default()
            };
            assert!(v.json_graph_handle_scroll_wheel(&wheel, cx));
            assert!(v.json_graph_state().unwrap().zoom > before_zoom);

            // Trackpad pinch gestures scale around cursor and ignore Started/Ended zero-delta phases.
            let zoom_before_pinch = v.json_graph_state().unwrap().zoom;
            let started = PinchEvent {
                position: point(px(300.0), px(250.0)),
                delta: 0.0,
                modifiers: Modifiers::default(),
                phase: TouchPhase::Started,
            };
            assert!(!v.json_graph_handle_pinch(&started, cx));
            assert_eq!(v.json_graph_state().unwrap().zoom, zoom_before_pinch);

            let pinch_in = PinchEvent {
                position: point(px(300.0), px(250.0)),
                delta: 0.2,
                modifiers: Modifiers::default(),
                phase: TouchPhase::Moved,
            };
            assert!(v.json_graph_handle_pinch(&pinch_in, cx));
            let zoom_after_in = v.json_graph_state().unwrap().zoom;
            assert!(zoom_after_in > zoom_before_pinch);

            let pinch_out = PinchEvent {
                position: point(px(300.0), px(250.0)),
                delta: -0.2,
                modifiers: Modifiers::default(),
                phase: TouchPhase::Moved,
            };
            assert!(v.json_graph_handle_pinch(&pinch_out, cx));
            assert!(v.json_graph_state().unwrap().zoom < zoom_after_in);
        });
    });

    // End-to-end GPUI PinchEvent dispatch through the rendered canvas hitbox.
    visual.run_until_parked();
    let zoom_before_dispatch =
        visual.update(|_window, cx| view.read(cx).json_graph_state().unwrap().zoom);
    visual.simulate_event(PinchEvent {
        position: point(px(300.0), px(250.0)),
        delta: 0.15,
        modifiers: Modifiers::default(),
        phase: TouchPhase::Moved,
    });
    visual.run_until_parked();
    let zoom_after_dispatch =
        visual.update(|_window, cx| view.read(cx).json_graph_state().unwrap().zoom);
    assert!(
        zoom_after_dispatch > zoom_before_dispatch,
        "rendered JSON Graph canvas must handle GPUI PinchEvent end-to-end"
    );

    // 4. Preview mode preserves read-only boundary on Jump to Source.
    let (csv_view, csv_visual) = create_view(
        cx,
        FormatId::CSV,
        "a,b\n1,2\n",
        StructuredViewMode::Preview,
        None,
    );
    csv_visual.update(|window, cx| {
        csv_view.update(cx, |v, cx| {
            let cmd = DocumentCommand::Custom("structured:tabular:jump_source:0".to_owned());
            assert_eq!(
                v.dispatch_document_command(cmd, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                v.view_mode(),
                StructuredViewMode::Preview,
                "Preview jump-to-source must never break read-only mode into writable Split"
            );
        });
    });

    // 5. Typography scaling across 10–40px / 100–300%.
    assert!(tabular_row_height_px(10.0, 1.0) >= 34.0);
    assert!(tabular_row_height_px(40.0, 3.0) >= 120.0);
    assert!(jsonl_row_height_px(10.0, 1.0) >= 34.0);
    assert!(jsonl_row_height_px(40.0, 3.0) >= 120.0);
    assert_eq!(tabular_cell_width_px(16.0), 160.0);
    assert!(tabular_cell_width_px(32.0) >= 320.0);
    let default_metrics = CardTypographyMetrics::from_typography(16.0, 1.625);
    assert_eq!(default_metrics.header_height, 32.0);
    assert_eq!(default_metrics.row_height, 26.0);
    let large_metrics = CardTypographyMetrics::from_typography(32.0, 2.0);
    assert!(large_metrics.row_height >= 64.0);
}
