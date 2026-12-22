// @author kongweiguang

//! 工作台统一边界拖拽事务与几何推导（左右停靠侧栏与多窗格拆分线共享同一预览/提交状态机）。
//!
//! 关键不变量：
//! - 拖拽期间只更新 `preview_*` 预览值，绝不写入插槽偏好；松手时先代入释放点坐标，再按**净变化阈值**提交；
//! - 拖拽所有权经 `gmark_ui::ResizeDragCoordinator` 在窗口级互斥管理，Escape、失活、模态、切标签与失键（`!event.dragging()`）一律取消；
//! - 拖拽侧按 `preview_width` 渲染、对侧冻结在 `opposite_effective_width`；若起点对侧偏好被压缩则提交时同步写回以消除松手跳动；
//! - 渲染、生命周期校验与拖拽初始化共享同一 `effective_sidebar_geometry` 与 `pane_tree_container_size` 真值。

use gmark_ui::resize_drag::{ResizeDragCoordinator, ResizeDragToken};
use gmark_ui::theme::ThemeManager;
use gpui::*;

use crate::chrome::WorkbenchChromeSlot;
use crate::pane_tree::{MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, PaneNode, SplitAxis};

use super::Workbench;
use super::layout::ResponsiveWorkbenchLayout;
use super::sidebar_layout::{
    DOCUMENT_SIDEBAR_DEFAULT_WIDTH, SIDEBAR_DRAG_COMMIT_EPSILON, SPLIT_DRAG_COMMIT_EPSILON,
    SidebarGeometry, SidebarSide, WORKSPACE_SIDEBAR_DEFAULT_WIDTH, resolve_effective_split_ratio,
    resolve_sidebar_drag_width,
};

/// 预览值变化小于该阈值时跳过通知，避免高频鼠标移动刷爆重绘。
pub(super) const PREVIEW_EPSILON: f32 = 0.1;
/// 窗口内容尺寸变化超过该阈值（px）时取消活动拖拽，避免陈旧几何误提交。
pub(super) const DRAG_LIFECYCLE_SIZE_EPSILON: f32 = 0.5;
/// 判断对侧偏好是否被压缩的阈值（px）：偏好超出有效宽度该值以上视为被压缩。
pub(super) const OPPOSITE_COMPRESSED_EPSILON: f32 = 0.5;

/// 当前正在进行的工作台级边界拖拽会话。
#[derive(Clone, Debug)]
pub(super) enum WorkbenchResizeDrag {
    Sidebar {
        side: SidebarSide,
        start_x: f32,
        start_effective_width: f32,
        opposite_effective_width: f32,
        opposite_docked: bool,
        opposite_was_compressed: bool,
        start_content_size: (f32, f32),
        start_editor_width: f32,
        topology_revision: u64,
        drag_window_id: WindowId,
        owner_token: ResizeDragToken,
        preview_width: f32,
    },
    PaneSplit {
        path: Vec<bool>,
        axis: SplitAxis,
        start_pos: f32,
        start_ratio: f32,
        preview_ratio: f32,
        span: f32,
        start_content_size: (f32, f32),
        start_pane_size: (f32, f32),
        start_is_compact: bool,
        topology_revision: u64,
        drag_window_id: WindowId,
        owner_token: ResizeDragToken,
    },
}

impl WorkbenchResizeDrag {
    pub(super) fn owner(&self) -> (WindowId, ResizeDragToken) {
        match self {
            Self::Sidebar {
                drag_window_id,
                owner_token,
                ..
            }
            | Self::PaneSplit {
                drag_window_id,
                owner_token,
                ..
            } => (*drag_window_id, *owner_token),
        }
    }
}

/// 沿 `path` 查找目标拆分节点，返回其轴向与两个子树引用；路径无效或目标为叶子时返回 `None`。
pub(super) fn find_split_node_at_path<'a>(
    root: &'a PaneNode,
    path: &[bool],
) -> Option<(SplitAxis, &'a PaneNode, &'a PaneNode)> {
    let mut current = root;
    for &go_second in path {
        match current {
            PaneNode::Split { first, second, .. } => {
                current = if go_second { second } else { first };
            }
            PaneNode::Leaf(_) => return None,
        }
    }
    match current {
        PaneNode::Split {
            axis,
            first,
            second,
            ..
        } => Some((*axis, first, second)),
        PaneNode::Leaf(_) => None,
    }
}

