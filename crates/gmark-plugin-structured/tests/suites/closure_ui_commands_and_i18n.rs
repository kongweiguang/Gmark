// @author kongweiguang

//! Closure tests for `gmark-plugin-structured`:
//! - CSV/TSV header vs data column pixel alignment in narrow Split viewports, column paging
//!   boundaries, and elimination of stray header border past the final column;
//! - JSONL full-width record rows, centered `{}` badge, and human-readable `JSONL`/`CSV`/`TSV`/`JSON`
//!   status-bar language labels;
//! - JSON Graph automatic `fit_to_viewport` when entering `Split` mode or resizing viewport;
//! - `ShowStructuredInspector`, `FocusStructuredColumns`, `outline:jump:` / `workspace:outline_jump:`,
//!   `workspace:jump_line:`, `workspace:path_renamed:`, `workspace:path_deleted:`, and SaveAs;
//! - Bilingual (`zh-CN` / `en-US`) localization with zero English leakage in Chinese mode.

use crate::common;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_source::SharedSourceDocument;
use gmark_plugin_structured::{
    StructuredOpenOptions, StructuredPluginFactory, StructuredSurfaceConfig, StructuredSurfaceView,
    StructuredViewMode, TABULAR_CELL_WIDTH, TABULAR_ROW_NUMBER_WIDTH, TabularModel, i18n,
    tabular_grid_width, tabular_visible_column_capacity,
};
use gmark_ui::i18n::I18nManager;
use gmark_workbench::workspace::{
    build_jump_line_command, build_outline_jump_command, build_path_deleted_command,
    build_path_renamed_command,
};
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, PaneItemHandle as _,
};
use gpui::{TestAppContext, px, size};
use tempfile::TempDir;

use common::init_test_app;

#[test]
fn tabular_column_paging_and_geometry_bounds() {
    // 6 columns * 160 + 52 = 1012px. In a 630px Split pane only 3 columns fit: 52 + 3*160 = 532px.
    assert_eq!(tabular_visible_column_capacity(630.0), 3);
    assert_eq!(tabular_visible_column_capacity(1100.0), 6);
    assert_eq!(
        tabular_grid_width(3),
        TABULAR_ROW_NUMBER_WIDTH + 3.0 * TABULAR_CELL_WIDTH
    );

    let mut model = TabularModel::new(b',');
    let csv = b"id,title,kind,status,score,notes\n1,Math,math,ready,98,ok\n";
    model
        .rebuild_from_bytes(csv.as_slice().into())
        .expect("rebuild csv");

    // Wide viewport fits all 6 columns -> both Prev and Next column buttons must be disabled.
    assert!(model.sync_viewport_width(1200.0));
    assert_eq!(model.visible_column_range(), 0..6);
    assert!(!model.can_shift_columns_prev());
    assert!(!model.can_shift_columns_next());

    // Narrow Split viewport (630px) pages to 3 columns -> Next enabled, Prev disabled.
    assert!(model.sync_viewport_width(630.0));
    assert_eq!(model.visible_column_range(), 0..3);
    assert!(!model.can_shift_columns_prev());
    assert!(model.can_shift_columns_next());

    model.shift_column_window(true);
    assert_eq!(model.visible_column_range(), 3..6);
    assert!(model.can_shift_columns_prev());
    assert!(!model.can_shift_columns_next());

    // Jumping to column 1 rewinds cleanly so column 1 is visible.
    assert!(model.ensure_column_visible(1));
    assert!(model.visible_column_range().contains(&1));
}

