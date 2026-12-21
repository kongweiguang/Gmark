// @author kongweiguang

//! 二叉 `PaneNode` 布局树与纯几何/路径操作辅助。
//!
//! 保持纯函数与确定性几何投影，使渲染布局、键盘跨窗格导航与持久化树完全共享单一真值。

use std::collections::BTreeSet;

use super::ids::{
    FocusDirection, MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, PaneError, PaneId, PaneRect, SplitAxis,
};

/// 窗口内容区的唯一递归布局节点；单文档场景同样表现为单个 `Leaf`。
#[derive(Clone, Debug, PartialEq)]
pub enum PaneNode {
    Leaf(PaneId),
    Split {
        axis: SplitAxis,
        ratio: f32,
        first: Box<PaneNode>,
        second: Box<PaneNode>,
    },
}

impl PaneNode {
    /// 构造叶子节点。
    #[must_use]
    pub const fn leaf(id: PaneId) -> Self {
        Self::Leaf(id)
    }

    /// 校验并构造拆分节点，将非有限值拒之门外并钳位比例到 `[0.1, 0.9]`。
    pub fn split(
        axis: SplitAxis,
        ratio: f32,
        first: Self,
        second: Self,
    ) -> Result<Self, PaneError> {
        let ratio = normalize_ratio(ratio)?;
        Ok(Self::Split {
            axis,
            ratio,
            first: Box::new(first),
            second: Box::new(second),
        })
    }

    /// 统计当前子树中的叶子总数。
    #[must_use]
    pub fn leaf_count(&self) -> usize {
        match self {
            Self::Leaf(_) => 1,
            Self::Split { first, second, .. } => first.leaf_count() + second.leaf_count(),
        }
    }

    /// 判断子树是否包含指定叶子。
    #[must_use]
    pub fn contains_pane(&self, pane: PaneId) -> bool {
        match self {
            Self::Leaf(id) => *id == pane,
            Self::Split { first, second, .. } => {
                first.contains_pane(pane) || second.contains_pane(pane)
            }
        }
    }
}

pub(crate) fn normalize_ratio(ratio: f32) -> Result<f32, PaneError> {
    if !ratio.is_finite() {
        return Err(PaneError::InvalidRatio);
    }
    Ok(ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO))
}

pub(crate) fn collect_ids(node: &PaneNode) -> BTreeSet<PaneId> {
    let mut ids = BTreeSet::new();
    collect_ids_into(node, &mut ids);
    ids
}

fn collect_ids_into(node: &PaneNode, ids: &mut BTreeSet<PaneId>) {
    match node {
        PaneNode::Leaf(id) => {
            ids.insert(*id);
        }
        PaneNode::Split { first, second, .. } => {
            collect_ids_into(first, ids);
            collect_ids_into(second, ids);
        }
    }
}

pub(crate) fn collect_ids_in_order(node: &PaneNode, out: &mut Vec<PaneId>) {
    match node {
        PaneNode::Leaf(id) => out.push(*id),
        PaneNode::Split { first, second, .. } => {
            collect_ids_in_order(first, out);
            collect_ids_in_order(second, out);
        }
    }
}

pub(crate) fn split_leaf(
    node: &mut PaneNode,
    target: PaneId,
    new_id: PaneId,
    axis: SplitAxis,
    ratio: f32,
    new_is_first: bool,
) -> bool {
    match node {
        PaneNode::Leaf(id) if *id == target => {
            let (first, second) = if new_is_first {
                (
                    Box::new(PaneNode::Leaf(new_id)),
                    Box::new(PaneNode::Leaf(target)),
                )
            } else {
                (
                    Box::new(PaneNode::Leaf(target)),
                    Box::new(PaneNode::Leaf(new_id)),
                )
            };
            *node = PaneNode::Split {
                axis,
                ratio,
                first,
                second,
            };
            true
        }
        PaneNode::Leaf(_) => false,
        PaneNode::Split { first, second, .. } => {
            if first.contains_pane(target) {
                split_leaf(first, target, new_id, axis, ratio, new_is_first)
            } else {
                split_leaf(second, target, new_id, axis, ratio, new_is_first)
            }
        }
    }
}

