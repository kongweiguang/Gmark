// @author kongweiguang

//! The rendered column's scrollbar consumes the virtual list's measurements directly, avoiding a second document-height model.

use gmark_ui::theme::ThemeManager;
use gpui::{
    AnyElement, AvailableSpace, Bounds, Context, DispatchPhase, ListState, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Styled, canvas, div, point, prelude::*,
    px, size,
};

use super::MarkdownView;

/// List measurements may change within the current frame; derive track and thumb geometry uniformly from the same state.
fn scrollbar_geometry(state: &ListState) -> Option<(Bounds<Pixels>, Bounds<Pixels>)> {
    let viewport = state.viewport_bounds();
    let height = f32::from(viewport.size.height);
    let max_scroll = f32::from(state.max_offset_for_scrollbar().y);
    if height <= 1.0 || max_scroll <= 0.5 {
        return None;
    }
    let thumb_height =
        (height * height / (height + max_scroll)).clamp(28.0_f32.min(height), height);
    let offset = (-f32::from(state.scroll_px_offset_for_scrollbar().y)).clamp(0.0, max_scroll);
    let thumb_top = (height - thumb_height) * offset / max_scroll;
    let track = Bounds::new(
        point(viewport.right() - px(14.0), viewport.top()),
        size(px(12.0), viewport.size.height),
    );
    let thumb = Bounds::new(
        point(track.right() - px(7.0), track.top() + px(thumb_top)),
        size(px(6.0), px(thumb_height)),
    );
    Some((track, thumb))
}

