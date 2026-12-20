// @author kongweiguang

//! Virtualized vertical and horizontal scrollbar overlays for `SourceSurfaceView`.

use gmark_ui::theme::ThemeManager;
use gpui::{
    AnyElement, Context, MouseButton, MouseDownEvent, Pixels, ScrollStrategy, Styled, div, point,
    prelude::*, px,
};

use crate::window::{
    MAX_RENDERED_LINE_BYTES, horizontal_pixel_offset_from_pointer, horizontal_pixel_thumb_width,
    source_horizontal_thumb_width, source_line_from_scrollbar_pointer,
    source_window_start_from_pointer,
};

use super::SourceSurfaceView;
use super::scroll_metrics::SOURCE_SCROLLBAR_RIGHT_CLEARANCE;

pub(super) const HORIZONTAL_SCROLLBAR_HEIGHT: f32 = 12.0;

/// Maps a pointer position to a negative `ListState` scroll offset in logical pixels.
#[must_use]
pub(super) fn wrapped_scroll_offset_y(
    pointer_y: Pixels,
    track_top: f32,
    track_h: f32,
    thumb_h: f32,
    max_scroll: f32,
) -> f32 {
    let travel = (track_h - thumb_h).max(0.0);
    if travel <= 0.0 || max_scroll <= 0.0 {
        return 0.0;
    }
    let pointer = f32::from(pointer_y);
    let thumb_top = (pointer - track_top - thumb_h * 0.5).clamp(0.0, travel);
    -(max_scroll * thumb_top / travel)
}

