// @author kongweiguang

//! Minimal horizontal scrollbar and window-level drag capture backdrop for CSV/TSV tables.
//!
//! Uses the same priority-95 `deferred(anchored()...)` window overlay pattern as
//! `WorkspaceSidebarView` so fast column-resize and scrollbar-thumb drags never stick or lose
//! mouse capture when the pointer leaves the narrow handle or track.

use gmark_ui::theme::{MaterialStyle, ThemeColors};
use gpui::{
    AnyElement, Context, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Styled, Window,
    anchored, deferred, div, point, prelude::*, px,
};

use crate::view::StructuredSurfaceView;

use super::layout::HorizontalColumnSlice;
use super::state::{HorizontalScrollDrag, TabularState};

const HSCROLL_BAR_HEIGHT: f32 = 12.0;
const HSCROLL_THUMB_MIN_WIDTH: f32 = 32.0;

/// Renders the minimal bottom horizontal scrollbar track and draggable thumb when
/// `slice.max_scroll_x > 1.0`, returning `None` when all columns already fit in the viewport.
pub(super) fn render_horizontal_scrollbar(
    state: &TabularState,
    slice: &HorizontalColumnSlice,
    colors: &ThemeColors,
    content_mat: MaterialStyle,
    cx: &mut Context<StructuredSurfaceView>,
) -> Option<AnyElement> {
    if slice.max_scroll_x <= 1.0 || slice.scrollable_viewport_width_px <= 1.0 {
        return None;
    }
    let wb = &colors.workbench;
    let lead_width = slice.row_number_width_px + slice.pinned_total_width_px;
    let track_width = slice
        .scrollable_viewport_width_px
        .max(HSCROLL_THUMB_MIN_WIDTH);
    let visible_ratio = (slice.scrollable_viewport_width_px
        / slice.total_scrollable_width_px.max(1.0))
    .clamp(0.06, 1.0);
    let thumb_width = (track_width * visible_ratio).clamp(HSCROLL_THUMB_MIN_WIDTH, track_width);
    let max_thumb_travel = (track_width - thumb_width).max(0.0);
    let thumb_left = if slice.max_scroll_x > 0.0 {
        (slice.scroll_x / slice.max_scroll_x).clamp(0.0, 1.0) * max_thumb_travel
    } else {
        0.0
    };
    let is_dragging = state.hscroll_drag.is_some();
    let max_scroll_x = slice.max_scroll_x;
    let current_scroll_x = slice.scroll_x;

    let thumb = div()
        .id("tabular-hscroll-thumb")
        .debug_selector(|| "tabular-hscroll-thumb".to_owned())
        .absolute()
        .top(px(3.0))
        .left(px(thumb_left))
        .w(px(thumb_width))
        .h(px(6.0))
        .rounded(px(3.0))
        .cursor_pointer()
        .bg(if is_dragging {
            wb.accent
        } else {
            wb.text_tertiary.opacity(0.42)
        })
        .hover(|s| s.bg(wb.text_tertiary.opacity(0.68)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                this.tabular_begin_hscroll_drag(
                    HorizontalScrollDrag {
                        start_x: f32::from(event.position.x),
                        start_scroll_x: current_scroll_x,
                        track_width,
                        thumb_width,
                        max_scroll_x,
                    },
                    cx,
                );
            }),
        );

    let track = div()
        .id("tabular-hscroll-track")
        .debug_selector(|| "tabular-hscroll-track".to_owned())
        .relative()
        .w(px(track_width))
        .h(px(HSCROLL_BAR_HEIGHT))
        .flex_shrink_0()
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                this.tabular_jump_hscroll_track(
                    f32::from(event.position.x),
                    lead_width,
                    track_width,
                    thumb_width,
                    max_scroll_x,
                    cx,
                );
            }),
        )
        .child(thumb);

    Some(
        div()
            .id("structured-tabular-hscrollbar")
            .debug_selector(|| "structured-tabular-hscrollbar".to_owned())
            .w_full()
            .h(px(HSCROLL_BAR_HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .overflow_hidden()
            .border_t_1()
            .border_color(colors.table_border)
            .bg(content_mat.background)
            .child(
                div()
                    .w(px(lead_width))
                    .h_full()
                    .flex_shrink_0()
                    .border_r_1()
                    .border_color(colors.table_border),
            )
            .child(track)
            .into_any_element(),
    )
}

/// Renders a full-window priority-95 pointer-capture backdrop while either a column-resize drag
/// or horizontal scrollbar thumb drag is active.
pub(super) fn render_tabular_drag_backdrop(
    state: &TabularState,
    window: &Window,
    cx: &mut Context<StructuredSurfaceView>,
) -> Option<AnyElement> {
    let is_col_resize = state.column_resize_drag.is_some();
    let is_hscroll = state.hscroll_drag.is_some();
    if !is_col_resize && !is_hscroll {
        return None;
    }
    let viewport = window.viewport_size();
    Some(
        deferred(
            anchored().position(point(px(0.0), px(0.0))).child(
                div()
                    .id("structured-tabular-drag-backdrop")
                    .w(viewport.width)
                    .h(viewport.height)
                    .when(is_col_resize, |el| el.cursor_col_resize())
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                        this.tabular_update_drag(f32::from(event.position.x), event.dragging(), cx);
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                            this.tabular_end_drag(cx);
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                            this.tabular_end_drag(cx);
                        }),
                    ),
            ),
        )
        .with_priority(95)
        .into_any_element(),
    )
}
