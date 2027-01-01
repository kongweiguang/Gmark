// @author kongweiguang

//! Wave B regression tests for `gmark-plugin-structured`:
//! - JSON Graph floating in-canvas search/zoom controls (no 36px top solid bar) & keyboard navigation;
//! - CSV/TSV Tabular header double-click rename (preserving single-click sort), arrow/Enter/Esc
//!   keyboard navigation, and right-click context menu;
//! - JSONL keyboard navigation (`↑`/`↓`/`Enter`/`Escape`) and right-click context menu;
//! - `StructuredSurfaceView::selected_text_snapshot` across Source, Tabular, JSONL, and JSON Graph.

use crate::common;

use std::sync::{Arc, Mutex};

use gmark_document_core::{FormatId, SourceSelection};
use gmark_plugin_source::SharedSourceDocument;
use gmark_plugin_structured::{
    SortDirection, StructuredSurfaceConfig, StructuredSurfaceView, StructuredViewMode,
    TabularCellCoord,
};
use gmark_ui::i18n::I18nManager;
use gmark_workbench::{CommandDispatchResult, OverlayRequest, PaneItemEvent, PaneItemEventSink};
use gpui::{Focusable as _, TestAppContext, point, px, size};

fn create_structured_view<'a>(
    cx: &'a mut TestAppContext,
    format_id: FormatId,
    content: &str,
    sink: Option<PaneItemEventSink>,
) -> (
    gpui::Entity<StructuredSurfaceView>,
    &'a mut gpui::VisualTestContext,
) {
    let (doc, probe) =
        SharedSourceDocument::new_untitled(format_id.clone(), content).expect("create shared doc");
    let config = StructuredSurfaceConfig {
        initial_mode: StructuredViewMode::Live,
        event_sink: sink,
        ..StructuredSurfaceConfig::default()
    };
    cx.add_window_view(move |_window, cx| {
        StructuredSurfaceView::new_from_shared(doc, probe, format_id, None, config, cx)
    })
}

