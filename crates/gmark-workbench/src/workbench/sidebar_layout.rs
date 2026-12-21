// @author kongweiguang

//! 工作台侧栏动态宽度预算（单一权威纯布局核心）。
//!
//! 关键不变量：
//! - 偏好宽度只表达用户意图，有效宽度每帧从真实内容宽度推导，绝不把有效宽度写回偏好；
//! - 停靠模式下主编辑区始终优先保留 `SINGLE_EDITOR_MIN_WIDTH` 与当前 `PaneTree` 最小几何宽度；
//! - 紧凑抽屉模式下双侧抽屉共享 `content_width - 48px` 预算，绝不重叠并始终保留遮罩露出；
//! - 所有边界输入（非有限值、非正数、极小预算）都安全回退，不 panic、不溢出。

use super::layout::ResponsiveWorkbenchLayout;
use crate::pane_tree::{MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, PaneNode, SplitAxis};

/// 左侧工作区文件树默认偏好宽度。
pub const WORKSPACE_SIDEBAR_DEFAULT_WIDTH: f32 = 256.0;
/// 左侧工作区文件树最小宽度（px）。
///
/// 根行五按钮工具栏为 104px，叠加行内边距、缩进、图标与根名最小宽度共需 177px，
/// 而 `200px` 侧栏扣除滚动区 16px 水平内边距与 1px 边框后可用 183px，刚好完整容纳；
/// `180px` 下单边仅剩 163px，会裁剪工具栏右侧按钮，因此保留 200px 下限。
pub const WORKSPACE_SIDEBAR_MIN_WIDTH: f32 = 200.0;
/// 右侧文档导航侧栏默认偏好宽度。
pub const DOCUMENT_SIDEBAR_DEFAULT_WIDTH: f32 = 248.0;
/// 右侧文档导航侧栏最小宽度。
pub const DOCUMENT_SIDEBAR_MIN_WIDTH: f32 = 160.0;
/// 单编辑区的最小保留宽度（停靠模式下优先保证）。
pub const SINGLE_EDITOR_MIN_WIDTH: f32 = 400.0;
/// 单个窗格叶子的最小宽度。
pub const PANE_LEAF_MIN_WIDTH: f32 = 200.0;
/// 单个窗格叶子的最小高度。
pub const PANE_LEAF_MIN_HEIGHT: f32 = 120.0;
/// 紧凑抽屉模式下必须保留给遮罩的露出宽度。
pub const COMPACT_DRAWER_SCRIM_MARGIN: f32 = 48.0;
/// 侧栏偏好宽度的防御性存储上限（仅防止异常存储值，不是视觉最大宽度）。
pub const SIDEBAR_WIDTH_STORAGE_MAX: f32 = 32_768.0;
/// 侧栏拖拽净变化提交阈值（px）：预览宽度与起始有效宽度之差超过该值才提交，
/// 保证拖走再拖回原位时绝不覆盖被压缩的偏好宽度。
pub const SIDEBAR_DRAG_COMMIT_EPSILON: f32 = 1.5;
/// 拆分比例拖拽净变化提交阈值（ratio）：预览比例与起始比例之差超过该值才提交。
pub const SPLIT_DRAG_COMMIT_EPSILON: f32 = 0.001;

/// 侧栏方位标识，供拖拽宽度解析选择对应最小宽度。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarSide {
    Workspace,
    Document,
}

impl SidebarSide {
    /// 返回该侧栏的最小有效宽度。
    #[must_use]
    pub const fn min_width(self) -> f32 {
        match self {
            Self::Workspace => WORKSPACE_SIDEBAR_MIN_WIDTH,
            Self::Document => DOCUMENT_SIDEBAR_MIN_WIDTH,
        }
    }
}

/// 左右侧栏的一对宽度值（偏好或有效）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SidebarWidths {
    pub workspace: f32,
    pub document: f32,
}

/// 单帧侧栏有效布局的纯计算结果。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SidebarGeometry {
    pub effective: SidebarWidths,
    pub editor_width: f32,
    pub editor_reserve: f32,
}