pub(crate) fn find_path(node: &PaneNode, pane: PaneId) -> Option<Vec<bool>> {
    match node {
        PaneNode::Leaf(id) if *id == pane => Some(Vec::new()),
        PaneNode::Leaf(_) => None,
        PaneNode::Split { first, second, .. } => {
            if let Some(mut path) = find_path(first, pane) {
                path.insert(0, false);
                Some(path)
            } else if let Some(mut path) = find_path(second, pane) {
                path.insert(0, true);
                Some(path)
            } else {
                None
            }
        }
    }
}

pub(crate) fn ratio_at_path(node: &PaneNode, path: &[bool]) -> Option<f32> {
    if path.is_empty() {
        return match node {
            PaneNode::Leaf(_) => None,
            PaneNode::Split { ratio, .. } => Some(*ratio),
        };
    }
    match node {
        PaneNode::Leaf(_) => None,
        PaneNode::Split { first, second, .. } => {
            if path[0] {
                ratio_at_path(second, &path[1..])
            } else {
                ratio_at_path(first, &path[1..])
            }
        }
    }
}

pub(crate) fn set_ratio_at_path(node: &mut PaneNode, path: &[bool], ratio: f32) -> bool {
    if path.is_empty() {
        return match node {
            PaneNode::Leaf(_) => false,
            PaneNode::Split { ratio: current, .. } => {
                *current = ratio;
                true
            }
        };
    }
    match node {
        PaneNode::Leaf(_) => false,
        PaneNode::Split { first, second, .. } => {
            if path[0] {
                set_ratio_at_path(second, &path[1..], ratio)
            } else {
                set_ratio_at_path(first, &path[1..], ratio)
            }
        }
    }
}

pub(crate) fn balance_node(node: &mut PaneNode) -> usize {
    match node {
        PaneNode::Leaf(_) => 1,
        PaneNode::Split {
            first,
            second,
            ratio,
            ..
        } => {
            let left = balance_node(first);
            let right = balance_node(second);
            let total = left.saturating_add(right).max(1);
            *ratio = (left as f32 / total as f32).clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO);
            left + right
        }
    }
}

pub(crate) fn leftmost_id(node: &PaneNode) -> PaneId {
    match node {
        PaneNode::Leaf(id) => *id,
        PaneNode::Split { first, .. } => leftmost_id(first),
    }
}

pub(crate) fn rightmost_id(node: &PaneNode) -> PaneId {
    match node {
        PaneNode::Leaf(id) => *id,
        PaneNode::Split { second, .. } => rightmost_id(second),
    }
}

/// 沿根到父节点路径折叠掉指定分支，返回替换后的子树和用于承接剩余标签的兄弟边界叶子。
pub(crate) fn collapse_branch(
    node: PaneNode,
    parent_path: &[bool],
    source_is_first: bool,
) -> (PaneNode, PaneId) {
    match node {
        PaneNode::Split { first, second, .. } if parent_path.is_empty() => {
            let sibling = if source_is_first { *second } else { *first };
            let target = if source_is_first {
                leftmost_id(&sibling)
            } else {
                rightmost_id(&sibling)
            };
            (sibling, target)
        }
        PaneNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            if parent_path[0] {
                let (updated, target) =
                    collapse_branch(*second, &parent_path[1..], source_is_first);
                (
                    PaneNode::Split {
                        axis,
                        ratio,
                        first,
                        second: Box::new(updated),
                    },
                    target,
                )
            } else {
                let (updated, target) = collapse_branch(*first, &parent_path[1..], source_is_first);
                (
                    PaneNode::Split {
                        axis,
                        ratio,
                        first: Box::new(updated),
                        second,
                    },
                    target,
                )
            }
        }
        PaneNode::Leaf(id) => (PaneNode::Leaf(id), id),
    }
}

