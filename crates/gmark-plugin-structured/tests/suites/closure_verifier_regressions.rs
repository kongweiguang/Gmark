// @author kongweiguang

//! Targeted regression tests for verifier findings in `gmark-plugin-structured`:
//! - CSV/TSV `TabularModel::display_row_for_record` & `workspace:jump_line:` under filter/sort;
//! - JSON Graph Inspector `JsonValueKind` bilingual localization (zero Rust Debug enum leaks).

use crate::common;

use std::sync::Arc;

use gmark_document_core::FormatId;
use gmark_plugin_source::SharedSourceDocument;
use gmark_plugin_structured::json_graph_model::JsonValueKind;
use gmark_plugin_structured::tabular::{TabularModel, truncate_bounded_delimited_bytes};
use gmark_plugin_structured::{
    StructuredSurfaceConfig, StructuredSurfaceView, StructuredViewMode, TabularCellCoord, i18n,
};
use gmark_ui::i18n::I18nManager;
use gmark_workbench::workspace::build_jump_line_command;
use gmark_workbench::{CommandDispatchResult, DocumentCommand};
use gpui::{Focusable as _, Modifiers, ScrollDelta, ScrollEvent, TestAppContext, point, px, size};
use tempfile::TempDir;

use common::init_test_app;

#[test]
fn tabular_display_row_for_record_tracks_sorting_and_filtering() {
    let csv = b"id,name,score\n1,charlie,30\n2,alice,10\n3,bob,20\n4,alice_pro,40\n";
    let mut model = TabularModel::new(b',');
    model
        .rebuild_from_bytes(Arc::from(csv.as_slice()))
        .expect("build tabular index");

    // Unfiltered / unsorted: identity mapping.
    assert_eq!(model.display_row_for_record(0), Some(0));
    assert_eq!(model.display_row_for_record(3), Some(3));
    assert_eq!(model.display_row_for_record(4), None);

    // Sort ascending by score (column 2): order becomes [rec 1 (10), rec 2 (20), rec 0 (30), rec 3 (40)].
    model.toggle_sort(2);
    assert_eq!(model.display_row_for_record(1), Some(0));
    assert_eq!(model.display_row_for_record(2), Some(1));
    assert_eq!(model.display_row_for_record(0), Some(2));
    assert_eq!(model.display_row_for_record(3), Some(3));

    // Filter for "alice": only records 1 (score 10) and 3 (score 40) remain visible.
    model.set_filter("alice".to_owned(), Some(1));
    assert_eq!(model.display_row_for_record(1), Some(0));
    assert_eq!(model.display_row_for_record(3), Some(1));
    assert_eq!(model.display_row_for_record(0), None);
    assert_eq!(model.display_row_for_record(2), None);
}

#[gpui::test]
fn tabular_workspace_jump_line_maps_record_through_active_sort_and_filter(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let csv_path = dir.path().join("ranked.csv");
    std::fs::write(
        &csv_path,
        "id,name,score\n1,charlie,30\n2,alice,10\n3,bob,20\n4,alice_pro,40\n",
    )
    .expect("write csv");

    let (view, visual_cx) = cx.add_window_view(|_window, cx| {
        let (doc, probe) =
            SharedSourceDocument::open_path(&csv_path, FormatId::CSV, Default::default(), None)
                .expect("open csv");
        StructuredSurfaceView::new_from_shared(
            doc,
            probe,
            FormatId::CSV,
            Some(csv_path.clone()),
            StructuredSurfaceConfig {
                initial_mode: StructuredViewMode::Live,
                ..Default::default()
            },
            cx,
        )
    });
    visual_cx.simulate_resize(size(px(800.0), px(420.0)));

    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
        let filter_input = view.update(cx, |surface, cx| {
            surface.tabular_toggle_sort(2, cx);
            surface
                .tabular_state()
                .expect("tabular state")
                .filter_input
                .clone()
        });
        filter_input.update(cx, |input, cx| {
            input.set_text("alice", cx);
        });
    });
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
        view.update(cx, |surface, cx| {
            let tabular = surface.tabular_state().expect("tabular state");
            // Line 5 (1-based) corresponds to record_idx 3 ("alice_pro"), which is display_row 1.
            assert_eq!(tabular.model.display_row_for_record(3), Some(1));
            assert_eq!(
                surface.dispatch_document_command(build_jump_line_command(5), window, cx),
                CommandDispatchResult::Handled
            );
            let selected = surface
                .tabular_state()
                .and_then(|t| t.selected_cell)
                .expect("selected cell");
            assert_eq!(selected.record, Some(3));
        });
        let _ = window.draw(cx);
    });
}

