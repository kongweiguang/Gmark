// @author kongweiguang

//! Geometric invariant & rendered-bounds regression tests for JSON Graph cards and bezier edges.
//!
//! Covers:
//! 1. `gmark-docs/data/json/sample.json`-isomorphic nested JSON (`$`, `features`, `workspace`,
//!    `views`, `checks`, `[0]`, `[1]`): every edge's `from_y` stays inside its parent card body
//!    and aligns with the rendered child-container row; every edge's `to_y` stays inside its child
//!    card; every card's GPUI-rendered height matches `node.height * zoom`;
//! 2. Interleaved scalar fields and nested containers preserve source-order row anchoring;
//! 3. Empty containers (`{}`, `[]`), collapsed subtrees, and row-limit overflow (`+N more…`) keep
//!    layout and rendered card geometry strictly synchronized without orphan roots or dangling edges.

use crate::common;

use std::collections::{HashMap, HashSet};

use gmark_document_core::FormatId;
use gmark_plugin_source::SharedSourceDocument;
use gmark_plugin_structured::json_graph::{
    CARD_HEADER_HEIGHT, CARD_ROW_HEIGHT, CardRowKind, DEFAULT_ROW_LIMIT, GraphLayout, MIN_ZOOM,
    card_height_for_rows, graph_layout,
};
use gmark_plugin_structured::{StructuredSurfaceConfig, StructuredSurfaceView, StructuredViewMode};
use gpui::{TestAppContext, VisualTestContext, px, size};
use tempfile::TempDir;

use common::init_test_app;

/// Mirrors `gmark-docs/data/json/sample.json`: mixed scalars + nested children (`$`, `workspace`),
/// array-of-objects (`checks`), and leaf arrays (`features`, `views`).
const SAMPLE_JSON: &str = r#"{
  "name": "Gmark rendering fixtures",
  "version": 1,
  "enabled": true,
  "owner": null,
  "features": ["markdown", "math", "mermaid", "json", "csv"],
  "workspace": {
    "path": "gmark-docs",
    "theme": "obsidian",
    "views": ["live", "source", "split", "preview"]
  },
  "checks": [
    { "id": "markdown", "status": "done", "coverage": 0.92 },
    { "id": "structured-data", "status": "ready", "coverage": 1 }
  ]
}"#;

/// Verifies backend-agnostic geometric invariants on every positioned node and edge in `layout`.
fn assert_layout_geometry_invariants(layout: &GraphLayout) {
    assert!(
        !layout.nodes.is_empty(),
        "layout must contain visible nodes"
    );
    let node_by_index: HashMap<usize, _> =
        layout.nodes.iter().map(|node| (node.index, node)).collect();

    for node in &layout.nodes {
        let rows = layout.card_rows(node.index);
        assert!(
            !rows.is_empty(),
            "node {} must have at least one planned card row",
            node.index
        );
        assert!(
            (node.height - card_height_for_rows(rows.len())).abs() <= 0.01,
            "node {} height {} must equal card_height_for_rows({})",
            node.index,
            node.height,
            rows.len()
        );
        assert!(
            node.height >= CARD_HEADER_HEIGHT + CARD_ROW_HEIGHT,
            "node {} height {} must include header + at least one row",
            node.index,
            node.height
        );
    }

    for edge in &layout.edges {
        let parent = node_by_index
            .get(&edge.from_index)
            .unwrap_or_else(|| panic!("missing positioned parent node {}", edge.from_index));
        let child = node_by_index
            .get(&edge.to_index)
            .unwrap_or_else(|| panic!("missing positioned child node {}", edge.to_index));

        assert!(
            (edge.from_x - (parent.x + parent.width)).abs() <= 0.01,
            "edge {} from_x={} must sit on parent right border {}",
            edge.edge_index,
            edge.from_x,
            parent.x + parent.width
        );
        assert!(
            edge.from_y >= parent.y + CARD_HEADER_HEIGHT && edge.from_y <= parent.y + parent.height,
            "edge {} from_y={} must stay inside parent {} body [{}, {}]",
            edge.edge_index,
            edge.from_y,
            parent.index,
            parent.y + CARD_HEADER_HEIGHT,
            parent.y + parent.height
        );
        assert!(
            (edge.to_x - child.x).abs() <= 0.01,
            "edge {} to_x={} must sit on child left border {}",
            edge.edge_index,
            edge.to_x,
            child.x
        );
        assert!(
            edge.to_y >= child.y && edge.to_y <= child.y + child.height,
            "edge {} to_y={} must stay inside child {} vertical span [{}, {}]",
            edge.edge_index,
            edge.to_y,
            child.index,
            child.y,
            child.y + child.height
        );
    }
}

