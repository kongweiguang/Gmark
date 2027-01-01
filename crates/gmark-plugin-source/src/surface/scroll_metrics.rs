// @author kongweiguang

//! Horizontal content-width caching, monospace gutter measurement, wheel/drag handlers,
//! and unified cursor-column horizontal scroll tracking for `SourceSurfaceView`.

use gmark_ui::text::source_line_number_digits_width;
use gpui::{Context, Font, Hsla, MouseButton, MouseMoveEvent, ScrollEvent, TextRun, Window, px};

use crate::window::{
    FALLBACK_SOURCE_ROW_HEIGHT, MAX_RENDERED_LINE_BYTES, SOURCE_LIST_WINDOW_ROWS,
    estimate_line_visual_columns, horizontal_pixel_offset_from_pointer,
    source_list_origin_for_target, source_window_start_for_anchor,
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

/// An exact pixel-based snapshot of the vertical scroll bar track, ensuring that the coordinate system used for clicking/dragging is the same as that used for the whitespace at the bottom of the viewport.
#[derive(Clone, Copy, Debug)]
pub(super) struct UnwrappedVTrack {
    pub(super) track_top: f32,
    pub(super) track_h: f32,
    pub(super) thumb_h: f32,
    pub(super) max_scroll_px: f64,
    pub(super) row_height: f32,
    pub(super) visible_total: usize,
    pub(super) bottom_pad: f32,
}

/// Tracks pending incremental splice or full-remeasure work for the variable-height soft-wrap list.
///
/// Stored on [`ScrollbarState`] so edit paths can communicate exact visible-row splice bounds to
/// `render_wrapped_source_list` without wiping measured heights of untouched wrapped rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct WrappedDirtyState {
    pub(super) pending_splice: Option<(usize, usize, usize)>,
    pub(super) needs_full_remeasure: bool,
}

impl WrappedDirtyState {
    /// Forces full remeasurement on the next wrapped render frame (Undo/Redo, Replace All, etc.).
    pub(super) fn mark_full_remeasure(&mut self) {
        self.pending_splice = None;
        self.needs_full_remeasure = true;
    }

    /// Records a single-range visible-line edit `(start_vis, old_end_vis, new_end_vis)`.
    ///
    /// Overlapping/nested follow-up edits coalesce safely into one splice; disjoint multi-edits
    /// before a frame fall back to full remeasurement rather than corrupting `SumTree` indices.
    pub(super) fn record_splice(&mut self, start: usize, old_end: usize, new_end: usize) {
        if self.needs_full_remeasure {
            return;
        }
        let old_end = old_end.max(start);
        let new_end = new_end.max(start);
        let Some((prev_start, prev_old_end, prev_new_end)) = self.pending_splice else {
            self.pending_splice = Some((start, old_end, new_end));
            return;
        };
        if start >= prev_start && old_end <= prev_new_end {
            let old_count = old_end - start;
            let new_count = new_end - start;
            let merged_new_end = prev_new_end
                .saturating_sub(old_count)
                .saturating_add(new_count)
                .max(prev_start);
            self.pending_splice = Some((prev_start, prev_old_end, merged_new_end));
        } else {
            self.mark_full_remeasure();
        }
    }
}

/// Consolidated scrollbar drag state and measured monospace metrics for `SourceSurfaceView`.
#[derive(Clone, Copy, Debug)]
pub(super) struct ScrollbarState {
    pub(super) dragging_h: bool,
    pub(super) h_track: Option<(f32, f32, f32, f32)>,
    pub(super) dragging_v: bool,
    pub(super) v_track: Option<UnwrappedVTrack>,
    pub(super) wrapped_v_track: Option<(f32, f32, f32, f32)>,
    pub(super) v_drag_grab_offset: Option<f32>,
    pub(super) last_bottom_padding_px: f32,
    pub(super) char_advance_px: f32,
    pub(super) last_gutter_width_px: f32,
    pub(super) wrapped_dirty: WrappedDirtyState,
    /// Monotonic counter bumped only by explicit vertical user scroll interactions.
    pub(super) user_scroll_generation: u64,
    /// Deferred drag-autoscroll pointer waiting for a post-paint `Window` hit-test.
    pub(super) pending_drag_autoscroll_pointer: Option<gpui::Point<gpui::Pixels>>,
    /// Intra-paragraph fraction `[0.0, 0.999]` captured before a width-changing soft-wrap reset.
    pub(super) pending_soft_wrap_intra_fraction: Option<f32>,
    /// Keeps wrapped mode pinned to EOF across width-changing resets until the user scrolls.
    pub(super) pending_soft_wrap_at_end: bool,
    /// Deferred post-measure `(real_line, intra_fraction)` awaiting new-width item bounds.
    pub(super) pending_soft_wrap_reflow_apply: Option<(usize, f32)>,
    /// Deferred session-restore vertical pixel offset waiting for a measured wrapped viewport.
    pub(super) pending_soft_wrap_scroll_px: Option<f32>,
}

