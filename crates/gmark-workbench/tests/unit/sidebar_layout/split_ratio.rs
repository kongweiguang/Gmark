// @author kongweiguang

//! 分屏比例钳制、受限拖拽零跳变与方向键焦点导航几何回归测试。

use super::super::*;
use super::{layout_at, leaf, pane_chain};
use crate::pane_tree::{MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, PaneId, PaneNode, SplitAxis};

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
