// @author kongweiguang

//! Dynamic sidebar width budgeting for the workbench (the single authoritative pure layout core).
//!
//! Key invariants:
//! - Preferred width only expresses user intent; effective width is derived each frame from the real content width and is never written back to the preference;
//! - In docked mode the main editor area always keeps priority for `SINGLE_EDITOR_MIN_WIDTH` and the current `PaneTree` minimum geometry width;
//! - In compact drawer mode both drawers share the `content_width - 48px` budget, never overlap, and always leave the overlay partially visible;
//! - All boundary inputs (non-finite values, non-positive numbers, tiny budgets) fall back safely without panicking or overflowing.

use super::layout::ResponsiveWorkbenchLayout;
use crate::pane_tree::{MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, PaneNode, SplitAxis};

/// Default preferred width of the left workspace file tree.
pub const WORKSPACE_SIDEBAR_DEFAULT_WIDTH: f32 = 256.0;
/// Minimum width of the left workspace file tree (px).
///
/// The root row's five-button toolbar is 104px; with row padding, indent, icon, and minimum root-name width it needs 177px total,
/// and a `200px` sidebar offers 183px after subtracting the scroll area's 16px horizontal padding and 1px border, just enough to fit;
/// at `180px` only 163px remain per side, which would clip the toolbar's right-side buttons, so the 200px floor is kept.
pub const WORKSPACE_SIDEBAR_MIN_WIDTH: f32 = 200.0;
/// Default preferred width of the right document navigation sidebar.
pub const DOCUMENT_SIDEBAR_DEFAULT_WIDTH: f32 = 248.0;
/// Minimum width of the right document navigation sidebar.
pub const DOCUMENT_SIDEBAR_MIN_WIDTH: f32 = 160.0;
/// Minimum reserved width of a single editor area (guaranteed first in docked mode).
pub const SINGLE_EDITOR_MIN_WIDTH: f32 = 400.0;
/// Minimum width of a single pane leaf.
pub const PANE_LEAF_MIN_WIDTH: f32 = 200.0;
/// Minimum height of a single pane leaf.
pub const PANE_LEAF_MIN_HEIGHT: f32 = 120.0;
/// Width that must remain visible for the overlay in compact drawer mode.
pub const COMPACT_DRAWER_SCRIM_MARGIN: f32 = 48.0;
/// Defensive storage cap for sidebar preferred width (only guards against corrupt stored values, not a visual maximum).
pub const SIDEBAR_WIDTH_STORAGE_MAX: f32 = 32_768.0;
/// Sidebar drag net-change commit threshold (px): the commit happens only when the preview width differs from the drag-start effective width by more than this,
/// ensuring dragging away and back never overwrites a compressed preferred width.
pub const SIDEBAR_DRAG_COMMIT_EPSILON: f32 = 1.5;
/// Split-ratio drag net-change commit threshold (ratio): the commit happens only when the preview ratio differs from the starting ratio by more than this.
pub const SPLIT_DRAG_COMMIT_EPSILON: f32 = 0.001;

/// Sidebar side identifier, letting drag width resolution pick the corresponding minimum width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarSide {
    Workspace,
    Document,
}

impl SidebarSide {
    /// Return this sidebar's minimum effective width.
    #[must_use]
    pub const fn min_width(self) -> f32 {
        match self {
            Self::Workspace => WORKSPACE_SIDEBAR_MIN_WIDTH,
            Self::Document => DOCUMENT_SIDEBAR_MIN_WIDTH,
        }
    }
}

/// A pair of width values (preferred or effective) for the left and right sidebars.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SidebarWidths {
    pub workspace: f32,
    pub document: f32,
}

/// The pure computation result of a single frame's effective sidebar layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SidebarGeometry {
    pub effective: SidebarWidths,
    pub editor_width: f32,
    pub editor_reserve: f32,
}

/// Normalize a preferred width into the configured range: non-finite or non-positive values fall back to the default, others are clamped to the minimum and storage cap.
#[must_use]
pub fn normalize_preferred_width(width: f32, min: f32, default: f32) -> f32 {
    if !width.is_finite() || width <= 0.0 {
        return default;
    }
    let upper = SIDEBAR_WIDTH_STORAGE_MAX.max(min);
    width.clamp(min, upper)
}

