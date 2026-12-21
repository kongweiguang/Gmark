// @author kongweiguang

use super::*;
use crate::pane_tree::{MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, PaneId, PaneNode, SplitAxis};
use crate::workbench::layout::resolve_workbench_layout;

/// 构造 `count` 个叶子按同一轴向链式拆分的树，用于验证最小尺寸递归。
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

    // 预算刚好等于双侧最小宽度：不压缩，各取最小宽度。
    assert_eq!(
        allocate_two_widths(700.0, min_a, true, 650.0, min_b, true, 360.0),
        (200.0, 160.0)
    );

    // 一侧先触及最小宽度后，剩余压缩量全部由另一侧承担。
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
    // 对侧冻结宽度超出可用预算时，最大宽度安全回退到当前侧最小值。
    assert_eq!(
        resolve_sidebar_drag_width(SidebarSide::Workspace, 300.0, 100.0, 900.0, 500.0, 400.0),
        WORKSPACE_SIDEBAR_MIN_WIDTH
    );
    // 异常输入保持有限输出。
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

/// 宽容器下 `resolve_effective_split_ratio` 尊重范围内偏好比例，越界时钳制到像素最小约束边界。
#[test]
fn resolve_effective_split_ratio_wide_container_respects_and_clamps() {
    let first = leaf();
    let second = leaf();

    // 1200px 水平容器：available = 1199，两叶各需 200px。
    let available_h = 1200.0 - 1.0;
    let lower_h = (PANE_LEAF_MIN_WIDTH / available_h).max(MIN_SPLIT_RATIO);
    let upper_h = (1.0 - PANE_LEAF_MIN_WIDTH / available_h).min(MAX_SPLIT_RATIO);

    // 范围内偏好比例原样保留。
    for ratio in [0.2, 0.3, 0.5, 0.7, 0.8] {
        let resolved =
            resolve_effective_split_ratio(SplitAxis::Horizontal, ratio, &first, &second, 1200.0);
        assert!(
            (resolved - ratio).abs() < 0.0001,
            "wide horizontal should respect {ratio}, got {resolved}"
        );
    }
    // 越界比例钳制到 [lower, upper]。
    let clamped_low =
        resolve_effective_split_ratio(SplitAxis::Horizontal, 0.05, &first, &second, 1200.0);
    assert!(
        (clamped_low - lower_h).abs() < 0.001,
        "expected clamp to lower {lower_h}, got {clamped_low}"
    );
    let clamped_high =
        resolve_effective_split_ratio(SplitAxis::Horizontal, 0.95, &first, &second, 1200.0);
    assert!(
        (clamped_high - upper_h).abs() < 0.001,
        "expected clamp to upper {upper_h}, got {clamped_high}"
    );

    // 800px 垂直容器：available = 799，两叶各需 120px。
    let available_v = 800.0 - 1.0;
    let lower_v = (PANE_LEAF_MIN_HEIGHT / available_v).max(MIN_SPLIT_RATIO);
    let upper_v = (1.0 - PANE_LEAF_MIN_HEIGHT / available_v).min(MAX_SPLIT_RATIO);

    for ratio in [0.2, 0.5, 0.8] {
        let resolved =
            resolve_effective_split_ratio(SplitAxis::Vertical, ratio, &first, &second, 800.0);
        assert!(
            (resolved - ratio).abs() < 0.0001,
            "wide vertical should respect {ratio}, got {resolved}"
        );
    }
    let v_low = resolve_effective_split_ratio(SplitAxis::Vertical, 0.05, &first, &second, 800.0);
    assert!((v_low - lower_v).abs() < 0.001);
    let v_high = resolve_effective_split_ratio(SplitAxis::Vertical, 0.95, &first, &second, 800.0);
    assert!((v_high - upper_v).abs() < 0.001);
}

