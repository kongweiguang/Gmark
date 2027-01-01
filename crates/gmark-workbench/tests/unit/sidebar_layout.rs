// @author kongweiguang

#[path = "sidebar_layout/split_ratio.rs"]
mod split_ratio;

use super::*;
use crate::pane_tree::{PaneId, PaneNode, SplitAxis};
use crate::workbench::layout::resolve_workbench_layout;

/// Build a tree of `count` leaves chain-split along the same axis, used to verify minimum-size recursion.
fn pane_chain(count: usize, axis: SplitAxis) -> PaneNode {
    if count <= 1 {
        return PaneNode::Leaf(PaneId::new());
    }
    PaneNode::Split {
        axis,
        ratio: 0.5,
        first: Box::new(PaneNode::Leaf(PaneId::new())),
        second: Box::new(pane_chain(count - 1, axis)),
    }
}

fn leaf() -> PaneNode {
    PaneNode::Leaf(PaneId::new())
}

fn layout_at(width: f32, ws_open: bool, doc_open: bool) -> ResponsiveWorkbenchLayout {
    resolve_workbench_layout(width, ws_open, doc_open, false, false)
}

#[test]
fn shared_constants_are_single_source_of_truth() {
    assert_eq!(WORKSPACE_SIDEBAR_DEFAULT_WIDTH, 256.0);
    assert_eq!(DOCUMENT_SIDEBAR_DEFAULT_WIDTH, 248.0);
    assert_eq!(DOCUMENT_SIDEBAR_MIN_WIDTH, 160.0);
    assert_eq!(SINGLE_EDITOR_MIN_WIDTH, 400.0);
    assert_eq!(PANE_LEAF_MIN_WIDTH, 200.0);
    assert_eq!(PANE_LEAF_MIN_HEIGHT, 120.0);
    assert_eq!(COMPACT_DRAWER_SCRIM_MARGIN, 48.0);
}

#[test]
fn normalize_preferred_width_handles_invalid_and_storage_bounds() {
    assert_eq!(normalize_preferred_width(f32::NAN, 200.0, 256.0), 256.0);
    assert_eq!(
        normalize_preferred_width(f32::INFINITY, 200.0, 256.0),
        256.0
    );
    assert_eq!(
        normalize_preferred_width(f32::NEG_INFINITY, 200.0, 256.0),
        256.0
    );
    assert_eq!(normalize_preferred_width(0.0, 200.0, 256.0), 256.0);
    assert_eq!(normalize_preferred_width(-10.0, 200.0, 256.0), 256.0);
    assert_eq!(normalize_preferred_width(50.0, 200.0, 256.0), 200.0);
    assert_eq!(normalize_preferred_width(900.0, 200.0, 256.0), 900.0);
    assert_eq!(normalize_preferred_width(999_999.0, 200.0, 256.0), 32_768.0);
}

#[test]
fn pane_tree_min_geometry_covers_nested_horizontal_and_vertical_splits() {
    assert_eq!(pane_tree_min_width(&leaf()), PANE_LEAF_MIN_WIDTH);
    assert_eq!(pane_tree_min_height(&leaf()), PANE_LEAF_MIN_HEIGHT);

    for panes in [1usize, 2, 3, 4, 8] {
        let horizontal = pane_chain(panes, SplitAxis::Horizontal);
        let expected_width = panes as f32 * PANE_LEAF_MIN_WIDTH + (panes.saturating_sub(1)) as f32;
        assert_eq!(pane_tree_min_width(&horizontal), expected_width);
        assert_eq!(pane_tree_min_height(&horizontal), PANE_LEAF_MIN_HEIGHT);

        let vertical = pane_chain(panes, SplitAxis::Vertical);
        assert_eq!(pane_tree_min_width(&vertical), PANE_LEAF_MIN_WIDTH);
        let expected_height =
            panes as f32 * PANE_LEAF_MIN_HEIGHT + (panes.saturating_sub(1)) as f32;
        assert_eq!(pane_tree_min_height(&vertical), expected_height);
    }

    let nested = PaneNode::Split {
        axis: SplitAxis::Horizontal,
        ratio: 0.5,
        first: Box::new(leaf()),
        second: Box::new(PaneNode::Split {
            axis: SplitAxis::Vertical,
            ratio: 0.5,
            first: Box::new(leaf()),
            second: Box::new(leaf()),
        }),
    };
    assert_eq!(pane_tree_min_width(&nested), 401.0);
    assert_eq!(pane_tree_min_height(&nested), 241.0);
}

