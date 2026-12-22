// @author kongweiguang

//! `SplitViewHost` 与嵌入式分屏容器的 GPUI 渲染与交互实现。
//!
//! 视觉与交互约束：
//! - 保留 `divider_width`（默认 7px）布局槽位确保与既有契约兼容，内部仅居中绘制克制的 1px 细线，
//!   悬停/拖拽切换为 2px 强调条，对齐 `Workbench` 统一视觉语言；
//! - 所有拖拽事务经 `ResizeDragCoordinator` 单一所有权协调，失键（`!event.dragging()`）按取消处理；
//! - 鼠标松开时先把释放点坐标代入 `update_drag_preview` 再提交，杜绝快拖/边缘释放丢弃最终位移。

use std::sync::Arc;

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::resize_drag::ResizeDragCoordinator;
use gmark_ui::theme::{SurfaceKind, ThemeColors};
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, SharedString, Styled, Window,
    anchored, canvas, deferred, div, point, px,
};

use super::{SPLIT_VIEW_DEFAULT_RATIO, SplitViewState};

/// 传给 [`render_split_container`] 的主题与视觉偏好上下文。
#[derive(Clone, Copy)]
pub struct SplitContainerTheme<'a> {
    pub colors: &'a ThemeColors,
    pub prefs: ResolvedVisualPreferences,
}

/// 开始拖拽并向窗口级 `ResizeDragCoordinator` 注册独占所有权。
fn begin_split_drag<V: 'static>(
    this: &mut V,
    mouse_x: Pixels,
    window: &Window,
    cx: &mut Context<V>,
    get_state: impl Fn(&mut V) -> &mut SplitViewState + Copy + 'static,
) {
    let weak = cx.entity().downgrade();
    let window_id = window.window_handle().window_id();
    let token = ResizeDragCoordinator::begin(window, cx, move |app| {
        let _ = weak.update(app, |this, cx| {
            if get_state(this).end_drag() {
                cx.notify();
            }
        });
    });
    get_state(this).begin_drag_at(mouse_x, Some((window_id, token)));
    cx.stop_propagation();
    cx.notify();
}

/// 结束交互式拖拽：先按释放点坐标刷新预览（几何有效时），再提交一次耐久偏好并释放协调器令牌。
fn finish_split_drag<V: 'static>(
    this: &mut V,
    release_x: Option<Pixels>,
    cx: &mut Context<V>,
    get_state: impl Fn(&mut V) -> &mut SplitViewState + Copy + 'static,
    on_ratio_changed: impl Fn(&mut V, f32, &mut Context<V>) + Copy + 'static,
) {
    let (was_dragging, committed_ratio, owner) = {
        let state = get_state(this);
        if !state.is_dragging() {
            (false, None, None)
        } else if !state.is_drag_geometry_valid() {
            let (_, owner) = state.take_drag_owner();
            (true, None, owner)
        } else {
            if let Some(x) = release_x {
                state.update_drag_preview(x);
            }
            let (ratio, owner) = state.finish_drag();
            (true, ratio, owner)
        }
    };
    if let Some((window_id, token)) = owner {
        ResizeDragCoordinator::end(window_id, token, cx);
    }
    if was_dragging {
        cx.notify();
        cx.stop_propagation();
    }
    if let Some(ratio) = committed_ratio {
        on_ratio_changed(this, ratio, cx);
    }
}

/// 取消拖拽并释放协调器所有权（用于失键、容器缩放或模式切换）。
fn cancel_split_drag<V: 'static>(
    this: &mut V,
    cx: &mut Context<V>,
    get_state: impl Fn(&mut V) -> &mut SplitViewState + Copy + 'static,
) {
    if get_state(this).cancel_drag_in(cx) {
        cx.notify();
    }
}