/// 受限容器下偏好比例被像素最小约束钳制：500px 水平两叶各 200px。
#[test]
fn resolve_effective_split_ratio_constrained_horizontal_clamps_to_pixel_minimums() {
    let first = leaf();
    let second = leaf();
    // 500px 容器：available = 499，lower = 200/499，upper = 1 - 200/499。
    let available = 500.0 - 1.0;
    let lower = PANE_LEAF_MIN_WIDTH / available;
    let upper = 1.0 - PANE_LEAF_MIN_WIDTH / available;
    assert!(lower > MIN_SPLIT_RATIO && upper < MAX_SPLIT_RATIO);

    let low = resolve_effective_split_ratio(SplitAxis::Horizontal, 0.1, &first, &second, 500.0);
    assert!(
        (low - lower).abs() < 0.001,
        "0.1 should clamp up to lower {lower}, got {low}"
    );
    let high = resolve_effective_split_ratio(SplitAxis::Horizontal, 0.9, &first, &second, 500.0);
    assert!(
        (high - upper).abs() < 0.001,
        "0.9 should clamp down to upper {upper}, got {high}"
    );
    // 中间值不受影响。
    let mid = resolve_effective_split_ratio(SplitAxis::Horizontal, 0.5, &first, &second, 500.0);
    assert!((mid - 0.5).abs() < 0.0001);
}

/// 受限垂直容器：300px 高度下两叶各需 120px。
#[test]
fn resolve_effective_split_ratio_constrained_vertical_clamps_to_pixel_minimums() {
    let first = leaf();
    let second = leaf();
    // 300px 容器：available = 299，lower = 120/299，upper = 1 - 120/299。
    let available = 300.0 - 1.0;
    let lower = PANE_LEAF_MIN_HEIGHT / available;
    let upper = 1.0 - PANE_LEAF_MIN_HEIGHT / available;
    assert!(lower > MIN_SPLIT_RATIO && upper < MAX_SPLIT_RATIO);

    let low = resolve_effective_split_ratio(SplitAxis::Vertical, 0.1, &first, &second, 300.0);
    assert!((low - lower).abs() < 0.001, "expected {lower}, got {low}");
    let high = resolve_effective_split_ratio(SplitAxis::Vertical, 0.9, &first, &second, 300.0);
    assert!((high - upper).abs() < 0.001, "expected {upper}, got {high}");
    let mid = resolve_effective_split_ratio(SplitAxis::Vertical, 0.5, &first, &second, 300.0);
    assert!((mid - 0.5).abs() < 0.0001);
}

/// 嵌套拆分子树不对称钳制：左子树为水平双叶拆分（first_min=401），右为单叶（second_min=200）。
#[test]
fn resolve_effective_split_ratio_nested_subtree_clamps_asymmetrically() {
    // 左子树：水平拆分的两个叶子 -> min_width = 200 + 200 + 1 = 401。
    let left_subtree = PaneNode::Split {
        axis: SplitAxis::Horizontal,
        ratio: 0.5,
        first: Box::new(leaf()),
        second: Box::new(leaf()),
    };
    let right_leaf = leaf();
    assert_eq!(pane_tree_min_width(&left_subtree), 401.0);
    assert_eq!(pane_tree_min_width(&right_leaf), PANE_LEAF_MIN_WIDTH);

    // 1200px 容器：available = 1199。
    let available = 1200.0 - 1.0;
    let lower = (401.0f32 / available).max(MIN_SPLIT_RATIO);
    let upper = (1.0 - PANE_LEAF_MIN_WIDTH / available).min(MAX_SPLIT_RATIO);
    assert!(lower > MIN_SPLIT_RATIO);

    // 偏好 0.1 被抬起到 lower，保护左子树的 3 个叶子。
    let low = resolve_effective_split_ratio(
        SplitAxis::Horizontal,
        0.1,
        &left_subtree,
        &right_leaf,
        1200.0,
    );
    assert!(
        (low - lower).abs() < 0.001,
        "expected asymmetric lower {lower}, got {low}"
    );
    // 偏好 0.9 被压到 upper，保护右叶子。
    let high = resolve_effective_split_ratio(
        SplitAxis::Horizontal,
        0.9,
        &left_subtree,
        &right_leaf,
        1200.0,
    );
    assert!(
        (high - upper).abs() < 0.001,
        "expected asymmetric upper {upper}, got {high}"
    );
    // 0.5 在范围内，原样保留。
    let mid = resolve_effective_split_ratio(
        SplitAxis::Horizontal,
        0.5,
        &left_subtree,
        &right_leaf,
        1200.0,
    );
    assert!((mid - 0.5).abs() < 0.0001);
}

