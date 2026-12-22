// @author kongweiguang

//! Multi-granularity pointer drag session, gutter/trailing row clicks, window-to-line hit-testing,
//! and bounded edge auto-scrolling for [`SourceSurfaceView`].

use std::ops::Range;

use gmark_plugin_sdk::PaneItemEvent;
use gmark_ui::text::{SourceLinePointerDrag, utf16_to_utf8};
use gmark_ui::text_editing::{
    SelectionGranularity, clamp_grapheme_boundary, line_range_at, word_range_at,
};
use gpui::{
    App, Context, EntityInputHandler as _, Focusable as _, MouseButton, MouseDownEvent,
    MouseMoveEvent, Pixels, Point, Window, point, px,
};

use super::SourceSurfaceView;
use super::selection::{SourceTextPoint, SourceTextRange, compute_cross_line_drag_range};

/// Active mouse pointer drag state tracking anchor unit, granularity, and latest pointer position.
#[derive(Clone, Debug, PartialEq)]
pub struct PointerDragSession {
    /// True while the left mouse button drag is still active.
    pub active: bool,
    /// Logical line index where the drag started.
    pub anchor_line: usize,
    /// Anchor byte range within `anchor_line` (collapsed for Character, word/line span for multi-click).
    pub anchor_unit: Range<usize>,
    /// Character, Word (double-click), or Line (triple-click) selection granularity.
    pub granularity: SelectionGranularity,
    /// Last observed window-space pointer coordinate (used by edge auto-scroll ticks).
    pub last_pointer_position: Option<Point<Pixels>>,
}

impl SourceSurfaceView {
    /// Returns `true` while a pointer selection drag session is active.
    #[must_use]
    pub fn is_pointer_drag_active(&self) -> bool {
        self.pointer_drag.as_ref().is_some_and(|drag| drag.active)
    }

    /// Returns the active pointer drag session snapshot, if any.
    #[must_use]
    pub fn pointer_drag_session(&self) -> Option<&PointerDragSession> {
        self.pointer_drag.as_ref()
    }

    /// Queues one forced checkpoint for a pointer-down landing spot; drag moves never call this.
    fn record_pointer_navigation_spot(&mut self, line: usize, column: usize) {
        self.queue_pane_event(PaneItemEvent::CursorJumped {
            item_id: self.item_id,
            file_path: self.file_path.clone(),
            line,
            column,
            forced: true,
        });
    }