/// Sanitize a runtime width update: non-finite values return `None` (the caller should keep the existing width),
/// others are clamped to `[min, SIDEBAR_WIDTH_STORAGE_MAX]` and returned as `Some`.
///
/// Difference from `normalize_preferred_width`: the latter is for initialization/default restoration,
/// while this function serves runtime setters, so invalid input like NaN/Inf never resets a user-set width.
#[must_use]
pub fn sanitize_runtime_width_update(width: f32, min: f32) -> Option<f32> {
    if !width.is_finite() {
        return None;
    }
    let upper = SIDEBAR_WIDTH_STORAGE_MAX.max(min);
    Some(width.clamp(min, upper))
}

/// Compute the minimum width of the `PaneTree` under the minimum leaf-size constraints.
#[must_use]
pub fn pane_tree_min_width(root: &PaneNode) -> f32 {
    match root {
        PaneNode::Leaf(_) => PANE_LEAF_MIN_WIDTH,
        PaneNode::Split {
            axis: SplitAxis::Horizontal,
            first,
            second,
            ..
        } => pane_tree_min_width(first) + pane_tree_min_width(second) + 1.0,
        PaneNode::Split {
            axis: SplitAxis::Vertical,
            first,
            second,
            ..
        } => pane_tree_min_width(first).max(pane_tree_min_width(second)),
    }
}

/// Compute the minimum height of the `PaneTree` under the minimum leaf-size constraints.
#[must_use]
pub fn pane_tree_min_height(root: &PaneNode) -> f32 {
    match root {
        PaneNode::Leaf(_) => PANE_LEAF_MIN_HEIGHT,
        PaneNode::Split {
            axis: SplitAxis::Vertical,
            first,
            second,
            ..
        } => pane_tree_min_height(first) + pane_tree_min_height(second) + 1.0,
        PaneNode::Split {
            axis: SplitAxis::Horizontal,
            first,
            second,
            ..
        } => pane_tree_min_height(first).max(pane_tree_min_height(second)),
    }
}

/// Sanitize runtime-supplied minimums and budget, preventing abnormal configuration from propagating NaN.
fn sanitize_min(min: f32) -> f32 {
    if min.is_finite() && min > 0.0 {
        min
    } else {
        0.0
    }
}

/// Sanitize runtime-supplied preferred widths; abnormal values fall back to the minimum, keeping allocation results finite.
fn sanitize_preferred(preferred: f32, min: f32) -> f32 {
    let min = sanitize_min(min);
    if preferred.is_finite() && preferred > 0.0 {
        preferred.max(min)
    } else {
        min
    }
}

/// Sanitize the budget: NaN counts as 0, positive infinity stays infinite so all preferred widths are returned naturally.
fn sanitize_budget(budget: f32) -> f32 {
    if budget.is_nan() { 0.0 } else { budget }
}

/// Budget allocation when only one side is active: returns the available budget when it is below the floor, never exceeding the budget.
fn allocate_single_width(preferred: f32, min: f32, budget: f32) -> f32 {
    let min = sanitize_min(min);
    let preferred = sanitize_preferred(preferred, min);
    if budget <= 0.0 {
        return 0.0;
    }
    if !budget.is_finite() {
        return preferred;
    }
    if budget < min {
        return budget;
    }
    preferred.clamp(min, budget)
}