/// 不可能窄的容器：300px 水平放 3 个水平叶子，lower > upper 时按最小需求比例回退。
#[test]
fn resolve_effective_split_ratio_impossible_narrow_falls_back_proportionally() {
    // 3 叶子水平链：根拆分的 first=Leaf(200)，second=Split-of-2(401)。
    let three_leaves = pane_chain(3, SplitAxis::Horizontal);
    let PaneNode::Split { first, second, .. } = &three_leaves else {
        panic!("expected split root");
    };
    let first_min = pane_tree_min_width(first);
    let second_min = pane_tree_min_width(second);
    assert_eq!(first_min, PANE_LEAF_MIN_WIDTH);
    assert_eq!(second_min, 401.0);

    // 300px 容器：available = 299，lower = 200/299 ≈ 0.669，upper = 1 - 401/299 < 0。
    // lower > upper 触发按比例回退：first_min / (first_min + second_min)。
    let resolved = resolve_effective_split_ratio(SplitAxis::Horizontal, 0.5, first, second, 300.0);
    let total = first_min + second_min;
    let expected = (first_min / total).clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO);
    assert!(
        (resolved - expected).abs() < 0.001,
        "expected proportional fallback {expected}, got {resolved}"
    );
    assert!(resolved.is_finite());
    assert!((MIN_SPLIT_RATIO..=MAX_SPLIT_RATIO).contains(&resolved));
}

/// 非有限、零、负的 container_span 或 preferred_ratio 安全回退，绝不 panic。
#[test]
fn resolve_effective_split_ratio_handles_nonfinite_and_degenerate_inputs() {
    let first = leaf();
    let second = leaf();

    // container_span 非有限或 <= 1 时 available <= 0，回退 0.5。
    for span in [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        0.0,
        -5.0,
        1.0,
        0.5,
    ] {
        let resolved =
            resolve_effective_split_ratio(SplitAxis::Horizontal, 0.7, &first, &second, span);
        assert!(
            resolved.is_finite(),
            "span {span} should produce finite ratio"
        );
        assert!(
            (MIN_SPLIT_RATIO..=MAX_SPLIT_RATIO).contains(&resolved),
            "span {span} should produce bounded ratio, got {resolved}"
        );
    }
    // 明确验证 <= 1 的 span 回退到 0.5。
    assert_eq!(
        resolve_effective_split_ratio(SplitAxis::Horizontal, 0.7, &first, &second, 0.0),
        0.5
    );
    assert_eq!(
        resolve_effective_split_ratio(SplitAxis::Horizontal, 0.7, &first, &second, -10.0),
        0.5
    );
    assert_eq!(
        resolve_effective_split_ratio(SplitAxis::Horizontal, 0.7, &first, &second, f32::NAN),
        0.5
    );

    // preferred_ratio 非有限时回退到 0.5 再钳制。
    for bad_ratio in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let resolved = resolve_effective_split_ratio(
            SplitAxis::Horizontal,
            bad_ratio,
            &first,
            &second,
            1200.0,
        );
        assert!(
            resolved.is_finite(),
            "ratio {bad_ratio} should produce finite result"
        );
        // 1200px 宽容器下 0.5 在 [lower, upper] 内，应原样返回 0.5。
        assert!(
            (resolved - 0.5).abs() < 0.0001,
            "non-finite ratio should fall back to 0.5, got {resolved}"
        );
    }
}