/// 按当前容器可用宽高沿 `path` 推导目标拆分节点的轴向、有效比例与可用像素跨度。
pub(super) fn split_node_span(
    root: &PaneNode,
    path: &[bool],
    container_width: f32,
    container_height: f32,
) -> (SplitAxis, f32, f32) {
    let mut width = container_width.max(1.0);
    let mut height = container_height.max(1.0);
    let mut current = root;
    for &go_second in path {
        if let PaneNode::Split {
            axis,
            ratio,
            first,
            second,
        } = current
        {
            let span = match axis {
                SplitAxis::Horizontal => width,
                SplitAxis::Vertical => height,
            };
            let effective = resolve_effective_split_ratio(*axis, *ratio, first, second, span);
            let available = (span - 1.0).max(1.0);
            let fraction = if go_second {
                1.0 - effective
            } else {
                effective
            };
            match axis {
                SplitAxis::Horizontal => width = (available * fraction).max(1.0),
                SplitAxis::Vertical => height = (available * fraction).max(1.0),
            }
            current = if go_second { second } else { first };
        }
    }
    match current {
        PaneNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let span = match axis {
                SplitAxis::Horizontal => width.max(1.0),
                SplitAxis::Vertical => height.max(1.0),
            };
            let effective = resolve_effective_split_ratio(*axis, *ratio, first, second, span);
            let available = (span - 1.0).max(1.0);
            (*axis, effective, available)
        }
        PaneNode::Leaf(_) => (SplitAxis::Horizontal, 0.5, width.max(1.0)),
    }
}

impl Workbench {
    /// 计算本帧侧栏有效几何（单一真值）：若处于侧栏拖拽预览态则按起点绝对几何叠加预览宽度。
    pub(super) fn effective_sidebar_geometry(
        &self,
        window: &Window,
        layout: ResponsiveWorkbenchLayout,
    ) -> SidebarGeometry {
        let mut geometry = self.sidebar_geometry_for_layout(window, layout);
        if let Some(WorkbenchResizeDrag::Sidebar {
            side,
            preview_width,
            opposite_effective_width,
            start_effective_width,
            start_editor_width,
            ..
        }) = &self.modal_aux.resize_drag
        {
            match side {
                SidebarSide::Workspace => {
                    geometry.effective.workspace = *preview_width;
                    geometry.effective.document = *opposite_effective_width;
                }
                SidebarSide::Document => {
                    geometry.effective.workspace = *opposite_effective_width;
                    geometry.effective.document = *preview_width;
                }
            }
            geometry.editor_width =
                (start_editor_width + start_effective_width - preview_width).max(1.0);
        }
        geometry
    }

    /// 返回 `PaneTree` 容器的可用宽高：优先实测边界，首帧回退内容尺寸并统一从 `ThemeManager` 扣除状态栏高度。
    pub(super) fn pane_tree_container_size(&self, window: &Window, cx: &App) -> (f32, f32) {
        let status_bar_height = cx
            .try_global::<ThemeManager>()
            .map(|manager| manager.current_arc().dimensions.status_bar_height)
            .unwrap_or(0.0);
        let (_content_width, content_height) = super::layout::workbench_content_size(window);
        let layout = self.responsive_layout(window);
        let geometry = self.effective_sidebar_geometry(window, layout);

        // 拖拽侧栏预览期间直接使用推导出的编辑区宽度，绝不读取可能已反映上一预览帧的实测 bounds。
        if matches!(
            self.modal_aux.resize_drag,
            Some(WorkbenchResizeDrag::Sidebar { .. })
        ) {
            let width = geometry.editor_width.max(1.0);
            let mut height = content_height;
            if self.modal_aux.last_has_titlebar {
                height -= crate::chrome::WORKBENCH_TITLEBAR_HEIGHT;
            }
            if self.modal_aux.last_has_status_bar && status_bar_height > 0.0 {
                height -= status_bar_height;
            }
            return (width, height.max(1.0));
        }

        if let Some(bounds) = self.modal_aux.last_pane_tree_bounds.get() {
            let measured_w = f32::from(bounds.size.width);
            let measured_h = f32::from(bounds.size.height);
            return (measured_w.max(1.0), measured_h.max(1.0));
        }

        let width = geometry.editor_width.max(1.0);
        let mut height = content_height;
        if self.modal_aux.last_has_titlebar {
            height -= crate::chrome::WORKBENCH_TITLEBAR_HEIGHT;
        }
        if self.modal_aux.last_has_status_bar && status_bar_height > 0.0 {
            height -= status_bar_height;
        }
        (width, height.max(1.0))
    }