/// 将整棵树投影为归一化坐标 `[0, 1] x [0, 1]` 下的确定性几何矩形列表。
pub fn collect_pane_rects(node: &PaneNode, rect: PaneRect, out: &mut Vec<(PaneId, PaneRect)>) {
    match node {
        PaneNode::Leaf(id) => out.push((*id, rect)),
        PaneNode::Split {
            axis,
            ratio,
            first,
            second,
        } => match axis {
            SplitAxis::Horizontal => {
                let first_width = rect.w * f64::from(*ratio);
                collect_pane_rects(
                    first,
                    PaneRect {
                        x: rect.x,
                        y: rect.y,
                        w: first_width,
                        h: rect.h,
                    },
                    out,
                );
                collect_pane_rects(
                    second,
                    PaneRect {
                        x: rect.x + first_width,
                        y: rect.y,
                        w: rect.w - first_width,
                        h: rect.h,
                    },
                    out,
                );
            }
            SplitAxis::Vertical => {
                let first_height = rect.h * f64::from(*ratio);
                collect_pane_rects(
                    first,
                    PaneRect {
                        x: rect.x,
                        y: rect.y,
                        w: rect.w,
                        h: first_height,
                    },
                    out,
                );
                collect_pane_rects(
                    second,
                    PaneRect {
                        x: rect.x,
                        y: rect.y + first_height,
                        w: rect.w,
                        h: rect.h - first_height,
                    },
                    out,
                );
            }
        },
    }
}

/// 将整棵树投影为指定像素容器 `(width, height)` 下的确定性几何矩形列表。
///
/// 与 `collect_pane_rects` 的区别：每层拆分比例经过 `ratio_resolver` 解析为
/// **有效比例**（尊重像素最小约束），与 `render_pane_node` 使用完全相同的几何数学，
/// 保证方向键焦点导航与实际渲染布局一致，绝不因原始偏好比例与有效比例漂移而选错相邻窗格。
///
/// `ratio_resolver` 签名为 `(axis, preferred_ratio, first, second, container_span) -> effective_ratio`，
/// 调用方应传入 `resolve_effective_split_ratio`。
pub fn collect_pane_rects_in_bounds(
    node: &PaneNode,
    width: f32,
    height: f32,
    ratio_resolver: &impl Fn(SplitAxis, f32, &PaneNode, &PaneNode, f32) -> f32,
    out: &mut Vec<(PaneId, PaneRect)>,
) {
    collect_pane_rects_in_bounds_at(
        node,
        0.0,
        0.0,
        f64::from(width),
        f64::from(height),
        ratio_resolver,
        out,
    );
}

/// `collect_pane_rects_in_bounds` 的递归内部实现，携带当前节点的像素原点与尺寸。
fn collect_pane_rects_in_bounds_at(
    node: &PaneNode,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    ratio_resolver: &impl Fn(SplitAxis, f32, &PaneNode, &PaneNode, f32) -> f32,
    out: &mut Vec<(PaneId, PaneRect)>,
) {
    match node {
        PaneNode::Leaf(id) => out.push((*id, PaneRect { x, y, w, h })),
        PaneNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let span = match axis {
                SplitAxis::Horizontal => w as f32,
                SplitAxis::Vertical => h as f32,
            };
            let effective = ratio_resolver(*axis, *ratio, first, second, span);
            let available = (span - 1.0).max(1.0);
            match axis {
                SplitAxis::Horizontal => {
                    let first_width = f64::from(available * effective);
                    collect_pane_rects_in_bounds_at(
                        first,
                        x,
                        y,
                        first_width,
                        h,
                        ratio_resolver,
                        out,
                    );
                    collect_pane_rects_in_bounds_at(
                        second,
                        x + first_width + 1.0,
                        y,
                        (w - first_width - 1.0).max(0.0),
                        h,
                        ratio_resolver,
                        out,
                    );
                }
                SplitAxis::Vertical => {
                    let first_height = f64::from(available * effective);
                    collect_pane_rects_in_bounds_at(
                        first,
                        x,
                        y,
                        w,
                        first_height,
                        ratio_resolver,
                        out,
                    );
                    collect_pane_rects_in_bounds_at(
                        second,
                        x,
                        y + first_height + 1.0,
                        w,
                        (h - first_height - 1.0).max(0.0),
                        ratio_resolver,
                        out,
                    );
                }
            }
        }
    }
}