/// 将任意左右元素渲染为带可拖拽分隔线的标准水平分屏容器。
///
/// 边界探针每帧同步最新 `origin`/`size`（仅在宽度变化超过 `0.5px` 时请求重绘）；
/// 拖拽时挂载优先级 95 的全屏捕获层并由 `ResizeDragCoordinator` 统一接管 Escape 与失活取消。
pub fn render_split_container<V: 'static>(
    id_prefix: &'static str,
    state: &SplitViewState,
    panes: (AnyElement, AnyElement),
    theme: SplitContainerTheme<'_>,
    cx: &mut Context<V>,
    get_state: impl Fn(&mut V) -> &mut SplitViewState + Copy + 'static,
    on_ratio_changed: impl Fn(&mut V, f32, &mut Context<V>) + Copy + 'static,
) -> AnyElement {
    let (left, right) = panes;
    let wb = &theme.colors.workbench;
    let divider_mat = wb.material(SurfaceKind::Solid, theme.prefs);
    let dragging = state.is_dragging();
    let divider_width = state.divider_width();
    let divider_w = px(divider_width);
    let bounds_slot = state.bounds_slot();
    let viewport_slot = Arc::clone(&state.viewport);
    let measured_width = state.bounds().map(|bounds| f32::from(bounds.size.width));
    let layout_ratio = state.effective_ratio();
    let min_w = match measured_width {
        Some(width) if width - divider_width >= state.min_pane_width() * 2.0 => {
            px(state.min_pane_width())
        }
        _ => px(0.0),
    };

    let bounds_probe = canvas(
        move |bounds, window, _| {
            if let Ok(mut guard) = viewport_slot.lock() {
                *guard = Some(window.viewport_size());
            }
            let width_changed = match bounds_slot.lock() {
                Ok(mut guard) => {
                    let changed = match *guard {
                        None => true,
                        Some(previous) => {
                            (f32::from(bounds.size.width) - f32::from(previous.size.width)).abs()
                                > 0.5
                        }
                    };
                    // 始终刷新最新 bounds（含 origin），仅在宽度实质变化时请求下一帧重绘。
                    *guard = Some(bounds);
                    changed
                }
                Err(_) => false,
            };
            if width_changed {
                window.request_animation_frame();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full();

    let container_id: SharedString = format!("{id_prefix}-container").into();
    let left_id: SharedString = format!("{id_prefix}-left").into();
    let divider_id: SharedString = format!("{id_prefix}-divider").into();
    let right_id: SharedString = format!("{id_prefix}-right").into();
    let divider_group: SharedString = format!("{id_prefix}-divider-group").into();
    let container_selector = container_id.to_string();
    let left_selector = left_id.to_string();
    let divider_selector = divider_id.to_string();
    let right_selector = right_id.to_string();
    let accent = wb.accent;
    let accent_hover = wb.accent_hover;
    let hairline = divider_mat.border;

    let drag_backdrop = if dragging {
        state.viewport_size().map(|viewport| {
            let backdrop_id: SharedString = format!("{id_prefix}-drag-backdrop").into();
            let backdrop_selector = backdrop_id.to_string();
            let backdrop = div()
                .id(backdrop_id)
                .debug_selector(move || backdrop_selector.clone())
                .w(viewport.width)
                .h(viewport.height)
                .occlude()
                .cursor_col_resize()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                    let should_cancel = {
                        let state = get_state(this);
                        if !state.is_dragging() {
                            return;
                        }
                        cx.stop_propagation();
                        !event.dragging() || !state.is_drag_geometry_valid()
                    };
                    if should_cancel {
                        cancel_split_drag(this, cx, get_state);
                        return;
                    }
                    if get_state(this).update_drag_preview(event.position.x) {
                        cx.notify();
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseUpEvent, _, cx| {
                        finish_split_drag(
                            this,
                            Some(event.position.x),
                            cx,
                            get_state,
                            on_ratio_changed,
                        );
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseUpEvent, _, cx| {
                        finish_split_drag(
                            this,
                            Some(event.position.x),
                            cx,
                            get_state,
                            on_ratio_changed,
                        );
                    }),
                );
            deferred(anchored().position(point(px(0.0), px(0.0))).child(backdrop))
                .with_priority(95)
                .into_any_element()
        })
    } else {
        None
    };

    let center_bar = if dragging {
        div().w(px(2.0)).h_full().bg(accent)
    } else {
        div()
            .w(px(1.0))
            .h_full()
            .bg(hairline)
            .group_hover(divider_group.clone(), move |style| {
                style.w(px(2.0)).bg(accent_hover)
            })
    };

    div()
        .id(container_id)
        .debug_selector(move || container_selector.clone())
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .size_full()
        .flex()
        .flex_row()
        .overflow_hidden()
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseUpEvent, _, cx| {
                finish_split_drag(
                    this,
                    Some(event.position.x),
                    cx,
                    get_state,
                    on_ratio_changed,
                );
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseUpEvent, _, cx| {
                finish_split_drag(
                    this,
                    Some(event.position.x),
                    cx,
                    get_state,
                    on_ratio_changed,
                );
            }),
        )
        .child(bounds_probe)
        .child(
            div()
                .id(left_id)
                .debug_selector(move || left_selector.clone())
                .flex_grow(layout_ratio)
                .flex_basis(px(0.0))
                .h_full()
                .min_w(min_w)
                .min_h(px(0.0))
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(left),
        )
        .child(
            div()
                .id(divider_id)
                .debug_selector(move || divider_selector.clone())
                .group(divider_group)
                .w(divider_w)
                .h_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .cursor_col_resize()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        if event.click_count == 2 {
                            let state = get_state(this);
                            let _ = state.cancel_drag_in(cx);
                            if state.set_ratio(SPLIT_VIEW_DEFAULT_RATIO) {
                                let ratio = state.ratio();
                                on_ratio_changed(this, ratio, cx);
                            }
                            cx.stop_propagation();
                            cx.notify();
                            return;
                        }
                        if event.click_count != 1 {
                            cx.stop_propagation();
                            return;
                        }
                        begin_split_drag(this, event.position.x, window, cx, get_state);
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseUpEvent, _, cx| {
                        finish_split_drag(
                            this,
                            Some(event.position.x),
                            cx,
                            get_state,
                            on_ratio_changed,
                        );
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseUpEvent, _, cx| {
                        finish_split_drag(
                            this,
                            Some(event.position.x),
                            cx,
                            get_state,
                            on_ratio_changed,
                        );
                    }),
                )
                .child(center_bar),
        )
        .child(
            div()
                .id(right_id)
                .debug_selector(move || right_selector.clone())
                .flex_grow((1.0 - layout_ratio).max(0.0))
                .flex_basis(px(0.0))
                .min_w(min_w)
                .min_h(px(0.0))
                .h_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(right),
        )
        .children(drag_backdrop)
        .into_any_element()
}