/// P0-1+P1-3 回归：受限拖拽松手零跳变。
///
/// W=1000、双侧停靠、偏好 (700, 600) 被压缩为有效 (300, 300)。
/// 向左拖拽工作区侧栏到 260：松手前渲染 (260, 300, 440)，
/// 松手后因 `opposite_was_compressed` 同步提交对侧有效宽度，渲染仍为 (260, 300, 440)。
#[test]
fn constrained_drag_release_has_zero_jump_when_opposite_was_compressed() {
    let content_width = 1000.0;
    let layout = layout_at(content_width, true, true);
    let preferred = SidebarWidths {
        workspace: 700.0,
        document: 600.0,
    };
    let root = leaf();
    let geo = resolve_sidebar_geometry(content_width, layout, preferred, &root);
    assert_eq!(geo.effective.workspace, 300.0);
    assert_eq!(geo.effective.document, 300.0);
    assert_eq!(geo.editor_width, 400.0);

    let start_effective = geo.effective.workspace; // 300
    let opposite_effective = geo.effective.document; // 300
    // 向左拖 40px：工作区侧栏变窄到 260。
    let preview = resolve_sidebar_drag_width(
        SidebarSide::Workspace,
        start_effective,
        -40.0,
        opposite_effective,
        content_width,
        geo.editor_reserve,
    );
    assert_eq!(preview, 260.0);

    // 松手前（拖拽预览）：拖拽侧用 preview、对侧冻结、编辑区取剩余。
    let before = (
        preview,
        opposite_effective,
        content_width - preview - opposite_effective,
    );
    assert_eq!(before, (260.0, 300.0, 440.0));

    // 松手后：净变化 |260-300|=40 > SIDEBAR_DRAG_COMMIT_EPSILON(1.5) 触发提交；
    // 对侧偏好 600 > 有效 300+0.5 判定为被压缩，同步提交对侧有效宽度 300。
    let committed = SidebarWidths {
        workspace: preview,
        document: opposite_effective,
    };
    let after = resolve_sidebar_geometry(content_width, layout, committed, &root);
    let after_tuple = (
        after.effective.workspace,
        after.effective.document,
        after.editor_width,
    );
    assert_eq!(after_tuple, (260.0, 300.0, 440.0));
    // 零跳变：松手前后几何完全一致。
    assert_eq!(before, after_tuple);
}

/// P0-1+P1-3 回归：拖走再拖回原位绝不覆盖被压缩的偏好宽度。
///
/// W=1000、右侧栏关闭、偏好 700 被压缩为有效 600。
/// 向左拖到 520 再拖回 600 后松手：净变化 0 ≤ 1.5 不提交，偏好仍为 700；
/// 窗口拉回 1920 后有效宽度恢复为 700。
#[test]
fn drag_away_and_return_preserves_compressed_preferred_width() {
    let content_width = 1000.0;
    let layout = layout_at(content_width, true, false);
    let preferred = SidebarWidths {
        workspace: 700.0,
        document: 248.0,
    };
    let root = leaf();
    let geo = resolve_sidebar_geometry(content_width, layout, preferred, &root);
    assert_eq!(geo.effective.workspace, 600.0);
    assert_eq!(geo.effective.document, 0.0);

    let start_effective = geo.effective.workspace; // 600
    // 向左拖到 520。
    let preview_left = resolve_sidebar_drag_width(
        SidebarSide::Workspace,
        start_effective,
        -80.0,
        0.0,
        content_width,
        geo.editor_reserve,
    );
    assert_eq!(preview_left, 520.0);
    // 拖回起点 600（净位移 0）。
    let preview_back = resolve_sidebar_drag_width(
        SidebarSide::Workspace,
        start_effective,
        0.0,
        0.0,
        content_width,
        geo.editor_reserve,
    );
    assert_eq!(preview_back, 600.0);
    // 净变化 0 ≤ SIDEBAR_DRAG_COMMIT_EPSILON，不提交，偏好仍为 700。
    assert!((preview_back - start_effective).abs() <= SIDEBAR_DRAG_COMMIT_EPSILON);

    // 窗口拉回 1920：有效宽度按偏好 700 恢复。
    let wide = resolve_sidebar_geometry(1920.0, layout_at(1920.0, true, false), preferred, &root);
    assert_eq!(wide.effective.workspace, 700.0);
}