#[gpui::test]
async fn json_graph_uses_floating_controls_supports_keyboard_nav_and_selection_snapshot(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let json = r#"{
  "service": { "name": "gmark", "port": 8080 },
  "features": { "graph": true, "split": true }
}"#;
    let (view, visual) = create_structured_view(cx, FormatId::JSON, json, None);
    visual.simulate_resize(size(px(960.0), px(640.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));

    // Canvas must start at the very top of the panel (no 36px solid top bar occupying layout).
    let panel_bounds = visual
        .debug_bounds("structured-json-panel")
        .expect("json panel bounds");
    let canvas_bounds = visual
        .debug_bounds("structured-json-canvas")
        .expect("json canvas bounds");
    let search_bounds = visual
        .debug_bounds("json-graph-floating-toolbar")
        .expect("floating search toolbar bounds");
    let zoom_bounds = visual
        .debug_bounds("json-graph-zoom-toolbar")
        .expect("floating zoom toolbar bounds");

    assert!(
        (f32::from(canvas_bounds.top()) - f32::from(panel_bounds.top())).abs() < 1.0,
        "canvas top {:?} must align with panel top {:?} (floating controls must not reserve a top row)",
        canvas_bounds.top(),
        panel_bounds.top()
    );
    assert!(
        (f32::from(canvas_bounds.size.height) - f32::from(panel_bounds.size.height)).abs() < 1.0,
        "canvas height {:?} must fill panel height {:?}",
        canvas_bounds.size.height,
        panel_bounds.size.height
    );
    assert!(search_bounds.top() > canvas_bounds.top());
    assert!(zoom_bounds.bottom() <= canvas_bounds.bottom());

    // Focus structured view and exercise keyboard navigation: right/down/up/left, Enter, Escape, +, -, 0.
    visual.update(|window, cx| {
        let handle = view.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    visual.simulate_keystrokes("right");
    let first_selected = view.read_with(visual, |v, cx| {
        let sel = v
            .json_graph_state()
            .expect("json graph")
            .selected_item
            .clone();
        assert!(sel.is_some(), "arrow navigation must select a graph node");
        let snapshot = v.selected_text_snapshot(cx);
        assert!(
            snapshot.as_deref().is_some_and(|s| s.starts_with('{')),
            "JSON Graph selected_text_snapshot should return selected node JSON, got: {snapshot:?}"
        );
        sel
    });

    // Navigate to child node with Right arrow.
    visual.simulate_keystrokes("right");
    let child_selected = view.read_with(visual, |v, _| {
        v.json_graph_state()
            .expect("json graph")
            .selected_item
            .clone()
    });
    assert_ne!(child_selected, first_selected);

    // Move to sibling with Down arrow, then back to parent with Left arrow.
    visual.simulate_keystrokes("down");
    let sibling_selected = view.read_with(visual, |v, _| {
        v.json_graph_state()
            .expect("json graph")
            .selected_item
            .clone()
    });
    assert_ne!(sibling_selected, child_selected);

    // Enter opens JSON edit modal for selected node; Escape closes modal; second Escape clears selection.
    visual.simulate_keystrokes("enter");
    view.read_with(visual, |v, _| {
        assert!(v.json_graph_state().unwrap().edit_target.is_some());
    });
    visual.simulate_keystrokes("escape");
    view.read_with(visual, |v, _| {
        assert!(v.json_graph_state().unwrap().edit_target.is_none());
        assert!(v.json_graph_state().unwrap().selected_item.is_some());
    });
    visual.simulate_keystrokes("escape");
    view.read_with(visual, |v, cx| {
        assert!(v.json_graph_state().unwrap().selected_item.is_none());
        assert_eq!(v.selected_text_snapshot(cx), None);
    });

    // Keyboard zoom shortcuts: `+`, `-`, `0`.
    let zoom_before = view.read_with(visual, |v, _| v.json_graph_state().unwrap().zoom);
    visual.simulate_keystrokes("+");
    let zoom_after_plus = view.read_with(visual, |v, _| v.json_graph_state().unwrap().zoom);
    assert!(zoom_after_plus > zoom_before);
    visual.simulate_keystrokes("-");
    let zoom_after_minus = view.read_with(visual, |v, _| v.json_graph_state().unwrap().zoom);
    assert!(zoom_after_minus < zoom_after_plus);
    visual.simulate_keystrokes("0");
    view.read_with(visual, |v, _| {
        assert!(v.json_graph_state().unwrap().camera_fitted);
    });

    // Source mode delegates selected_text_snapshot to SourceSurfaceView.
    view.update(visual, |v, cx| {
        v.set_view_mode(StructuredViewMode::Source, cx);
        v.source_surface().update(cx, |src, _| {
            src.document()
                .set_selection(SourceSelection::from_range(0..12, false))
                .expect("set source selection");
        });
    });
    view.read_with(visual, |v, cx| {
        assert!(v.selected_text_snapshot(cx).is_some());
    });
}

#[gpui::test]
async fn tabular_supports_header_double_click_keyboard_nav_context_menu_and_snapshot(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let recorded: Arc<Mutex<Vec<PaneItemEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&recorded);
    let sink: PaneItemEventSink = Arc::new(move |event, _window, _cx| {
        sink_events.lock().expect("lock").push(event);
    });
    let csv = "name,score\nAlice,95\nBob,80\n";
    let (view, visual) = create_structured_view(cx, FormatId::CSV, csv, Some(sink));
    visual.update(|_window, cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
    });
    visual.simulate_resize(size(px(900.0), px(540.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));

    // 1. Single-click header sorts ascending; double-click restores prior sort and opens header edit.
    visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.tabular_handle_header_click(1, 1, window, cx);
        });
    });
    view.read_with(visual, |v, _| {
        let sort = v.tabular_state().unwrap().model.sort.expect("sorted");
        assert_eq!(sort.column, 1);
        assert_eq!(sort.direction, SortDirection::Ascending);
    });

    // Double-click column 0 header (simulated click 1 + click 2) must restore sort and enter header edit.
    visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.tabular_handle_header_click(0, 1, window, cx);
            v.tabular_handle_header_click(0, 2, window, cx);
        });
    });
    view.update(visual, |v, cx| {
        let tabular = v.tabular_state().unwrap();
        assert_eq!(
            tabular.editing_cell,
            Some(TabularCellCoord {
                record: None,
                column: 0
            })
        );
        // Prior sort on column 1 Ascending must be preserved after double-clicking column 0.
        assert_eq!(
            tabular.model.sort.map(|s| (s.column, s.direction)),
            Some((1, SortDirection::Ascending))
        );
        tabular.cell_input.update(cx, |input, cx| {
            input.set_text_silent("full_name".to_owned(), cx);
        });
        assert!(v.commit_tabular_cell_edit(cx));
        assert_eq!(v.tabular_state().unwrap().model.headers()[0], "full_name");
    });

    // Clear sort for predictable row order during keyboard navigation.
    view.update(visual, |v, cx| {
        // Toggle column 1 from Ascending -> Descending -> None.
        v.tabular_toggle_sort(1, cx);
        v.tabular_toggle_sort(1, cx);
    });

    // 2. Keyboard navigation: arrow keys (from edited header down into data rows), Enter to edit, Escape to cancel.
    visual.update(|window, cx| {
        let handle = view.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    // Selected cell is the header we just renamed ("full_name").
    view.read_with(visual, |v, cx| {
        assert_eq!(v.selected_text_snapshot(cx).as_deref(), Some("full_name"));
    });
    visual.simulate_keystrokes("down");
    view.read_with(visual, |v, cx| {
        assert_eq!(v.selected_text_snapshot(cx).as_deref(), Some("Alice"));
    });
    visual.simulate_keystrokes("right");
    view.read_with(visual, |v, cx| {
        assert_eq!(
            v.tabular_state().unwrap().selected_cell,
            Some(TabularCellCoord {
                record: Some(0),
                column: 1
            })
        );
        assert_eq!(v.selected_text_snapshot(cx).as_deref(), Some("95"));
    });
    visual.simulate_keystrokes("down");
    view.read_with(visual, |v, cx| {
        assert_eq!(
            v.tabular_state().unwrap().selected_cell,
            Some(TabularCellCoord {
                record: Some(1),
                column: 1
            })
        );
        assert_eq!(v.selected_text_snapshot(cx).as_deref(), Some("80"));
    });
    visual.simulate_keystrokes("enter");
    view.read_with(visual, |v, _| {
        assert_eq!(
            v.tabular_state().unwrap().editing_cell,
            Some(TabularCellCoord {
                record: Some(1),
                column: 1
            })
        );
    });
    visual.simulate_keystrokes("escape");
    view.read_with(visual, |v, _| {
        assert_eq!(v.tabular_state().unwrap().editing_cell, None);
    });

    // 3. Right-click context menu emits localized entries and dispatches sort/copy/jump.
    let target = TabularCellCoord {
        record: Some(1),
        column: 1,
    };
    visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_tabular_context_menu(target, point(px(120.0), px(180.0)), window, cx);
        });
    });
    visual.run_until_parked();

    let items = recorded
        .lock()
        .expect("lock")
        .iter()
        .find_map(|event| match event {
            PaneItemEvent::RequestOverlay {
                request: OverlayRequest::OpenContextMenu { items, .. },
                ..
            } => Some(items.clone()),
            _ => None,
        })
        .expect("tabular context menu overlay");
    assert_eq!(items.len(), 14);
    assert!(items.iter().any(|i| i.label.as_ref() == "编辑单元格"));
    assert!(items.iter().any(|i| i.label.as_ref() == "按此列降序排序"));
    assert!(
        items
            .iter()
            .any(|i| i.id.as_ref() == "tabular-ctx-insert-row-below")
    );
    assert!(
        items
            .iter()
            .any(|i| i.id.as_ref() == "tabular-ctx-delete-row")
    );
    assert!(
        items
            .iter()
            .any(|i| i.id.as_ref() == "tabular-ctx-autofit-col")
    );
    assert!(
        items
            .iter()
            .any(|i| i.id.as_ref() == "tabular-ctx-toggle-pin")
    );

    let sort_desc_cmd = items
        .iter()
        .find(|i| i.id.as_ref() == "tabular-ctx-sort-desc")
        .and_then(|i| i.command.clone())
        .expect("sort desc command");
    let jump_cmd = items
        .iter()
        .find(|i| i.id.as_ref() == "tabular-ctx-jump-source")
        .and_then(|i| i.command.clone())
        .expect("jump command");
    visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            assert_eq!(
                v.dispatch_document_command(sort_desc_cmd, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                v.tabular_state().unwrap().model.sort.map(|s| s.direction),
                Some(SortDirection::Descending)
            );
            assert_eq!(
                v.dispatch_document_command(jump_cmd, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(v.view_mode(), StructuredViewMode::Split);
        });
    });
}

