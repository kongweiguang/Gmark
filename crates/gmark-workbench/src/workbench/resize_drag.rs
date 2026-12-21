// @author kongweiguang

//! 工作台统一边界拖拽：左右停靠侧栏与多窗格拆分线共享同一预览/提交状态机。
//!
//! 关键不变量：
//! - 拖拽期间只更新 `preview_*` 预览值，绝不写入插槽偏好；松手时按**净变化阈值**提交，
//!   保证 Escape 可干净取消、无操作点击与拖走再拖回绝不覆盖被压缩的偏好宽度；
//! - 拖拽侧按 `preview_width` 渲染、对侧冻结在 `opposite_effective_width`，dragging 一侧绝不推挤另一侧；
//! - 若拖拽起点对侧偏好被压缩（`opposite_was_compressed`），提交时同步写回对侧有效宽度，
//!   保证鼠标松开前后几何完全一致（零 release jump）；
//! - 8px 命中区跨越 1px 边框居中，内部 2px 强调条仅改变颜色绝不改变布局边界；
//! - 所有交互绝不调用 `window.focus(...)`，不得抢占搜索框等现有键盘焦点；
//! - 窗口尺寸/树拓扑/模态变化时自动取消活动拖拽，绝不残留陈旧的 `span`/`path`/`opposite_effective_width`。

use gpui::{prelude::FluentBuilder, *};

use crate::chrome::WorkbenchChromeSlot;
use crate::pane_tree::{MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, PaneNode, SplitAxis};

use super::Workbench;
use super::sidebar_layout::{
    DOCUMENT_SIDEBAR_DEFAULT_WIDTH, SIDEBAR_DRAG_COMMIT_EPSILON, SPLIT_DRAG_COMMIT_EPSILON,
    SidebarSide, WORKSPACE_SIDEBAR_DEFAULT_WIDTH, resolve_effective_split_ratio,
    resolve_sidebar_drag_width,
};

/// 缩放手柄命中区宽度（px）：居中跨越 1px 边框，两侧各延伸约 4px。
const RESIZE_HANDLE_HIT_PX: f32 = 8.0;
/// 强调条粗细（px）：居中绘制于命中区内，仅改颜色绝不参与布局。
const RESIZE_ACCENT_BAR_PX: f32 = 2.0;
/// 预览值变化小于该阈值时跳过通知，避免高频鼠标移动刷爆重绘。
const PREVIEW_EPSILON: f32 = 0.1;
/// 窗口内容尺寸变化超过该阈值（px）时取消活动拖拽，避免陈旧几何误提交。
const DRAG_LIFECYCLE_SIZE_EPSILON: f32 = 0.5;
/// 判断对侧偏好是否被压缩的阈值（px）：偏好超出有效宽度该值以上视为被压缩。
const OPPOSITE_COMPRESSED_EPSILON: f32 = 0.5;

/// 当前正在进行的工作台级边界拖拽会话。
#[derive(Clone, Debug)]
pub(super) enum WorkbenchResizeDrag {
    Sidebar {
        side: SidebarSide,
        start_x: f32,
        start_effective_width: f32,
        opposite_effective_width: f32,
        /// 拖拽起点时对侧侧栏是否处于停靠态（只有停靠态才可能被压缩）。
        opposite_docked: bool,
        /// 拖拽起点时对侧偏好宽度是否被窗口压缩（仅当对侧停靠且偏好 > 有效宽度 + 0.5px）。
        opposite_was_compressed: bool,
        /// 拖拽起点时的内容区尺寸，用于窗口缩放时取消陈旧拖拽。
        start_content_size: (f32, f32),
        /// 拖拽起点时实测/解析的编辑区宽度，用于预览期间按绝对几何计算 pane 容器宽度，
        /// 绝不累加 delta 到已反映上一预览帧的 `last_pane_tree_bounds`。
        start_editor_width: f32,
        /// 拖拽起点时的树拓扑修订号，用于检测拖拽期间树结构变化。
        topology_revision: u64,
        /// 发起拖拽的窗口 ID，用于将 Escape 拦截器限定到该窗口。
        drag_window_id: WindowId,
        preview_width: f32,
    },
    PaneSplit {
        path: Vec<bool>,
        axis: SplitAxis,
        start_pos: f32,
        start_ratio: f32,
        preview_ratio: f32,
        span: f32,
        /// 拖拽起点时的内容区尺寸，用于窗口缩放时取消陈旧拖拽。
        start_content_size: (f32, f32),
        /// 拖拽起点时的 pane 容器尺寸，用于窗口缩放时取消陈旧拖拽。
        start_pane_size: (f32, f32),
        /// 拖拽起点时是否处于紧凑布局；仅当紧凑状态发生变化时才取消，
        /// 保证用户在 <900px 紧凑窗口内仍可正常拖拽拆分线。
        start_is_compact: bool,
        /// 拖拽起点时的树拓扑修订号，用于检测拖拽期间树结构变化。
        topology_revision: u64,
        /// 发起拖拽的窗口 ID，用于将 Escape 拦截器限定到该窗口。
        drag_window_id: WindowId,
    },
}