    /// 检查活动拖拽的生命周期有效性：窗口尺寸、树拓扑、模态、窗口身份或停靠态变化时立即取消。
    pub(super) fn validate_resize_drag_lifecycle(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drag) = self.modal_aux.resize_drag.clone() else {
            return false;
        };
        let mut should_cancel = self.overlays.has_modal();
        if !should_cancel {
            let (content_width, content_height) = super::layout::workbench_content_size(window);
            let layout = self.responsive_layout(window);
            match &drag {
                WorkbenchResizeDrag::Sidebar {
                    side,
                    opposite_docked,
                    start_content_size,
                    topology_revision,
                    ..
                } => {
                    if (content_width - start_content_size.0).abs() > DRAG_LIFECYCLE_SIZE_EPSILON
                        || (content_height - start_content_size.1).abs()
                            > DRAG_LIFECYCLE_SIZE_EPSILON
                        || self.pane_tree.topology_revision() != *topology_revision
                        || layout.is_compact
                    {
                        should_cancel = true;
                    } else {
                        let still_docked = match side {
                            SidebarSide::Workspace => layout.workspace_sidebar.is_docked(),
                            SidebarSide::Document => layout.document_sidebar.is_docked(),
                        };
                        let current_opposite_docked = match side {
                            SidebarSide::Workspace => layout.document_sidebar.is_docked(),
                            SidebarSide::Document => layout.workspace_sidebar.is_docked(),
                        };
                        if !still_docked || current_opposite_docked != *opposite_docked {
                            should_cancel = true;
                        }
                    }
                }
                WorkbenchResizeDrag::PaneSplit {
                    path,
                    axis,
                    start_content_size,
                    start_pane_size,
                    start_is_compact,
                    topology_revision,
                    ..
                } => {
                    if (content_width - start_content_size.0).abs() > DRAG_LIFECYCLE_SIZE_EPSILON
                        || (content_height - start_content_size.1).abs()
                            > DRAG_LIFECYCLE_SIZE_EPSILON
                        || self.pane_tree.topology_revision() != *topology_revision
                        || layout.is_compact != *start_is_compact
                    {
                        should_cancel = true;
                    } else {
                        let (pane_w, pane_h) = self.pane_tree_container_size(window, cx);
                        if (pane_w - start_pane_size.0).abs() > DRAG_LIFECYCLE_SIZE_EPSILON
                            || (pane_h - start_pane_size.1).abs() > DRAG_LIFECYCLE_SIZE_EPSILON
                        {
                            should_cancel = true;
                        } else {
                            match find_split_node_at_path(self.pane_tree.root(), path) {
                                Some((current_axis, _, _)) if current_axis == *axis => {}
                                _ => should_cancel = true,
                            }
                        }
                    }
                }
            }
        }
        let (drag_window_id, _) = drag.owner();
        if should_cancel || window.window_handle().window_id() != drag_window_id {
            self.clear_resize_drag_state(cx);
            return false;
        }
        true
    }

    /// 获取窗口级缩放拖拽令牌并绑定取消回调。
    pub(super) fn acquire_resize_drag_owner(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> ResizeDragToken {
        let weak = cx.entity().downgrade();
        ResizeDragCoordinator::begin(window, cx, move |app| {
            let _ = weak.update(app, |this, cx| {
                if this.modal_aux.resize_drag.take().is_some() {
                    cx.notify();
                }
            });
        })
    }

    /// 清除活动拖拽状态并释放协调器令牌：丢弃预览值绝不提交。
    pub(super) fn clear_resize_drag_state(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.modal_aux.resize_drag.take() else {
            return false;
        };
        let (window_id, token) = drag.owner();
        ResizeDragCoordinator::end(window_id, token, cx);
        cx.notify();
        true
    }

    /// 取消当前缩放拖拽（同时清除协调器中可能属于嵌入式插件分屏的活动拖拽）。
    pub fn cancel_resize_drag(&mut self, cx: &mut Context<Self>) -> bool {
        self.clear_resize_drag_state(cx)
    }

    /// 取消指定窗口上的任意活动缩放拖拽（工作台或插件内嵌分屏）。
    pub(super) fn cancel_all_window_resize_drags(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.clear_resize_drag_state(cx);
        ResizeDragCoordinator::cancel_window(window.window_handle().window_id(), cx);
    }

    /// 按当前指针坐标更新预览值，返回预览是否发生变化。
    fn update_resize_preview_at(&mut self, position: Point<Pixels>, window: &Window) -> bool {
        let Some(drag) = self.modal_aux.resize_drag.clone() else {
            return false;
        };
        match drag {
            WorkbenchResizeDrag::Sidebar {
                side,
                start_x,
                start_effective_width,
                opposite_effective_width,
                preview_width,
                ..
            } => {
                let delta = match side {
                    SidebarSide::Workspace => f32::from(position.x) - start_x,
                    SidebarSide::Document => start_x - f32::from(position.x),
                };
                let (content_width, _) = super::layout::workbench_content_size(window);
                let layout = self.responsive_layout(window);
                let geometry = self.sidebar_geometry_for_layout(window, layout);
                let next = resolve_sidebar_drag_width(
                    side,
                    start_effective_width,
                    delta,
                    opposite_effective_width,
                    content_width,
                    geometry.editor_reserve,
                );
                if (next - preview_width).abs() > PREVIEW_EPSILON {
                    if let Some(WorkbenchResizeDrag::Sidebar {
                        preview_width: current,
                        ..
                    }) = &mut self.modal_aux.resize_drag
                    {
                        *current = next;
                    }
                    return true;
                }
            }
            WorkbenchResizeDrag::PaneSplit {
                path,
                axis,
                start_pos,
                start_ratio,
                preview_ratio,
                span,
                ..
            } => {
                let current_pos = match axis {
                    SplitAxis::Horizontal => f32::from(position.x),
                    SplitAxis::Vertical => f32::from(position.y),
                };
                let raw_ratio = start_ratio + (current_pos - start_pos) / span.max(1.0);
                let next_ratio = match find_split_node_at_path(self.pane_tree.root(), &path) {
                    Some((node_axis, first, second)) => resolve_effective_split_ratio(
                        node_axis,
                        raw_ratio,
                        first,
                        second,
                        span + 1.0,
                    ),
                    None => raw_ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO),
                };
                if (next_ratio - preview_ratio).abs() > 0.0001 {
                    if let Some(WorkbenchResizeDrag::PaneSplit {
                        preview_ratio: current,
                        ..
                    }) = &mut self.modal_aux.resize_drag
                    {
                        *current = next_ratio;
                    }
                    return true;
                }
            }
        }
        false
    }

    /// 处理拖拽移动：失键（`!event.dragging()`）按取消处理，绝不把失焦/丢按键事件误提交。
    pub(super) fn apply_resize_drag_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.validate_resize_drag_lifecycle(window, cx) {
            return;
        }
        if !event.dragging() {
            self.clear_resize_drag_state(cx);
            return;
        }
        if self.update_resize_preview_at(event.position, window) {
            cx.notify();
        }
    }

    /// 结束拖拽：先把释放点坐标代入预览计算（防止快拖/出窗释放丢失最终位移），再按净变化阈值提交。
    pub(super) fn finish_resize_drag(
        &mut self,
        release_position: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.validate_resize_drag_lifecycle(window, cx) {
            return;
        }
        if let Some(pos) = release_position {
            let _ = self.update_resize_preview_at(pos, window);
        }
        let Some(drag) = self.modal_aux.resize_drag.take() else {
            return;
        };
        let (window_id, token) = drag.owner();
        ResizeDragCoordinator::end(window_id, token, cx);
        match drag {
            WorkbenchResizeDrag::Sidebar {
                side,
                start_effective_width,
                opposite_effective_width,
                opposite_docked,
                opposite_was_compressed,
                preview_width,
                ..
            } => {
                if (preview_width - start_effective_width).abs() > SIDEBAR_DRAG_COMMIT_EPSILON {
                    match side {
                        SidebarSide::Workspace => {
                            self.workspace_slot.set_sidebar_width(preview_width, cx);
                            if opposite_was_compressed && opposite_docked {
                                self.chrome_slot
                                    .set_document_sidebar_width(opposite_effective_width);
                            }
                        }
                        SidebarSide::Document => {
                            self.chrome_slot.set_document_sidebar_width(preview_width);
                            if opposite_was_compressed && opposite_docked {
                                self.workspace_slot
                                    .set_sidebar_width(opposite_effective_width, cx);
                            }
                        }
                    }
                }
            }
            WorkbenchResizeDrag::PaneSplit {
                path,
                start_ratio,
                preview_ratio,
                ..
            } => {
                if (preview_ratio - start_ratio).abs() > SPLIT_DRAG_COMMIT_EPSILON {
                    let _ = self.pane_tree.set_split_ratio_at_path(&path, preview_ratio);
                }
            }
        }
        cx.notify();
    }

    /// 双击侧栏手柄时重置对应侧栏偏好宽度并取消活动拖拽。
    pub(super) fn reset_sidebar_width_to_default(
        &mut self,
        side: SidebarSide,
        cx: &mut Context<Self>,
    ) {
        match side {
            SidebarSide::Workspace => {
                self.workspace_slot
                    .set_sidebar_width(WORKSPACE_SIDEBAR_DEFAULT_WIDTH, cx);
            }
            SidebarSide::Document => {
                self.chrome_slot
                    .set_document_sidebar_width(DOCUMENT_SIDEBAR_DEFAULT_WIDTH);
            }
        }
        self.clear_resize_drag_state(cx);
        cx.notify();
    }
}
