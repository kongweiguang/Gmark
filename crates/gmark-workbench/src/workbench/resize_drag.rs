// @author kongweiguang

//! 工作台统一边界拖拽：左右停靠侧栏与多窗格拆分线共享同一预览/提交状态机。
//!
//! 关键不变量：
//! - 拖拽期间只更新 `preview_*` 预览值，绝不写入插槽偏好；松手且 `moved == true` 才提交，
//!   保证 Escape 可干净取消、无操作点击不会覆盖被压缩的偏好宽度；
//! - 拖拽侧按 `preview_width` 渲染、对侧冻结在 `opposite_effective_width`， dragging 一侧绝不推挤另一侧；
//! - 8px 命中区跨越 1px 边框居中，内部 2px 强调条仅改变颜色绝不改变布局边界；
//! - 所有交互绝不调用 `window.focus(...)`，不得抢占搜索框等现有键盘焦点。

use gpui::{prelude::FluentBuilder, *};

use crate::chrome::{WORKBENCH_TITLEBAR_HEIGHT, WorkbenchChromeSlot};
use crate::pane_tree::{MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, PaneNode, SplitAxis};

use super::Workbench;
use super::sidebar_layout::{
    DOCUMENT_SIDEBAR_DEFAULT_WIDTH, SidebarSide, WORKSPACE_SIDEBAR_DEFAULT_WIDTH,
    resolve_effective_split_ratio, resolve_sidebar_drag_width,
};

/// 缩放手柄命中区宽度（px）：居中跨越 1px 边框，两侧各延伸约 4px。
const RESIZE_HANDLE_HIT_PX: f32 = 8.0;
/// 强调条粗细（px）：居中绘制于命中区内，仅改颜色绝不参与布局。
const RESIZE_ACCENT_BAR_PX: f32 = 2.0;
/// 预览值变化小于该阈值时跳过通知，避免高频鼠标移动刷爆重绘。
const PREVIEW_EPSILON: f32 = 0.1;