/// Static debug selectors for positioned JSON Graph cards in tests (zero leaks).
const CARD_SELECTORS: [&str; 10] = [
    "json-node-card-0",
    "json-node-card-1",
    "json-node-card-2",
    "json-node-card-3",
    "json-node-card-4",
    "json-node-card-5",
    "json-node-card-6",
    "json-node-card-7",
    "json-node-card-8",
    "json-node-card-9",
];

/// Static debug selectors for child-container rows in tests (zero leaks).
const CHILD_ROW_SELECTORS: [&str; 10] = [
    "json-child-row-0",
    "json-child-row-1",
    "json-child-row-2",
    "json-child-row-3",
    "json-child-row-4",
    "json-child-row-5",
    "json-child-row-6",
    "json-child-row-7",
    "json-child-row-8",
    "json-child-row-9",
];

/// Opens a `StructuredSurfaceView` in `Structure` mode inside a 1280x800 GPUI test window and
/// draws two frames so `canvas_bounds` and camera fitting settle cleanly.
fn mount_json_graph_view<'a>(
    cx: &'a mut TestAppContext,
    filename: &str,
    content: &str,
) -> (
    TempDir,
    gpui::Entity<StructuredSurfaceView>,
    &'a mut VisualTestContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join(filename);
    std::fs::write(&path, content).expect("write json fixture");

    let (view, visual_cx) = cx.add_window_view(|_window, cx| {
        let (doc, probe) =
            SharedSourceDocument::open_path(&path, FormatId::JSON, Default::default(), None)
                .expect("open shared json document");
        StructuredSurfaceView::new_from_shared(
            doc,
            probe,
            FormatId::JSON,
            Some(path.clone()),
            StructuredSurfaceConfig {
                initial_mode: StructuredViewMode::Live,
                ..Default::default()
            },
            cx,
        )
    });

    visual_cx.simulate_resize(size(px(1280.0), px(800.0)));
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    (dir, view, visual_cx)
}

fn cached_layout(
    view: &gpui::Entity<StructuredSurfaceView>,
    cx: &gpui::App,
) -> std::sync::Arc<GraphLayout> {
    view.read(cx)
        .json_graph_state()
        .expect("json graph state")
        .layout_cache
        .as_ref()
        .expect("layout must be cached after draw")
        .layout
        .clone()
}

/// Asserts that GPUI-rendered card bounds and child-row bounds match the laid-out `GraphLayout`
/// geometry and that every bezier edge endpoint anchors inside its rendered parent/child cards.
fn assert_rendered_cards_and_edges_match_layout(
    view: &gpui::Entity<StructuredSurfaceView>,
    visual_cx: &mut VisualTestContext,
) {
    let (layout, camera_x, camera_y, zoom, canvas_origin_x, canvas_origin_y) =
        visual_cx.update(|_window, cx| {
            let graph = view.read(cx).json_graph_state().expect("json graph state");
            let layout = cached_layout(view, cx);
            let canvas_bounds = graph
                .canvas_bounds
                .lock()
                .expect("canvas_bounds lock")
                .expect("canvas_bounds captured on draw");
            (
                layout,
                graph.camera_x,
                graph.camera_y,
                graph.zoom,
                f32::from(canvas_bounds.origin.x),
                f32::from(canvas_bounds.origin.y),
            )
        });

    assert_layout_geometry_invariants(&layout);

    for node in &layout.nodes {
        let selector = CARD_SELECTORS[node.index];
        let bounds = visual_cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("expected rendered card bounds for {selector}"));
        let expected_h = node.height * zoom;
        let expected_w = node.width * zoom;
        let actual_h = f32::from(bounds.size.height);
        let actual_w = f32::from(bounds.size.width);
        assert!(
            (actual_h - expected_h).abs() <= 1.0,
            "{selector} rendered height {actual_h} must match layout height {expected_h}"
        );
        assert!(
            (actual_w - expected_w).abs() <= 1.0,
            "{selector} rendered width {actual_w} must match layout width {expected_w}"
        );
    }

    for edge in &layout.edges {
        let parent_selector = CARD_SELECTORS[edge.from_index];
        let child_selector = CARD_SELECTORS[edge.to_index];
        let row_selector = CHILD_ROW_SELECTORS[edge.edge_index];

        let parent_bounds = visual_cx
            .debug_bounds(parent_selector)
            .unwrap_or_else(|| panic!("missing rendered parent card {parent_selector}"));
        let child_bounds = visual_cx
            .debug_bounds(child_selector)
            .unwrap_or_else(|| panic!("missing rendered child card {child_selector}"));
        let row_bounds = visual_cx
            .debug_bounds(row_selector)
            .unwrap_or_else(|| panic!("missing rendered child row {row_selector}"));

        let screen_from_x = canvas_origin_x + camera_x + edge.from_x * zoom;
        let screen_from_y = canvas_origin_y + camera_y + edge.from_y * zoom;
        let screen_to_x = canvas_origin_x + camera_x + edge.to_x * zoom;
        let screen_to_y = canvas_origin_y + camera_y + edge.to_y * zoom;

        let parent_body_top = f32::from(parent_bounds.origin.y) + CARD_HEADER_HEIGHT * zoom;
        let parent_bottom = f32::from(parent_bounds.bottom());
        assert!(
            screen_from_y >= parent_body_top && screen_from_y <= parent_bottom,
            "edge {} screen_from_y={screen_from_y} must stay inside rendered {parent_selector} body [{parent_body_top}, {parent_bottom}]",
            edge.edge_index
        );
        assert!(
            (screen_from_x - f32::from(parent_bounds.right())).abs() <= 1.5,
            "edge {} screen_from_x={screen_from_x} must anchor on {parent_selector} right edge {}",
            edge.edge_index,
            f32::from(parent_bounds.right())
        );

        let row_top = f32::from(row_bounds.origin.y);
        let row_bottom = f32::from(row_bounds.bottom());
        let row_center = (row_top + row_bottom) * 0.5;
        assert!(
            screen_from_y >= row_top && screen_from_y <= row_bottom,
            "edge {} screen_from_y={screen_from_y} must land inside rendered {row_selector} [{row_top}, {row_bottom}]",
            edge.edge_index
        );
        assert!(
            (screen_from_y - row_center).abs() <= 2.0,
            "edge {} screen_from_y={screen_from_y} must align near {row_selector} center {row_center}",
            edge.edge_index
        );

        let child_top = f32::from(child_bounds.origin.y);
        let child_bottom = f32::from(child_bounds.bottom());
        assert!(
            screen_to_y >= child_top && screen_to_y <= child_bottom,
            "edge {} screen_to_y={screen_to_y} must land inside rendered {child_selector} [{child_top}, {child_bottom}]",
            edge.edge_index
        );
        assert!(
            (screen_to_x - f32::from(child_bounds.origin.x)).abs() <= 1.5,
            "edge {} screen_to_x={screen_to_x} must anchor on {child_selector} left edge {}",
            edge.edge_index,
            f32::from(child_bounds.origin.x)
        );
    }
}