/// P0-2+P1-1 回归：方向键焦点导航与受限渲染几何一致。
///
/// 601px 宽编辑区内两行各自水平拆分：上行偏好 0.90 被钳到 ~0.667，
/// 下行偏好 0.20 被钳到 ~0.333。焦点在左上窗格时按 Down 应落到左下窗格
/// （而非右下），因为约束后的渲染几何中左下与左上共用左边缘、重叠最长。
#[test]
fn directional_focus_matches_constrained_rendered_geometry() {
    use crate::pane_tree::{FocusDirection, PaneLeafState, PaneTree};
    use std::collections::BTreeMap;

    let tl = PaneId::new();
    let tr = PaneId::new();
    let bl = PaneId::new();
    let br = PaneId::new();

    let top_row = PaneNode::Split {
        axis: SplitAxis::Horizontal,
        ratio: 0.90,
        first: Box::new(PaneNode::Leaf(tl)),
        second: Box::new(PaneNode::Leaf(tr)),
    };
    let bottom_row = PaneNode::Split {
        axis: SplitAxis::Horizontal,
        ratio: 0.20,
        first: Box::new(PaneNode::Leaf(bl)),
        second: Box::new(PaneNode::Leaf(br)),
    };
    let root = PaneNode::Split {
        axis: SplitAxis::Vertical,
        ratio: 0.5,
        first: Box::new(top_row),
        second: Box::new(bottom_row),
    };

    let mut panes = BTreeMap::new();
    for id in [tl, tr, bl, br] {
        panes.insert(id, PaneLeafState::new());
    }
    let mut tree = PaneTree::from_parts(root, panes, tl).expect("valid tree");

    let width = 601.0_f32;
    let height = 800.0_f32;
    let available = width - 1.0; // 600

    // 验证约束钳制：上行 0.90 -> upper，下行 0.20 -> lower。
    let first_leaf = PaneNode::Leaf(tl);
    let second_leaf = PaneNode::Leaf(tr);
    let top_effective = resolve_effective_split_ratio(
        SplitAxis::Horizontal,
        0.90,
        &first_leaf,
        &second_leaf,
        width,
    );
    let bottom_effective = resolve_effective_split_ratio(
        SplitAxis::Horizontal,
        0.20,
        &first_leaf,
        &second_leaf,
        width,
    );
    let expected_upper = 1.0 - PANE_LEAF_MIN_WIDTH / available;
    let expected_lower = PANE_LEAF_MIN_WIDTH / available;
    assert!(
        (top_effective - expected_upper).abs() < 0.001,
        "top 0.90 should clamp to {expected_upper}, got {top_effective}"
    );
    assert!(
        (bottom_effective - expected_lower).abs() < 0.001,
        "bottom 0.20 should clamp to {expected_lower}, got {bottom_effective}"
    );

    // 焦点在左上，按 Down：应落到左下（与左上共用左边缘、中心距离更近）。
    let target = tree
        .focus_adjacent_in_bounds(
            FocusDirection::Down,
            width,
            height,
            &resolve_effective_split_ratio,
        )
        .expect("focus down from upper-left");
    assert_eq!(
        target, bl,
        "Down from upper-left must focus lower-left (not lower-right) under constrained geometry"
    );
}
