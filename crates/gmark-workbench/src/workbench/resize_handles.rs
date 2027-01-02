// @author kongweiguang

//! GPUI rendering of workbench boundary drag handles, 1px divider lines, and the fullscreen drag capture layer.
//!
//! - The 8px hit area centers across the 1px border; the inner 2px accent bar only changes color and never affects layout bounds;
//! - `.occlude()` ensures clicks in the handle-covered half never pass through to the underlying pane to steal focus;
//! - No interaction ever calls `window.focus(...)`; existing keyboard focus such as the search box must never be stolen.

use gpui::{prelude::FluentBuilder, *};

use crate::chrome::WorkbenchChromeSlot;
use crate::pane_tree::SplitAxis;

use super::Workbench;
use super::resize_drag::{OPPOSITE_COMPRESSED_EPSILON, WorkbenchResizeDrag, split_node_span};
use super::sidebar_layout::{
    DOCUMENT_SIDEBAR_DEFAULT_WIDTH, SidebarSide, WORKSPACE_SIDEBAR_DEFAULT_WIDTH,
};

/// Resize handle hit-area width (px): centered across the 1px border, extending half to each side.
const RESIZE_HANDLE_HIT_PX: f32 = 8.0;
/// Half of the hit-area width (px), shared between sidebar and pane split handles.
const RESIZE_HANDLE_HALF_HIT_PX: f32 = RESIZE_HANDLE_HIT_PX * 0.5;
/// Accent bar thickness (px): drawn centered inside the hit area; only its color changes and it never participates in layout.
const RESIZE_ACCENT_BAR_PX: f32 = 2.0;

impl Workbench {
    /// Render the 2px accent bar centered in the hit area: transparent by default, `accent_hover` on hover, `accent` while dragging.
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

    /// Render the 8px absolutely-positioned width handle of a docked sidebar, mounted last on the main workbench row as an overlay.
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
                el.left(px(width - RESIZE_HANDLE_HALF_HIT_PX))
            })
            .when(side == SidebarSide::Document, |el| {
                el.right(px(width - RESIZE_HANDLE_HALF_HIT_PX))
            })
            .w(px(RESIZE_HANDLE_HIT_PX))
            .flex()
            .justify_center()
            .cursor_col_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    if this.overlays.has_modal() || event.click_count >= 3 {
                        cx.stop_propagation();
                        return;
                    }
                    if event.click_count == 2 {
                        this.reset_sidebar_width_to_default(listen_side, cx);
                        cx.stop_propagation();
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
                    let opposite_docked = match listen_side {
                        SidebarSide::Workspace => layout.document_sidebar.is_docked(),
                        SidebarSide::Document => layout.workspace_sidebar.is_docked(),
                    };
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
                    let start_editor_width = this
                        .modal_aux
                        .last_pane_tree_bounds
                        .get()
                        .map(|bounds| f32::from(bounds.size.width))
                        .unwrap_or(geometry.editor_width);
                    let owner_token = this.acquire_resize_drag_owner(window, cx);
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
                        owner_token,
                        preview_width: start_effective_width,
                    });
                    cx.notify();
                    cx.stop_propagation();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, window, cx| {
                    this.finish_resize_drag(Some(event.position), window, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, window, cx| {
                    this.finish_resize_drag(Some(event.position), window, cx);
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

    /// Render the overlay width handle of the left docked workspace sidebar (mounted by the caller only in docked state).
    pub(super) fn render_workspace_sidebar_resize_handle(
        &self,
        effective_ws_width: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.render_sidebar_resize_handle(SidebarSide::Workspace, effective_ws_width, cx)
    }

    /// Render the overlay width handle of the right docked document sidebar (mounted by the caller only in docked state).
    pub(super) fn render_document_sidebar_resize_handle(
        &self,
        effective_doc_width: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.render_sidebar_resize_handle(SidebarSide::Document, effective_doc_width, cx)
    }

    /// Render the 1px visual divider line (the interactive handle is stacked last in the split container by `render_split_handle`).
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

    /// Render the 8px transparent split drag handle stacked on top of the split container (`col_resize` horizontal, `row_resize` vertical).
    pub(super) fn render_split_handle(
        &self,
        axis: SplitAxis,
        path: Vec<bool>,
        first_span: f32,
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
                    if this.overlays.has_modal() || event.click_count >= 3 {
                        cx.stop_propagation();
                        return;
                    }
                    if event.click_count == 2 {
                        let _ = this.pane_tree.set_split_ratio_at_path(&drag_path, 0.5);
                        this.clear_resize_drag_state(cx);
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    let (w, h) = this.pane_tree_container_size(window, cx);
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
                    let owner_token = this.acquire_resize_drag_owner(window, cx);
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
                        owner_token,
                    });
                    cx.notify();
                    cx.stop_propagation();
                },
            )
        };

        let on_mouse_up = cx.listener(
            |this: &mut Workbench, event: &MouseUpEvent, window: &mut Window, cx| {
                this.finish_resize_drag(Some(event.position), window, cx);
            },
        );
        let on_mouse_up_out = cx.listener(
            |this: &mut Workbench, event: &MouseUpEvent, window: &mut Window, cx| {
                this.finish_resize_drag(Some(event.position), window, cx);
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
                .left(px(first_span - RESIZE_HANDLE_HALF_HIT_PX))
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
                .top(px(first_span - RESIZE_HANDLE_HALF_HIT_PX))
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

    /// Mount a transparent fullscreen mouse capture layer during drags, ensuring smooth cross-pane dragging and precise release-coordinate commits.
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
                cx.listener(|this, event: &MouseUpEvent, window, cx| {
                    this.finish_resize_drag(Some(event.position), window, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, window, cx| {
                    this.finish_resize_drag(Some(event.position), window, cx);
                }),
            );
        Some(
            deferred(anchored().position(point(px(0.0), px(0.0))).child(backdrop))
                .with_priority(95)
                .into_any_element(),
        )
    }
}