impl Default for ScrollbarState {
    fn default() -> Self {
        Self {
            dragging_h: false,
            h_track: None,
            dragging_v: false,
            v_track: None,
            wrapped_v_track: None,
            v_drag_grab_offset: None,
            last_bottom_padding_px: super::scrollbars::SOURCE_BOTTOM_BREATHING_PX,
            char_advance_px: 8.4,
            last_gutter_width_px: 48.0,
            wrapped_dirty: WrappedDirtyState::default(),
            user_scroll_generation: 0,
            pending_drag_autoscroll_pointer: None,
            pending_soft_wrap_intra_fraction: None,
            pending_soft_wrap_at_end: false,
            pending_soft_wrap_reflow_apply: None,
            pending_soft_wrap_scroll_px: None,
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
    /// Records an explicit vertical user scroll gesture and clears pending soft-wrap EOF stickiness.
    ///
    /// Horizontal pans, no-op visible clicks, and programmatic mirror syncs must never call this
    /// so Split hosts only break sync lock on genuine vertical user movement.
    pub(super) fn note_vertical_user_scroll(&mut self) {
        self.scrollbars.user_scroll_generation =
            self.scrollbars.user_scroll_generation.wrapping_add(1);
        self.clear_pending_soft_wrap_scroll_intent();
    }

    /// Captures the active vertical scroll anchor so keyboard/autoscroll paths only bump
    /// `user_scroll_generation` when vertical position actually moves.
    pub(super) fn vertical_scroll_snapshot(&self) -> (usize, f64) {
        if self.soft_wrap_enabled() {
            let top = self.wrapped_list_state.logical_scroll_top();
            (top.item_ix, f32::from(top.offset_in_item) as f64)
        } else {
            (self.source_list_origin, self.global_scroll_offset_y())
        }
    }

    /// Bumps `user_scroll_generation` only when the vertical scroll snapshot changed meaningfully.
    pub(super) fn note_vertical_user_scroll_if_changed(&mut self, before: (usize, f64)) {
        let after = self.vertical_scroll_snapshot();
        if before.0 != after.0 || (before.1 - after.1).abs() > 0.25 {
            self.note_vertical_user_scroll();
        }
    }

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
        let font_spec = self.resolved_font_spec();
        let default_font = window.text_style().font();
        // Keep consistent with the render side `when_some(fallbacks, ...)`: When the fallback chain is not explicitly specified, use the window inheritance value.
        let mono_font = Font {
            family: font_spec
                .family
                .unwrap_or_else(|| default_font.family.clone()),
            fallbacks: font_spec.fallbacks.or(default_font.fallbacks),
            ..default_font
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
        let (first_cached_row, last_cached_row) = self.row_cache.key_bounds();
        let key = HorizontalWidthCacheKey {
            document_epoch: self.document_epoch,
            revision: self.document.revision(),
            text_size_bits: text_size.to_bits(),
            row_cache_len: self.row_cache.len(),
            first_cached_row,
            last_cached_row,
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
        let font_spec = self.resolved_font_spec();
        let default_font = window.text_style().font();
        // Keep consistent with the render side `when_some(fallbacks, ...)`: When the fallback chain is not explicitly specified, use the window inheritance value.
        let mono_font = Font {
            family: font_spec
                .family
                .unwrap_or_else(|| default_font.family.clone()),
            fallbacks: font_spec.fallbacks.or(default_font.fallbacks),
            ..default_font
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
                    self.highlight.invalidate_window();
                    self.sticky_highlights.clear();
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
            self.handle_viewport_scroll(cx);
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
            self.scrollbars.v_drag_grab_offset = None;
            cx.notify();
            return;
        }
        if self.soft_wrap_enabled()
            && let Some((track_top, track_h, thumb_h, max_scroll)) = self.scrollbars.wrapped_v_track
        {
            let grab = self.scrollbars.v_drag_grab_offset.unwrap_or(thumb_h * 0.5);
            let ratio = super::scrollbars::wrapped_scroll_ratio(
                event.position.y,
                track_top,
                track_h,
                thumb_h,
                grab,
            );
            // The long lines that are not tested under soft line wrap may be estimated as single-line. When dragged to the bottom, it is necessary to move to the end anchor point to eliminate height errors.
            if ratio >= 0.999 {
                self.wrapped_list_state.scroll_to_end();
            } else {
                self.wrapped_list_state
                    .set_offset_from_scrollbar(gpui::point(
                        gpui::px(0.0),
                        gpui::px(-max_scroll * ratio),
                    ));
            }
            self.note_vertical_user_scroll();
            self.emit_viewport_invalidated_if_changed();
            cx.notify();
            window.refresh();
            return;
        }
        if let Some(track) = self.scrollbars.v_track {
            let grab = self
                .scrollbars
                .v_drag_grab_offset
                .unwrap_or(track.thumb_h * 0.5);
            let ratio = super::scrollbars::wrapped_scroll_ratio(
                event.position.y,
                track.track_top,
                track.track_h,
                track.thumb_h,
                grab,
            );
            let target_px = if ratio >= 0.999 {
                track.max_scroll_px
            } else {
                track.max_scroll_px * ratio as f64
            };
            self.scroll_unwrapped_to_global_px(
                target_px,
                track.visible_total,
                track.row_height,
                track.bottom_pad,
            );
            self.note_vertical_user_scroll();
            self.emit_viewport_invalidated_if_changed();
            cx.notify();
            window.refresh();
        }
    }

    /// Directly position based on the global pixel offset for non-soft line wraps `uniform_list`;
    /// bypass the strict `scroll_to_item` dead zone and `ceil(track_h / row_height)` truncation
    /// error; synchronize the repositioning of the window start point when sliding the window
    /// across 50k lines.
    pub(super) fn scroll_unwrapped_to_global_px(
        &mut self,
        target_global_px: f64,
        visible_total: usize,
        row_height: f32,
        bottom_pad: f32,
    ) {
        if !row_height.is_finite() || row_height <= 0.0 || visible_total == 0 {
            return;
        }
        let mut state = self.scroll_handle.0.borrow_mut();
        let viewport_h = f32::from(state.base_handle.bounds().size.height).max(0.0);
        let total_content_h = visible_total as f64 * row_height as f64 + bottom_pad as f64;
        let max_global_px = (total_content_h - viewport_h as f64).max(0.0);
        let clamped_global = target_global_px.clamp(0.0, max_global_px);
        let (next_origin, local_px) = if visible_total <= SOURCE_LIST_WINDOW_ROWS {
            (0usize, clamped_global)
        } else {
            let max_origin = visible_total.saturating_sub(SOURCE_LIST_WINDOW_ROWS);
            let target_row = (clamped_global / row_height as f64).floor() as usize;
            let origin =
                if clamped_global + viewport_h as f64 >= total_content_h - row_height as f64 {
                    max_origin
                } else {
                    source_list_origin_for_target(visible_total, target_row.min(visible_total - 1))
                };
            let window_rows = visible_total
                .saturating_sub(origin)
                .clamp(1, SOURCE_LIST_WINDOW_ROWS);
            let window_max = (window_rows as f64 * row_height as f64 + bottom_pad as f64
                - viewport_h as f64)
                .max(0.0);
            let local = (clamped_global - origin as f64 * row_height as f64).clamp(0.0, window_max);
            (origin, local)
        };
        let current_x = state.base_handle.offset().x;
        state.deferred_scroll_to_item = None;
        state
            .base_handle
            .set_offset(gpui::point(current_x, gpui::px(-(local_px as f32))));
        drop(state);
        self.source_list_origin = next_origin;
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
