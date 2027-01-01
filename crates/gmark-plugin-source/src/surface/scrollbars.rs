// @author kongweiguang

//! Virtualized vertical and horizontal scrollbar overlays for `SourceSurfaceView`.

use gmark_ui::theme::ThemeManager;
use gpui::{
    AnyElement, Context, MouseButton, MouseDownEvent, Pixels, Styled, div, point, prelude::*, px,
};

use crate::window::{
    MAX_RENDERED_LINE_BYTES, horizontal_pixel_offset_from_pointer, horizontal_pixel_thumb_width,
    source_horizontal_thumb_width, source_window_start_from_pointer,
};

use super::SourceSurfaceView;
use super::scroll_metrics::{SOURCE_SCROLLBAR_RIGHT_CLEARANCE, UnwrappedVTrack};

pub(super) const HORIZONTAL_SCROLLBAR_HEIGHT: f32 = 12.0;
/// Ensure there is enough whitespace at the bottom of the source code editor (in pixels), so that the last line does not touch the status bar at the bottom of the window.
pub(super) const SOURCE_BOTTOM_BREATHING_PX: f32 = 16.0;

/// The padding at the bottom of the source code list for unified computing: When there is a horizontal scroll bar, the height of the track is overlapped to eliminate any obstruction and ensure that the status bar is not obscured.
#[must_use]
pub(super) const fn source_list_bottom_padding(has_h_scrollbar: bool) -> f32 {
    if has_h_scrollbar {
        HORIZONTAL_SCROLLBAR_HEIGHT + SOURCE_BOTTOM_BREATHING_PX
    } else {
        SOURCE_BOTTOM_BREATHING_PX
    }
}

/// Maps a pointer position and grab offset to a normalized `[0.0, 1.0]` scrollbar ratio.
#[must_use]
pub(super) fn wrapped_scroll_ratio(
    pointer_y: Pixels,
    track_top: f32,
    track_h: f32,
    thumb_h: f32,
    grab_offset: f32,
) -> f32 {
    let travel = (track_h - thumb_h).max(0.0);
    if travel <= 0.0 {
        return 0.0;
    }
    let pointer = f32::from(pointer_y);
    ((pointer - track_top - grab_offset) / travel).clamp(0.0, 1.0)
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
        let bottom_pad = source_list_bottom_padding(has_h_scrollbar);
        let track_h = (viewport_h - bottom_inset).max(1.0);
        // Uses the same precise pixel calculation as used by GPUI `uniform_list` / `div`. This
        // ensures that `ceil(track_h / row_height)` will not cause truncation at the end of the
        // text, or hide the scroll bar when the text exceeds one line in length.
        let total_content_h = visible_total as f64 * row_height as f64 + bottom_pad as f64;
        let max_scroll_px = (total_content_h - viewport_h as f64).max(0.0);
        if max_scroll_px <= 0.5 {
            self.scrollbars.v_track = None;
            return None;
        }
        let local_scroll_px = (-f32::from(scroll.offset().y)).max(0.0) as f64;
        let global_scroll_px = (self.source_list_origin as f64 * row_height as f64
            + local_scroll_px)
            .clamp(0.0, max_scroll_px);
        let thumb_h = (track_h * (viewport_h as f64 / total_content_h) as f32)
            .clamp(28.0_f32.min(track_h), track_h);
        let thumb_top = (track_h - thumb_h) * (global_scroll_px / max_scroll_px) as f32;
        let track_top = f32::from(bounds.top());
        self.scrollbars.v_track = Some(UnwrappedVTrack {
            track_top,
            track_h,
            thumb_h,
            max_scroll_px,
            row_height,
            visible_total,
            bottom_pad,
        });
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
                        this.note_vertical_user_scroll();
                        let pointer = f32::from(event.position.y) - track_top;
                        let grab = if pointer >= thumb_top && pointer <= thumb_top + thumb_h {
                            pointer - thumb_top
                        } else {
                            thumb_h * 0.5
                        };
                        this.scrollbars.v_drag_grab_offset = Some(grab);
                        let ratio = wrapped_scroll_ratio(
                            event.position.y,
                            track_top,
                            track_h,
                            thumb_h,
                            grab,
                        );
                        let target_px = if ratio >= 0.999 {
                            max_scroll_px
                        } else {
                            max_scroll_px * ratio as f64
                        };
                        this.scroll_unwrapped_to_global_px(
                            target_px,
                            visible_total,
                            row_height,
                            bottom_pad,
                        );
                        cx.notify();
                        window.refresh();
                    }),
                )
                .child(
                    div()
                        .id("source-vertical-scrollbar-thumb")
                        .debug_selector(|| "source-vertical-scrollbar-thumb".to_owned())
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
                        this.note_vertical_user_scroll();
                        this.wrapped_list_state.scrollbar_drag_started();
                        let pointer = f32::from(event.position.y) - track_top;
                        let grab = if pointer >= thumb_top && pointer <= thumb_top + thumb_h {
                            pointer - thumb_top
                        } else {
                            thumb_h * 0.5
                        };
                        this.scrollbars.v_drag_grab_offset = Some(grab);
                        let ratio = wrapped_scroll_ratio(
                            event.position.y,
                            track_top,
                            track_h,
                            thumb_h,
                            grab,
                        );
                        if ratio >= 0.999 {
                            this.wrapped_list_state.scroll_to_end();
                        } else {
                            this.wrapped_list_state
                                .set_offset_from_scrollbar(point(px(0.0), px(-max_scroll * ratio)));
                        }
                        cx.notify();
                        window.refresh();
                    }),
                )
                .child(
                    div()
                        .id("source-vertical-scrollbar-thumb")
                        .debug_selector(|| "source-vertical-scrollbar-thumb".to_owned())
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
                .bottom(px(0.0))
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
                            this.highlight.invalidate_window();
                            this.sticky_highlights.clear();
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