#[test]
fn allocate_two_widths_matches_specified_examples_and_is_order_independent() {
    let min_ws = WORKSPACE_SIDEBAR_MIN_WIDTH;
    let min_doc = DOCUMENT_SIDEBAR_MIN_WIDTH;
    assert_eq!(
        allocate_two_widths(700.0, min_ws, true, 248.0, min_doc, true, 600.0),
        (352.0, 248.0)
    );
    assert_eq!(
        allocate_two_widths(248.0, min_doc, true, 700.0, min_ws, true, 600.0),
        (248.0, 352.0)
    );
    assert_eq!(
        allocate_two_widths(700.0, min_ws, true, 600.0, min_doc, true, 600.0),
        (300.0, 300.0)
    );
    assert_eq!(
        allocate_two_widths(700.0, min_ws, true, 600.0, min_doc, true, 500.0),
        (250.0, 250.0)
    );
    assert_eq!(
        allocate_two_widths(650.0, min_doc, true, 700.0, min_ws, true, 500.0),
        (250.0, 250.0)
    );
}

#[test]
fn allocate_two_widths_handles_inactive_single_and_min_compression() {
    let min_a = 200.0;
    let min_b = 160.0;
    assert_eq!(
        allocate_two_widths(700.0, min_a, false, 650.0, min_b, false, 500.0),
        (0.0, 0.0)
    );
    assert_eq!(
        allocate_two_widths(700.0, min_a, true, 650.0, min_b, false, 500.0),
        (500.0, 0.0)
    );
    assert_eq!(
        allocate_two_widths(700.0, min_a, false, 650.0, min_b, true, 500.0),
        (0.0, 500.0)
    );
    assert_eq!(
        allocate_two_widths(700.0, min_a, true, 650.0, min_b, false, 0.0),
        (0.0, 0.0)
    );
    assert_eq!(
        allocate_two_widths(700.0, min_a, true, 650.0, min_b, false, 120.0),
        (120.0, 0.0)
    );

    let (a, b) = allocate_two_widths(700.0, min_a, true, 650.0, min_b, true, 300.0);
    assert!((a + b - 300.0).abs() <= 0.01);
    assert!(a >= 0.0 && b >= 0.0);

    // Budget exactly equals both sides' minimum widths: no compression, each side takes its minimum width.
    assert_eq!(
        allocate_two_widths(700.0, min_a, true, 650.0, min_b, true, 360.0),
        (200.0, 160.0)
    );

    // After one side hits its minimum width first, all remaining compression is borne by the other side.
    let (a, b) = allocate_two_widths(700.0, min_a, true, 248.0, min_b, true, 370.0);
    assert!((a + b - 370.0).abs() <= 0.01);
    assert!(a >= min_a && b >= min_b);
    assert!((a - 200.0).abs() <= 0.01);
    assert!((b - 170.0).abs() <= 0.01);
}

#[test]
fn wide_sidebars_survive_on_1920_window() {
    let preferred = SidebarWidths {
        workspace: 700.0,
        document: 650.0,
    };
    let layout = layout_at(1920.0, true, true);
    let geometry = resolve_sidebar_geometry(1920.0, layout, preferred, &leaf());
    assert_eq!(geometry.effective.workspace, 700.0);
    assert_eq!(geometry.effective.document, 650.0);
    assert_eq!(geometry.editor_width, 570.0);
    assert_eq!(geometry.editor_reserve, SINGLE_EDITOR_MIN_WIDTH);
}

#[test]
fn hidden_sidebar_consumes_zero_width() {
    let preferred = SidebarWidths {
        workspace: 700.0,
        document: 650.0,
    };
    let doc_only =
        resolve_sidebar_geometry(1920.0, layout_at(1920.0, false, true), preferred, &leaf());
    assert_eq!(doc_only.effective.workspace, 0.0);
    assert_eq!(doc_only.effective.document, 650.0);

    let ws_only =
        resolve_sidebar_geometry(1920.0, layout_at(1920.0, true, false), preferred, &leaf());
    assert_eq!(ws_only.effective.workspace, 700.0);
    assert_eq!(ws_only.effective.document, 0.0);

    let none =
        resolve_sidebar_geometry(1920.0, layout_at(1920.0, false, false), preferred, &leaf());
    assert_eq!(none.effective, SidebarWidths::default());
    assert_eq!(none.editor_width, 1920.0);
}