/// 将偏好宽度规范到配置范围：非有限或非正数回退默认值，其余按最小值与存储上限钳制。
#[must_use]
pub fn normalize_preferred_width(width: f32, min: f32, default: f32) -> f32 {
    if !width.is_finite() || width <= 0.0 {
        return default;
    }
    let upper = SIDEBAR_WIDTH_STORAGE_MAX.max(min);
    width.clamp(min, upper)
}

/// 清洗运行时宽度更新：非有限值返回 `None`（调用方应保留既有宽度），
/// 其余按 `[min, SIDEBAR_WIDTH_STORAGE_MAX]` 钳制后返回 `Some`。
///
/// 与 `normalize_preferred_width` 的区别：后者用于初始化/恢复默认值，
/// 本函数用于运行时 setter，NaN/Inf 等非法输入绝不重置用户已设置的宽度。
#[must_use]
pub fn sanitize_runtime_width_update(width: f32, min: f32) -> Option<f32> {
    if !width.is_finite() {
        return None;
    }
    let upper = SIDEBAR_WIDTH_STORAGE_MAX.max(min);
    Some(width.clamp(min, upper))
}

/// 计算 `PaneTree` 在最小叶子尺寸约束下的最小宽度。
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

/// 计算 `PaneTree` 在最小叶子尺寸约束下的最小高度。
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

/// 清洗运行时传入的最小值与预算，避免异常配置导致 NaN 传播。
fn sanitize_min(min: f32) -> f32 {
    if min.is_finite() && min > 0.0 {
        min
    } else {
        0.0
    }
}

/// 清洗运行时传入的偏好宽度；异常值回退到最小值，保证分配结果始终有限。
fn sanitize_preferred(preferred: f32, min: f32) -> f32 {
    let min = sanitize_min(min);
    if preferred.is_finite() && preferred > 0.0 {
        preferred.max(min)
    } else {
        min
    }
}

/// 清洗预算：NaN 视为 0，正无穷保持正无穷以自然返回全部偏好宽度。
fn sanitize_budget(budget: f32) -> f32 {
    if budget.is_nan() { 0.0 } else { budget }
}

/// 单侧激活时的预算分配：预算不足下限时返回可用预算，绝不超出预算。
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

/// 在两侧之间分配共享宽度预算，顺序无关并优先压缩较宽一侧。
///
/// 设计意图：两侧同时打开且预算不足时，先以较大侧独自让出空间直到两侧等高；
/// 剩余压缩量均摊，且任何一侧都不低于自身最小宽度；预算低于双侧最小宽度之和时
/// 按最小宽度比例等比压缩，确保总和严格等于预算且永不溢出。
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
    // 第一步：仅压缩较大的一侧，直到两侧等高或预算已满足。
    if excess > 0.0 && a > b {
        let reduce = excess.min(a - b);
        a -= reduce;
        excess -= reduce;
    } else if excess > 0.0 && b > a {
        let reduce = excess.min(b - a);
        b -= reduce;
        excess -= reduce;
    }
    // 第二步：等高后均摊剩余压缩量，若一侧先触及最小宽度，剩余量转移到另一侧。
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

/// 从内容宽度、响应式布局、偏好宽度与窗格树计算本帧完整侧栏几何。
///
/// 停靠模式优先保证编辑区保留 `max(400, pane_tree_min_width)`，剩余预算才分配给停靠侧栏；
/// 紧凑模式双侧抽屉共享 `content_width - 48px` 预算且不挤占编辑区宽度。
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

/// 按子树的像素最小需求与容器可用跨度解析当前拆分节点的有效比例，绝不修改持久化比例。
///
/// 当容器无法同时满足两侧像素最小值时按最小需求比例回退，保证任何窗格都不会被隐藏或 panic。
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

/// 计算拖拽中的单侧有效宽度：冻结对侧有效宽度并钳制到 `[min, max]`，上下界异常时也安全。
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
