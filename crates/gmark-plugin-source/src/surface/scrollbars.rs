// @author kongweiguang

//! Virtualized vertical and horizontal scrollbars for `SourceSurfaceView`.

use gmark_ui::theme::ThemeManager;
use gpui::{
    AnyElement, Context, MouseButton, MouseDownEvent, ScrollStrategy, Styled, div, prelude::*, px,
};

use crate::window::{
    MAX_RENDERED_LINE_BYTES, source_horizontal_thumb_width, source_line_from_scrollbar_pointer,
    source_window_start_from_pointer,
};

use super::SourceSurfaceView;

impl SourceSurfaceView {
    /// Renders the vertical thumb overlay mapped onto the full folded line range.
    pub(super) fn render_vertical_scrollbar(
        &self,
        row_height: f32,
        visible_total: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = cx.global::<ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        let scroll = self.scroll_handle.0.borrow().base_handle.clone();
        let bounds = scroll.bounds();
        let viewport_h = f32::from(bounds.size.height.max(px(1.0)));
        let visible_rows = (viewport_h / row_height).ceil().max(1.0) as usize;
        let max_top = visible_total.saturating_sub(visible_rows);
        if max_top == 0 {
            return None;
        }
        let local_top = (-f32::from(scroll.offset().y) / row_height)
            .max(0.0)
            .floor() as usize;
        let global_top = self
            .source_list_origin
            .saturating_add(local_top)
            .min(max_top);
        let thumb_h = (viewport_h * visible_rows as f32 / visible_total as f32)
            .clamp(28.0_f32.min(viewport_h), viewport_h);
        let thumb_top = (viewport_h - thumb_h) * (global_top as f64 / max_top as f64) as f32;
        let track_top = bounds.top();

        Some(
            div()
                .id("source-vertical-scrollbar")
                .absolute()
                .top_0()
                .bottom_0()
                .right(px(2.0))
                .w(px(10.0))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, _cx| {
                        let target_vis = source_line_from_scrollbar_pointer(
                            event.position.y,
                            track_top,
                            viewport_h,
                            thumb_h,
                            max_top,
                        );
                        let real = this.fold_projection.real_line_for_visible(target_vis);
                        this.scroll_to_real_line(real, ScrollStrategy::Top);
                        window.refresh();
                    }),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(thumb_top))
                        .right(px(1.0))
                        .w(px(6.0))
                        .h(px(thumb_h))
                        .rounded(px(999.0))
                        .bg(wb.icon.opacity(0.55)),
                )
                .into_any_element(),
        )
    }

    /// Renders the horizontal sliding-window scrollbar for ultra-long single lines.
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
        if max_start == 0 {
            return None;
        }
        self.source_window_start = self.source_window_start.min(max_start);
        let theme = cx.global::<ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        let scroll = self.scroll_handle.0.borrow().base_handle.clone();
        let bounds = scroll.bounds();
        let track_left = bounds.left() + px(gutter_width);
        let track_w = (f32::from(bounds.size.width) - gutter_width - 14.0).max(0.0);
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
                .absolute()
                .left(px(gutter_width))
                .right(px(14.0))
                .bottom(px(2.0))
                .h(px(10.0))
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
                        .bottom(px(1.0))
                        .w(px(thumb_w))
                        .h(px(6.0))
                        .rounded(px(999.0))
                        .bg(wb.icon.opacity(0.55)),
                )
                .into_any_element(),
        )
    }
}