#[test]
fn oversized_sidebars_share_budget_symmetrically() {
    let preferred = SidebarWidths {
        workspace: 700.0,
        document: 600.0,
    };
    let geometry_1000 =
        resolve_sidebar_geometry(1000.0, layout_at(1000.0, true, true), preferred, &leaf());
    assert_eq!(geometry_1000.effective.workspace, 300.0);
    assert_eq!(geometry_1000.effective.document, 300.0);
    assert_eq!(geometry_1000.editor_width, 400.0);

    let geometry_900 =
        resolve_sidebar_geometry(900.0, layout_at(900.0, true, true), preferred, &leaf());
    assert_eq!(geometry_900.effective.workspace, 250.0);
    assert_eq!(geometry_900.effective.document, 250.0);
    assert_eq!(geometry_900.editor_width, 400.0);
}

#[test]
fn compact_breakpoint_switches_drawers_and_docked_layouts() {
    let preferred = SidebarWidths {
        workspace: 700.0,
        document: 600.0,
    };
    let compact_layout = layout_at(899.0, true, true);
    assert!(compact_layout.is_compact);
    let compact = resolve_sidebar_geometry(899.0, compact_layout, preferred, &leaf());
    assert!(compact.effective.workspace > 0.0);
    assert!(compact.effective.document > 0.0);
    assert!(
        compact.effective.workspace + compact.effective.document
            <= 899.0 - COMPACT_DRAWER_SCRIM_MARGIN + 0.01
    );
    assert_eq!(compact.editor_width, 899.0);
    assert_eq!(compact.editor_reserve, 899.0);

    let docked_layout = layout_at(900.0, true, true);
    assert!(!docked_layout.is_compact);
    let docked = resolve_sidebar_geometry(900.0, docked_layout, preferred, &leaf());
    assert_eq!(docked.effective.workspace, 250.0);
    assert_eq!(docked.effective.document, 250.0);
    assert_eq!(docked.editor_width, 400.0);
}

#[test]
fn drawers_never_overflow_or_overlap_and_keep_scrim_margin() {
    let preferred = SidebarWidths {
        workspace: 700.0,
        document: 650.0,
    };
    for width in [899.0, 820.0, 600.0, 300.0, 120.0, 0.0] {
        let both =
            resolve_sidebar_geometry(width, layout_at(width, true, true), preferred, &leaf());
        let sum = both.effective.workspace + both.effective.document;
        assert!(
            sum <= (width - COMPACT_DRAWER_SCRIM_MARGIN).max(0.0) + 0.01,
            "both drawers overflow at {width}: sum={sum}"
        );
        assert_eq!(both.editor_width, width.max(0.0));

        let ws_only =
            resolve_sidebar_geometry(width, layout_at(width, true, false), preferred, &leaf());
        assert_eq!(ws_only.effective.document, 0.0);
        assert!(
            ws_only.effective.workspace <= (width - COMPACT_DRAWER_SCRIM_MARGIN).max(0.0) + 0.01
        );

        let doc_only =
            resolve_sidebar_geometry(width, layout_at(width, false, true), preferred, &leaf());
        assert_eq!(doc_only.effective.workspace, 0.0);
        assert!(
            doc_only.effective.document <= (width - COMPACT_DRAWER_SCRIM_MARGIN).max(0.0) + 0.01
        );
    }
}

#[test]
fn resizing_sequence_preserves_preferred_widths_and_restores_effective() {
    let preferred = SidebarWidths {
        workspace: 700.0,
        document: 650.0,
    };
    let original = preferred;
    for width in [1920.0, 1000.0, 800.0, 1920.0] {
        let layout = layout_at(width, true, true);
        let geometry = resolve_sidebar_geometry(width, layout, preferred, &leaf());
        assert_eq!(preferred, original);
        assert!(geometry.effective.workspace > 0.0 || width <= 0.0);
        if width == 800.0 {
            assert!(layout.is_compact);
        }
    }
    let restored =
        resolve_sidebar_geometry(1920.0, layout_at(1920.0, true, true), preferred, &leaf());
    assert_eq!(restored.effective.workspace, original.workspace);
    assert_eq!(restored.effective.document, original.document);
}

