// @author kongweiguang

//! Horizontal content-width caching, monospace gutter measurement, wheel/drag handlers,
//! and unified cursor-column horizontal scroll tracking for `SourceSurfaceView`.

use gmark_ui::text::source_line_number_digits_width;
use gpui::{
    Context, Font, Hsla, MouseButton, MouseMoveEvent, ScrollEvent, ScrollStrategy, TextRun, Window,
    px,
};

use crate::window::{
    FALLBACK_SOURCE_ROW_HEIGHT, MAX_RENDERED_LINE_BYTES, estimate_line_visual_columns,
    horizontal_pixel_offset_from_pointer, source_line_from_scrollbar_pointer,
    source_window_start_for_anchor,
};

use super::SourceSurfaceView;

pub(super) const SOURCE_GUTTER_LEFT_PAD: f32 = 8.0;
pub(super) const SOURCE_GUTTER_NUMBER_GAP: f32 = 8.0;
pub(super) const SOURCE_ROW_RIGHT_PADDING: f32 = 16.0;
/// Reserves the 12px vertical-scrollbar overlay plus a 2px gap on every wrapped row.
pub(super) const SOURCE_SCROLLBAR_RIGHT_CLEARANCE: f32 = 14.0;
pub(super) const MIN_EXPLICIT_SOFT_WRAP_WIDTH: f32 = 24.0;

/// Computes the exact text-slot width without clamping an unmeasured viewport to a fake 1px width.
///
/// Row padding and scrollbar clearance are both subtracted up front. Reserving the overlay even
/// when no thumb is visible keeps wrapping stable and prevents text from sliding beneath it.
#[must_use]
pub(super) fn compute_soft_wrap_text_width(viewport_width: f32, gutter_width: f32) -> f32 {
    if !viewport_width.is_finite() || !gutter_width.is_finite() {
        return 0.0;
    }
    (viewport_width
        - gutter_width.max(0.0)
        - SOURCE_ROW_RIGHT_PADDING
        - SOURCE_SCROLLBAR_RIGHT_CLEARANCE)
        .max(0.0)
}

/// Consolidated scrollbar drag state and measured monospace metrics for `SourceSurfaceView`.
#[derive(Clone, Copy, Debug)]
pub(super) struct ScrollbarState {
    pub(super) dragging_h: bool,
    pub(super) h_track: Option<(f32, f32, f32, f32)>,
    pub(super) dragging_v: bool,
    pub(super) v_track: Option<(f32, f32, f32, usize)>,
    pub(super) wrapped_v_track: Option<(f32, f32, f32, f32)>,
    pub(super) char_advance_px: f32,
    pub(super) last_gutter_width_px: f32,
}

