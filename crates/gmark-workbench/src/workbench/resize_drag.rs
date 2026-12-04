// @author kongweiguang

//! 工作台多窗格拆分线与右侧文档导航侧栏的 6px 拖拽调宽/调比交互实现。
//!
//! 拖拽开始后在窗口根层挂载透明全屏捕获层（`deferred(anchored()...)`），统一监听
//! `on_mouse_move`、`on_mouse_up` 与 `on_mouse_up_out`，防止快速拖动移出手柄或移出窗口后卡死。

use gpui::*;

use crate::chrome::{WORKBENCH_TITLEBAR_HEIGHT, WorkbenchChromeSlot};
use crate::pane_tree::{MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, PaneNode, SplitAxis};

use super::Workbench;

const RESIZE_HANDLE_HIT_PX: f32 = 6.0;

/// 当前正在进行的工作台级边界拖拽会话。
#[derive(Clone, Debug)]
pub(super) enum WorkbenchResizeDrag {
    DocumentSidebar {
        start_x: f32,
        start_width: f32,
    },
    PaneSplit {
        path: Vec<bool>,
        axis: SplitAxis,
        start_pos: f32,
        start_ratio: f32,
        span: f32,
    },
}

/// 按当前窗口尺寸与侧栏宽度推算 `PaneTree` 容器可用宽高，并解析目标拆分节点的轴向、比例与像素跨度。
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
            let fraction = if go_second { 1.0 - *ratio } else { *ratio };
            match axis {
                SplitAxis::Horizontal => width = ((width - 1.0).max(1.0) * fraction).max(1.0),
                SplitAxis::Vertical => height = ((height - 1.0).max(1.0) * fraction).max(1.0),
            }
            current = if go_second { second } else { first };
        }
    }
    match current {
        PaneNode::Split { axis, ratio, .. } => {
            let span = match axis {
                SplitAxis::Horizontal => width.max(1.0),
                SplitAxis::Vertical => height.max(1.0),
            };
            (*axis, *ratio, span)
        }
        PaneNode::Leaf(_) => (SplitAxis::Horizontal, 0.5, width.max(1.0)),
    }
}

impl Workbench {
    /// 使用不含客户端边框的内容尺寸，避免分隔线拖动时按阴影区域稀释比例。
    pub(super) fn pane_tree_container_size(
        &self,
        window: &Window,
        status_bar_height: f32,
    ) -> (f32, f32) {
        let (content_width, content_height) = super::layout::workbench_content_size(window);
        let layout = self.responsive_layout(window);
        let ws_width = if layout.workspace_sidebar.is_docked() {
            self.workspace_slot.sidebar_width().unwrap_or(0.0)
        } else {
            0.0
        };
        let doc_width = if layout.document_sidebar.is_docked() {
            self.chrome_slot.document_sidebar_width().unwrap_or(0.0)
        } else {
            0.0
        };
        let width = (content_width - ws_width - doc_width).max(1.0);
        let height = (content_height - WORKBENCH_TITLEBAR_HEIGHT - status_bar_height).max(1.0);
        (width, height)
    }