/// 沿 `path` 查找目标拆分节点，返回其轴向与两个子树引用；路径无效或目标为叶子时返回 `None`。
fn find_split_node_at_path<'a>(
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

/// 按当前窗口尺寸与侧栏宽度推算 `PaneTree` 容器可用宽高，并解析目标拆分节点的轴向、有效比例与可用像素跨度。
///
/// 沿路径逐层使用 `resolve_effective_split_ratio` 推导有效比例，保证拖拽与渲染使用完全相同的几何数学，
/// 返回的 `available_span = (span - 1.0).max(1.0)` 使指针移动与分隔线位移 1:1。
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
    /// 返回 `PaneTree` 容器的可用宽高：优先使用实测边界（`last_pane_tree_bounds`），
    /// 首帧尚未绘制时回退到内容尺寸估算（仅在 Chrome 元素实际存在时扣除标题栏/状态栏高度）。
    ///
    /// 侧栏拖拽预览期间编辑区宽度按拖拽起点的绝对几何计算：
    /// `width = start_editor_width + start_effective_width - preview_width`，
    /// 对左右侧栏统一适用，绝不累加 delta 到已反映上一预览帧的 `last_pane_tree_bounds`，
    /// 保证同一时刻发起的分屏拖拽按预览几何 1:1 跟随指针且无符号错误/累积漂移。
    pub(super) fn pane_tree_container_size(
        &self,
        window: &Window,
        status_bar_height: f32,
    ) -> (f32, f32) {
        let (_content_width, content_height) = super::layout::workbench_content_size(window);
        let layout = self.responsive_layout(window);
        let mut geometry = self.sidebar_geometry_for_layout(window, layout);

        // 侧栏拖拽预览期间：编辑区宽度按起点绝对几何推导，绝不基于实测 bounds 累加 delta。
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
            // 统一公式：编辑区宽度 = 起点编辑区宽度 + 起点拖拽侧宽度 - 预览宽度。
            // 左侧栏变宽 → 编辑区变窄；右侧栏变宽 → 编辑区同样变窄（符号由公式自然处理）。
            geometry.editor_width =
                (start_editor_width + start_effective_width - preview_width).max(1.0);
        }

        // 拖拽期间直接使用推导出的编辑区宽度，绝不读取可能已包含上一预览帧的实测 bounds。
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

        // 优先使用实测边界：垂直拆分手柄与物理分隔线严格对齐，不受标题栏/状态栏高度假设影响。
        if let Some(bounds) = self.modal_aux.last_pane_tree_bounds.get() {
            let measured_w = f32::from(bounds.size.width);
            let measured_h = f32::from(bounds.size.height);
            return (measured_w.max(1.0), measured_h.max(1.0));
        }

        // 首帧回退：仅在实际存在对应 Chrome 元素时才扣除其高度。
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

    /// 检查活动拖拽的生命周期有效性：窗口尺寸变化、树拓扑变化、模态打开或侧栏停靠态变化时取消拖拽。
    ///
    /// 返回 `true` 表示拖拽仍然有效，`false` 表示已取消或原本不存在。
    /// 在 `render` 起点、`apply_resize_drag_move` 入口与 `finish_resize_drag` 提交前调用，
    /// 保证陈旧的 `opposite_effective_width`/`span`/`path` 绝不被提交到错误目标。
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
                    // 内容区尺寸变化 > 0.5px、树拓扑 revisions 变化或进入紧凑布局 → 取消。
                    if (content_width - start_content_size.0).abs() > DRAG_LIFECYCLE_SIZE_EPSILON
                        || (content_height - start_content_size.1).abs()
                            > DRAG_LIFECYCLE_SIZE_EPSILON
                        || self.pane_tree.topology_revision() != *topology_revision
                        || layout.is_compact
                    {
                        should_cancel = true;
                    } else {
                        // 拖拽的侧栏必须仍处于停靠态，否则取消。
                        let still_docked = match side {
                            SidebarSide::Workspace => layout.workspace_sidebar.is_docked(),
                            SidebarSide::Document => layout.document_sidebar.is_docked(),
                        };
                        if !still_docked {
                            should_cancel = true;
                        } else {
                            // 对侧停靠态发生变化（如被压缩的对侧在拖拽中被关闭）→ 取消，
                            // 防止 finish_resize_drag 把陈旧的 opposite_effective_width
                            // 提交到已隐藏的对侧侧栏。
                            let current_opposite_docked = match side {
                                SidebarSide::Workspace => layout.document_sidebar.is_docked(),
                                SidebarSide::Document => layout.workspace_sidebar.is_docked(),
                            };
                            if current_opposite_docked != *opposite_docked {
                                should_cancel = true;
                            }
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
                    // 内容区尺寸变化 > 0.5px、树拓扑 revisions 变化、
                    // 或紧凑状态相对拖拽起点发生翻转 → 取消。
                    // 注意：紧凑窗口内发起的拆分拖拽必须允许继续（start_is_compact == true
                    // 且当前仍是紧凑态时不取消），仅在跨越 900px 断点时才取消。
                    if (content_width - start_content_size.0).abs() > DRAG_LIFECYCLE_SIZE_EPSILON
                        || (content_height - start_content_size.1).abs()
                            > DRAG_LIFECYCLE_SIZE_EPSILON
                        || self.pane_tree.topology_revision() != *topology_revision
                        || layout.is_compact != *start_is_compact
                    {
                        should_cancel = true;
                    } else {
                        // pane 容器尺寸不得漂移（窗口缩放已由 content_size 检查覆盖，
                        // 此处防御性检查实测 bounds 是否与起点一致）。
                        let (pane_w, pane_h) = self.pane_tree_container_size(window, 0.0);
                        if (pane_w - start_pane_size.0).abs() > DRAG_LIFECYCLE_SIZE_EPSILON
                            || (pane_h - start_pane_size.1).abs() > DRAG_LIFECYCLE_SIZE_EPSILON
                        {
                            should_cancel = true;
                        } else {
                            // 目标路径必须仍指向同轴向的拆分节点。
                            match find_split_node_at_path(self.pane_tree.root(), path) {
                                Some((current_axis, _, _)) if current_axis == *axis => {}
                                _ => should_cancel = true,
                            }
                        }
                    }
                }
            }
        }
        if should_cancel {
            self.clear_resize_drag_state(cx);
            return false;
        }
        // 防御性检查：拖拽必须属于当前窗口，跨窗口的陈旧状态绝不继续有效。
        let drag_window_matches = match &drag {
            WorkbenchResizeDrag::Sidebar { drag_window_id, .. }
            | WorkbenchResizeDrag::PaneSplit { drag_window_id, .. } => {
                window.window_handle().window_id() == *drag_window_id
            }
        };
        if !drag_window_matches {
            self.clear_resize_drag_state(cx);
            return false;
        }
        true
    }

    /// 渲染居中于命中区内的 2px 强调条：默认透明、悬停 `accent_hover`、拖拽中 `accent`，纯颜色变化零布局偏移。
    ///
    /// 活动拖拽时禁用 `group_hover`，保证强调色绝不被悬停色覆盖。
    fn render_resize_accent_bar(
        is_row_resize: bool,
        group: SharedString,
        is_active_drag: bool,
        accent: Hsla,
        accent_hover: Hsla,
    ) -> AnyElement {
        let bar = if is_active_drag {
            div().bg(accent)
        } else {
            div()
                .bg(gpui::transparent_black())
                .group_hover(group, move |s| s.bg(accent_hover))
        };
        if is_row_resize {
            bar.h(px(RESIZE_ACCENT_BAR_PX)).w_full().into_any_element()
        } else {
            bar.w(px(RESIZE_ACCENT_BAR_PX)).h_full().into_any_element()
        }
    }

    /// 渲染停靠侧栏的 8px 绝对定位调宽手柄，挂载于主工作台行最后作为覆盖层。
    ///
    /// 手柄以 `effective_width - 4px` 居中跨越侧栏边界：左右各 4px 命中区与 2px 强调条
    /// 均位于侧栏和 pane 树容器之上，既不裁剪也不遮挡，且不占任何布局空间。
    /// `.occlude()` 保证手柄覆盖的半区点击绝不穿透到底层窗格抢占焦点。
    /// `on_mouse_up`/`on_mouse_up_out` 与拆分手柄一致，保证快速 down+up 即使在下一帧
    /// 背景重绘之前到达也绝不会残留陈旧的武装拖拽。
    fn render_sidebar_resize_handle(
        &self,
        side: SidebarSide,
        width: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.global::<gmark_ui::theme::ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        let accent = wb.accent;
        let accent_hover = wb.accent_hover;
        let is_active_drag = matches!(
            &self.modal_aux.resize_drag,
            Some(WorkbenchResizeDrag::Sidebar {
                side: active_side,
                ..
            }) if *active_side == side
        );
        let selector = match side {
            SidebarSide::Workspace => "wb-workspace-resize-handle",
            SidebarSide::Document => "wb-document-sidebar-resize-handle",
        };
        let selector_owned = selector.to_owned();
        let group: SharedString = format!("{selector}-group").into();
        let handle_id = SharedString::from(selector_owned.clone());
        let listen_side = side;

        div()
            .id(handle_id)
            .debug_selector(move || selector_owned.clone())
            .group(group.clone())
            .absolute()
            .top_0()
            .bottom_0()
            .occlude()
            .when(side == SidebarSide::Workspace, |el| {
                el.left(px(width - 4.0))
            })
            .when(side == SidebarSide::Document, |el| {
                el.right(px(width - 4.0))
            })
            .w(px(RESIZE_HANDLE_HIT_PX))
            .flex()
            .justify_center()
            .cursor_col_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    // 活动模态弹窗期间忽略一切缩放交互。
                    if this.overlays.has_modal() {
                        cx.stop_propagation();
                        return;
                    }
                    // 三击及以上：忽略，绝不再武装拖拽或重复重置。
                    if event.click_count >= 3 {
                        cx.stop_propagation();
                        return;
                    }
                    // 双击重置为默认偏好宽度，且绝不残留拖拽状态。
                    if event.click_count == 2 {
                        match listen_side {
                            SidebarSide::Workspace => {
                                this.workspace_slot
                                    .set_sidebar_width(WORKSPACE_SIDEBAR_DEFAULT_WIDTH, cx);
                            }
                            SidebarSide::Document => {
                                this.chrome_slot
                                    .set_document_sidebar_width(DOCUMENT_SIDEBAR_DEFAULT_WIDTH);
                            }
                        }
                        this.clear_resize_drag_state(cx);
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    let layout = this.responsive_layout(window);
                    let docked = match listen_side {
                        SidebarSide::Workspace => layout.workspace_sidebar.is_docked(),
                        SidebarSide::Document => layout.document_sidebar.is_docked(),
                    };
                    if !docked {
                        return;
                    }
                    let geometry = this.sidebar_geometry_for_layout(window, layout);
                    let (start_effective_width, opposite_effective_width) = match listen_side {
                        SidebarSide::Workspace => {
                            (geometry.effective.workspace, geometry.effective.document)
                        }
                        SidebarSide::Document => {
                            (geometry.effective.document, geometry.effective.workspace)
                        }
                    };
                    // 对侧是否停靠：只有停靠态的对侧才可能被窗口压缩，
                    // 已关闭（Hidden）的对侧偏好宽度绝不能被拖拽提交覆盖。
                    let opposite_docked = match listen_side {
                        SidebarSide::Workspace => layout.document_sidebar.is_docked(),
                        SidebarSide::Document => layout.workspace_sidebar.is_docked(),
                    };
                    // 判断对侧偏好是否被压缩：仅当对侧停靠且偏好宽度超出有效宽度 0.5px 以上。
                    let opposite_preferred = match listen_side {
                        SidebarSide::Workspace => this
                            .chrome_slot
                            .document_sidebar_width()
                            .unwrap_or(DOCUMENT_SIDEBAR_DEFAULT_WIDTH),
                        SidebarSide::Document => this
                            .workspace_slot
                            .sidebar_width()
                            .unwrap_or(WORKSPACE_SIDEBAR_DEFAULT_WIDTH),
                    };
                    let opposite_was_compressed = opposite_docked
                        && opposite_preferred
                            > opposite_effective_width + OPPOSITE_COMPRESSED_EPSILON;
                    let (content_width, content_height) =
                        super::layout::workbench_content_size(window);
                    let drag_window_id = window.window_handle().window_id();
                    let topology_revision = this.pane_tree.topology_revision();
                    // 捕获拖拽起点时的编辑区宽度（实测优先、回退解析值），
                    // 供预览期间按绝对几何计算 pane 容器宽度，绝不累加 delta。
                    let start_editor_width = this
                        .modal_aux
                        .last_pane_tree_bounds
                        .get()
                        .map(|bounds| f32::from(bounds.size.width))
                        .unwrap_or(geometry.editor_width);
                    this.modal_aux.resize_drag = Some(WorkbenchResizeDrag::Sidebar {
                        side: listen_side,
                        start_x: f32::from(event.position.x),
                        start_effective_width,
                        opposite_effective_width,
                        opposite_docked,
                        opposite_was_compressed,
                        start_content_size: (content_width, content_height),
                        start_editor_width,
                        topology_revision,
                        drag_window_id,
                        preview_width: start_effective_width,
                    });
                    this.arm_resize_drag_escape_interceptor(window, cx);
                    cx.notify();
                    cx.stop_propagation();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.finish_resize_drag(window, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.finish_resize_drag(window, cx);
                }),
            )
            .child(Self::render_resize_accent_bar(
                false,
                group,
                is_active_drag,
                accent,
                accent_hover,
            ))
            .into_any_element()
    }

    /// 渲染左侧停靠工作区侧栏的覆盖式调宽手柄（仅停靠态由调用方挂载）。
    pub(super) fn render_workspace_sidebar_resize_handle(
        &self,
        effective_ws_width: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.render_sidebar_resize_handle(SidebarSide::Workspace, effective_ws_width, cx)
    }

    /// 渲染右侧停靠文档侧栏的覆盖式调宽手柄（仅停靠态由调用方挂载）。
    pub(super) fn render_document_sidebar_resize_handle(
        &self,
        effective_doc_width: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.render_sidebar_resize_handle(SidebarSide::Document, effective_doc_width, cx)
    }

    /// 渲染 1px 视觉分隔线（不承载交互，交互手柄由 `render_split_handle` 叠放于分割容器最后）。
    pub(super) fn render_split_divider(&self, axis: SplitAxis, divider_color: Hsla) -> AnyElement {
        match axis {
            SplitAxis::Horizontal => div()
                .w(px(1.0))
                .h_full()
                .flex_shrink_0()
                .bg(divider_color)
                .into_any_element(),
            SplitAxis::Vertical => div()
                .h(px(1.0))
                .w_full()
                .flex_shrink_0()
                .bg(divider_color)
                .into_any_element(),
        }
    }

    /// 渲染叠放在分割容器最上层的 8px 透明拆分拖拽手柄（横向用 `col_resize`，纵向用 `row_resize`）。
    ///
    /// `first_span` 以 `first_span - 3.5px` 居中跨过 1px 分隔线；作为 `second` 之后的绝对子元素，
    /// 两侧 4px 命中区与 2px 强调条始终高于两个窗格，绝不出现半幅被遮挡。
    /// `.occlude()` 保证手柄覆盖的半区点击绝不穿透到底层窗格抢占焦点。
    pub(super) fn render_split_handle(
        &self,
        axis: SplitAxis,
        path: Vec<bool>,
        first_span: f32,
        status_bar_height: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.global::<gmark_ui::theme::ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        let accent = wb.accent;
        let accent_hover = wb.accent_hover;
        let path_key: String = if path.is_empty() {
            "root".to_owned()
        } else {
            path.iter().map(|b| if *b { '1' } else { '0' }).collect()
        };
        let selector = format!("wb-pane-split-handle-{path_key}");
        let group: SharedString = format!("{selector}-group").into();
        let handle_id = SharedString::from(selector.clone());
        let is_active_drag = matches!(
            &self.modal_aux.resize_drag,
            Some(WorkbenchResizeDrag::PaneSplit { path: active_path, .. }) if *active_path == path
        );

        let on_mouse_down = |drag_path: Vec<bool>| {
            cx.listener(
                move |this: &mut Workbench,
                      event: &MouseDownEvent,
                      window: &mut Window,
                      cx: &mut Context<Workbench>| {
                    // 活动模态弹窗期间忽略一切缩放交互。
                    if this.overlays.has_modal() {
                        cx.stop_propagation();
                        return;
                    }
                    // 三击及以上：忽略，绝不再武装拖拽或重复重置。
                    if event.click_count >= 3 {
                        cx.stop_propagation();
                        return;
                    }
                    // 双击仅重置当前拆分节点为 0.5，绝不调用 `balance()` 波及兄弟节点。
                    if event.click_count == 2 {
                        let _ = this.pane_tree.set_split_ratio_at_path(&drag_path, 0.5);
                        this.clear_resize_drag_state(cx);
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    let (w, h) = this.pane_tree_container_size(window, status_bar_height);
                    let (ax, start_ratio, span) =
                        split_node_span(this.pane_tree.root(), &drag_path, w, h);
                    let start_pos = match ax {
                        SplitAxis::Horizontal => f32::from(event.position.x),
                        SplitAxis::Vertical => f32::from(event.position.y),
                    };
                    let (content_width, content_height) =
                        super::layout::workbench_content_size(window);
                    let drag_window_id = window.window_handle().window_id();
                    let topology_revision = this.pane_tree.topology_revision();
                    let start_is_compact = this.responsive_layout(window).is_compact;
                    this.modal_aux.resize_drag = Some(WorkbenchResizeDrag::PaneSplit {
                        path: drag_path.clone(),
                        axis: ax,
                        start_pos,
                        start_ratio,
                        preview_ratio: start_ratio,
                        span,
                        start_content_size: (content_width, content_height),
                        start_pane_size: (w, h),
                        start_is_compact,
                        topology_revision,
                        drag_window_id,
                    });
                    this.arm_resize_drag_escape_interceptor(window, cx);
                    cx.notify();
                    cx.stop_propagation();
                },
            )
        };

        let on_mouse_up = cx.listener(
            |this: &mut Workbench, _event: &MouseUpEvent, window: &mut Window, cx| {
                this.finish_resize_drag(window, cx);
            },
        );
        let on_mouse_up_out = cx.listener(
            |this: &mut Workbench, _event: &MouseUpEvent, window: &mut Window, cx| {
                this.finish_resize_drag(window, cx);
            },
        );

        match axis {
            SplitAxis::Horizontal => div()
                .id(handle_id)
                .debug_selector(move || selector.clone())
                .group(group.clone())
                .absolute()
                .top_0()
                .bottom_0()
                .occlude()
                .left(px(first_span - 3.5))
                .w(px(RESIZE_HANDLE_HIT_PX))
                .flex()
                .justify_center()
                .cursor_col_resize()
                .on_mouse_down(MouseButton::Left, on_mouse_down(path))
                .on_mouse_up(MouseButton::Left, on_mouse_up)
                .on_mouse_up_out(MouseButton::Left, on_mouse_up_out)
                .child(Self::render_resize_accent_bar(
                    false,
                    group,
                    is_active_drag,
                    accent,
                    accent_hover,
                ))
                .into_any_element(),
            SplitAxis::Vertical => div()
                .id(handle_id)
                .debug_selector(move || selector.clone())
                .group(group.clone())
                .absolute()
                .left_0()
                .right_0()
                .occlude()
                .top(px(first_span - 3.5))
                .h(px(RESIZE_HANDLE_HIT_PX))
                .flex()
                .flex_col()
                .justify_center()
                .cursor_row_resize()
                .on_mouse_down(MouseButton::Left, on_mouse_down(path))
                .on_mouse_up(MouseButton::Left, on_mouse_up)
                .on_mouse_up_out(MouseButton::Left, on_mouse_up_out)
                .child(Self::render_resize_accent_bar(
                    true,
                    group,
                    is_active_drag,
                    accent,
                    accent_hover,
                ))
                .into_any_element(),
        }
    }

    /// 拖拽期间挂载透明全屏鼠标捕获层，确保跨窗格拖动顺滑且 `on_mouse_up_out` 永不卡死。
    ///
    /// `.occlude()` 阻止底层手柄/tooltip 在拖拽期间 hover 高亮；
    /// `.on_scroll` 阻止滚轮事件穿透到底层可滚动区域。
    pub(super) fn render_resize_drag_backdrop(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let drag = self.modal_aux.resize_drag.as_ref()?;
        let viewport = window.viewport_size();
        let is_row_resize = matches!(
            drag,
            WorkbenchResizeDrag::PaneSplit {
                axis: SplitAxis::Vertical,
                ..
            }
        );
        let backdrop = div()
            .id("wb-resize-drag-backdrop")
            .debug_selector(|| "wb-resize-drag-backdrop".to_owned())
            .w(viewport.width)
            .h(viewport.height)
            .occlude()
            .cursor(if is_row_resize {
                CursorStyle::ResizeRow
            } else {
                CursorStyle::ResizeColumn
            })
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.apply_resize_drag_move(event, window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, window, cx| {
                    this.finish_resize_drag(window, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, window, cx| {
                    this.finish_resize_drag(window, cx);
                }),
            );
        Some(
            deferred(anchored().position(point(px(0.0), px(0.0))).child(backdrop))
                .with_priority(95)
                .into_any_element(),
        )
    }

    /// 清除活动拖拽状态及其 Escape 拦截器：丢弃预览值绝不提交。
    ///
    /// 所有将 `resize_drag` 置 `None` 的路径（完成、取消、双击重置、生命周期失效）
    /// 都必须经由本方法，保证拖拽作用域的键盘拦截器同步释放、绝不泄漏到全局。
    fn clear_resize_drag_state(&mut self, cx: &mut Context<Self>) -> bool {
        let had_drag = self.modal_aux.resize_drag.take().is_some();
        // Drop 的 Subscription 会自动注销拦截器；置 None 即释放。
        self.modal_aux.resize_drag_escape_interceptor = None;
        if had_drag {
            cx.notify();
        }
        had_drag
    }

    /// 为活动拖拽注册拖拽作用域的 Escape 拦截器，并限定到发起拖拽的窗口。
    ///
    /// `.occlude()` 阻止底层窗格抢占焦点后，`Workbench` 的 `capture_key_down` 可能收不到
    /// Escape；此处通过 `cx.intercept_keystrokes` 注册仅在拖拽存活期间生效的全局拦截器，
    /// 保证无论焦点在何处 Escape 都能干净取消拖拽且不泄漏到拖拽之外。
    /// 拦截器捕获发起窗口的 `WindowId`，其他窗口的 Escape 事件绝不会被消费或取消本窗口拖拽。
    fn arm_resize_drag_escape_interceptor(&mut self, window: &Window, cx: &mut Context<Self>) {
        // 先释放旧拦截器，避免重复武装时泄漏。
        self.modal_aux.resize_drag_escape_interceptor = None;
        let drag_window_id = window.window_handle().window_id();
        let weak = cx.entity().downgrade();
        let subscription = cx.intercept_keystrokes(move |event, window, app| {
            if event.keystroke.key != "escape" {
                return;
            }
            // 仅拦截属于发起拖拽窗口的 Escape，其他窗口的 Escape 绝不消费。
            if window.window_handle().window_id() != drag_window_id {
                return;
            }
            let cancelled = weak
                .update(app, |this, cx| {
                    if this.modal_aux.resize_drag.is_some() {
                        this.clear_resize_drag_state(cx);
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or_default();
            if cancelled {
                app.stop_propagation();
            }
        });
        self.modal_aux.resize_drag_escape_interceptor = Some(subscription);
    }

    /// 取消当前缩放拖拽：丢弃预览值绝不提交，返回是否确实存在活动拖拽。
    ///
    /// 供 `Escape` 在常规浮层处理之前调用，保证拖拽预览可干净回滚且不抢占后续焦点逻辑。
    pub fn cancel_resize_drag(&mut self, cx: &mut Context<Self>) -> bool {
        self.clear_resize_drag_state(cx)
    }

    /// 处理拖拽移动：仅更新预览值，绝不写入插槽偏好或 `PaneTree` 持久化比例。
    ///
    /// 入口先验证拖拽生命周期（窗口尺寸/树拓扑/模态变化时自动取消）；
    /// 侧栏拖拽冻结对侧宽度并受编辑区保留宽度保护；分屏拖拽通过 `resolve_effective_split_ratio`
    /// 尊重像素最小约束，预览变化低于 `PREVIEW_EPSILON` 时跳过通知避免冗余重绘。
    fn apply_resize_drag_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        // 入口先验证拖拽生命周期：窗口尺寸/树拓扑/模态变化时自动取消并释放拦截器。
        if !self.validate_resize_drag_lifecycle(window, cx) {
            return;
        }
        if !event.dragging() {
            self.finish_resize_drag(window, cx);
            return;
        }
        let Some(drag) = self.modal_aux.resize_drag.clone() else {
            return;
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
                    SidebarSide::Workspace => f32::from(event.position.x) - start_x,
                    SidebarSide::Document => start_x - f32::from(event.position.x),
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
                    cx.notify();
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
                    SplitAxis::Horizontal => f32::from(event.position.x),
                    SplitAxis::Vertical => f32::from(event.position.y),
                };
                let raw_ratio = start_ratio + (current_pos - start_pos) / span.max(1.0);
                // 通过目标节点的像素最小约束解析有效比例：`span` 为可用跨度，
                // 传入 `span + 1.0` 使函数内部还原出完全相同的 `available = span`。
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
                    cx.notify();
                }
            }
        }
    }

    /// 结束拖拽：按**净变化阈值**提交预览值到插槽偏好或 `PaneTree`。
    ///
    /// 提交前先验证拖拽生命周期；若已失效（模态打开/窗口缩放/树拓扑变化/停靠态变化），
    /// 直接取消而不提交任何预览值。
    ///
    /// - 侧栏：仅当 `|preview_width - start_effective_width| > SIDEBAR_DRAG_COMMIT_EPSILON` 时提交；
    ///   若拖拽起点对侧偏好被压缩（`opposite_was_compressed`，仅对侧停靠时可能为真），
    ///   同步提交对侧有效宽度，保证鼠标松开前后几何完全一致（零 release jump）。
    /// - 拆分：仅当 `|preview_ratio - start_ratio| > SPLIT_DRAG_COMMIT_EPSILON` 时提交。
    ///
    /// 无位移的按下-松开、拖走再拖回原位绝不覆盖被窗口压缩的偏好宽度。
    fn finish_resize_drag(&mut self, window: &Window, cx: &mut Context<Self>) {
        // 提交前验证生命周期：若已失效则直接取消，绝不提交陈旧预览值。
        if !self.validate_resize_drag_lifecycle(window, cx) {
            return;
        }
        let Some(drag) = self.modal_aux.resize_drag.take() else {
            // 即使没有活动拖拽也要确保拦截器已释放（防御性清理）。
            self.modal_aux.resize_drag_escape_interceptor = None;
            return;
        };
        // 拖拽结束，释放 Escape 拦截器。
        self.modal_aux.resize_drag_escape_interceptor = None;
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
                            // 仅当拖拽起点对侧处于停靠态且偏好被压缩时才回写对侧有效宽度，
                            // 已关闭（Hidden）的对侧偏好宽度绝不能被覆盖。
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
}