    /// Handles deferred pointer-drag lifecycle notifications emitted by a mounted [`SourceLine`].
    pub fn handle_line_pointer_drag(
        &mut self,
        line: usize,
        event: SourceLinePointerDrag,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SourceLinePointerDrag::Start {
                position,
                offset,
                anchor_unit,
                granularity,
                shift,
            } => {
                let row_text = self.row_text_string(line);
                let clamped_offset = clamp_grapheme_boundary(&row_text, offset, false);
                self.record_pointer_navigation_spot(line, clamped_offset);
                if shift {
                    let anchor = self
                        .pending_shift_anchor
                        .take()
                        .unwrap_or_else(|| self.current_selection_anchor_point());
                    self.start_shift_pointer_drag(
                        anchor,
                        SourceTextPoint::new(line, clamped_offset),
                        SelectionGranularity::Character,
                        position,
                        cx,
                    );
                } else {
                    self.pending_shift_anchor = None;
                    let start = clamp_grapheme_boundary(&row_text, anchor_unit.start, false);
                    let end = clamp_grapheme_boundary(&row_text, anchor_unit.end, true).max(start);
                    self.start_unit_pointer_drag(line, start..end, granularity, position, cx);
                }
            }
            SourceLinePointerDrag::Move { position, .. } => {
                if self.is_pointer_drag_active() {
                    self.update_pointer_drag_at_position(position, window, cx);
                }
            }
            SourceLinePointerDrag::End => {
                self.finish_pointer_drag(cx);
            }
        }
    }

    /// Handles left-button clicks inside the line-number gutter without clobbering `SourceLine`.
    ///
    /// Single click focuses line start (`col 0`); double/triple click selects the full line;
    /// `Shift+Click` extends line selection from the active anchor.
    pub(super) fn handle_gutter_mouse_down(
        &mut self,
        line: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.modifiers.control || event.modifiers.platform {
            return;
        }
        let clamped_line = line.min(self.line_count().saturating_sub(1));
        let row_len = self.row_text_string(clamped_line).len();
        if event.modifiers.shift {
            let anchor = self.current_selection_anchor_point();
            let focus_col = if clamped_line >= anchor.line {
                row_len
            } else {
                0
            };
            self.record_pointer_navigation_spot(clamped_line, focus_col);
            self.start_shift_pointer_drag(
                anchor,
                SourceTextPoint::new(clamped_line, focus_col),
                SelectionGranularity::Line,
                event.position,
                cx,
            );
            self.focus_mounted_line_handle(clamped_line, window, cx);
            return;
        }
        if event.click_count >= 2 {
            self.record_pointer_navigation_spot(clamped_line, 0);
            self.start_unit_pointer_drag(
                clamped_line,
                0..row_len,
                SelectionGranularity::Line,
                event.position,
                cx,
            );
            self.focus_mounted_line_handle(clamped_line, window, cx);
            return;
        }
        self.record_pointer_navigation_spot(clamped_line, 0);
        self.focus_line_at(clamped_line, 0, window, cx);
        self.pointer_drag = Some(PointerDragSession {
            active: true,
            anchor_line: clamped_line,
            anchor_unit: 0..0,
            granularity: SelectionGranularity::Character,
            last_pointer_position: Some(event.position),
        });
    }

    /// Handles left-button clicks that land in trailing blank space to the right of `SourceLine`.
    ///
    /// Because `SourceLine` calls `cx.stop_propagation()`, clicks inside text never reach here;
    /// trailing clicks position at line end (`line_text.len()`) instead of resetting to `0..0`.
    pub(super) fn handle_row_trailing_mouse_down(
        &mut self,
        line: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.modifiers.control || event.modifiers.platform {
            return;
        }
        let clamped_line = line.min(self.line_count().saturating_sub(1));
        let row_text = self.row_text_string(clamped_line);
        let line_len = row_text.len();
        self.record_pointer_navigation_spot(clamped_line, line_len);

        if event.modifiers.shift {
            let anchor = self.current_selection_anchor_point();
            self.start_shift_pointer_drag(
                anchor,
                SourceTextPoint::new(clamped_line, line_len),
                SelectionGranularity::Character,
                event.position,
                cx,
            );
            self.focus_mounted_line_handle(clamped_line, window, cx);
            return;
        }
        if event.click_count >= 3 {
            let full = line_range_at(&row_text, line_len);
            self.start_unit_pointer_drag(
                clamped_line,
                full,
                SelectionGranularity::Line,
                event.position,
                cx,
            );
            self.focus_mounted_line_handle(clamped_line, window, cx);
            return;
        }
        if event.click_count == 2 {
            let word = word_range_at(&row_text, line_len);
            self.start_unit_pointer_drag(
                clamped_line,
                word,
                SelectionGranularity::Word,
                event.position,
                cx,
            );
            self.focus_mounted_line_handle(clamped_line, window, cx);
            return;
        }

        self.focus_line_at(clamped_line, line_len, window, cx);
        self.pointer_drag = Some(PointerDragSession {
            active: true,
            anchor_line: clamped_line,
            anchor_unit: line_len..line_len,
            granularity: SelectionGranularity::Character,
            last_pointer_position: Some(event.position),
        });
    }

    /// Updates an active cross-line pointer drag from the list viewport's `on_mouse_move` listener.
    pub(super) fn handle_container_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_pointer_drag_active() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.finish_pointer_drag(cx);
            return;
        }
        self.update_pointer_drag_at_position(event.position, window, cx);
    }

    /// Ends scrollbar drags and text pointer drag on `mouse_up` / `mouse_up_out`.
    pub(super) fn end_all_pointer_drags(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.scrollbars.dragging_h || self.scrollbars.dragging_v {
            if self.scrollbars.dragging_v && self.soft_wrap_enabled() {
                self.wrapped_list_state.scrollbar_drag_ended();
            }
            self.scrollbars.dragging_h = false;
            self.scrollbars.dragging_v = false;
            self.scrollbars.v_drag_grab_offset = None;
            cx.notify();
        }
        self.finish_pointer_drag(cx);
    }

    /// Resolves any deferred drag-autoscroll pointer against the freshly painted `Window` layout
    /// so interior character selection works accurately in both wrapped and unwrapped modes.
    pub(super) fn resolve_pending_drag_autoscroll(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(pos) = self.scrollbars.pending_drag_autoscroll_pointer.take()
            && self.is_pointer_drag_active()
        {
            let target = self.hit_test_source_point(pos, Some(window), cx);
            self.apply_active_drag_target(target, cx);
        }
    }

    /// Terminates any active pointer drag session and cancels edge auto-scrolling.
    pub fn finish_pointer_drag(&mut self, cx: &mut Context<Self>) {
        self.scrollbars.pending_drag_autoscroll_pointer = None;
        self.stop_drag_autoscroll();
        if let Some(drag) = self.pointer_drag.as_mut() {
            drag.active = false;
            drag.last_pointer_position = None;
            cx.notify();
        }
        self.pointer_drag = None;
    }

    /// Advances the active drag selection to window coordinate `position` and manages edge auto-scroll.
    pub(super) fn update_pointer_drag_at_position(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.scrollbars.pending_drag_autoscroll_pointer = None;
        if let Some(drag) = self.pointer_drag.as_mut() {
            if !drag.active {
                return;
            }
            drag.last_pointer_position = Some(position);
        } else {
            return;
        }
        let target = self.hit_test_source_point(position, Some(window), cx);
        self.apply_active_drag_target(target, cx);
        self.maybe_update_drag_autoscroll(position, cx);
    }

    /// Maps window-space `position` to the nearest grapheme-safe `(line, byte_col)` in the document.
    pub(super) fn hit_test_source_point(
        &mut self,
        position: Point<Pixels>,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> SourceTextPoint {
        let target_line = self.hit_test_line_for_y(position.y, cx);
        let row_text = self.row_text_string(target_line);
        let byte_col = self.hit_test_column_in_line(target_line, &row_text, position, window, cx);
        SourceTextPoint::new(target_line, byte_col)
    }

    pub(super) fn focus_mounted_line_handle(
        &mut self,
        line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(entity) = self.ensure_row_line(line, cx) {
            let handle = entity.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
    }

    pub(super) fn row_text_string(&mut self, line: usize) -> String {
        self.ensure_row_window(line)
            .map(|w| w.text.to_string())
            .unwrap_or_default()
    }

    fn start_unit_pointer_drag(
        &mut self,
        line: usize,
        anchor_unit: Range<usize>,
        granularity: SelectionGranularity,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.clear_cross_line_selection(Some(line), cx);
        let initial = SourceTextRange::new(
            SourceTextPoint::new(line, anchor_unit.start),
            SourceTextPoint::new(line, anchor_unit.end),
        );
        self.pointer_drag = Some(PointerDragSession {
            active: true,
            anchor_line: line,
            anchor_unit,
            granularity,
            last_pointer_position: Some(position),
        });
        self.apply_text_range_selection(initial, cx);
    }

    fn start_shift_pointer_drag(
        &mut self,
        anchor: SourceTextPoint,
        focus: SourceTextPoint,
        granularity: SelectionGranularity,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.pointer_drag = Some(PointerDragSession {
            active: true,
            anchor_line: anchor.line,
            anchor_unit: anchor.byte_col..anchor.byte_col,
            granularity,
            last_pointer_position: Some(position),
        });
        self.apply_text_range_selection(SourceTextRange::new(anchor, focus), cx);
    }

    pub(super) fn apply_active_drag_target(
        &mut self,
        target: SourceTextPoint,
        cx: &mut Context<Self>,
    ) {
        let Some((anchor_line, anchor_unit, granularity)) = self
            .pointer_drag
            .as_ref()
            .filter(|d| d.active)
            .map(|d| (d.anchor_line, d.anchor_unit.clone(), d.granularity))
        else {
            return;
        };
        let anchor_text = self.row_text_string(anchor_line);
        let target_text = self.row_text_string(target.line);
        let next_range = compute_cross_line_drag_range(
            anchor_line,
            anchor_unit,
            target.line,
            target.byte_col,
            granularity,
            &anchor_text,
            &target_text,
        );
        if self.cross_line_selection != Some(next_range) {
            self.apply_text_range_selection(next_range, cx);
        }
    }

    /// Maps a window Y coordinate to the logical line beneath the pointer without ever scanning
    /// stale offscreen `row_lines` entries.
    ///
    /// Unwrapped mode resolves in `O(1)` from global scroll math clamped below Sticky Scroll;
    /// soft-wrap mode restricts its bounds scan strictly to `last_visible_lines`.
    fn hit_test_line_for_y(&self, pointer_y: Pixels, cx: &App) -> usize {
        if !self.soft_wrap_enabled() {
            let scroll = self.scroll_handle.0.borrow().base_handle.clone();
            let viewport = scroll.bounds();
            let row_h = if self.source_row_height.is_finite() && self.source_row_height > 0.0 {
                self.source_row_height
            } else {
                crate::window::FALLBACK_SOURCE_ROW_HEIGHT
            };
            if f32::from(viewport.size.height) > 1.0 {
                let top_bound = viewport.top() + px(self.effective_sticky_inset_px());
                let bottom_bound = (viewport.bottom() - px(0.5)).max(top_bound);
                let clamped_y = pointer_y.clamp(top_bound, bottom_bound);
                let visible_total = self.fold_projection.visible_line_count().max(1);
                let relative_y =
                    f32::from(clamped_y - viewport.top()) - f32::from(scroll.offset().y);
                let local_vis = (relative_y / row_h).floor().max(0.0) as usize;
                let vis_idx = self
                    .source_list_origin
                    .saturating_add(local_vis)
                    .min(visible_total.saturating_sub(1));
                return self.fold_projection.real_line_for_visible(vis_idx);
            }
        }
        let mut best_visible: Option<(usize, f32)> = None;
        for line in self.last_visible_lines.clone() {
            let Some(entity) = self.row_lines.get(&line) else {
                continue;
            };
            let Some(bounds) = entity.read(cx).last_bounds() else {
                continue;
            };
            if pointer_y >= bounds.top() && pointer_y < bounds.bottom() {
                return line;
            }
            let dist = f32::from(bounds.center().y - pointer_y).abs();
            if best_visible.is_none_or(|(_, best)| dist < best) {
                best_visible = Some((line, dist));
            }
        }
        if let Some((line, _)) = best_visible {
            return line;
        }
        if self.soft_wrap_enabled() {
            let top_vis = self.wrapped_list_state.logical_scroll_top().item_ix;
            let visible_total = self.fold_projection.visible_line_count().max(1);
            return self
                .fold_projection
                .real_line_for_visible(top_vis.min(visible_total.saturating_sub(1)));
        }
        self.active_line
    }

    pub(super) fn hit_test_column_in_line(
        &self,
        line: usize,
        row_text: &str,
        position: Point<Pixels>,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> usize {
        if row_text.is_empty() {
            return 0;
        }
        if let Some(entity) = self.row_lines.get(&line).cloned()
            && let Some(bounds) = entity.read(cx).last_bounds()
        {
            if position.x <= bounds.left() {
                return 0;
            }
            if let Some(window) = window {
                let clamped_y = position
                    .y
                    .clamp(bounds.top(), (bounds.bottom() - px(0.5)).max(bounds.top()));
                let probe_pt = point(position.x, clamped_y);
                let utf16 = entity.update(cx, |source_line, cx| {
                    source_line.character_index_for_point(probe_pt, window, cx)
                });
                if let Some(utf16_offset) = utf16 {
                    let utf8 = utf16_to_utf8(row_text, utf16_offset);
                    return clamp_grapheme_boundary(row_text, utf8, false);
                }
            }
            if position.x >= bounds.right() {
                return row_text.len();
            }
        }
        let viewport_left = if self.soft_wrap_enabled() {
            self.wrapped_list_state.viewport_bounds().left()
        } else {
            self.scroll_handle.0.borrow().base_handle.bounds().left()
        };
        let rel_x = f32::from(position.x - viewport_left) + self.horizontal_scroll_px;
        if rel_x <= 0.0 { 0 } else { row_text.len() }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/pointer_drag.rs"]
mod tests;