/// 当前正在进行的工作台级边界拖拽会话。
#[derive(Clone, Debug)]
pub(super) enum WorkbenchResizeDrag {
    Sidebar {
        side: SidebarSide,
        start_x: f32,
        start_effective_width: f32,
        opposite_effective_width: f32,
        preview_width: f32,
        moved: bool,
    },
    PaneSplit {
        path: Vec<bool>,
        axis: SplitAxis,
        start_pos: f32,
        start_ratio: f32,
        preview_ratio: f32,
        span: f32,
        moved: bool,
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
    /// 使用不含客户端边框的内容尺寸，避免分隔线拖动时按阴影区域稀释比例。
    ///
    /// 侧栏拖拽预览期间编辑区宽度必须跟随 `preview_width`（对侧冻结），
    /// 保证同一时刻发起的分屏拖拽按预览几何 1:1 跟随指针。
    pub(super) fn pane_tree_container_size(
        &self,
        window: &Window,
        status_bar_height: f32,
    ) -> (f32, f32) {
        let (content_width, content_height) = super::layout::workbench_content_size(window);
        let layout = self.responsive_layout(window);
        let mut geometry = self.sidebar_geometry_for_layout(window, layout);
        if let Some(WorkbenchResizeDrag::Sidebar {
            side,
            preview_width,
            opposite_effective_width,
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
                (content_width - geometry.effective.workspace - geometry.effective.document)
                    .max(0.0);
        }
        let width = geometry.editor_width.max(1.0);
        let height = (content_height - WORKBENCH_TITLEBAR_HEIGHT - status_bar_height).max(1.0);
        (width, height)
    }

    /// 渲染居中于命中区内的 2px 强调条：默认透明、悬停 `accent_hover`、拖拽中 `accent`，纯颜色变化零布局偏移。
    fn render_resize_accent_bar(
        is_row_resize: bool,
        group: SharedString,
        is_active_drag: bool,
        accent: Hsla,
        accent_hover: Hsla,
    ) -> AnyElement {
        let bar = div()
            .bg(gpui::transparent_black())
            .group_hover(group, move |s| s.bg(accent_hover))
            .when(is_active_drag, move |s| s.bg(accent));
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
                        this.modal_aux.resize_drag = None;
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
                    this.modal_aux.resize_drag = Some(WorkbenchResizeDrag::Sidebar {
                        side: listen_side,
                        start_x: f32::from(event.position.x),
                        start_effective_width,
                        opposite_effective_width,
                        preview_width: start_effective_width,
                        moved: false,
                    });
                    cx.notify();
                    cx.stop_propagation();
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
                    // 双击仅重置当前拆分节点为 0.5，绝不调用 `balance()` 波及兄弟节点。
                    if event.click_count == 2 {
                        let _ = this.pane_tree.set_split_ratio_at_path(&drag_path, 0.5);
                        this.modal_aux.resize_drag = None;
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
                    this.modal_aux.resize_drag = Some(WorkbenchResizeDrag::PaneSplit {
                        path: drag_path.clone(),
                        axis: ax,
                        start_pos,
                        start_ratio,
                        preview_ratio: start_ratio,
                        span,
                        moved: false,
                    });
                    cx.notify();
                    cx.stop_propagation();
                },
            )
        };

        match axis {
            SplitAxis::Horizontal => div()
                .id(handle_id)
                .debug_selector(move || selector.clone())
                .group(group.clone())
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(first_span - 3.5))
                .w(px(RESIZE_HANDLE_HIT_PX))
                .flex()
                .justify_center()
                .cursor_col_resize()
                .on_mouse_down(MouseButton::Left, on_mouse_down(path))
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
                .top(px(first_span - 3.5))
                .h(px(RESIZE_HANDLE_HIT_PX))
                .flex()
                .flex_col()
                .justify_center()
                .cursor_row_resize()
                .on_mouse_down(MouseButton::Left, on_mouse_down(path))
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
            .cursor(if is_row_resize {
                CursorStyle::ResizeRow
            } else {
                CursorStyle::ResizeColumn
            })
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.apply_resize_drag_move(event, window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                    this.finish_resize_drag(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                    this.finish_resize_drag(cx);
                }),
            );
        Some(
            deferred(anchored().position(point(px(0.0), px(0.0))).child(backdrop))
                .with_priority(95)
                .into_any_element(),
        )
    }

    /// 取消当前缩放拖拽：丢弃预览值绝不提交，返回是否确实存在活动拖拽。
    ///
    /// 供 `Escape` 在常规浮层处理之前调用，保证拖拽预览可干净回滚且不抢占后续焦点逻辑。
    pub fn cancel_resize_drag(&mut self, cx: &mut Context<Self>) -> bool {
        if self.modal_aux.resize_drag.take().is_some() {
            cx.notify();
            true
        } else {
            false
        }
    }

    /// 处理拖拽移动：仅更新预览值与 `moved` 标志，绝不写入插槽偏好或 `PaneTree` 持久化比例。
    ///
    /// 侧栏拖拽冻结对侧宽度并受编辑区保留宽度保护；分屏拖拽通过 `resolve_effective_split_ratio`
    /// 尊重像素最小约束，预览变化低于 `PREVIEW_EPSILON` 时跳过通知避免冗余重绘。
    fn apply_resize_drag_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !event.dragging() {
            self.finish_resize_drag(cx);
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
                        moved,
                        ..
                    }) = &mut self.modal_aux.resize_drag
                    {
                        *current = next;
                        *moved = true;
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
                        moved,
                        ..
                    }) = &mut self.modal_aux.resize_drag
                    {
                        *current = next_ratio;
                        *moved = true;
                    }
                    cx.notify();
                }
            }
        }
    }

    /// 结束拖拽：仅当 `moved == true` 时才把预览值提交到插槽偏好或 `PaneTree`。
    ///
    /// 无位移的按下-松开绝不覆盖被窗口压缩的偏好宽度；提交后清空拖拽状态并通知重绘。
    fn finish_resize_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.modal_aux.resize_drag.take() else {
            return;
        };
        match drag {
            WorkbenchResizeDrag::Sidebar {
                side,
                preview_width,
                moved,
                ..
            } => {
                if moved {
                    match side {
                        SidebarSide::Workspace => {
                            self.workspace_slot.set_sidebar_width(preview_width, cx);
                        }
                        SidebarSide::Document => {
                            self.chrome_slot.set_document_sidebar_width(preview_width);
                        }
                    }
                }
            }
            WorkbenchResizeDrag::PaneSplit {
                path,
                preview_ratio,
                moved,
                ..
            } => {
                if moved {
                    let _ = self.pane_tree.set_split_ratio_at_path(&path, preview_ratio);
                }
            }
        }
        cx.notify();
    }
}