#[gpui::test]
async fn jsonl_supports_keyboard_nav_context_menu_and_selection_snapshot(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let recorded: Arc<Mutex<Vec<PaneItemEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&recorded);
    let sink: PaneItemEventSink = Arc::new(move |event, _window, _cx| {
        sink_events.lock().expect("lock").push(event);
    });
    let jsonl = "{\"id\":1,\"name\":\"alpha\"}\n{\"id\":2,\"name\":\"beta\"}\n";
    let (view, visual) = create_structured_view(cx, FormatId::JSON_LINES, jsonl, Some(sink));
    visual.update(|_window, cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
    });
    visual.simulate_resize(size(px(900.0), px(540.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));

    // Focus structured view and navigate with Down/Up/Enter/Escape.
    visual.update(|window, cx| {
        let handle = view.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    view.read_with(visual, |v, cx| {
        assert_eq!(
            v.selected_text_snapshot(cx).as_deref(),
            Some("{\"id\":1,\"name\":\"alpha\"}")
        );
    });
    visual.simulate_keystrokes("down");
    view.read_with(visual, |v, cx| {
        assert_eq!(v.json_lines_state().unwrap().selected_record, Some(1));
        assert_eq!(
            v.selected_text_snapshot(cx).as_deref(),
            Some("{\"id\":2,\"name\":\"beta\"}")
        );
    });
    visual.simulate_keystrokes("up");
    view.read_with(visual, |v, _| {
        assert_eq!(v.json_lines_state().unwrap().selected_record, Some(0));
    });
    visual.simulate_keystrokes("enter");
    view.read_with(visual, |v, _| {
        assert_eq!(v.json_lines_state().unwrap().editing_record, Some(0));
    });
    visual.simulate_keystrokes("escape");
    view.read_with(visual, |v, _| {
        assert_eq!(v.json_lines_state().unwrap().editing_record, None);
    });

    // Right-click context menu emits Edit Record, Copy JSON, Jump to Source Line.
    visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_jsonl_context_menu(1, point(px(150.0), px(200.0)), window, cx);
        });
    });
    visual.run_until_parked();

    let items = recorded
        .lock()
        .expect("lock")
        .iter()
        .find_map(|event| match event {
            PaneItemEvent::RequestOverlay {
                request: OverlayRequest::OpenContextMenu { items, .. },
                ..
            } => Some(items.clone()),
            _ => None,
        })
        .expect("jsonl context menu overlay");
    assert_eq!(items.len(), 3);
    assert!(items.iter().any(|i| i.label.as_ref() == "编辑记录"));
    assert!(items.iter().any(|i| i.label.as_ref() == "复制 JSON"));
    assert!(items.iter().any(|i| i.label.as_ref() == "跳至对应源码行"));

    let copy_cmd = items
        .iter()
        .find(|i| i.id.as_ref() == "jsonl-ctx-copy")
        .and_then(|i| i.command.clone())
        .expect("copy json cmd");
    let jump_cmd = items
        .iter()
        .find(|i| i.id.as_ref() == "jsonl-ctx-jump-source")
        .and_then(|i| i.command.clone())
        .expect("jump cmd");
    visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            assert_eq!(
                v.dispatch_document_command(copy_cmd, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
                Some("{\"id\":2,\"name\":\"beta\"}")
            );
            assert_eq!(
                v.dispatch_document_command(jump_cmd, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(v.view_mode(), StructuredViewMode::Split);
        });
    });
}