impl SourceSurfaceView {
    /// Renders the vertical thumb overlay mapped onto the full folded line range.
    pub(super) fn render_vertical_scrollbar(
        &mut self,
        row_height: f32,
        visible_total: usize,
        has_h_scrollbar: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.soft_wrap_enabled() {
            return self.render_wrapped_vertical_scrollbar(has_h_scrollbar, cx);
        }
        self.scrollbars.wrapped_v_track = None;
        let theme = cx.global::<ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        let scroll = self.scroll_handle.0.borrow().base_handle.clone();
        let bounds = scroll.bounds();
        let viewport_h = f32::from(bounds.size.height.max(px(1.0)));
        let bottom_inset = if has_h_scrollbar {
            HORIZONTAL_SCROLLBAR_HEIGHT
        } else {
            0.0
        };
        let track_h = (viewport_h - bottom_inset).max(1.0);
        let visible_rows = (track_h / row_height).ceil().max(1.0) as usize;
        let max_top = visible_total.saturating_sub(visible_rows);
        if max_top == 0 {
            self.scrollbars.v_track = None;
            return None;
        }
        let local_top = (-f32::from(scroll.offset().y) / row_height)
            .max(0.0)
            .floor() as usize;
        let global_top = self
            .source_list_origin
            .saturating_add(local_top)
            .min(max_top);
        let thumb_h = (track_h * visible_rows as f32 / visible_total as f32)
            .clamp(28.0_f32.min(track_h), track_h);
        let thumb_top = (track_h - thumb_h) * (global_top as f64 / max_top as f64) as f32;
        let track_top = bounds.top();
        self.scrollbars.v_track = Some((f32::from(track_top), track_h, thumb_h, max_top));
        let dragging = self.scrollbars.dragging_v;

        Some(
            div()
                .id("source-vertical-scrollbar")
                .debug_selector(|| "source-vertical-scrollbar".to_owned())
                .absolute()
                .top_0()
                .bottom(px(bottom_inset))
                .right(px(2.0))
                .w(px(10.0))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.scrollbars.dragging_v = true;
                        let target_vis = source_line_from_scrollbar_pointer(
                            event.position.y,
                            track_top,
                            track_h,
                            thumb_h,
                            max_top,
                        );
                        let real = this.fold_projection.real_line_for_visible(target_vis);
                        this.scroll_to_real_line(real, ScrollStrategy::Top);
                        cx.notify();
                        window.refresh();
                    }),
                )
                .child(
                    div()
                        .id("source-vertical-scrollbar-thumb")
                        .absolute()
                        .top(px(thumb_top))
                        .right(px(1.0))
                        .w(px(6.0))
                        .h(px(thumb_h))
                        .rounded(px(999.0))
                        .bg(if dragging {
                            wb.accent
                        } else {
                            wb.icon.opacity(0.55)
                        })
                        .hover(|s| s.bg(wb.text_secondary)),
                )
                .into_any_element(),
        )
    }

    /// Renders pixel-accurate vertical scrollbar geometry for variable-height wrapped rows.
    fn render_wrapped_vertical_scrollbar(
        &mut self,
        has_h_scrollbar: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.scrollbars.v_track = None;
        let bounds = self.wrapped_list_state.viewport_bounds();
        let viewport_h = f32::from(bounds.size.height.max(px(1.0)));
        let max_scroll = f32::from(self.wrapped_list_state.max_offset_for_scrollbar().y);
        if max_scroll <= 0.5 {
            self.scrollbars.wrapped_v_track = None;
            return None;
        }
        let bottom_inset = if has_h_scrollbar {
            HORIZONTAL_SCROLLBAR_HEIGHT
        } else {
            0.0
        };
        let track_h = (viewport_h - bottom_inset).max(1.0);
        let offset = self.wrapped_list_state.scroll_px_offset_for_scrollbar();
        let current = (-f32::from(offset.y)).clamp(0.0, max_scroll);
        let content_h = (viewport_h + max_scroll).max(1.0);
        let thumb_h =
            (track_h * viewport_h / content_h.max(1.0)).clamp(28.0_f32.min(track_h), track_h);
        let thumb_top = (track_h - thumb_h) * (current / max_scroll);
        let track_top = f32::from(bounds.top());
        self.scrollbars.wrapped_v_track = Some((track_top, track_h, thumb_h, max_scroll));
        let theme = cx.global::<ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        let dragging = self.scrollbars.dragging_v;

        Some(
            div()
                .id("source-vertical-scrollbar")
                .debug_selector(|| "source-vertical-scrollbar".to_owned())
                .absolute()
                .top_0()
                .bottom(px(bottom_inset))
                .right(px(2.0))
                .w(px(10.0))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.scrollbars.dragging_v = true;
                        this.wrapped_list_state.scrollbar_drag_started();
                        let offset_y = wrapped_scroll_offset_y(
                            event.position.y,
                            track_top,
                            track_h,
                            thumb_h,
                            max_scroll,
                        );
                        this.wrapped_list_state
                            .set_offset_from_scrollbar(point(px(0.0), px(offset_y)));
                        cx.notify();
                        window.refresh();
                    }),
                )
                .child(
                    div()
                        .id("source-vertical-scrollbar-thumb")
                        .absolute()
                        .top(px(thumb_top))
                        .right(px(1.0))
                        .w(px(6.0))
                        .h(px(thumb_h))
                        .rounded(px(999.0))
                        .bg(if dragging {
                            wb.accent
                        } else {
                            wb.icon.opacity(0.55)
                        })
                        .hover(|style| style.bg(wb.text_secondary)),
                )
                .into_any_element(),
        )
    }

    /// Renders a visible horizontal scrollbar for either ultra-long paged byte windows (>64 KiB)
    /// or unwrapped lines overflowing the active viewport width.
    pub(super) fn render_horizontal_scrollbar(
        &mut self,
        gutter_width: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let observed_bytes = self
            .document
            .line_index()
            .as_ref()
            .map_or(0, |idx| idx.max_line_bytes());
        let max_start = observed_bytes.saturating_sub(MAX_RENDERED_LINE_BYTES);
        if max_start > 0 {
            return self.render_paged_byte_horizontal_scrollbar(
                gutter_width,
                observed_bytes,
                max_start,
                cx,
            );
        }

        let (viewport_text_w, max_scroll) = self.horizontal_scroll_metrics(gutter_width);
        if max_scroll <= 0.5 {
            self.horizontal_scroll_px = 0.0;
            self.scrollbars.h_track = None;
            return None;
        }
        self.horizontal_scroll_px = self.horizontal_scroll_px.clamp(0.0, max_scroll);
        let theme = cx.global::<ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        let scroll = self.scroll_handle.0.borrow().base_handle.clone();
        let bounds = scroll.bounds();
        let track_left = bounds.left() + px(gutter_width);
        let track_w = viewport_text_w;
        if track_w <= 0.0 {
            self.scrollbars.h_track = None;
            return None;
        }
        let thumb_w =
            horizontal_pixel_thumb_width(track_w, viewport_text_w, self.max_content_width_px);
        let thumb_left = (track_w - thumb_w) * (self.horizontal_scroll_px / max_scroll);
        self.scrollbars.h_track = Some((f32::from(track_left), track_w, thumb_w, max_scroll));
        let dragging = self.scrollbars.dragging_h;

        Some(
            div()
                .id("source-horizontal-scrollbar")
                .debug_selector(|| "source-horizontal-scrollbar".to_owned())
                .absolute()
                .left(px(gutter_width))
                .right(px(SOURCE_SCROLLBAR_RIGHT_CLEARANCE))
                .bottom(px(0.0))
                .h(px(HORIZONTAL_SCROLLBAR_HEIGHT))
                .bg(wb.solid_surface.opacity(0.75))
                .border_t(px(1.0))
                .border_color(wb.border_subtle.opacity(0.6))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                        cx.stop_propagation();
                        this.scrollbars.dragging_h = true;
                        let next = horizontal_pixel_offset_from_pointer(
                            event.position.x,
                            track_left,
                            track_w,
                            thumb_w,
                            max_scroll,
                            this.horizontal_scroll_px,
                        );
                        if (this.horizontal_scroll_px - next).abs() > 0.25 {
                            this.horizontal_scroll_px = next;
                        }
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("source-horizontal-scrollbar-thumb")
                        .absolute()
                        .left(px(thumb_left))
                        .bottom(px(2.0))
                        .w(px(thumb_w))
                        .h(px(7.0))
                        .rounded(px(999.0))
                        .bg(if dragging {
                            wb.accent
                        } else {
                            wb.icon.opacity(0.65)
                        })
                        .hover(|s| s.bg(wb.text_secondary)),
                )
                .into_any_element(),
        )
    }

    fn render_paged_byte_horizontal_scrollbar(
        &mut self,
        gutter_width: f32,
        observed_bytes: u64,
        max_start: u64,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.source_window_start = self.source_window_start.min(max_start);
        self.scrollbars.h_track = None;
        let theme = cx.global::<ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        let scroll = self.scroll_handle.0.borrow().base_handle.clone();
        let bounds = scroll.bounds();
        let track_left = bounds.left() + px(gutter_width);
        let track_w =
            (f32::from(bounds.size.width) - gutter_width - SOURCE_SCROLLBAR_RIGHT_CLEARANCE)
                .max(0.0);
        if track_w <= 0.0 {
            return None;
        }
        let thumb_w =
            source_horizontal_thumb_width(track_w, MAX_RENDERED_LINE_BYTES, observed_bytes);
        let thumb_left =
            (track_w - thumb_w) * (self.source_window_start as f64 / max_start as f64) as f32;

        Some(
            div()
                .id("source-horizontal-scrollbar")
                .debug_selector(|| "source-horizontal-scrollbar".to_owned())
                .absolute()
                .left(px(gutter_width))
                .right(px(SOURCE_SCROLLBAR_RIGHT_CLEARANCE))
                .bottom(px(2.0))
                .h(px(HORIZONTAL_SCROLLBAR_HEIGHT))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                        let next = source_window_start_from_pointer(
                            event.position.x,
                            track_left,
                            track_w,
                            thumb_w,
                            max_start,
                            this.source_window_start,
                        );
                        if this.source_window_start != next {
                            this.source_window_start = next;
                            this.row_cache.clear();
                            cx.notify();
                        }
                    }),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(thumb_left))
                        .bottom(px(2.0))
                        .w(px(thumb_w))
                        .h(px(7.0))
                        .rounded(px(999.0))
                        .bg(wb.icon.opacity(0.65)),
                )
                .into_any_element(),
        )
    }
}