    /// 包装右侧文档导航侧栏并挂载左侧 6px 透明 `cursor_col_resize` 调宽手柄。
    pub(super) fn wrap_document_sidebar_with_resize(
        &self,
        sidebar: AnyElement,
        cx: &Context<Self>,
    ) -> AnyElement {
        div()
            .relative()
            .h_full()
            .flex_shrink_0()
            .flex()
            .child(sidebar)
            .child(
                div()
                    .id("wb-document-sidebar-resize-handle")
                    .debug_selector(|| "wb-document-sidebar-resize-handle".to_owned())
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(-3.0))
                    .w(px(RESIZE_HANDLE_HIT_PX))
                    .cursor_col_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                            let start_width =
                                this.chrome_slot.document_sidebar_width().unwrap_or(248.0);
                            this.modal_aux.resize_drag =
                                Some(WorkbenchResizeDrag::DocumentSidebar {
                                    start_x: f32::from(event.position.x),
                                    start_width,
                                });
                            cx.notify();
                            cx.stop_propagation();
                        }),
                    ),
            )
            .into_any_element()
    }

    /// 渲染 1px 视觉分隔线及其叠放的 6px 透明拖拽命中区（横向用 `col_resize`，纵向用 `row_resize`）。
    pub(super) fn render_split_divider(
        &self,
        axis: SplitAxis,
        path: Vec<bool>,
        divider_color: Hsla,
        status_bar_height: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let path_key: String = if path.is_empty() {
            "root".to_owned()
        } else {
            path.iter().map(|b| if *b { '1' } else { '0' }).collect()
        };
        let selector = format!("wb-pane-split-handle-{path_key}");
        let handle_id = SharedString::from(selector.clone());
        let drag_path = path;

        match axis {
            SplitAxis::Horizontal => div()
                .relative()
                .w(px(1.0))
                .h_full()
                .flex_shrink_0()
                .bg(divider_color)
                .child(
                    div()
                        .id(handle_id)
                        .debug_selector(move || selector.clone())
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px(-3.0))
                        .w(px(RESIZE_HANDLE_HIT_PX))
                        .cursor_col_resize()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                let (w, h) =
                                    this.pane_tree_container_size(window, status_bar_height);
                                let (ax, start_ratio, span) =
                                    split_node_span(this.pane_tree.root(), &drag_path, w, h);
                                this.modal_aux.resize_drag = Some(WorkbenchResizeDrag::PaneSplit {
                                    path: drag_path.clone(),
                                    axis: ax,
                                    start_pos: f32::from(event.position.x),
                                    start_ratio,
                                    span,
                                });
                                cx.notify();
                                cx.stop_propagation();
                            }),
                        ),
                )
                .into_any_element(),
            SplitAxis::Vertical => div()
                .relative()
                .h(px(1.0))
                .w_full()
                .flex_shrink_0()
                .bg(divider_color)
                .child(
                    div()
                        .id(handle_id)
                        .debug_selector(move || selector.clone())
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(-3.0))
                        .h(px(RESIZE_HANDLE_HIT_PX))
                        .cursor_row_resize()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                let (w, h) =
                                    this.pane_tree_container_size(window, status_bar_height);
                                let (ax, start_ratio, span) =
                                    split_node_span(this.pane_tree.root(), &drag_path, w, h);
                                this.modal_aux.resize_drag = Some(WorkbenchResizeDrag::PaneSplit {
                                    path: drag_path.clone(),
                                    axis: ax,
                                    start_pos: f32::from(event.position.y),
                                    start_ratio,
                                    span,
                                });
                                cx.notify();
                                cx.stop_propagation();
                            }),
                        ),
                )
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
            .w(viewport.width)
            .h(viewport.height)
            .cursor(if is_row_resize {
                CursorStyle::ResizeRow
            } else {
                CursorStyle::ResizeColumn
            })
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                this.apply_resize_drag_move(event, cx);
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

    fn apply_resize_drag_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !event.dragging() {
            self.finish_resize_drag(cx);
            return;
        }
        let Some(drag) = self.modal_aux.resize_drag.clone() else {
            return;
        };
        match drag {
            WorkbenchResizeDrag::DocumentSidebar {
                start_x,
                start_width,
            } => {
                let delta = start_x - f32::from(event.position.x);
                self.chrome_slot
                    .set_document_sidebar_width(start_width + delta);
                cx.notify();
            }
            WorkbenchResizeDrag::PaneSplit {
                path,
                axis,
                start_pos,
                start_ratio,
                span,
            } => {
                let current_pos = match axis {
                    SplitAxis::Horizontal => f32::from(event.position.x),
                    SplitAxis::Vertical => f32::from(event.position.y),
                };
                let next_ratio = (start_ratio + (current_pos - start_pos) / span.max(1.0))
                    .clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO);
                let _ = self.pane_tree.set_split_ratio_at_path(&path, next_ratio);
                cx.notify();
            }
        }
    }

    fn finish_resize_drag(&mut self, cx: &mut Context<Self>) {
        if self.modal_aux.resize_drag.take().is_some() {
            cx.notify();
        }
    }
}