/// Distribute a shared width budget between the two sides, order-independent, compressing the wider side first.
///
/// Design intent: when both sides are open and the budget is insufficient, the larger side gives up space alone until both sides are equal;
/// the remaining compression is split evenly, and neither side drops below its own minimum width; when the budget is below the sum of both minimums
/// both sides compress proportionally to their minimums, ensuring the total strictly equals the budget and never overflows.
#[must_use]
pub fn allocate_two_widths(
    preferred_a: f32,
    min_a: f32,
    active_a: bool,
    preferred_b: f32,
    min_b: f32,
    active_b: bool,
    budget: f32,
) -> (f32, f32) {
    let budget = sanitize_budget(budget);
    let min_a = sanitize_min(min_a);
    let min_b = sanitize_min(min_b);
    if !active_a && !active_b {
        return (0.0, 0.0);
    }
    if active_a && !active_b {
        return (allocate_single_width(preferred_a, min_a, budget), 0.0);
    }
    if !active_a && active_b {
        return (0.0, allocate_single_width(preferred_b, min_b, budget));
    }
    if budget <= 0.0 {
        return (0.0, 0.0);
    }

    let min_sum = min_a + min_b;
    if budget < min_sum && min_sum > 0.0 {
        let scale = budget / min_sum;
        return (min_a * scale, min_b * scale);
    }

    let mut a = sanitize_preferred(preferred_a, min_a);
    let mut b = sanitize_preferred(preferred_b, min_b);
    if !budget.is_finite() || a + b <= budget {
        return (a, b);
    }

    let mut excess = a + b - budget;
    // Step 1: compress only the wider side until both sides are equal or the budget is satisfied.
    if excess > 0.0 && a > b {
        let reduce = excess.min(a - b);
        a -= reduce;
        excess -= reduce;
    } else if excess > 0.0 && b > a {
        let reduce = excess.min(b - a);
        b -= reduce;
        excess -= reduce;
    }
    // Step 2: after equalization, split the remaining compression evenly; if one side hits its minimum first, the remainder transfers to the other side.
    if excess > 0.0 {
        let half = excess * 0.5;
        let reduce_a = half.min((a - min_a).max(0.0));
        let reduce_b = half.min((b - min_b).max(0.0));
        a -= reduce_a;
        b -= reduce_b;
        let remaining = (excess - reduce_a - reduce_b).max(0.0);
        if remaining > 0.0 {
            let cap_a = (a - min_a).max(0.0);
            let reduce = remaining.min(cap_a);
            a -= reduce;
            let remaining = remaining - reduce;
            let cap_b = (b - min_b).max(0.0);
            b -= remaining.min(cap_b);
        }
    }
    (a, b)
}

/// Compute this frame's complete sidebar geometry from content width, responsive layout, preferred widths, and the pane tree.
///
/// In docked mode the editor area first keeps `max(400, pane_tree_min_width)`; only the remaining budget is allocated to docked sidebars;
/// in compact mode both drawers share the `content_width - 48px` budget without encroaching on the editor area width.
#[must_use]
pub fn resolve_sidebar_geometry(
    content_width: f32,
    layout: ResponsiveWorkbenchLayout,
    preferred: SidebarWidths,
    root: &PaneNode,
) -> SidebarGeometry {
    let content_width = if content_width.is_finite() {
        content_width.max(0.0)
    } else {
        0.0
    };
    let preferred = SidebarWidths {
        workspace: normalize_preferred_width(
            preferred.workspace,
            WORKSPACE_SIDEBAR_MIN_WIDTH,
            WORKSPACE_SIDEBAR_DEFAULT_WIDTH,
        ),
        document: normalize_preferred_width(
            preferred.document,
            DOCUMENT_SIDEBAR_MIN_WIDTH,
            DOCUMENT_SIDEBAR_DEFAULT_WIDTH,
        ),
    };

    if layout.is_compact {
        let ws_drawer = layout.workspace_sidebar.is_drawer();
        let doc_drawer = layout.document_sidebar.is_drawer();
        let drawer_budget = (content_width - COMPACT_DRAWER_SCRIM_MARGIN).max(0.0);
        let (eff_ws, eff_doc) = allocate_two_widths(
            preferred.workspace,
            WORKSPACE_SIDEBAR_MIN_WIDTH,
            ws_drawer,
            preferred.document,
            DOCUMENT_SIDEBAR_MIN_WIDTH,
            doc_drawer,
            drawer_budget,
        );
        return SidebarGeometry {
            effective: SidebarWidths {
                workspace: eff_ws,
                document: eff_doc,
            },
            editor_width: content_width,
            editor_reserve: content_width,
        };
    }

    let ws_docked = layout.workspace_sidebar.is_docked();
    let doc_docked = layout.document_sidebar.is_docked();
    let min_sum = (if ws_docked {
        WORKSPACE_SIDEBAR_MIN_WIDTH
    } else {
        0.0
    }) + (if doc_docked {
        DOCUMENT_SIDEBAR_MIN_WIDTH
    } else {
        0.0
    });
    let desired_editor = SINGLE_EDITOR_MIN_WIDTH.max(pane_tree_min_width(root));
    let available_editor = (content_width - min_sum).max(0.0);
    let editor_reserve = desired_editor.min(available_editor);
    let budget = (content_width - editor_reserve).max(0.0);
    let (eff_ws, eff_doc) = allocate_two_widths(
        preferred.workspace,
        WORKSPACE_SIDEBAR_MIN_WIDTH,
        ws_docked,
        preferred.document,
        DOCUMENT_SIDEBAR_MIN_WIDTH,
        doc_docked,
        budget,
    );
    let editor_width = (content_width - eff_ws - eff_doc).max(0.0);
    SidebarGeometry {
        effective: SidebarWidths {
            workspace: eff_ws,
            document: eff_doc,
        },
        editor_width,
        editor_reserve,
    }
}

