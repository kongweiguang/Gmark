// @author kongweiguang

//! Virtualized vertical and horizontal scrollbars for `SourceSurfaceView`.
//!
//! Supports both:
//! - Pixel-based horizontal scrolling across unwrapped Resident / Paged lines exceeding viewport width;
//! - 64 KiB sliding-window byte scrolling for ultra-long single lines (`> MAX_RENDERED_LINE_BYTES`).

use gmark_ui::text::source_monospace_font_family;
use gmark_ui::theme::ThemeManager;
use gpui::{
    AnyElement, Context, Font, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent, ScrollEvent,
    ScrollStrategy, Styled, TextRun, Window, div, prelude::*, px,
};

use crate::window::{
    MAX_RENDERED_LINE_BYTES, estimate_line_visual_columns, horizontal_pixel_offset_from_pointer,
    horizontal_pixel_thumb_width, source_horizontal_thumb_width,
    source_line_from_scrollbar_pointer, source_window_start_from_pointer,
};

use super::SourceSurfaceView;

pub(super) const HORIZONTAL_SCROLLBAR_HEIGHT: f32 = 12.0;

/// Cache key gating horizontal content width measurement so unchanged frames never re-scan
/// the document or re-shape sample text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct HorizontalWidthCacheKey {
    document_epoch: u64,
    revision: u64,
    text_size_bits: u32,
    row_cache_len: usize,
    first_cached_row: Option<usize>,
    last_cached_row: Option<usize>,
    soft_wrap: bool,
}

impl SourceSurfaceView {
    /// Returns how many times unwrapped horizontal content width was recomputed (for cache tests).
    #[must_use]
    pub const fn horizontal_width_recompute_count(&self) -> u64 {
        self.h_width_recompute_count
    }

    /// Returns whether the horizontal scrollbar thumb is currently being dragged.
    #[must_use]
    pub const fn is_dragging_horizontal_scrollbar(&self) -> bool {
        self.dragging_h_scrollbar
    }