impl MarkdownView {
    /// Lay out the real track after the list finishes this frame's measurement, keeping scrollbar and content in sync without extra repaints.
    pub(super) fn render_rendered_scrollbar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.rendered_virtual.list_state().clone();
        let color = cx
            .global::<ThemeManager>()
            .current_arc()
            .colors
            .scrollbar_thumb;
        let hovered = self.rendered_virtual.scrollbar_hovered;
        let dragging = state.is_scrollbar_dragging();
        let view = cx.entity().downgrade();
        let paint_view = view.clone();
        Some(
            canvas(
                move |_, window, cx| {
                    let Some((track, thumb)) = scrollbar_geometry(&state) else {
                        let _ = view.update(cx, |this, _| this.end_rendered_scrollbar_drag());
                        return None;
                    };
                    let down_view = view;
                    let mut element = div()
                        .id("markdown-rendered-scrollbar")
                        .debug_selector(|| "markdown-rendered-scrollbar".to_owned())
                        .size_full()
                        .on_mouse_down(
                            MouseButton::Left,
                            move |event: &MouseDownEvent, window, cx| {
                                let _ = down_view.update(cx, |this, cx| {
                                    let Some((track, thumb)) =
                                        scrollbar_geometry(this.rendered_virtual.list_state())
                                    else {
                                        return;
                                    };
                                    let pointer = f32::from(event.position.y - track.top());
                                    let thumb_top = f32::from(thumb.top() - track.top());
                                    let thumb_height = f32::from(thumb.size.height);
                                    let grab = if pointer >= thumb_top
                                        && pointer <= thumb_top + thumb_height
                                    {
                                        pointer - thumb_top
                                    } else {
                                        thumb_height / 2.0
                                    };
                                    this.cancel_pending_sticky_header_jump();
                                    this.cancel_pending_table_navigation_verify();
                                    this.rendered_virtual.scrollbar_drag_offset = Some(grab);
                                    this.rendered_virtual.list_state().scrollbar_drag_started();
                                    this.rendered_virtual.scrollbar_activation_subscription = Some(
                                        cx.observe_window_activation(window, |this, window, cx| {
                                            if !window.is_window_active() {
                                                this.end_rendered_scrollbar_drag();
                                                cx.notify();
                                            }
                                        }),
                                    );
                                    this.update_rendered_scrollbar_drag(event.position.y, cx);
                                    cx.stop_propagation();
                                });
                            },
                        )
                        .child(
                            div()
                                .id("markdown-rendered-scrollbar-thumb")
                                .debug_selector(|| "markdown-rendered-scrollbar-thumb".to_owned())
                                .absolute()
                                .right(px(1.0))
                                .top(thumb.top() - track.top())
                                .w(if hovered || dragging {
                                    px(8.0)
                                } else {
                                    px(6.0)
                                })
                                .h(thumb.size.height)
                                .rounded(px(999.0))
                                .bg(color),
                        )
                        .into_any_element();
                    element.prepaint_as_root(
                        track.origin,
                        track.size.map(AvailableSpace::Definite),
                        window,
                        cx,
                    );
                    Some((element, track))
                },
                move |_, data, window, cx| {
                    let track = if let Some((mut element, track)) = data {
                        element.paint(window, cx);
                        Some(track)
                    } else {
                        None
                    };
                    let move_view = paint_view.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase != DispatchPhase::Bubble {
                            return;
                        }
                        let _ = move_view.update(cx, |this, cx| {
                            let hover = track.is_some_and(|track| track.contains(&event.position));
                            if hover != this.rendered_virtual.scrollbar_hovered {
                                this.rendered_virtual.scrollbar_hovered = hover;
                                cx.notify();
                            }
                            if this.rendered_virtual.scrollbar_drag_offset.is_some()
                                && event.pressed_button != Some(MouseButton::Left)
                            {
                                this.end_rendered_scrollbar_drag();
                                cx.notify();
                                return;
                            }
                            if this.rendered_virtual.scrollbar_drag_offset.is_some() {
                                this.update_rendered_scrollbar_drag(event.position.y, cx);
                                cx.stop_propagation();
                            }
                        });
                    });
                    let up_view = paint_view;
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                            return;
                        }
                        let _ = up_view.update(cx, |this, cx| {
                            if this.rendered_virtual.scrollbar_drag_offset.is_some() {
                                this.update_rendered_scrollbar_drag(event.position.y, cx);
                                this.end_rendered_scrollbar_drag();
                                cx.notify();
                                cx.stop_propagation();
                            }
                        });
                    });
                },
            )
            .absolute()
            .size_full()
            .into_any_element(),
        )
    }

    /// Dragging uses the frozen height; reaching the track end uses the end anchor to eliminate estimation error.
    pub(super) fn update_rendered_scrollbar_drag(
        &mut self,
        pointer_y: Pixels,
        cx: &mut Context<Self>,
    ) {
        let Some(drag_offset) = self.rendered_virtual.scrollbar_drag_offset else {
            return;
        };
        let state = self.rendered_virtual.list_state();
        let Some((track, thumb)) = scrollbar_geometry(state) else {
            return;
        };
        let travel = f32::from(track.size.height - thumb.size.height);
        if travel <= 0.0 {
            return;
        }
        let ratio = ((f32::from(pointer_y - track.top()) - drag_offset) / travel).clamp(0.0, 1.0);
        if ratio >= 0.999 {
            state.scroll_to_end();
        } else {
            state.set_offset_from_scrollbar(point(
                px(0.0),
                px(-ratio * f32::from(state.max_offset_for_scrollbar().y)),
            ));
        }
        self.pending_rendered_scroll_target = None;
        self.pending_rendered_scroll_source_line = None;
        self.pending_rendered_scroll_line_settle = None;
        self.rendered_virtual.note_user_scroll();
        self.sync_rendered_scroll_after_programmatic_scroll(cx);
        cx.notify();
    }

    /// Ending a drag releases the frozen height and the blur listener so subsequent measurements can update the range normally.
    pub(super) fn end_rendered_scrollbar_drag(&mut self) {
        if self.rendered_virtual.scrollbar_drag_offset.take().is_some() {
            self.rendered_virtual.list_state().scrollbar_drag_ended();
            self.rendered_virtual
                .scrollbar_activation_subscription
                .take();
        }
    }
}
