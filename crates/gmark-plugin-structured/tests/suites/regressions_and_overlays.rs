// @author kongweiguang

//! Regression tests covering:
//! 1. `WorkspaceSessionStore` v10 persistence & normalization round-trip for `Structure`/`Split`,
//!    `split_ratio`, and `table_layout`;
//! 2. `fork_view` sibling auto-synchronization when Pane A edits in `Source` and Pane B is in
//!    `Structure` mode (`cx.observe` rebuild);
//! 3. `1024x720` real window `window.draw` + `debug_bounds` verification that JSON Graph right-click
//!    context menus and edit modals escape Split `overflow_hidden` and stay inside the viewport.

use crate::common;

use gmark_application::OpenEntryPoint;
use gmark_config::{AppDirs, WorkspaceSession, WorkspaceSessionStore, WorkspaceSessionTab};
use gmark_document_core::FormatId;
use gmark_plugin_structured::{StructuredOpenOptions, StructuredPluginFactory, StructuredViewMode};
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, PaneItemHandle as _,
};
use gpui::{TestAppContext, px, size};
use tempfile::TempDir;
use uuid::Uuid;

use common::init_test_app;

#[gpui::test]
fn workspace_session_v10_round_trips_structure_split_ratio_and_table_layout(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let state_root = dir.path().join("app-state");
    let json_path = dir.path().join("settings.json");
    let csv_path = dir.path().join("metrics.csv");
    std::fs::write(&json_path, "{\"mode\":\"live\",\"count\":3}\n").expect("write json");
    std::fs::write(&csv_path, "name,value\nbeta,20\nalpha,10\n").expect("write csv");

    let factory = StructuredPluginFactory::new(StructuredOpenOptions::default());
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);

    let (json_state, csv_state) = visual_cx.update(|_window, cx| {
        let json_handle = factory
            .create_structured_handle(
                DocumentOpenRequest::for_path(
                    FormatId::JSON,
                    json_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open json");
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

        // Keep JSON in Live mode (`"live"` in v10) and switch CSV to Split with sort + ratio.
        csv_handle.surface().update(cx, |view, cx| {
            view.tabular_toggle_sort(1, cx);
            view.set_view_mode(StructuredViewMode::Split, cx);
            view.set_split_ratio(0.64, cx);
        });
        (
            json_handle.serialize_view_state(cx),
            csv_handle.serialize_view_state(cx),
        )
    });

    assert_eq!(json_state.view_mode.as_deref(), Some("live"));
    assert_eq!(csv_state.view_mode.as_deref(), Some("split"));

    // Persist through real WorkspaceSessionStore v10 normalization & read back from disk.
    let store = WorkspaceSessionStore::new(AppDirs::from_ui_check_root(&state_root));
    let mut session = WorkspaceSession::single_pane(Uuid::new_v4(), Some(dir.path().to_path_buf()));
    let mut json_tab = WorkspaceSessionTab::new(json_path.clone(), false);
    json_tab.state = json_state;
    let mut csv_tab = WorkspaceSessionTab::new(csv_path.clone(), false);
    csv_tab.state = csv_state;
    let active_id = csv_tab.id;
    let pane = session.focused_mut().expect("focused pane");
    pane.tabs.push(json_tab);
    pane.tabs.push(csv_tab);
    pane.active_tab = Some(active_id);

    store.upsert(&session).expect("upsert v10 session");
    let loaded = store.read().expect("read v10 session");
    assert_eq!(loaded.len(), 1);
    let loaded_pane = loaded[0].focused().expect("loaded pane");
    assert_eq!(loaded_pane.tabs.len(), 2);

    let restored_json_state = loaded_pane.tabs[0].state.clone();
    let restored_csv_state = loaded_pane.tabs[1].state.clone();
    assert_eq!(
        restored_json_state.view_mode.as_deref(),
        Some("live"),
        "v10 normalization must preserve Live view_mode instead of dropping it to None"
    );
    assert_eq!(restored_csv_state.view_mode.as_deref(), Some("split"));
    assert!((restored_csv_state.split_ratio.unwrap_or_default() - 0.64).abs() < 0.001);
    assert!(restored_csv_state.table_layout.is_some());

    // Restore both handles via DocumentOpenRequest::view_state and verify identical runtime state.
    visual_cx.update(|_window, cx| {
        let mut json_req = DocumentOpenRequest::for_path(
            FormatId::JSON,
            json_path.clone(),
            OpenEntryPoint::WorkspaceTree,
        );
        json_req.view_state = Some(restored_json_state);
        let restored_json = factory
            .create_structured_handle(json_req, cx)
            .expect("restore json");
        assert_eq!(
            restored_json.surface().read(cx).view_mode(),
            StructuredViewMode::Live
        );

        let mut csv_req = DocumentOpenRequest::for_path(
            FormatId::CSV,
            csv_path.clone(),
            OpenEntryPoint::WorkspaceTree,
        );
        csv_req.view_state = Some(restored_csv_state);
        let restored_csv = factory
            .create_structured_handle(csv_req, cx)
            .expect("restore csv");
        let csv_view = restored_csv.surface().read(cx);
        assert_eq!(csv_view.view_mode(), StructuredViewMode::Split);
        assert!((csv_view.split_ratio() - 0.64).abs() < 0.001);
        assert!(
            csv_view
                .tabular_state()
                .expect("tabular")
                .model
                .sort
                .is_some()
        );
    });
}

#[gpui::test]
fn forked_structure_pane_auto_syncs_when_sibling_edits_shared_source(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let json_path = dir.path().join("shared.json");
    std::fs::write(&json_path, "{\"status\":\"initial\",\"version\":1}\n").expect("write json");

    let factory = StructuredPluginFactory::new(StructuredOpenOptions::default());
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);

    let (pane_a, pane_b) = visual_cx.update(|window, cx| {
        let pane_a = factory
            .create_structured_handle(
                DocumentOpenRequest::for_path(
                    FormatId::JSON,
                    json_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open pane_a");
        let pane_b_any = pane_a.fork_view(window, cx).expect("fork pane_b");
        assert_eq!(
            pane_a.dispatch_command(DocumentCommand::SetViewMode("source".into()), window, cx),
            CommandDispatchResult::Handled
        );
        (pane_a, pane_b_any)
    });

    // Extract pane_b's concrete surface via downcasting AnyView so we can inspect its Structure projection.
    let pane_b_surface = pane_b
        .view()
        .downcast::<gmark_plugin_structured::StructuredSurfaceView>()
        .expect("downcast StructuredSurfaceView");

    visual_cx.update(|_window, cx| {
        assert_eq!(
            pane_b_surface.read(cx).view_mode(),
            StructuredViewMode::Live
        );
        // Edit the shared document from pane_a (in Source mode).
        let doc_a = pane_a
            .surface()
            .read(cx)
            .source_surface()
            .read(cx)
            .document()
            .clone();
        let len = doc_a.len();
        doc_a
            .replace_range(
                0..len,
                "{\"status\":\"updated-by-sibling\",\"version\":2}\n",
            )
            .expect("sibling source edit");

        // Trigger pane_b's embedded source surface sync (identical to its background event poller).
        let pane_b_src = pane_b_surface.read(cx).source_surface().clone();
        pane_b_src.update(cx, |src, cx| src.sync_from_shared_document(cx));
    });

    // Advance past the 120ms debounce timer and drain the background executor so the
    // off-UI-thread projection rebuild completes and applies cleanly.
    visual_cx
        .background_executor
        .advance_clock(std::time::Duration::from_millis(150));
    visual_cx.run_until_parked();

    // Without ever mounting pane_b's source_surface or manually rebuilding, cx.observe must have
    // rebuilt pane_b's Structure JSON Graph projection automatically on the background executor.
    visual_cx.update(|_window, cx| {
        let graph = pane_b_surface
            .read(cx)
            .json_graph_state()
            .expect("json graph state");
        let status_field = graph
            .nodes()
            .iter()
            .flat_map(|n| n.fields.iter())
            .find(|f| f.label.as_ref() == "status")
            .expect("status field");
        assert!(
            status_field.display_value.contains("updated-by-sibling"),
            "expected auto-synced value, got {}",
            status_field.display_value
        );
    });
}

#[gpui::test]
fn source_mode_skips_projection_parse_and_rebuilds_lazily_on_mode_switch(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let json_path = dir.path().join("lazy.json");
    std::fs::write(&json_path, "{\"step\":\"initial\"}\n").expect("write json");

    let factory = StructuredPluginFactory::new(StructuredOpenOptions::default());
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);

    let handle = visual_cx.update(|window, cx| {
        let h = factory
            .create_structured_handle(
                DocumentOpenRequest::for_path(
                    FormatId::JSON,
                    json_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open json");
        assert_eq!(
            h.dispatch_command(DocumentCommand::SetViewMode("source".into()), window, cx),
            CommandDispatchResult::Handled
        );
        h
    });
    let surface = handle.surface().clone();

    let initial_rev = visual_cx.update(|_w, cx| {
        let s = surface.read(cx);
        assert_eq!(s.view_mode(), StructuredViewMode::Source);
        s.source_surface().read(cx).document().revision()
    });

    visual_cx.update(|_w, cx| {
        let src = surface.read(cx).source_surface().clone();
        let len = src.read(cx).document().len();
        src.update(cx, |s, cx| {
            assert!(s.replace_document_range(0..len, "{\"step\":\"edited-in-source\"}\n", cx));
        });
    });

    // Even after advancing the clock, Source mode must NOT have re-parsed the projection.
    visual_cx
        .background_executor
        .advance_clock(std::time::Duration::from_millis(300));
    visual_cx.run_until_parked();

    visual_cx.update(|_w, cx| {
        let s = surface.read(cx);
        let graph = s.json_graph_state().expect("graph");
        let step_val = graph
            .nodes()
            .iter()
            .flat_map(|n| n.fields.iter())
            .find(|f| f.label.as_ref() == "step")
            .expect("step field")
            .display_value
            .clone();
        assert_eq!(step_val.as_ref(), "initial");
        assert!(s.source_surface().read(cx).document().revision() > initial_rev);
    });

    // Switching back to Live mode lazily rebuilds the projection with the edited content.
    visual_cx.update(|_w, cx| {
        surface.update(cx, |s, cx| s.set_view_mode(StructuredViewMode::Live, cx));
        let graph = surface.read(cx).json_graph_state().expect("graph");
        let step_val = graph
            .nodes()
            .iter()
            .flat_map(|n| n.fields.iter())
            .find(|f| f.label.as_ref() == "step")
            .expect("step field")
            .display_value
            .clone();
        assert_eq!(step_val.as_ref(), "edited-in-source");
    });
}

#[gpui::test]
fn split_mode_json_context_menu_and_edit_modal_stay_within_viewport_bounds(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let json_path = dir.path().join("split_overlay.json");
    std::fs::write(
        &json_path,
        "{\"service\":\"gmark\",\"replicas\":3,\"region\":\"ap-east\"}\n",
    )
    .expect("write json");

    let (root_view, visual_cx) = cx.add_window_view(|_window, cx| {
        let (doc, probe) = gmark_plugin_source::SharedSourceDocument::open_path(
            &json_path,
            FormatId::JSON,
            Default::default(),
            None,
        )
        .expect("open shared doc");
        gmark_plugin_structured::StructuredSurfaceView::new_from_shared(
            doc,
            probe,
            FormatId::JSON,
            Some(json_path.clone()),
            gmark_plugin_structured::StructuredSurfaceConfig {
                initial_mode: StructuredViewMode::Split,
                split_ratio: 0.60,
                ..Default::default()
            },
            cx,
        )
    });

    visual_cx.simulate_resize(size(px(1024.0), px(720.0)));
    let target_item_id = visual_cx.update(|window, cx| {
        let id = root_view
            .read(cx)
            .json_graph_state()
            .expect("graph")
            .nodes()[0]
            .fields[0]
            .id
            .clone();
        // 1. Mid-right Split pane click at window coords (760, 240): must align with window coords,
        // not double-offset by the right pane origin (~620px).
        root_view.update(cx, |view, cx| {
            view.open_json_context_menu(id.clone(), 760.0, 240.0, cx);
        });
        let _ = window.draw(cx);
        id
    });

    let aligned_bounds = visual_cx
        .debug_bounds("structured-json-context-menu")
        .expect("aligned context menu bounds");
    assert!(
        (f32::from(aligned_bounds.origin.x) - 760.0).abs() <= 4.0
            && (f32::from(aligned_bounds.origin.y) - 240.0).abs() <= 4.0,
        "context menu must align to window coordinates without double-offsetting Split origin: {aligned_bounds:?}"
    );

    // 2. Near bottom-right corner click (960, 680): must snap inside 1024x720 viewport with margin.
    visual_cx.update(|window, cx| {
        root_view.update(cx, |view, cx| {
            view.open_json_context_menu(target_item_id.clone(), 960.0, 680.0, cx);
        });
        let _ = window.draw(cx);
    });

    let menu_bounds = visual_cx
        .debug_bounds("structured-json-context-menu")
        .expect("context menu bounds must exist in deferred overlay");
    assert!(
        f32::from(menu_bounds.origin.x) >= 0.0
            && f32::from(menu_bounds.right()) <= 1024.0
            && f32::from(menu_bounds.origin.y) >= 0.0
            && f32::from(menu_bounds.bottom()) <= 720.0,
        "context menu must stay fully inside 1024x720 viewport, got {menu_bounds:?}"
    );
    assert!(
        f32::from(menu_bounds.size.width) >= 170.0,
        "context menu must not be clipped horizontally, got {menu_bounds:?}"
    );

    // Open JSON edit modal from narrow right Split pane (40% of 1024px ≈ 409px < 460px panel).
    visual_cx.update(|window, cx| {
        root_view.update(cx, |view, cx| {
            assert!(view.begin_json_graph_edit_for(&target_item_id, Some(window), cx));
        });
        let _ = window.draw(cx);
    });

    let panel_bounds = visual_cx
        .debug_bounds("structured-json-edit-panel")
        .expect("edit modal panel bounds must exist");
    let save_bounds = visual_cx
        .debug_bounds("structured-json-edit-save")
        .expect("edit modal Apply button bounds must exist");
    let cancel_bounds = visual_cx
        .debug_bounds("structured-json-edit-cancel")
        .expect("edit modal Cancel button bounds must exist");

    assert!(
        f32::from(panel_bounds.size.width) >= 450.0,
        "edit modal must render full 460px width via deferred full-viewport overlay, not clipped by narrow Split pane: {panel_bounds:?}"
    );
    assert!(
        f32::from(panel_bounds.origin.x) >= 0.0
            && f32::from(panel_bounds.right()) <= 1024.0
            && f32::from(panel_bounds.origin.y) >= 0.0
            && f32::from(panel_bounds.bottom()) <= 720.0,
        "edit modal must be centered inside 1024x720 viewport: {panel_bounds:?}"
    );
    assert!(
        f32::from(save_bounds.right()) <= 1024.0 && f32::from(cancel_bounds.origin.x) >= 0.0,
        "Apply and Cancel buttons must remain fully visible inside viewport"
    );
}