/// Resolve the current split node's effective ratio from the subtrees' pixel-minimum needs and the container's available span, never modifying the persisted ratio.
///
/// When the container cannot satisfy both sides' pixel minimums, fall back proportionally to the minimum needs, ensuring no pane is hidden and no panic occurs.
#[must_use]
pub fn resolve_effective_split_ratio(
    axis: SplitAxis,
    preferred_ratio: f32,
    first: &PaneNode,
    second: &PaneNode,
    container_span: f32,
) -> f32 {
    let available = (container_span - 1.0).max(0.0);
    if !available.is_finite() || available <= 0.0 {
        return 0.5;
    }
    let (first_min, second_min) = match axis {
        SplitAxis::Horizontal => (pane_tree_min_width(first), pane_tree_min_width(second)),
        SplitAxis::Vertical => (pane_tree_min_height(first), pane_tree_min_height(second)),
    };
    let lower = MIN_SPLIT_RATIO.max(first_min / available);
    let upper = MAX_SPLIT_RATIO.min(1.0 - second_min / available);
    if lower <= upper {
        let sanitized = if preferred_ratio.is_finite() {
            preferred_ratio
        } else {
            0.5
        };
        sanitized.clamp(lower, upper)
    } else {
        let total = first_min + second_min;
        if total > 0.0 && total.is_finite() {
            (first_min / total).clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO)
        } else {
            0.5
        }
    }
}

/// Compute one side's effective width during a drag: freezes the opposite side's effective width and clamps to `[min, max]`, staying safe even with abnormal bounds.
#[must_use]
pub fn resolve_sidebar_drag_width(
    side: SidebarSide,
    start_effective_width: f32,
    delta: f32,
    opposite_effective_width: f32,
    content_width: f32,
    editor_reserve: f32,
) -> f32 {
    let min = side.min_width();
    let sanitized_content = if content_width.is_finite() {
        content_width.max(0.0)
    } else {
        0.0
    };
    let sanitized_reserve = if editor_reserve.is_finite() {
        editor_reserve.max(0.0)
    } else {
        0.0
    };
    let sanitized_opposite = if opposite_effective_width.is_finite() {
        opposite_effective_width.max(0.0)
    } else {
        0.0
    };
    let max = (sanitized_content - sanitized_reserve - sanitized_opposite).max(min);
    let start = if start_effective_width.is_finite() {
        start_effective_width
    } else {
        min
    };
    let delta = if delta.is_finite() { delta } else { 0.0 };
    let candidate = start + delta;
    if candidate.is_nan() {
        return min;
    }
    candidate.clamp(min, max.max(min))
}

#[cfg(test)]
#[path = "../../tests/unit/sidebar_layout.rs"]
mod sidebar_layout_tests;