/// 在给定方向上寻找最近且共边重叠的相邻叶子；若无共边重叠则退化为方向前方的最近中心叶子。
pub(crate) fn choose_adjacent_pane(
    from: PaneId,
    current: PaneRect,
    direction: FocusDirection,
    rects: &[(PaneId, PaneRect)],
) -> Option<PaneId> {
    const EPSILON: f64 = 1e-9;
    let mut candidates = Vec::new();
    for (id, rect) in rects.iter().copied() {
        if id == from {
            continue;
        }
        let overlap_x = (current.right().min(rect.right()) - current.x.max(rect.x)).max(0.0);
        let overlap_y = (current.bottom().min(rect.bottom()) - current.y.max(rect.y)).max(0.0);
        let (primary, secondary, aligned) = match direction {
            FocusDirection::Right => (
                (rect.x - current.right()).max(0.0),
                (rect.center_y() - current.center_y()).abs(),
                rect.x >= current.right() - EPSILON && overlap_y > EPSILON,
            ),
            FocusDirection::Left => (
                (current.x - rect.right()).max(0.0),
                (rect.center_y() - current.center_y()).abs(),
                rect.right() <= current.x + EPSILON && overlap_y > EPSILON,
            ),
            FocusDirection::Down => (
                (rect.y - current.bottom()).max(0.0),
                (rect.center_x() - current.center_x()).abs(),
                rect.y >= current.bottom() - EPSILON && overlap_x > EPSILON,
            ),
            FocusDirection::Up => (
                (current.y - rect.bottom()).max(0.0),
                (rect.center_x() - current.center_x()).abs(),
                rect.bottom() <= current.y + EPSILON && overlap_x > EPSILON,
            ),
        };
        if aligned {
            candidates.push((primary, secondary, id));
        }
    }
    if candidates.is_empty() {
        for (id, rect) in rects.iter().copied() {
            if id == from {
                continue;
            }
            let (ahead, primary, secondary) = match direction {
                FocusDirection::Right => (
                    rect.center_x() > current.center_x() + EPSILON,
                    (rect.center_x() - current.center_x()).max(0.0),
                    (rect.center_y() - current.center_y()).abs(),
                ),
                FocusDirection::Left => (
                    rect.center_x() < current.center_x() - EPSILON,
                    (current.center_x() - rect.center_x()).max(0.0),
                    (rect.center_y() - current.center_y()).abs(),
                ),
                FocusDirection::Down => (
                    rect.center_y() > current.center_y() + EPSILON,
                    (rect.center_y() - current.center_y()).max(0.0),
                    (rect.center_x() - current.center_x()).abs(),
                ),
                FocusDirection::Up => (
                    rect.center_y() < current.center_y() - EPSILON,
                    (current.center_y() - rect.center_y()).max(0.0),
                    (rect.center_x() - current.center_x()).abs(),
                ),
            };
            if ahead {
                candidates.push((primary, secondary, id));
            }
        }
    }
    candidates.sort_by(|left, right| {
        left.0
            .total_cmp(&right.0)
            .then_with(|| left.1.total_cmp(&right.1))
            .then_with(|| left.2.cmp(&right.2))
    });
    candidates.first().map(|(_, _, id)| *id)
}