#[gpui::test]
fn json_inspector_value_kind_labels_are_fully_localized(cx: &mut TestAppContext) {
    init_test_app(cx);
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        assert_eq!(
            i18n::json_value_kind_label(cx, JsonValueKind::Object).as_ref(),
            "对象"
        );
        assert_eq!(
            i18n::json_value_kind_label(cx, JsonValueKind::Array).as_ref(),
            "数组"
        );
        assert_eq!(
            i18n::json_value_kind_label(cx, JsonValueKind::String).as_ref(),
            "字符串"
        );
        assert_eq!(
            i18n::json_value_kind_label(cx, JsonValueKind::Number).as_ref(),
            "数字"
        );
        assert_eq!(
            i18n::json_value_kind_label(cx, JsonValueKind::Boolean).as_ref(),
            "布尔值"
        );
        assert_eq!(
            i18n::json_value_kind_label(cx, JsonValueKind::Null).as_ref(),
            "空值"
        );

        I18nManager::init_with_language_id(cx, "en-US");
        assert_eq!(
            i18n::json_value_kind_label(cx, JsonValueKind::Object).as_ref(),
            "Object"
        );
        assert_eq!(
            i18n::json_value_kind_label(cx, JsonValueKind::Array).as_ref(),
            "Array"
        );
        assert_eq!(
            i18n::json_value_kind_label(cx, JsonValueKind::String).as_ref(),
            "String"
        );
        assert_eq!(
            i18n::json_value_kind_label(cx, JsonValueKind::Number).as_ref(),
            "Number"
        );
        assert_eq!(
            i18n::json_value_kind_label(cx, JsonValueKind::Boolean).as_ref(),
            "Boolean"
        );
        assert_eq!(
            i18n::json_value_kind_label(cx, JsonValueKind::Null).as_ref(),
            "Null"
        );
    });
}

#[test]
fn truncate_bounded_delimited_bytes_respects_lf_cr_and_utf8_char_boundaries() {
    // 1. Prefers trailing LF boundary.
    let mut lf_buf = b"a,b\n1,2\npartial".to_vec();
    truncate_bounded_delimited_bytes(&mut lf_buf);
    assert_eq!(lf_buf, b"a,b\n1,2\n");

    // 2. Falls back to CR boundary for CR-only files.
    let mut cr_buf = b"a,b\r1,2\rpartial".to_vec();
    truncate_bounded_delimited_bytes(&mut cr_buf);
    assert_eq!(cr_buf, b"a,b\r1,2\r");

    // 3. No newline: trims split 3-byte CJK character after a 4-byte emoji cleanly.
    let mut utf8_buf = "😀中".as_bytes().to_vec();
    utf8_buf.pop(); // leave 2 of 3 bytes of a CJK char
    truncate_bounded_delimited_bytes(&mut utf8_buf);
    assert_eq!(std::str::from_utf8(&utf8_buf).expect("valid utf8"), "😀");

    // 4. Complete UTF-8 with no newline stays intact.
    let mut intact = "abc😀中文".as_bytes().to_vec();
    truncate_bounded_delimited_bytes(&mut intact);
    assert_eq!(
        std::str::from_utf8(&intact).expect("valid utf8"),
        "abc😀中文"
    );
}

