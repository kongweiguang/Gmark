// @author kongweiguang

//! Targeted regression tests for verifier findings in `gmark-plugin-structured`:
//! - CSV/TSV `TabularModel::display_row_for_record` & `workspace:jump_line:` under filter/sort;
//! - JSON Graph Inspector `JsonValueKind` bilingual localization (zero Rust Debug enum leaks).

mod common;

use std::sync::Arc;

use gmark_document_core::FormatId;
use gmark_json_graph::JsonValueKind;
use gmark_plugin_source::SharedSourceDocument;
use gmark_plugin_structured::tabular::TabularModel;
use gmark_plugin_structured::{
    StructuredSurfaceConfig, StructuredSurfaceView, StructuredViewMode, i18n,
};
use gmark_ui::i18n::I18nManager;
use gmark_workbench::CommandDispatchResult;
use gmark_workbench::workspace::build_jump_line_command;
use gpui::{TestAppContext, px, size};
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
                initial_mode: StructuredViewMode::Structure,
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