#[test]
fn nested_pane_trees_increase_editor_reservation_for_one_to_eight_panes() {
    let preferred = SidebarWidths {
        workspace: 700.0,
        document: 650.0,
    };
    for panes in [1usize, 2, 3, 4, 8] {
        let tree = pane_chain(panes, SplitAxis::Horizontal);
        let geometry =
            resolve_sidebar_geometry(1920.0, layout_at(1920.0, true, true), preferred, &tree);
        let expected_min = SINGLE_EDITOR_MIN_WIDTH.max(pane_tree_min_width(&tree));
        let min_sum = WORKSPACE_SIDEBAR_MIN_WIDTH + DOCUMENT_SIDEBAR_MIN_WIDTH;
        let available = 1920.0 - min_sum;
        assert_eq!(geometry.editor_reserve, expected_min.min(available));
        assert!(geometry.effective.workspace >= WORKSPACE_SIDEBAR_MIN_WIDTH);
        assert!(geometry.effective.document >= DOCUMENT_SIDEBAR_MIN_WIDTH);
        assert!(
            (1920.0
                - geometry.effective.workspace
                - geometry.effective.document
                - geometry.editor_width)
                .abs()
                <= 0.01
        );
    }
}

#[test]
fn nonfinite_zero_and_tiny_widths_never_panic() {
    let preferred = SidebarWidths {
        workspace: f32::NAN,
        document: f32::INFINITY,
    };
    for width in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -5.0, 300.0] {
        let layout = layout_at(width, true, true);
        let geometry = resolve_sidebar_geometry(width, layout, preferred, &leaf());
        assert!(geometry.effective.workspace.is_finite());
        assert!(geometry.effective.document.is_finite());
        assert!(geometry.editor_width.is_finite());
        assert!(geometry.editor_reserve.is_finite());
        assert!(geometry.effective.workspace >= 0.0);
        assert!(geometry.effective.document >= 0.0);
    }
    let docked = ResponsiveWorkbenchLayout {
        is_compact: false,
        workspace_sidebar: crate::workbench::SidebarPresentation::Docked,
        document_sidebar: crate::workbench::SidebarPresentation::Docked,
        drawer_scrim_visible: false,
    };
    let tiny = resolve_sidebar_geometry(300.0, docked, preferred, &leaf());
    assert!(tiny.effective.workspace.is_finite() && tiny.effective.workspace >= 0.0);
    assert!(tiny.effective.document.is_finite() && tiny.effective.document >= 0.0);
    assert!(tiny.effective.workspace + tiny.effective.document <= 300.01);
}

#[test]
fn drag_width_freezes_opposite_sidebar_and_respects_min_max() {
    let content = 1200.0;
    let reserve = 400.0;
    let max_ws = content - reserve - 248.0;
    assert_eq!(
        resolve_sidebar_drag_width(SidebarSide::Workspace, 300.0, 50.0, 248.0, content, reserve),
        350.0
    );
    assert_eq!(
        resolve_sidebar_drag_width(
            SidebarSide::Workspace,
            300.0,
            10_000.0,
            248.0,
            content,
            reserve
        ),
        max_ws
    );
    assert_eq!(
        resolve_sidebar_drag_width(
            SidebarSide::Workspace,
            300.0,
            -10_000.0,
            248.0,
            content,
            reserve
        ),
        WORKSPACE_SIDEBAR_MIN_WIDTH
    );
    assert_eq!(
        resolve_sidebar_drag_width(SidebarSide::Document, 248.0, 100.0, 300.0, content, reserve),
        348.0
    );
    assert_eq!(
        resolve_sidebar_drag_width(
            SidebarSide::Document,
            248.0,
            10_000.0,
            300.0,
            content,
            reserve
        ),
        content - reserve - 300.0
    );
    // When the opposite side's frozen width exceeds the available budget, the maximum width safely falls back to the current side's minimum.
    assert_eq!(
        resolve_sidebar_drag_width(SidebarSide::Workspace, 300.0, 100.0, 900.0, 500.0, 400.0),
        WORKSPACE_SIDEBAR_MIN_WIDTH
    );
    // Abnormal inputs keep outputs finite.
    let result = resolve_sidebar_drag_width(
        SidebarSide::Document,
        f32::NAN,
        f32::INFINITY,
        f32::NAN,
        f32::INFINITY,
        f32::NAN,
    );
    assert!(result.is_finite());
    assert!(result >= DOCUMENT_SIDEBAR_MIN_WIDTH);
}