#[gpui::test]
async fn clicking_active_edit_preserves_draft_and_mode_switch_clears_pending_focus(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    // 1. Tabular cell & header edit drafts survive clicks on the active cell/header.
    let (doc, probe) = SharedSourceDocument::new_untitled(FormatId::CSV, "name,score\nAlice,90\n")
        .expect("csv doc");
    let (csv_view, csv_visual) = cx.add_window_view(|_window, cx| {
        StructuredSurfaceView::new_from_shared(
            doc,
            probe,
            FormatId::CSV,
            None,
            StructuredSurfaceConfig::default(),
            cx,
        )
    });
    csv_visual.update(|window, cx| {
        csv_view.update(cx, |v, cx| {
            let cell = TabularCellCoord {
                record: Some(0),
                column: 0,
            };
            assert!(v.begin_tabular_cell_edit(cell, Some(window), cx));
            v.tabular_state()
                .unwrap()
                .cell_input
                .update(cx, |input, cx| input.set_text_silent("DraftCell", cx));
            // Clicking the cell currently being edited must NOT wipe the uncommitted draft.
            v.tabular_select_or_edit_cell(cell, window, cx);
            assert_eq!(
                v.tabular_state().unwrap().cell_input.read(cx).text(),
                "DraftCell"
            );

            // Editing header: clicking the active header must NOT toggle sort or wipe draft.
            let hdr = TabularCellCoord {
                record: None,
                column: 0,
            };
            assert!(v.begin_tabular_cell_edit(hdr, Some(window), cx));
            v.tabular_state()
                .unwrap()
                .cell_input
                .update(cx, |input, cx| input.set_text_silent("DraftHeader", cx));
            v.tabular_handle_header_click(0, 1, window, cx);
            assert_eq!(
                v.tabular_state().unwrap().cell_input.read(cx).text(),
                "DraftHeader"
            );
            assert!(v.tabular_state().unwrap().model.sort.is_none());

            // External rebuild clears stale inline edit state.
            let doc_clone = v.source_surface().read(cx).document().clone();
            v.rebuild_projection(cx);
            assert_eq!(v.tabular_state().unwrap().editing_cell, None);
            let _ = doc_clone;

            // Switching Live -> Source after a commit clears pending_focus so Source keeps focus.
            assert!(v.begin_tabular_cell_edit(cell, Some(window), cx));
            assert!(!v.commit_tabular_cell_edit(cx)); // queues Surface focus restore
            assert_eq!(
                v.dispatch_document_command(
                    DocumentCommand::SetViewMode("source".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
        let _ = window.draw(cx);
        let source_focused = csv_view
            .read(cx)
            .source_surface()
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        assert!(
            source_focused,
            "switching to Source must not have focus stolen by stale pending_focus on next render"
        );
    });

    // 2. JSONL row click while editing preserves uncommitted draft.
    let (jdoc, jprobe) =
        SharedSourceDocument::new_untitled(FormatId::JSON_LINES, "{\"id\":1}\n{\"id\":2}\n")
            .expect("jsonl doc");
    let (jsonl_view, jsonl_visual) = cx.add_window_view(|_window, cx| {
        StructuredSurfaceView::new_from_shared(
            jdoc,
            jprobe,
            FormatId::JSON_LINES,
            None,
            StructuredSurfaceConfig::default(),
            cx,
        )
    });
    jsonl_visual.update(|window, cx| {
        jsonl_view.update(cx, |v, cx| {
            assert!(v.begin_jsonl_record_edit(0, Some(window), cx));
            v.json_lines_state()
                .unwrap()
                .edit_input
                .update(cx, |input, cx| input.set_text_silent("{\"id\":99}", cx));
            v.jsonl_select_or_edit_record(0, window, cx);
            assert_eq!(
                v.json_lines_state().unwrap().edit_input.read(cx).text(),
                "{\"id\":99}"
            );
        });
    });

    // 3. Ctrl + pure horizontal scroll (dy == 0) must not zoom out JSON Graph.
    let (gdoc, gprobe) =
        SharedSourceDocument::new_untitled(FormatId::JSON, "{\"a\":1}").expect("json doc");
    let (graph_view, graph_visual) = cx.add_window_view(|_window, cx| {
        StructuredSurfaceView::new_from_shared(
            gdoc,
            gprobe,
            FormatId::JSON,
            None,
            StructuredSurfaceConfig::default(),
            cx,
        )
    });
    graph_visual.update(|_window, cx| {
        graph_view.update(cx, |v, cx| {
            let zoom_before = v.json_graph_state().unwrap().zoom;
            let horiz_ctrl_wheel = ScrollEvent {
                position: point(px(200.0), px(200.0)),
                delta: ScrollDelta::Pixels(point(px(30.0), px(0.0))),
                modifiers: Modifiers {
                    control: true,
                    ..Modifiers::default()
                },
                ..ScrollEvent::default()
            };
            assert!(!v.json_graph_handle_scroll_wheel(&horiz_ctrl_wheel, cx));
            assert_eq!(v.json_graph_state().unwrap().zoom, zoom_before);
        });
    });
}

#[gpui::test]
async fn untitled_jsonl_append_record_and_save_dirty_sync_closure(cx: &mut TestAppContext) {
    use gmark_plugin_sdk::{PaneItemEvent, PaneItemHandle as _, PaneItemId};
    use gmark_plugin_structured::{
        StructuredOpenOptions, StructuredPaneItemHandle, StructuredPluginFactory,
    };
    use std::sync::Mutex;

    init_test_app(cx);

    let read_text = |doc: &SharedSourceDocument| -> String {
        let len = doc.len();
        if len == 0 {
            return String::new();
        }
        String::from_utf8(doc.read_range(0..len).expect("read doc bytes")).expect("utf8")
    };

    let events: Arc<Mutex<Vec<PaneItemEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&events);
    let event_sink: gmark_plugin_sdk::PaneItemEventSink = Arc::new(move |ev, _window, _cx| {
        sink_events.lock().expect("lock events").push(ev);
    });
    let options = StructuredOpenOptions {
        event_sink: Some(Arc::clone(&event_sink)),
        ..StructuredOpenOptions::default()
    };

    // First, verify that the factory can successfully generate unnamed JSONL files, and return a list of such files.
    let factory = StructuredPluginFactory::new(options.clone());
    let factory_handle = cx.update(|cx| {
        factory
            .create_structured_handle(
                gmark_plugin_sdk::DocumentOpenRequest::new_untitled(FormatId::JSON_LINES),
                cx,
            )
            .expect("create untitled jsonl")
    });
    cx.update(|cx| {
        assert_eq!(
            factory_handle.icon_path(cx).as_deref(),
            Some("icon/ui/list.svg"),
            "JSONL handle must expose list icon for tab strip identification"
        );
        assert!(
            factory_handle.title(cx).as_ref().ends_with(".jsonl"),
            "untitled JSONL tab title must carry .jsonl extension, got '{}'",
            factory_handle.title(cx)
        );
    });

    // 1. The unnamed JSONL view within the window is constructed. It can be verified that in the Live mode, the data can be directly added and edited inline.
    let item_id = PaneItemId::new();
    let (doc, probe) =
        SharedSourceDocument::new_untitled(FormatId::JSON_LINES, "").expect("untitled jsonl");
    let (surface, visual) = cx.add_window_view(|_window, cx| {
        StructuredSurfaceView::new_from_shared(
            doc,
            probe,
            FormatId::JSON_LINES,
            None,
            StructuredSurfaceConfig {
                item_id,
                event_sink: Some(Arc::clone(&event_sink)),
                ..StructuredSurfaceConfig::default()
            },
            cx,
        )
    });
    let handle =
        StructuredPaneItemHandle::new(item_id, FormatId::JSON_LINES, surface.clone(), options);

    visual.update(|window, cx| {
        // The read-only Preview mode must prevent the addition of any new records.
        surface.update(cx, |v, cx| {
            v.set_view_mode(StructuredViewMode::Preview, cx);
            assert!(!v.jsonl_append_record(cx));
            assert_eq!(read_text(v.source_surface().read(cx).document()), "");
            v.set_view_mode(StructuredViewMode::Live, cx);

            // In live mode, the first record is added directly to an empty document. The system automatically selects this record and enters editing mode.
            assert!(v.jsonl_append_record(cx));
            assert_eq!(read_text(v.source_surface().read(cx).document()), "{}\n");
            assert_eq!(v.json_lines_state().unwrap().records().len(), 1);
            assert_eq!(v.json_lines_state().unwrap().editing_record, Some(0));

            // Modify this record and submit it.
            v.json_lines_state()
                .unwrap()
                .edit_input
                .update(cx, |input, cx| {
                    input.set_text_silent("{\"name\":\"gmark\"}", cx);
                });
            assert!(v.commit_jsonl_record_edit(cx));
            assert!(
                read_text(v.source_surface().read(cx).document()).contains("\"name\":\"gmark\"")
            );
            assert!(v.source_surface().read(cx).is_dirty());
        });
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();

    // 2. After the host executes and saves the file to a disk, it is necessary to clear the dirty
    // state and reset StructuredSurfaceView.last_reported_dirty. This ensures that subsequent edits
    // can correctly trigger DirtyChanged(true).
    let temp = TempDir::new().expect("tempdir");
    let target_path = temp.path().join("records.jsonl");
    visual.update(|window, cx| {
        handle
            .execute_save(&target_path, false, window, cx)
            .expect("save untitled jsonl to disk");
        assert!(!handle.is_dirty(cx));
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();

    let saw_clean = events
        .lock()
        .expect("lock")
        .iter()
        .any(|ev| matches!(ev, PaneItemEvent::DirtyChanged { dirty: false, .. }));
    assert!(
        saw_clean,
        "saving via execute_save must emit DirtyChanged(false) so cached dirty state stays in sync"
    );

    events.lock().expect("lock").clear();
    // After removing the line wrap at the end, add a second record. Verify that the automatic line wrap is not sticky, and report DirtyChanged(true) again.
    visual.update(|window, cx| {
        surface.update(cx, |v, cx| {
            let doc_len = v.source_surface().read(cx).document().len();
            v.source_surface().update(cx, |src, cx| {
                src.replace_document_range(0..doc_len, "{\"id\":1}", cx);
            });
            assert!(v.jsonl_append_record(cx));
            assert_eq!(
                read_text(v.source_surface().read(cx).document()),
                "{\"id\":1}\n{}\n"
            );
        });
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();

    let saw_dirty_again = events
        .lock()
        .expect("lock")
        .iter()
        .any(|ev| matches!(ev, PaneItemEvent::DirtyChanged { dirty: true, .. }));
    assert!(
        saw_dirty_again,
        "editing after execute_save must emit DirtyChanged(true) again"
    );
}

#[gpui::test]
async fn empty_csv_and_jsonl_show_center_add_cta_in_live_and_hide_in_preview(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);

    let (csv_doc, csv_probe) =
        SharedSourceDocument::new_untitled(FormatId::CSV, "").expect("empty csv");
    let (csv_view, csv_visual) = cx.add_window_view(|_window, cx| {
        StructuredSurfaceView::new_from_shared(
            csv_doc,
            csv_probe,
            FormatId::CSV,
            None,
            StructuredSurfaceConfig::default(),
            cx,
        )
    });
    csv_visual.simulate_resize(size(px(800.0), px(500.0)));
    csv_visual.update(|window, cx| window.draw(cx).clear(cx));
    csv_visual.run_until_parked();
    assert!(
        csv_visual
            .debug_bounds("structured-tabular-empty-add")
            .is_some(),
        "empty CSV in Live mode must render center + Add Row button"
    );

    // After switching to the Preview read-only mode, the central navigation button must be hidden.
    csv_visual.update(|window, cx| {
        csv_view.update(cx, |v, cx| v.set_view_mode(StructuredViewMode::Preview, cx));
        window.draw(cx).clear(cx);
    });
    csv_visual.run_until_parked();
    assert!(
        csv_visual
            .debug_bounds("structured-tabular-empty-add")
            .is_none(),
        "empty CSV in read-only Preview mode must not render add button"
    );

    // Switch back to Live mode, insert the first row, verify that the generated table header and data rows are correct, and automatically select the 0th row and 0th column.
    csv_visual.update(|window, cx| {
        csv_view.update(cx, |v, cx| {
            v.set_view_mode(StructuredViewMode::Live, cx);
            assert!(v.tabular_insert_row(None, false, cx));
            let tabular = v.tabular_state().expect("tabular state");
            assert_eq!(tabular.model.column_count(), 1);
            assert_eq!(tabular.model.visible_row_count(), 1);
            assert_eq!(
                tabular.selected_cell,
                Some(TabularCellCoord {
                    record: Some(0),
                    column: 0
                })
            );
        });
        window.draw(cx).clear(cx);
    });
    csv_visual.run_until_parked();
}