#[gpui::test]
fn csv_split_header_and_data_cells_stay_pixel_aligned_without_stray_border(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("sample.csv");
    std::fs::write(
        &path,
        "id,title,kind,status,score,notes\n1,Math,math,ready,98,ok\n2,Graph,json,beta,88,good\n",
    )
    .expect("write csv");

    let (view, visual_cx) = cx.add_window_view(|_window, cx| {
        let (doc, probe) =
            SharedSourceDocument::open_path(&path, FormatId::CSV, Default::default(), None)
                .expect("open csv");
        StructuredSurfaceView::new_from_shared(
            doc,
            probe,
            FormatId::CSV,
            Some(path.clone()),
            StructuredSurfaceConfig {
                initial_mode: StructuredViewMode::Split,
                split_ratio: 0.45,
                ..Default::default()
            },
            cx,
        )
    });

    visual_cx.simulate_resize(size(px(1200.0), px(720.0)));
    // Draw twice so bounds_probe measures Split right pane (~650px) and syncs column window.
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    // Verify column 0, 1, 2 header cells align pixel-for-pixel with row 0 data cells.
    const HEADER_SELECTORS: [&str; 3] =
        ["tabular-header-0", "tabular-header-1", "tabular-header-2"];
    const CELL_SELECTORS: [&str; 3] = ["tabular-cell-0-0", "tabular-cell-0-1", "tabular-cell-0-2"];
    for col in 0..3 {
        let header = visual_cx
            .debug_bounds(HEADER_SELECTORS[col])
            .expect("header bounds");
        let cell = visual_cx
            .debug_bounds(CELL_SELECTORS[col])
            .expect("cell bounds");
        assert!(
            (f32::from(header.origin.x) - f32::from(cell.origin.x)).abs() <= 0.5,
            "header col {col} X ({:?}) must match data cell X ({:?})",
            header.origin.x,
            cell.origin.x
        );
        assert!(
            (f32::from(header.size.width) - TABULAR_CELL_WIDTH).abs() <= 0.5
                && (f32::from(cell.size.width) - TABULAR_CELL_WIDTH).abs() <= 0.5,
            "header ({:?}) and data ({:?}) widths must remain fixed 160px",
            header.size.width,
            cell.size.width
        );
    }

    // Header strip width must match the single-source-of-truth HorizontalColumnSlice rendered width
    // (clipped to Split pane width for wide tables, never overflowing or drawing stray borders).
    let header_strip = visual_cx
        .debug_bounds("structured-tabular-header")
        .expect("header strip bounds");
    let expected_rendered_w = visual_cx.update(|_window, cx| {
        let tab = view.read(cx).tabular_state().expect("tabular");
        gmark_plugin_structured::tabular::compute_horizontal_slice(
            &tab.model,
            tab.measured_viewport_width(),
            16.0,
        )
        .rendered_grid_width_px
    });
    assert!(
        (f32::from(header_strip.size.width) - expected_rendered_w).abs() <= 1.0,
        "header width ({:?}) must match exact rendered grid width ({expected_rendered_w})",
        header_strip.size.width,
    );
}

#[gpui::test]
fn jsonl_rows_span_full_width_and_status_labels_are_human_readable(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let jsonl_path = dir.path().join("sample.jsonl");
    std::fs::write(&jsonl_path, "{\"a\":1}\n{\"b\":\"short\"}\n{\"c\":true}\n")
        .expect("write jsonl");

    let (view, visual_cx) = cx.add_window_view(|_window, cx| {
        let (doc, probe) = SharedSourceDocument::open_path(
            &jsonl_path,
            FormatId::JSON_LINES,
            Default::default(),
            None,
        )
        .expect("open jsonl");
        StructuredSurfaceView::new_from_shared(
            doc,
            probe,
            FormatId::JSON_LINES,
            Some(jsonl_path.clone()),
            StructuredSurfaceConfig::default(),
            cx,
        )
    });

    visual_cx.simulate_resize(size(px(900.0), px(600.0)));
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    // Redundant top mode switcher bar must NOT exist (mode switching lives exclusively in status bar).
    assert!(visual_cx.debug_bounds("structured-mode-bar").is_none());
    assert!(visual_cx.debug_bounds("structured-pill-source").is_none());

    let row0 = visual_cx
        .debug_bounds("jsonl-row-0")
        .expect("jsonl row 0 bounds");
    let row1 = visual_cx
        .debug_bounds("jsonl-row-1")
        .expect("jsonl row 1 bounds");
    assert!(
        f32::from(row0.size.width) >= 880.0
            && (f32::from(row0.size.width) - f32::from(row1.size.width)).abs() <= 1.0,
        "JSONL rows must stretch full width evenly without jagged shrinkage: row0={row0:?}, row1={row1:?}"
    );

    visual_cx.update(|_window, cx| {
        let status = view.read(cx).status_bar_contribution(cx);
        assert_eq!(
            status.language_label.as_ref().map(AsRef::as_ref),
            Some("JSONL")
        );
    });
}

