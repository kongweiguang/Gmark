// @author kongweiguang

//! Regression tests for split-ratio clamping, zero-jump constrained drag release, and arrow-key focus navigation geometry.

use super::super::*;
use super::{layout_at, leaf, pane_chain};
use crate::pane_tree::{MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, PaneId, PaneNode, SplitAxis};

/// In a generous container, `resolve_effective_split_ratio` respects in-range preferred ratios and clamps out-of-range ones to the pixel minimum-constraint boundary.
#[test]
fn resolve_effective_split_ratio_wide_container_respects_and_clamps() {
    let first = leaf();
    let second = leaf();

    // 1200px horizontal container: available = 1199, each leaf needs 200px.
    let available_h = 1200.0 - 1.0;
    let lower_h = (PANE_LEAF_MIN_WIDTH / available_h).max(MIN_SPLIT_RATIO);
    let upper_h = (1.0 - PANE_LEAF_MIN_WIDTH / available_h).min(MAX_SPLIT_RATIO);

    // In-range preferred ratios are preserved as-is.
    for ratio in [0.2, 0.3, 0.5, 0.7, 0.8] {
        let resolved =
            resolve_effective_split_ratio(SplitAxis::Horizontal, ratio, &first, &second, 1200.0);
        assert!(
            (resolved - ratio).abs() < 0.0001,
            "wide horizontal should respect {ratio}, got {resolved}"
        );
    }
    // Out-of-range ratios are clamped to [lower, upper].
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

    // 800px vertical container: available = 799, each leaf needs 120px.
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

/// In a constrained container the preferred ratio is clamped by pixel minimum constraints: 500px horizontal with two 200px leaves.
#[test]
fn resolve_effective_split_ratio_constrained_horizontal_clamps_to_pixel_minimums() {
    let first = leaf();
    let second = leaf();
    // 500px container: available = 499, lower = 200/499, upper = 1 - 200/499.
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
    // Intermediate values are unaffected.
    let mid = resolve_effective_split_ratio(SplitAxis::Horizontal, 0.5, &first, &second, 500.0);
    assert!((mid - 0.5).abs() < 0.0001);
}

/// Constrained vertical container: two leaves each needing 120px under 300px height.
#[test]
fn resolve_effective_split_ratio_constrained_vertical_clamps_to_pixel_minimums() {
    let first = leaf();
    let second = leaf();
    // 300px container: available = 299, lower = 120/299, upper = 1 - 120/299.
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

/// Asymmetric clamping of nested split subtrees: the left subtree is a horizontal two-leaf split (first_min=401), the right is a single leaf (second_min=200).
#[test]
fn resolve_effective_split_ratio_nested_subtree_clamps_asymmetrically() {
    // Left subtree: two leaves of a horizontal split -> min_width = 200 + 200 + 1 = 401.
    let left_subtree = PaneNode::Split {
        axis: SplitAxis::Horizontal,
        ratio: 0.5,
        first: Box::new(leaf()),
        second: Box::new(leaf()),
    };
    let right_leaf = leaf();
    assert_eq!(pane_tree_min_width(&left_subtree), 401.0);
    assert_eq!(pane_tree_min_width(&right_leaf), PANE_LEAF_MIN_WIDTH);

    // 1200px container: available = 1199.
    let available = 1200.0 - 1.0;
    let lower = (401.0f32 / available).max(MIN_SPLIT_RATIO);
    let upper = (1.0 - PANE_LEAF_MIN_WIDTH / available).min(MAX_SPLIT_RATIO);
    assert!(lower > MIN_SPLIT_RATIO);

    // Preference 0.1 is raised to lower, protecting the left subtree's 3 leaves.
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
    // Preference 0.9 is pushed down to upper, protecting the right leaf.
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
    // 0.5 is in range and preserved as-is.
    let mid = resolve_effective_split_ratio(
        SplitAxis::Horizontal,
        0.5,
        &left_subtree,
        &right_leaf,
        1200.0,
    );
    assert!((mid - 0.5).abs() < 0.0001);
}

/// Impossibly narrow container: 3 horizontal leaves in 300px width; when lower > upper, fall back proportionally to minimum requirements.
#[test]
fn resolve_effective_split_ratio_impossible_narrow_falls_back_proportionally() {
    // 3-leaf horizontal chain: root split first=Leaf(200), second=Split-of-2(401).
    let three_leaves = pane_chain(3, SplitAxis::Horizontal);
    let PaneNode::Split { first, second, .. } = &three_leaves else {
        panic!("expected split root");
    };
    let first_min = pane_tree_min_width(first);
    let second_min = pane_tree_min_width(second);
    assert_eq!(first_min, PANE_LEAF_MIN_WIDTH);
    assert_eq!(second_min, 401.0);

    // 300px container: available = 299, lower = 200/299 ~ 0.669, upper = 1 - 401/299 < 0.
    // lower > upper triggers proportional fallback: first_min / (first_min + second_min).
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

/// Non-finite, zero, or negative container_span or preferred_ratio falls back safely and never panics.
#[test]
fn resolve_effective_split_ratio_handles_nonfinite_and_degenerate_inputs() {
    let first = leaf();
    let second = leaf();

    // When container_span is non-finite or <= 1, available <= 0, fall back to 0.5.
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
    // Explicitly verify that span <= 1 falls back to 0.5.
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

    // When preferred_ratio is non-finite, fall back to 0.5 before clamping.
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
        // In a 1200px generous container, 0.5 is inside [lower, upper] and should be returned as 0.5.
        assert!(
            (resolved - 0.5).abs() < 0.0001,
            "non-finite ratio should fall back to 0.5, got {resolved}"
        );
    }
}

/// P0-1+P1-3 regression: zero jump when releasing a constrained drag.
///
/// W=1000, both sides docked, preferences (700, 600) compressed to effective (300, 300).
/// Dragging the workspace sidebar left to 260: before release it renders (260, 300, 440),
/// and after release it still renders (260, 300, 440) because `opposite_was_compressed` synchronously commits the opposite effective width.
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
    // Drag 40px left: the workspace sidebar narrows to 260.
    let preview = resolve_sidebar_drag_width(
        SidebarSide::Workspace,
        start_effective,
        -40.0,
        opposite_effective,
        content_width,
        geo.editor_reserve,
    );
    assert_eq!(preview, 260.0);

    // Before release (drag preview): the dragged side uses the preview, the opposite side stays frozen, and the editor area takes the remainder.
    let before = (
        preview,
        opposite_effective,
        content_width - preview - opposite_effective,
    );
    assert_eq!(before, (260.0, 300.0, 440.0));

    // After release: net change |260-300|=40 > SIDEBAR_DRAG_COMMIT_EPSILON(1.5) triggers a commit;
    // opposite preference 600 > effective 300+0.5 is judged compressed, so the opposite effective width 300 is committed in sync.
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
    // Zero jump: geometry is identical before and after release.
    assert_eq!(before, after_tuple);
}

/// P0-1+P1-3 regression: dragging away and back never overwrites a compressed preferred width.
///
/// W=1000, right sidebar closed, preference 700 compressed to effective 600.
/// Drag left to 520 then back to 600 and release: net change 0 <= 1.5 means no commit, so the preference stays 700;
/// after widening the window to 1920 the effective width restores to 700.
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
    // Drag left to 520.
    let preview_left = resolve_sidebar_drag_width(
        SidebarSide::Workspace,
        start_effective,
        -80.0,
        0.0,
        content_width,
        geo.editor_reserve,
    );
    assert_eq!(preview_left, 520.0);
    // Drag back to the starting point 600 (net displacement 0).
    let preview_back = resolve_sidebar_drag_width(
        SidebarSide::Workspace,
        start_effective,
        0.0,
        0.0,
        content_width,
        geo.editor_reserve,
    );
    assert_eq!(preview_back, 600.0);
    // Net change 0 <= SIDEBAR_DRAG_COMMIT_EPSILON, no commit, preference stays 700.
    assert!((preview_back - start_effective).abs() <= SIDEBAR_DRAG_COMMIT_EPSILON);

    // Window widened back to 1920: effective width restores per preference 700.
    let wide = resolve_sidebar_geometry(1920.0, layout_at(1920.0, true, false), preferred, &root);
    assert_eq!(wide.effective.workspace, 700.0);
}

/// P0-2+P1-1 regression: arrow-key focus navigation stays consistent with constrained rendering geometry.
///
/// In a 601px-wide editor area two rows split horizontally: the upper row's preferred 0.90 is clamped to ~0.667,
/// the lower row's preferred 0.20 is clamped to ~0.333. With focus in the top-left pane, pressing Down should land in the bottom-left pane
/// (rather than bottom-right), because in the constrained rendering geometry bottom-left shares the left edge with top-left and overlaps longest.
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

    // Verify constraint clamping: upper row 0.90 -> upper, lower row 0.20 -> lower.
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

    // Focus in top-left, press Down: should land in bottom-left (shares the left edge with top-left, closer center distance).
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