impl Default for ScrollbarState {
    fn default() -> Self {
        Self {
            dragging_h: false,
            h_track: None,
            dragging_v: false,
            v_track: None,
            wrapped_v_track: None,
            char_advance_px: 8.4,
            last_gutter_width_px: 48.0,
        }
    }
}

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

    /// Returns the current global origin row of the 50k virtual list window.
    #[must_use]
    pub const fn source_list_origin(&self) -> usize {
        self.source_list_origin
    }

    /// Returns the real zero-based logical line at the latest laid-out viewport top.
    ///
    /// Both list modes project their own scroll state through the same fold index, giving soft-wrap
    /// toggles and accessibility callers one stable anchor without confusing local and global rows.
    #[must_use]
    pub fn visible_top_line(&self) -> usize {
        let visible_top = if self.soft_wrap_enabled() {
            self.wrapped_list_state.logical_scroll_top().item_ix
        } else {
            let scroll = self.scroll_handle.0.borrow();
            let row_height = if self.source_row_height.is_finite() && self.source_row_height > 0.0 {
                self.source_row_height
            } else {
                FALLBACK_SOURCE_ROW_HEIGHT
            };
            let local_top = (-f32::from(scroll.base_handle.offset().y) / row_height)
                .max(0.0)
                .floor() as usize;
            self.source_list_origin.saturating_add(local_top)
        };
        self.fold_projection.real_line_for_visible(visible_top)
    }

    /// Returns whether the horizontal scrollbar thumb is currently being dragged.
    #[must_use]
    pub const fn is_dragging_horizontal_scrollbar(&self) -> bool {
        self.scrollbars.dragging_h
    }

    /// Returns whether the vertical scrollbar thumb is currently being dragged.
    #[must_use]
    pub const fn is_dragging_vertical_scrollbar(&self) -> bool {
        self.scrollbars.dragging_v
    }

    /// Measures exact line-number gutter width using the active monospace font so large fonts
    /// (up to 40px wide glyphs) never clip or wrap inside the gutter.
    pub(super) fn measured_gutter_number_width(
        &self,
        window: &Window,
        line_count: usize,
        number_text_size: f32,
        text_color: Hsla,
    ) -> f32 {
        if !self.show_line_numbers {
            return 0.0;
        }
        let digits = line_count.max(1).to_string().len().max(2);
        let sample_str = "8".repeat(digits);
        let mono_font = Font {
            family: self.resolved_font_family(),
            ..window.text_style().font()
        };
        let shaped = window.text_system().shape_line(
            sample_str.into(),
            px(number_text_size),
            &[TextRun {
                len: digits,
                font: mono_font,
                color: text_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        );
        let estimated = f32::from(source_line_number_digits_width(
            line_count,
            px(number_text_size),
        ));
        f32::from(shaped.width).ceil().max(estimated)
            + SOURCE_GUTTER_LEFT_PAD
            + SOURCE_GUTTER_NUMBER_GAP
    }

    /// Measures/estimates the maximum visual width of unwrapped lines so horizontal scrolling and
    /// scrollbar thumb sizing work for both Resident and Paged documents.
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
            soft_wrap: self.soft_wrap_enabled(),
        };
        if self.h_width_cache_key == Some(key) {
            return;
        }
        self.h_width_cache_key = Some(key);
        self.h_width_recompute_count = self.h_width_recompute_count.saturating_add(1);

        if self.soft_wrap_enabled() {
            self.max_content_width_px = 0.0;
            self.horizontal_scroll_px = 0.0;
            return;
        }
        let mono_font = Font {
            family: self.resolved_font_family(),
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
        self.scrollbars.char_advance_px = char_advance;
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

    /// Pans the unified host horizontal scroll offset (and 64 KiB byte window when needed) so
    /// `(line, byte_col_within_line)` is visible inside the viewport.
    pub(super) fn ensure_horizontal_column_visible(
        &mut self,
        line: usize,
        byte_col_in_line: u64,
        cx: &mut Context<Self>,
    ) {
        if let Some(line_range) = self.document.line_range(line as u64) {
            let line_len = line_range.end.saturating_sub(line_range.start);
            if line_len > MAX_RENDERED_LINE_BYTES {
                let desired_start = source_window_start_for_anchor(line_len, byte_col_in_line);
                if byte_col_in_line < self.source_window_start
                    || byte_col_in_line
                        >= self
                            .source_window_start
                            .saturating_add(MAX_RENDERED_LINE_BYTES)
                {
                    self.source_window_start = desired_start;
                    self.row_cache.clear();
                    self.h_width_cache_key = None;
                }
            }
        }
        if self.soft_wrap_enabled() {
            return;
        }
        let Some(row_win) = self.ensure_row_window(line) else {
            return;
        };
        let local_byte = byte_col_in_line
            .saturating_sub(self.source_window_start)
            .min(row_win.text.len() as u64) as usize;
        let prefix = row_win
            .text
            .as_ref()
            .get(..local_byte)
            .unwrap_or_else(|| row_win.text.as_ref());
        let cols = estimate_line_visual_columns(prefix);
        let cursor_x = cols as f32 * self.scrollbars.char_advance_px;
        let (viewport_w, max_scroll) =
            self.horizontal_scroll_metrics(self.scrollbars.last_gutter_width_px);
        if viewport_w <= 1.0 || max_scroll <= 0.5 {
            return;
        }
        let margin = (viewport_w * 0.15).clamp(16.0, 48.0);
        let mut next = self.horizontal_scroll_px.clamp(0.0, max_scroll);
        if cursor_x < next + margin {
            next = (cursor_x - margin).max(0.0);
        } else if cursor_x > next + viewport_w - margin {
            next = (cursor_x - viewport_w + margin).min(max_scroll);
        }
        if (self.horizontal_scroll_px - next).abs() > 0.25 {
            self.horizontal_scroll_px = next;
            self.emit_viewport_invalidated_if_changed();
            cx.notify();
        }
    }

    /// Handles horizontal trackpad/wheel scrolling, Shift+vertical wheel, and >50k vertical rebalance.
    pub(super) fn handle_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        row_height: f32,
        gutter_width: f32,
        visible_total: usize,
        cx: &mut Context<Self>,
    ) {
        if self.rebalance_source_list_window(visible_total, row_height) {
            cx.notify();
        }
        if self.soft_wrap_enabled() {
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
            self.emit_viewport_invalidated_if_changed();
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// Updates horizontal scroll offset while dragging the horizontal scrollbar thumb.
    pub(super) fn handle_horizontal_scrollbar_drag(
        &mut self,
        event: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        if !self.scrollbars.dragging_h {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.scrollbars.dragging_h = false;
            cx.notify();
            return;
        }
        if let Some((track_left, track_w, thumb_w, max_scroll)) = self.scrollbars.h_track {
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
                self.emit_viewport_invalidated_if_changed();
                cx.notify();
            }
        }
    }

    /// Updates vertical scroll position while dragging the vertical scrollbar thumb across the
    /// full folded line range (including files exceeding 50,000 lines).
    pub(super) fn handle_vertical_scrollbar_drag(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.scrollbars.dragging_v {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            if self.scrollbars.dragging_v && self.soft_wrap_enabled() {
                self.wrapped_list_state.scrollbar_drag_ended();
            }
            self.scrollbars.dragging_v = false;
            cx.notify();
            return;
        }
        if self.soft_wrap_enabled()
            && let Some((track_top, track_h, thumb_h, max_scroll)) = self.scrollbars.wrapped_v_track
        {
            let offset_y = super::scrollbars::wrapped_scroll_offset_y(
                event.position.y,
                track_top,
                track_h,
                thumb_h,
                max_scroll,
            );
            self.wrapped_list_state
                .set_offset_from_scrollbar(gpui::point(gpui::px(0.0), gpui::px(offset_y)));
            self.emit_viewport_invalidated_if_changed();
            cx.notify();
            window.refresh();
            return;
        }
        if let Some((track_top, track_h, thumb_h, max_top)) = self.scrollbars.v_track {
            let target_vis = source_line_from_scrollbar_pointer(
                event.position.y,
                px(track_top),
                track_h,
                thumb_h,
                max_top,
            );
            let real = self.fold_projection.real_line_for_visible(target_vis);
            self.scroll_to_real_line(real, ScrollStrategy::Top);
            self.emit_viewport_invalidated_if_changed();
            cx.notify();
            window.refresh();
        }
    }

    /// Returns the horizontal pixel scroll range `(viewport_text_width, max_scroll_px)` for the
    /// current viewport bounds and measured content width.
    #[must_use]
    pub(super) fn horizontal_scroll_metrics(&self, gutter_width: f32) -> (f32, f32) {
        if self.soft_wrap_enabled() {
            return (0.0, 0.0);
        }
        let scroll = self.scroll_handle.0.borrow().base_handle.clone();
        let bounds = scroll.bounds();
        let viewport_text_w =
            (f32::from(bounds.size.width) - gutter_width - SOURCE_SCROLLBAR_RIGHT_CLEARANCE)
                .max(0.0);
        if viewport_text_w <= 1.0 {
            return (0.0, 0.0);
        }
        let max_scroll = (self.max_content_width_px - viewport_text_w).max(0.0);
        (viewport_text_w, max_scroll)
    }
}