#[gpui::test]
fn json_graph_auto_fits_when_switching_to_split_mode(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let json_path = dir.path().join("deep.json");
    std::fs::write(
        &json_path,
        "{\"root\":{\"branchA\":{\"leaf1\":1,\"leaf2\":2},\"branchB\":{\"views\":[{\"id\":\"v0\"},{\"id\":\"v1\"}]}}}\n",
    )
    .expect("write json");

    let (view, visual_cx) = cx.add_window_view(|_window, cx| {
        let (doc, probe) =
            SharedSourceDocument::open_path(&json_path, FormatId::JSON, Default::default(), None)
                .expect("open json");
        StructuredSurfaceView::new_from_shared(
            doc,
            probe,
            FormatId::JSON,
            Some(json_path.clone()),
            StructuredSurfaceConfig::default(),
            cx,
        )
    });

    visual_cx.simulate_resize(size(px(1200.0), px(720.0)));
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let wide_zoom =
        visual_cx.update(|_window, cx| view.read(cx).json_graph_state().expect("graph").zoom);

    // Switch into Split mode: right canvas shrinks to ~650px and must auto-fit camera cleanly.
    visual_cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.set_view_mode(StructuredViewMode::Split, cx);
        });
        let _ = window.draw(cx);
    });
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    visual_cx.update(|_window, cx| {
        let graph = view.read(cx).json_graph_state().expect("graph");
        assert!(graph.camera_fitted);
        assert!(
            graph.zoom < wide_zoom || graph.last_fitted_viewport.is_some_and(|(w, _)| w < 700.0),
            "entering Split must refit camera to the narrower Split canvas (wide={wide_zoom}, split={}, viewport={:?})",
            graph.zoom,
            graph.last_fitted_viewport
        );
    });
}