#[gpui::test]
fn sample_json_cards_and_outgoing_edges_stay_strictly_anchored(cx: &mut TestAppContext) {
    let (_dir, view, visual_cx) = mount_json_graph_view(cx, "sample.json", SAMPLE_JSON);

    let (node_count, edge_count) = visual_cx.update(|_window, cx| {
        let graph = view.read(cx).json_graph_state().expect("graph");
        let layout = graph.layout_cache.as_ref().expect("layout").layout.clone();
        // Verify exact row counts for `$`, `workspace`, and `checks` (the three parent nodes).
        let by_label: HashMap<&str, usize> = graph
            .nodes()
            .iter()
            .enumerate()
            .map(|(idx, node)| (node.label.as_ref(), idx))
            .collect();
        let root_rows = layout.card_rows(by_label["$"]);
        assert_eq!(
            root_rows.len(),
            7,
            "`$` must render 4 scalar + 3 child rows"
        );
        assert!(matches!(root_rows[4], CardRowKind::ChildEdge(_)));
        assert!(matches!(root_rows[5], CardRowKind::ChildEdge(_)));
        assert!(matches!(root_rows[6], CardRowKind::ChildEdge(_)));

        let workspace_rows = layout.card_rows(by_label["workspace"]);
        assert_eq!(
            workspace_rows.len(),
            3,
            "`workspace` must render 2 scalar + 1 child row"
        );
        assert!(matches!(workspace_rows[2], CardRowKind::ChildEdge(_)));

        let checks_rows = layout.card_rows(by_label["checks"]);
        assert_eq!(checks_rows.len(), 2, "`checks` must render 2 child rows");
        assert!(matches!(checks_rows[0], CardRowKind::ChildEdge(_)));
        assert!(matches!(checks_rows[1], CardRowKind::ChildEdge(_)));

        (layout.nodes.len(), layout.edges.len())
    });
    assert_eq!(node_count, 7, "sample.json must project 7 container nodes");
    assert_eq!(edge_count, 6, "sample.json must project 6 container edges");

    assert_rendered_cards_and_edges_match_layout(&view, visual_cx);

    // Re-verify rendered alignment in Split mode (non-zero canvas X origin) after fit-to-viewport.
    visual_cx.update(|window, cx| {
        view.update(cx, |surface, cx| {
            surface.set_view_mode(StructuredViewMode::Split, cx);
        });
        let _ = window.draw(cx);
        view.update(cx, |surface, cx| {
            surface.json_graph_fit(MIN_ZOOM, cx);
        });
        let _ = window.draw(cx);
    });
    assert_rendered_cards_and_edges_match_layout(&view, visual_cx);
}