    /// Measures/estimates the maximum visual width of unwrapped lines so horizontal scrolling and
    /// scrollbar thumb sizing work for both Resident and Paged documents.
    ///
    /// Cached by `(document_epoch, revision, text_size, row_cache window, soft_wrap)` so steady
    /// frames (drag moves, hover, 80ms sync ticks) skip text shaping and document byte reads.
    pub(super) fn refresh_horizontal_content_width(
        &mut self,
        window: &Window,
        text_size: f32,
        text_color: Hsla,
    ) {
        let key = HorizontalWidthCacheKey {
            document_epoch: self.document_epoch,
            revision: self.document.revision(),
            text_size_bits: text_size.to_bits(),
            row_cache_len: self.row_cache.len(),
            first_cached_row: self.row_cache.keys().next().copied(),
            last_cached_row: self.row_cache.keys().next_back().copied(),
            soft_wrap: self.soft_wrap,
        };
        if self.h_width_cache_key == Some(key) {
            return;
        }
        self.h_width_cache_key = Some(key);
        self.h_width_recompute_count = self.h_width_recompute_count.saturating_add(1);

        if self.soft_wrap {
            self.max_content_width_px = 0.0;
            self.horizontal_scroll_px = 0.0;
            return;
        }
        let mono_font = Font {
            family: source_monospace_font_family().into(),
            ..window.text_style().font()
        };
        let sample = window.text_system().shape_line(
            "0000000000".into(),
            px(text_size),
            &[TextRun {
                len: 10,
                font: mono_font,
                color: text_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        );
        let char_advance = (f32::from(sample.width) / 10.0).max(text_size * 0.58);
        let mut max_cols = self
            .row_cache
            .values()
            .map(|row| estimate_line_visual_columns(row.text.as_ref()))
            .max()
            .unwrap_or(0);
        if !self.is_paged()
            && self.document.len() <= 512 * 1024
            && let Ok(bytes) = self.document.read_range(0..self.document.len())
            && let Ok(text) = std::str::from_utf8(&bytes)
        {
            for line in text.lines() {
                max_cols = max_cols.max(estimate_line_visual_columns(line));
            }
        }
        self.max_content_width_px = if max_cols > 0 {
            max_cols as f32 * char_advance + 28.0
        } else {
            0.0
        };
    }

    /// Handles horizontal trackpad/wheel scrolling and Shift+vertical wheel scrolling.
    pub(super) fn handle_horizontal_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        row_height: f32,
        gutter_width: f32,
        cx: &mut Context<Self>,
    ) {
        if self.soft_wrap {
            return;
        }
        let delta = event.delta.pixel_delta(px(row_height));
        let dx = f32::from(delta.x);
        let dy = f32::from(delta.y);
        let shift_px = if dx.abs() > 0.1 {
            -dx
        } else if event.modifiers.shift && dy.abs() > 0.1 {
            -dy
        } else {
            return;
        };
        let (_, max_scroll) = self.horizontal_scroll_metrics(gutter_width);
        if max_scroll <= 0.5 {
            return;
        }
        let next = (self.horizontal_scroll_px + shift_px).clamp(0.0, max_scroll);
        if (self.horizontal_scroll_px - next).abs() > 0.25 {
            self.horizontal_scroll_px = next;
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// Updates horizontal scroll offset while dragging the horizontal scrollbar thumb.
    ///
    /// Automatically ends the drag if the left mouse button is no longer held so releasing outside
    /// the editor viewport can never leave `dragging_h_scrollbar` stuck on.
    pub(super) fn handle_horizontal_scrollbar_drag(
        &mut self,
        event: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        if !self.dragging_h_scrollbar {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.dragging_h_scrollbar = false;
            cx.notify();
            return;
        }
        if let Some((track_left, track_w, thumb_w, max_scroll)) = self.h_scrollbar_track {
            let next = horizontal_pixel_offset_from_pointer(
                event.position.x,
                px(track_left),
                track_w,
                thumb_w,
                max_scroll,
                self.horizontal_scroll_px,
            );
            if (self.horizontal_scroll_px - next).abs() > 0.25 {
                self.horizontal_scroll_px = next;
                cx.notify();
            }
        }
    }

    /// Returns the horizontal pixel scroll range `(viewport_text_width, max_scroll_px)` for the
    /// current viewport bounds and measured content width.
    #[must_use]
    pub(super) fn horizontal_scroll_metrics(&self, gutter_width: f32) -> (f32, f32) {
        if self.soft_wrap {
            return (0.0, 0.0);
        }
        let scroll = self.scroll_handle.0.borrow().base_handle.clone();
        let bounds = scroll.bounds();
        let viewport_text_w = (f32::from(bounds.size.width) - gutter_width - 14.0).max(0.0);
        if viewport_text_w <= 1.0 {
            return (0.0, 0.0);
        }
        let max_scroll = (self.max_content_width_px - viewport_text_w).max(0.0);
        (viewport_text_w, max_scroll)
    }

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
                .bottom(px(HORIZONTAL_SCROLLBAR_HEIGHT))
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
            self.h_scrollbar_track = None;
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
            self.h_scrollbar_track = None;
            return None;
        }
        let thumb_w =
            horizontal_pixel_thumb_width(track_w, viewport_text_w, self.max_content_width_px);
        let thumb_left = (track_w - thumb_w) * (self.horizontal_scroll_px / max_scroll);
        self.h_scrollbar_track = Some((f32::from(track_left), track_w, thumb_w, max_scroll));
        let dragging = self.dragging_h_scrollbar;

        Some(
            div()
                .id("source-horizontal-scrollbar")
                .debug_selector(|| "source-horizontal-scrollbar".to_owned())
                .absolute()
                .left(px(gutter_width))
                .right(px(14.0))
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
                        this.dragging_h_scrollbar = true;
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
        self.h_scrollbar_track = None;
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
                .debug_selector(|| "source-horizontal-scrollbar".to_owned())
                .absolute()
                .left(px(gutter_width))
                .right(px(14.0))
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
