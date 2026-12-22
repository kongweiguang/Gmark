// @author kongweiguang

//! Capture-phase cross-line keyboard interception and `SourceLineHostAction` routing
//! for [`SourceSurfaceView`].

use std::time::Duration;

use gmark_document_core::{SourceAffinity, SourceSelection};
use gmark_ui::actions::{
    Delete, DeleteBack, End, FocusNext, FocusPrev, Home, IndentBlock, MoveLeft, MoveRight,
    OutdentBlock, WordDeleteBack, WordDeleteForward, WordMoveLeft, WordMoveRight,
};
use gmark_ui::text::{LineOperation, SourceLineHostAction};
use gpui::{
    Context, Div, InteractiveElement as _, Pixels, Point, ScrollStrategy, Stateful, Task, Window,
    point, px,
};

use super::SourceSurfaceView;
use super::selection::{SourceTextPoint, SourceTextRange, compute_edge_autoscroll_delta};

/// Auto-scroll timer cadence while pointer remains held near a viewport edge.
const AUTO_SCROLL_TICK_MS: u64 = 32;

impl SourceSurfaceView {
    /// Deletes the active document selection (cross-line or single-line) in one undoable edit.
    pub(super) fn delete_active_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_read_only() {
            return false;
        }
        let range = self.document.selection().range();
        if range.is_empty() {
            return false;
        }
        if !self.replace_document_range(range, "", cx) {
            return false;
        }
        let caret = self.point_for_doc_offset(self.document.selection().head.byte_offset);
        self.focus_line_at(caret.line, caret.byte_col, window, cx);
        true
    }

    /// Collapses a cross-line selection to its start/end (and optional vertical step) on arrow keys.
    pub(super) fn collapse_cross_line_selection_for_navigation(
        &mut self,
        to_end: bool,
        line_delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.vertical_scroll_snapshot();
        let range = self.document.selection().range();
        let target_offset = if to_end { range.end } else { range.start };
        let mut pt = self.point_for_doc_offset(target_offset);
        if line_delta != 0 {
            let visible_total = self.fold_projection.visible_line_count().max(1);
            let visible_idx = self.fold_projection.visible_line_for_real(pt.line);
            let next_vis = if line_delta < 0 {
                visible_idx.saturating_sub(line_delta.unsigned_abs())
            } else {
                visible_idx
                    .saturating_add(line_delta as usize)
                    .min(visible_total.saturating_sub(1))
            };
            pt.line = self.fold_projection.real_line_for_visible(next_vis);
            pt.byte_col = 0;
        }
        self.focus_line_at(pt.line, pt.byte_col, window, cx);
        self.note_vertical_user_scroll_if_changed(before);
    }

    /// Extends the active selection from its current anchor to `target` (used by Shift+Navigation).
    pub(super) fn extend_selection_to_point(
        &mut self,
        target: SourceTextPoint,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.vertical_scroll_snapshot();
        let anchor = self.current_selection_anchor_point();
        self.apply_text_range_selection(SourceTextRange::new(anchor, target), cx);
        self.scroll_to_real_line(target.line, ScrollStrategy::Center);
        self.note_vertical_user_scroll_if_changed(before);
        self.focus_mounted_line_handle(target.line, window, cx);
    }

    /// Collapses any active selection at the current focus point (used by Escape).
    pub(super) fn dismiss_active_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_pointer_drag(cx);
        let head = self.document.selection().head.byte_offset;
        let pt = self.point_for_doc_offset(head);
        let collapsed = SourceSelection::collapsed(head, SourceAffinity::After);
        let _ = self.document.set_selection(collapsed);
        self.focus_line_at(pt.line, pt.byte_col, window, cx);
    }

    /// Attaches capture-phase delete/navigation handlers on the surface root so cross-line
    /// or host-projected selections replace or collapse cleanly before child `SourceLine`
    /// single-line handlers execute (while never intercepting Find/Replace/GoTo inputs).
    pub(super) fn attach_selection_action_handlers(
        root: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        root.capture_action(cx.listener(|this, _: &DeleteBack, window, cx| {
            if !this.is_overlay_input_focused(window, cx)
                && this.has_projected_or_cross_line_selection(cx)
            {
                cx.stop_propagation();
                let _ = this.delete_active_selection(window, cx);
            }
        }))
        .capture_action(cx.listener(|this, _: &Delete, window, cx| {
            if !this.is_overlay_input_focused(window, cx)
                && this.has_projected_or_cross_line_selection(cx)
            {
                cx.stop_propagation();
                let _ = this.delete_active_selection(window, cx);
            }
        }))
        .capture_action(cx.listener(|this, _: &WordDeleteBack, window, cx| {
            if !this.is_overlay_input_focused(window, cx)
                && this.has_projected_or_cross_line_selection(cx)
            {
                cx.stop_propagation();
                let _ = this.delete_active_selection(window, cx);
            }
        }))
        .capture_action(cx.listener(|this, _: &WordDeleteForward, window, cx| {
            if !this.is_overlay_input_focused(window, cx)
                && this.has_projected_or_cross_line_selection(cx)
            {
                cx.stop_propagation();
                let _ = this.delete_active_selection(window, cx);
            }
        }))
        .capture_action(cx.listener(|this, _: &MoveLeft, window, cx| {
            if !this.is_overlay_input_focused(window, cx)
                && this.has_projected_or_cross_line_selection(cx)
            {
                cx.stop_propagation();
                this.collapse_cross_line_selection_for_navigation(false, 0, window, cx);
            }
        }))
        .capture_action(cx.listener(|this, _: &MoveRight, window, cx| {
            if !this.is_overlay_input_focused(window, cx)
                && this.has_projected_or_cross_line_selection(cx)
            {
                cx.stop_propagation();
                this.collapse_cross_line_selection_for_navigation(true, 0, window, cx);
            }
        }))
        .capture_action(cx.listener(|this, _: &FocusPrev, window, cx| {
            if !this.is_overlay_input_focused(window, cx)
                && this.has_projected_or_cross_line_selection(cx)
            {
                cx.stop_propagation();
                this.collapse_cross_line_selection_for_navigation(false, -1, window, cx);
            }
        }))
        .capture_action(cx.listener(|this, _: &FocusNext, window, cx| {
            if !this.is_overlay_input_focused(window, cx)
                && this.has_projected_or_cross_line_selection(cx)
            {
                cx.stop_propagation();
                this.collapse_cross_line_selection_for_navigation(true, 1, window, cx);
            }
        }))
        .capture_action(cx.listener(|this, _: &Home, window, cx| {
            if !this.is_overlay_input_focused(window, cx)
                && this.has_projected_or_cross_line_selection(cx)
            {
                cx.stop_propagation();
                let line = this.active_line;
                this.focus_line_at(line, 0, window, cx);
            }
        }))
        .capture_action(cx.listener(|this, _: &End, window, cx| {
            if !this.is_overlay_input_focused(window, cx)
                && this.has_projected_or_cross_line_selection(cx)
            {
                cx.stop_propagation();
                let line = this.active_line;
                let end = this
                    .ensure_row_window(line)
                    .map(|w| w.text.len())
                    .unwrap_or(0);
                this.focus_line_at(line, end, window, cx);
            }
        }))
        .capture_action(cx.listener(|this, _: &WordMoveLeft, window, cx| {
            if !this.is_overlay_input_focused(window, cx)
                && this.has_projected_or_cross_line_selection(cx)
            {
                cx.stop_propagation();
                this.collapse_cross_line_selection_for_navigation(false, 0, window, cx);
            }
        }))
        .capture_action(cx.listener(|this, _: &WordMoveRight, window, cx| {
            if !this.is_overlay_input_focused(window, cx)
                && this.has_projected_or_cross_line_selection(cx)
            {
                cx.stop_propagation();
                this.collapse_cross_line_selection_for_navigation(true, 0, window, cx);
            }
        }))
        .on_action(cx.listener(|this, _: &DeleteBack, window, cx| {
            if !this.is_overlay_input_focused(window, cx) {
                let _ = this.delete_active_selection(window, cx);
            }
        }))
        .on_action(cx.listener(|this, _: &Delete, window, cx| {
            if !this.is_overlay_input_focused(window, cx) {
                let _ = this.delete_active_selection(window, cx);
            }
        }))
        .on_action(cx.listener(|this, _: &IndentBlock, window, cx| {
            if !this.is_overlay_input_focused(window, cx) {
                let line = this.active_line;
                this.apply_line_operation_on_row(line, LineOperation::Indent, cx);
            }
        }))
        .on_action(cx.listener(|this, _: &OutdentBlock, window, cx| {
            if !this.is_overlay_input_focused(window, cx) {
                let line = this.active_line;
                this.apply_line_operation_on_row(line, LineOperation::Outdent, cx);
            }
        }))
    }

    /// Routes deferred cross-line navigation, editing, clipboard, and undo/redo host actions
    /// delegated by a focused [`gmark_ui::text::SourceLine`].
    pub(super) fn handle_line_host_action(
        &mut self,
        line: usize,
        action: SourceLineHostAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            SourceLineHostAction::MoveUp {
                extend,
                preferred_x,
            } => {
                let before = self.vertical_scroll_snapshot();
                let visible_idx = self.fold_projection.visible_line_for_real(line);
                if let Some(prev_vis) = visible_idx.checked_sub(1) {
                    let prev = self.fold_projection.real_line_for_visible(prev_vis);
                    self.move_vertically_to_line(line, prev, extend, preferred_x, window, cx);
                    self.note_vertical_user_scroll_if_changed(before);
                }
            }
            SourceLineHostAction::MoveDown {
                extend,
                preferred_x,
            } => {
                let before = self.vertical_scroll_snapshot();
                let visible_total = self.fold_projection.visible_line_count().max(1);
                let next_vis = self
                    .fold_projection
                    .visible_line_for_real(line)
                    .saturating_add(1);
                if next_vis < visible_total {
                    let next = self.fold_projection.real_line_for_visible(next_vis);
                    self.move_vertically_to_line(line, next, extend, preferred_x, window, cx);
                    self.note_vertical_user_scroll_if_changed(before);
                }
            }
            SourceLineHostAction::MoveLeftBoundary { extend } => {
                let before = self.vertical_scroll_snapshot();
                let visible_idx = self.fold_projection.visible_line_for_real(line);
                if let Some(prev_vis) = visible_idx.checked_sub(1) {
                    let prev = self.fold_projection.real_line_for_visible(prev_vis);
                    let end = self
                        .ensure_row_window(prev)
                        .map(|w| w.text.len())
                        .unwrap_or(0);
                    self.move_or_extend_to_point(
                        SourceTextPoint::new(prev, end),
                        extend,
                        window,
                        cx,
                    );
                    self.note_vertical_user_scroll_if_changed(before);
                }
            }
            SourceLineHostAction::MoveRightBoundary { extend } => {
                let before = self.vertical_scroll_snapshot();
                let visible_total = self.fold_projection.visible_line_count().max(1);
                let next_vis = self
                    .fold_projection
                    .visible_line_for_real(line)
                    .saturating_add(1);
                if next_vis < visible_total {
                    let next = self.fold_projection.real_line_for_visible(next_vis);
                    self.move_or_extend_to_point(SourceTextPoint::new(next, 0), extend, window, cx);
                    self.note_vertical_user_scroll_if_changed(before);
                }
            }
            SourceLineHostAction::PageUp { extend } => {
                let before = self.vertical_scroll_snapshot();
                let step = self.viewport_page_step();
                let target_vis = self
                    .fold_projection
                    .visible_line_for_real(line)
                    .saturating_sub(step);
                let target = self.fold_projection.real_line_for_visible(target_vis);
                self.move_or_extend_to_point(SourceTextPoint::new(target, 0), extend, window, cx);
                self.note_vertical_user_scroll_if_changed(before);
            }
            SourceLineHostAction::PageDown { extend } => {
                let before = self.vertical_scroll_snapshot();
                let step = self.viewport_page_step();
                let visible_total = self.fold_projection.visible_line_count().max(1);
                let target_vis = self
                    .fold_projection
                    .visible_line_for_real(line)
                    .saturating_add(step)
                    .min(visible_total.saturating_sub(1));
                let target = self.fold_projection.real_line_for_visible(target_vis);
                self.move_or_extend_to_point(SourceTextPoint::new(target, 0), extend, window, cx);
                self.note_vertical_user_scroll_if_changed(before);
            }
            SourceLineHostAction::MoveToDocumentStart { extend } => {
                let before = self.vertical_scroll_snapshot();
                self.move_or_extend_to_point(SourceTextPoint::new(0, 0), extend, window, cx);
                self.note_vertical_user_scroll_if_changed(before);
            }
            SourceLineHostAction::MoveToDocumentEnd { extend } => {
                let before = self.vertical_scroll_snapshot();
                let last = self.line_count().saturating_sub(1);
                let end = self
                    .ensure_row_window(last)
                    .map(|w| w.text.len())
                    .unwrap_or(0);
                self.move_or_extend_to_point(SourceTextPoint::new(last, end), extend, window, cx);
                self.note_vertical_user_scroll_if_changed(before);
            }
            SourceLineHostAction::InsertNewline => {
                let range = self.document.selection().range();
                if self.replace_document_range(range, "\n", cx) {
                    let caret =
                        self.point_for_doc_offset(self.document.selection().head.byte_offset);
                    self.focus_line_at(caret.line, caret.byte_col, window, cx);
                }
            }
            SourceLineHostAction::BackspaceAtStart => {
                if !self.document.selection().range().is_empty() {
                    let _ = self.delete_active_selection(window, cx);
                    return;
                }
                if let Some(prev) = line.checked_sub(1)
                    && let Some(prev_win) = self.ensure_row_window(prev)
                    && prev_win.content_range.end < prev_win.replace_range.end
                {
                    let prev_len = prev_win.text.len();
                    let range = prev_win.content_range.end..prev_win.replace_range.end;
                    if self.replace_document_range(range, "", cx) {
                        self.focus_line_at(prev, prev_len, window, cx);
                    }
                }
            }
            SourceLineHostAction::DeleteAtEnd => {
                if !self.document.selection().range().is_empty() {
                    let _ = self.delete_active_selection(window, cx);
                    return;
                }
                if let Some(cur_win) = self.ensure_row_window(line)
                    && cur_win.content_range.end < cur_win.replace_range.end
                {
                    let cur_len = cur_win.text.len();
                    let range = cur_win.content_range.end..cur_win.replace_range.end;
                    if self.replace_document_range(range, "", cx) {
                        self.focus_line_at(line, cur_len, window, cx);
                    }
                }
            }
            SourceLineHostAction::Copy => self.copy_selection(cx),
            SourceLineHostAction::Cut => self.cut_selection(cx),
            SourceLineHostAction::Paste => self.paste_from_clipboard(window, cx),
            SourceLineHostAction::Undo => {
                if self.has_active_ime_composition(cx) {
                    let _ = window.finish_ime_composition();
                    return;
                }
                if self.perform_undo(cx) {
                    self.focus_active_selection_line(window, cx);
                }
            }
            SourceLineHostAction::Redo => {
                if self.has_active_ime_composition(cx) {
                    let _ = window.finish_ime_composition();
                    return;
                }
                if self.perform_redo(cx) {
                    self.focus_active_selection_line(window, cx);
                }
            }
            SourceLineHostAction::SelectAll => self.select_all_document(cx),
            SourceLineHostAction::LineOperation(op) => {
                self.apply_line_operation_on_row(line, op, cx);
            }
        }
    }

    fn move_or_extend_to_point(
        &mut self,
        target: SourceTextPoint,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if extend {
            self.extend_selection_to_point(target, window, cx);
        } else {
            self.focus_line_at(target.line, target.byte_col, window, cx);
        }
    }

    /// Cancels any active edge auto-scroll task cleanly.
    pub(super) fn stop_drag_autoscroll(&mut self) {
        self.drag_autoscroll_active = false;
        self.scrollbars.pending_drag_autoscroll_pointer = None;
        self.drag_autoscroll_generation = self.drag_autoscroll_generation.wrapping_add(1);
        self.drag_autoscroll_task = Task::ready(());
    }

    /// Starts or stops the single non-reentrant edge auto-scroll loop during pointer drags.
    pub(super) fn maybe_update_drag_autoscroll(
        &mut self,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let viewport = if self.soft_wrap_enabled() {
            self.wrapped_list_state.viewport_bounds()
        } else {
            self.scroll_handle.0.borrow().base_handle.bounds()
        };
        if compute_edge_autoscroll_delta(
            f32::from(position.y),
            f32::from(viewport.top()) + self.effective_sticky_inset_px(),
            f32::from(viewport.bottom()),
        )
        .is_none()
        {
            self.stop_drag_autoscroll();
            return;
        }
        if self.drag_autoscroll_active {
            return;
        }
        self.drag_autoscroll_active = true;
        self.drag_autoscroll_generation = self.drag_autoscroll_generation.wrapping_add(1);
        let generation = self.drag_autoscroll_generation;
        self.drag_autoscroll_task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(AUTO_SCROLL_TICK_MS))
                    .await;
                let keep_going = this
                    .update(cx, |view, cx| view.step_drag_autoscroll(generation, cx))
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        });
    }

    fn step_drag_autoscroll(&mut self, generation: u64, cx: &mut Context<Self>) -> bool {
        if self.drag_autoscroll_generation != generation || !self.is_pointer_drag_active() {
            self.drag_autoscroll_active = false;
            return false;
        }
        let Some(position) = self
            .pointer_drag
            .as_ref()
            .and_then(|d| d.last_pointer_position)
        else {
            self.drag_autoscroll_active = false;
            return false;
        };
        if self.soft_wrap_enabled() {
            let viewport = self.wrapped_list_state.viewport_bounds();
            let Some(delta_y) = compute_edge_autoscroll_delta(
                f32::from(position.y),
                f32::from(viewport.top()),
                f32::from(viewport.bottom()),
            ) else {
                self.drag_autoscroll_active = false;
                return false;
            };
            let max_scroll =
                f32::from(self.wrapped_list_state.max_offset_for_scrollbar().y).max(0.0);
            let current_y = f32::from(self.wrapped_list_state.scroll_px_offset_for_scrollbar().y);
            let next_y = (current_y + delta_y).clamp(-max_scroll, 0.0);
            if delta_y < 0.0 && next_y <= -max_scroll + 1.0 {
                self.wrapped_list_state.scroll_to_end();
                self.note_vertical_user_scroll();
            } else if (next_y - current_y).abs() > 0.25 {
                self.wrapped_list_state.scroll_by(px(current_y - next_y));
                self.note_vertical_user_scroll();
            }
            // Defer soft-wrap hit-testing until `render_wrapped_source_list`'s post-paint
            // `window.defer` callback so `character_index_for_point` uses the freshly shaped
            // `Window` layout instead of falling back to `row_text.len()`.
            self.scrollbars.pending_drag_autoscroll_pointer = Some(position);
            cx.notify();
            return true;
        }
        let scroll = self.scroll_handle.0.borrow().base_handle.clone();
        let viewport = scroll.bounds();
        let Some(delta_y) = compute_edge_autoscroll_delta(
            f32::from(position.y),
            f32::from(viewport.top()) + self.effective_sticky_inset_px(),
            f32::from(viewport.bottom()),
        ) else {
            self.drag_autoscroll_active = false;
            return false;
        };
        let visible_total = self.fold_projection.visible_line_count().max(1);
        let list_len = visible_total
            .saturating_sub(self.source_list_origin)
            .clamp(1, crate::window::SOURCE_LIST_WINDOW_ROWS);
        let max_scroll = (list_len as f32 * self.source_row_height
            + self.scrollbars.last_bottom_padding_px
            - f32::from(viewport.size.height))
        .max(0.0);
        let current_y = f32::from(scroll.offset().y);
        let next_y = (current_y + delta_y).clamp(-max_scroll, 0.0);
        let mut scrolled = false;
        if (next_y - current_y).abs() > 0.25 {
            scroll.set_offset(point(scroll.offset().x, px(next_y)));
            scrolled = true;
        } else if delta_y > 0.0 && self.source_list_origin > 0 {
            let before = self.vertical_scroll_snapshot();
            let real = self
                .fold_projection
                .real_line_for_visible(self.source_list_origin.saturating_sub(1));
            self.scroll_to_real_line(real, ScrollStrategy::Top);
            let after = self.vertical_scroll_snapshot();
            scrolled = before.0 != after.0 || (before.1 - after.1).abs() > 0.25;
        } else if delta_y < 0.0 && self.source_list_origin.saturating_add(list_len) < visible_total
        {
            let before = self.vertical_scroll_snapshot();
            let real = self
                .fold_projection
                .real_line_for_visible(self.source_list_origin.saturating_add(list_len));
            self.scroll_to_real_line(real, ScrollStrategy::Bottom);
            let after = self.vertical_scroll_snapshot();
            scrolled = before.0 != after.0 || (before.1 - after.1).abs() > 0.25;
        }
        if scrolled {
            self.note_vertical_user_scroll();
        }
        // Defer unwrapped hit-testing until `render_unwrapped_source_list` paints the scrolled
        // frame so `character_index_for_point` receives `Some(window)` and avoids line-end snaps.
        self.scrollbars.pending_drag_autoscroll_pointer = Some(position);
        cx.notify();
        true
    }
}