#[gpui::test]
fn interleaved_scalars_and_empty_containers_keep_exact_card_and_edge_geometry(
    cx: &mut TestAppContext,
) {
    let fixture = r#"{
  "first": "alpha",
  "nested_obj": { "k": 1 },
  "middle": 42,
  "empty_obj": {},
  "nested_arr": ["a", "b"],
  "empty_arr": [],
  "last": false
}"#;
    let (_dir, view, visual_cx) = mount_json_graph_view(cx, "interleaved.json", fixture);
    assert_rendered_cards_and_edges_match_layout(&view, visual_cx);
}

#[gpui::test]
fn overflow_row_limit_and_collapse_preserve_geometry_without_orphan_roots(cx: &mut TestAppContext) {
    let mut entries = Vec::new();
    for index in 0..(DEFAULT_ROW_LIMIT + 4) {
        if index % 3 == 0 {
            entries.push(format!("\"child_{index}\": {{ \"v\": {index} }}"));
        } else {
            entries.push(format!("\"scalar_{index}\": {index}"));
        }
    }
    let fixture = format!("{{\n  {}\n}}\n", entries.join(",\n  "));
    let (_dir, view, visual_cx) = mount_json_graph_view(cx, "overflow.json", &fixture);

    // Before expanding "+N more…": hidden children beyond DEFAULT_ROW_LIMIT must not become orphan
    // roots, and all visible edges/cards must satisfy rendered-bounds invariants.
    let (root_id, initial_nodes, initial_edges) = visual_cx.update(|_window, cx| {
        let graph = view.read(cx).json_graph_state().expect("graph");
        let layout = graph.layout_cache.as_ref().expect("layout").layout.clone();
        let root_count = layout
            .parent_by_node
            .iter()
            .filter(|parent| parent.is_none())
            .count();
        assert_eq!(
            root_count, 1,
            "hidden children beyond row limit must not detach into orphan roots"
        );
        (
            graph.nodes()[0].id.clone(),
            layout.nodes.len(),
            layout.edges.len(),
        )
    });
    assert_eq!(
        initial_nodes,
        initial_edges + 1,
        "every visible non-root node must be attached by an edge"
    );
    assert_rendered_cards_and_edges_match_layout(&view, visual_cx);

    // Expand rows: previously hidden child containers appear and remain strictly anchored.
    visual_cx.update(|window, cx| {
        view.update(cx, |surface, cx| {
            surface.expand_json_graph_rows(&root_id, cx)
        });
        let _ = window.draw(cx);
    });
    let expanded_edges = visual_cx.update(|_, cx| cached_layout(&view, cx).edges.len());
    assert!(
        expanded_edges > initial_edges,
        "expanding rows must reveal additional child container edges"
    );
    assert_rendered_cards_and_edges_match_layout(&view, visual_cx);

    // Collapse root: child cards & edges hide cleanly while root keeps exact layout height.
    visual_cx.update(|window, cx| {
        view.update(cx, |surface, cx| {
            surface.toggle_json_graph_collapse(root_id.as_str(), cx);
        });
        let _ = window.draw(cx);
    });
    let (collapsed_nodes, collapsed_edges) = visual_cx.update(|_, cx| {
        let layout = cached_layout(&view, cx);
        (layout.nodes.len(), layout.edges.len())
    });
    assert_eq!((collapsed_nodes, collapsed_edges), (1, 0));
    assert_rendered_cards_and_edges_match_layout(&view, visual_cx);
}

#[test]
fn pure_layout_is_deterministic_and_preserves_sample_json_invariants() {
    let snapshot = common::MemorySnapshot::new(SAMPLE_JSON, 1);
    let provider = gmark_plugin_structured::JsonGraphProjectionProvider::new(Default::default());
    let request = gmark_document_core::DerivedProjectionRequest {
        document_epoch: 1,
        revision: 1,
        generation: 1,
        root: None,
        item_limit: 1_500,
    };
    struct NeverCancelled;
    impl gmark_document_core::ProjectionCancellation for NeverCancelled {
        fn is_cancelled(&self) -> bool {
            false
        }
    }
    let raw = gmark_document_core::DerivedProjectionProvider::build(
        &provider,
        &snapshot,
        &request,
        &NeverCancelled,
    )
    .expect("project sample.json");
    let typed = raw
        .as_any()
        .downcast_ref::<gmark_plugin_structured::json_graph_model::JsonGraphSnapshot>()
        .expect("JsonGraphSnapshot");
    let first = graph_layout(typed.projection(), &HashSet::new(), &HashMap::new());
    let second = graph_layout(typed.projection(), &HashSet::new(), &HashMap::new());
    assert_eq!(first, second);
    assert_eq!(first.nodes.len(), 7);
    assert_eq!(first.edges.len(), 6);
    assert_layout_geometry_invariants(&first);
}