#[gpui::test]
fn structured_inspector_outline_jump_save_as_and_workspace_commands(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let json_path = dir.path().join("doc.json");
    let save_as_path = dir.path().join("doc_copy.json");
    let renamed_path = dir.path().join("doc_renamed.json");
    std::fs::write(
        &json_path,
        "{\n  \"meta\": {\"author\": \"kong\"},\n  \"items\": [1, 2, 3]\n}\n",
    )
    .expect("write json");

    let csv_path = dir.path().join("wide.csv");
    std::fs::write(&csv_path, "c1,c2,c3,c4,c5,c6\na,b,c,d,e,f\n").expect("write csv");

    let factory = StructuredPluginFactory::new(StructuredOpenOptions::default());
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);

    let (json_handle, csv_handle) = visual_cx.update(|_window, cx| {
        let j = factory
            .create_structured_handle(
                DocumentOpenRequest::for_path(
                    FormatId::JSON,
                    json_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open json");
        let c = factory
            .create_structured_handle(
                DocumentOpenRequest::for_path(
                    FormatId::CSV,
                    csv_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open csv");
        (j, c)
    });

    visual_cx.update(|window, cx| {
        // 1. ShowStructuredInspector toggles inspector panel cleanly.
        assert!(!json_handle.surface().read(cx).is_inspector_open());
        assert_eq!(
            json_handle.dispatch_command(DocumentCommand::ShowStructuredInspector, window, cx),
            CommandDispatchResult::Handled
        );
        assert!(json_handle.surface().read(cx).is_inspector_open());

        // 2. Outline jump via canonical outline:jump: and workspace:outline_jump:.
        let outline = json_handle.outline_contribution(cx);
        let second = outline.entries.get(1).expect("second outline node");
        assert_eq!(
            json_handle.dispatch_command(build_outline_jump_command(second), window, cx),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            json_handle
                .surface()
                .read(cx)
                .json_graph_state()
                .expect("graph")
                .selected_item
                .as_ref()
                .map(|id| id.as_str()),
            Some(second.id.as_ref())
        );

        // 3. CSV FocusStructuredColumns & workspace:outline_jump:col-4.
        assert_eq!(
            csv_handle.dispatch_command(DocumentCommand::FocusStructuredColumns, window, cx),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            csv_handle.dispatch_command(
                DocumentCommand::Custom("workspace:outline_jump:0:col-4".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            csv_handle
                .surface()
                .read(cx)
                .tabular_state()
                .expect("tabular")
                .selected_cell
                .map(|c| c.column),
            Some(4)
        );
        assert_eq!(
            csv_handle
                .status_bar_contribution(cx)
                .language_label
                .as_ref()
                .map(AsRef::as_ref),
            Some("CSV")
        );

        // 4. SaveAs, workspace rename, jump_line, and delete on Structured handle.
        assert_eq!(
            json_handle.dispatch_command(
                DocumentCommand::Custom(format!(
                    "document:save_as_path:{}",
                    save_as_path.display()
                )),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
    });
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        assert_eq!(
            json_handle.file_path(cx).as_deref(),
            Some(save_as_path.as_path())
        );
        assert!(save_as_path.exists());

        assert_eq!(
            json_handle.dispatch_command(
                build_path_renamed_command(&save_as_path, &renamed_path),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            json_handle.file_path(cx).as_deref(),
            Some(renamed_path.as_path())
        );

        assert_eq!(
            json_handle.dispatch_command(build_jump_line_command(3), window, cx),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            json_handle
                .surface()
                .read(cx)
                .source_surface()
                .read(cx)
                .cursor_line_and_column()
                .0,
            3
        );

        assert_eq!(
            json_handle.dispatch_command(build_path_deleted_command(&renamed_path), window, cx),
            CommandDispatchResult::Handled
        );
        assert!(json_handle.has_external_conflict(cx));
    });
}

#[gpui::test]
fn structured_plugin_bilingual_localization_has_zero_english_leak_in_zh_cn(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let csv_path = dir.path().join("data.csv");
    std::fs::write(&csv_path, "a,b\n1,2\n").expect("write csv");

    let factory = StructuredPluginFactory::new(StructuredOpenOptions::default());
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);

    visual_cx.update(|_window, cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        assert!(i18n::is_chinese(cx));
        assert_eq!(i18n::mode_source(cx).as_ref(), "源码");
        assert_eq!(i18n::mode_split(cx).as_ref(), "分屏");
        assert_eq!(i18n::tabular_filter_placeholder(cx).as_ref(), "筛选行…");
        assert_eq!(i18n::tabular_prev_cols(cx).as_ref(), "◀ 列");
        assert_eq!(i18n::tabular_next_cols(cx).as_ref(), "列 ▶");
        assert_eq!(i18n::json_graph_fit(cx).as_ref(), "适配视图");
        assert_eq!(i18n::json_graph_nodes_count(cx, 7).as_ref(), "7 个节点");
        assert_eq!(
            i18n::jsonl_validation_summary(cx, 4, 4, 0).as_ref(),
            "4 条记录 · 4 有效 · 0 无效"
        );
        assert_eq!(i18n::format_language_label(&FormatId::JSON_LINES), "JSONL");
        assert_eq!(i18n::format_language_label(&FormatId::CSV), "CSV");
        assert_eq!(i18n::format_language_label(&FormatId::TSV), "TSV");

        let csv_handle = factory
            .create_structured_handle(
                DocumentOpenRequest::for_path(
                    FormatId::CSV,
                    csv_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open csv");
        let status = csv_handle.status_bar_contribution(cx);
        assert_eq!(status.mode_label.as_deref(), Some("实时编辑"));
        assert_eq!(status.language_label.as_deref(), Some("CSV"));

        I18nManager::init_with_language_id(cx, "en-US");
        assert!(!i18n::is_chinese(cx));
        assert_eq!(i18n::mode_split(cx).as_ref(), "Split");
        assert_eq!(i18n::tabular_prev_cols(cx).as_ref(), "◀ Cols");
        assert_eq!(i18n::json_graph_fit(cx).as_ref(), "Fit");
        assert_eq!(
            csv_handle.status_bar_contribution(cx).mode_label.as_deref(),
            Some("Live")
        );
    });
}
