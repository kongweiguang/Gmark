// @author kongweiguang

//! Keyboard editing, navigation, line-operation, and pointer-selection handlers for [`SourceLine`].

use gpui::{Context, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Window};

use super::ime::clamp_ime_range;
use super::source_line::{SourceLine, SourceLineEvent, SourceLineHostAction};
use crate::actions::{
    End, FocusNext, FocusPrev, Home, MoveLeft, MoveRight, SelectAll, SelectDown, SelectEnd,
    SelectHome, SelectLeft, SelectRight, SelectUp, WordMoveLeft, WordMoveRight, WordSelectLeft,
    WordSelectRight,
};
use crate::text_editing::{
    logical_line_end, logical_line_start, next_grapheme_boundary, next_word_boundary,
    previous_grapheme_boundary, previous_word_boundary, word_range_at,
};

impl SourceLine {
    pub(super) fn apply_cursor_move(
        &mut self,
        offset: usize,
        extend: bool,
        refresh_preferred_x: bool,
        cx: &mut Context<Self>,
    ) {
        let target = clamp_ime_range(self.text.as_ref(), offset..offset).start;
        if extend {
            let anchor = if self.selection_reversed {
                self.selected_range.end
            } else {
                self.selected_range.start
            };
            if target < anchor {
                self.selected_range = target..anchor;
                self.selection_reversed = true;
            } else {
                self.selected_range = anchor..target;
                self.selection_reversed = false;
            }
        } else {
            self.selected_range = target..target;
            self.selection_reversed = false;
        }
        if refresh_preferred_x {
            self.update_preferred_visual_x_from_layout();
        }
        cx.emit(SourceLineEvent::SelectionChanged {
            range: self.selected_range.clone(),
            reversed: self.selection_reversed,
        });
        cx.notify();
    }

    pub(super) fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.effective_focus_handle().focus(window, cx);
        if self.ime.has_active_ime_composition() {
            return;
        }
        let offset = self.index_for_point(event.position);
        if event.click_count >= 3 {
            self.selected_range = 0..self.text.len();
            self.selection_reversed = false;
            self.is_selecting = false;
            self.drag_anchor = None;
            cx.emit(SourceLineEvent::SelectionChanged {
                range: self.selected_range.clone(),
                reversed: false,
            });
            cx.notify();
        } else if event.click_count == 2 {
            let word = word_range_at(self.text.as_ref(), offset);
            self.selected_range = word;
            self.selection_reversed = false;
            self.is_selecting = false;
            self.drag_anchor = None;
            cx.emit(SourceLineEvent::SelectionChanged {
                range: self.selected_range.clone(),
                reversed: false,
            });
            cx.notify();
        } else if event.modifiers.shift {
            self.apply_cursor_move(offset, true, true, cx);
            self.is_selecting = true;
            self.drag_anchor = Some(if self.selection_reversed {
                self.selected_range.end
            } else {
                self.selected_range.start
            });
        } else {
            self.apply_cursor_move(offset, false, true, cx);
            self.is_selecting = true;
            self.drag_anchor = Some(offset);
        }
    }

    pub(super) fn handle_mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !self.is_selecting || !event.dragging() {
            return;
        }
        let Some(anchor) = self.drag_anchor else {
            return;
        };
        let focus = self.index_for_point(event.position);
        if focus < anchor {
            self.selected_range = focus..anchor;
            self.selection_reversed = true;
        } else {
            self.selected_range = anchor..focus;
            self.selection_reversed = false;
        }
        self.update_preferred_visual_x_from_layout();
        cx.emit(SourceLineEvent::SelectionChanged {
            range: self.selected_range.clone(),
            reversed: self.selection_reversed,
        });
        cx.notify();
    }

    pub(super) fn handle_mouse_up(&mut self, _event: &MouseUpEvent, _cx: &mut Context<Self>) {
        self.is_selecting = false;
        self.drag_anchor = None;
    }

    pub(super) fn on_move_left(
        &mut self,
        _: &MoveLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.has_active_ime_composition() {
            return;
        }
        if !self.selected_range.is_empty() {
            self.apply_cursor_move(self.selected_range.start, false, true, cx);
            return;
        }
        if self.cursor_offset() == 0 {
            let _ = self.dispatch_host_action(
                SourceLineHostAction::MoveLeftBoundary { extend: false },
                window,
                cx,
            );
            return;
        }
        let target = previous_grapheme_boundary(self.text.as_ref(), self.cursor_offset());
        self.apply_cursor_move(target, false, true, cx);
    }

    pub(super) fn on_move_right(
        &mut self,
        _: &MoveRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.has_active_ime_composition() {
            return;
        }
        if !self.selected_range.is_empty() {
            self.apply_cursor_move(self.selected_range.end, false, true, cx);
            return;
        }
        if self.cursor_offset() >= self.text.len() {
            let _ = self.dispatch_host_action(
                SourceLineHostAction::MoveRightBoundary { extend: false },
                window,
                cx,
            );
            return;
        }
        let target = next_grapheme_boundary(self.text.as_ref(), self.cursor_offset());
        self.apply_cursor_move(target, false, true, cx);
    }

    pub(super) fn on_word_move_left(
        &mut self,
        _: &WordMoveLeft,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ime.has_active_ime_composition() {
            let target = previous_word_boundary(self.text.as_ref(), self.cursor_offset());
            self.apply_cursor_move(target, false, true, cx);
        }
    }

    pub(super) fn on_word_move_right(
        &mut self,
        _: &WordMoveRight,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ime.has_active_ime_composition() {
            let target = next_word_boundary(self.text.as_ref(), self.cursor_offset());
            self.apply_cursor_move(target, false, true, cx);
        }
    }

    pub(super) fn on_home(&mut self, _: &Home, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.ime.has_active_ime_composition() {
            let start = logical_line_start(self.text.as_ref(), self.cursor_offset());
            self.apply_cursor_move(start, false, true, cx);
        }
    }

    pub(super) fn on_end(&mut self, _: &End, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.ime.has_active_ime_composition() {
            let end = logical_line_end(self.text.as_ref(), self.cursor_offset());
            self.apply_cursor_move(end, false, true, cx);
        }
    }

    pub(super) fn on_focus_prev(
        &mut self,
        _: &FocusPrev,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.has_active_ime_composition() {
            return;
        }
        if !self.move_cursor_by_visual_lines(-1, 1, false, cx) {
            let _ = self.dispatch_host_action(
                SourceLineHostAction::MoveUp {
                    extend: false,
                    preferred_x: self.preferred_visual_x,
                },
                window,
                cx,
            );
        }
    }

    pub(super) fn on_focus_next(
        &mut self,
        _: &FocusNext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.has_active_ime_composition() {
            return;
        }
        if !self.move_cursor_by_visual_lines(1, 1, false, cx) {
            let _ = self.dispatch_host_action(
                SourceLineHostAction::MoveDown {
                    extend: false,
                    preferred_x: self.preferred_visual_x,
                },
                window,
                cx,
            );
        }
    }

    pub(super) fn on_select_left(
        &mut self,
        _: &SelectLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.has_active_ime_composition() {
            return;
        }
        if self.cursor_offset() == 0 {
            let _ = self.dispatch_host_action(
                SourceLineHostAction::MoveLeftBoundary { extend: true },
                window,
                cx,
            );
            return;
        }
        let target = previous_grapheme_boundary(self.text.as_ref(), self.cursor_offset());
        self.apply_cursor_move(target, true, true, cx);
    }

    pub(super) fn on_select_right(
        &mut self,
        _: &SelectRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.has_active_ime_composition() {
            return;
        }
        if self.cursor_offset() >= self.text.len() {
            let _ = self.dispatch_host_action(
                SourceLineHostAction::MoveRightBoundary { extend: true },
                window,
                cx,
            );
            return;
        }
        let target = next_grapheme_boundary(self.text.as_ref(), self.cursor_offset());
        self.apply_cursor_move(target, true, true, cx);
    }

    pub(super) fn on_select_up(
        &mut self,
        _: &SelectUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ime.has_active_ime_composition()
            && !self.move_cursor_by_visual_lines(-1, 1, true, cx)
        {
            let _ = self.dispatch_host_action(
                SourceLineHostAction::MoveUp {
                    extend: true,
                    preferred_x: self.preferred_visual_x,
                },
                window,
                cx,
            );
        }
    }

    pub(super) fn on_select_down(
        &mut self,
        _: &SelectDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ime.has_active_ime_composition()
            && !self.move_cursor_by_visual_lines(1, 1, true, cx)
        {
            let _ = self.dispatch_host_action(
                SourceLineHostAction::MoveDown {
                    extend: true,
                    preferred_x: self.preferred_visual_x,
                },
                window,
                cx,
            );
        }
    }

    pub(super) fn on_word_select_left(
        &mut self,
        _: &WordSelectLeft,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ime.has_active_ime_composition() {
            let target = previous_word_boundary(self.text.as_ref(), self.cursor_offset());
            self.apply_cursor_move(target, true, true, cx);
        }
    }

    pub(super) fn on_word_select_right(
        &mut self,
        _: &WordSelectRight,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ime.has_active_ime_composition() {
            let target = next_word_boundary(self.text.as_ref(), self.cursor_offset());
            self.apply_cursor_move(target, true, true, cx);
        }
    }

    pub(super) fn on_select_home(
        &mut self,
        _: &SelectHome,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ime.has_active_ime_composition() {
            let start = logical_line_start(self.text.as_ref(), self.cursor_offset());
            self.apply_cursor_move(start, true, true, cx);
        }
    }

    pub(super) fn on_select_end(
        &mut self,
        _: &SelectEnd,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ime.has_active_ime_composition() {
            let end = logical_line_end(self.text.as_ref(), self.cursor_offset());
            self.apply_cursor_move(end, true, true, cx);
        }
    }

    pub(super) fn on_select_all(
        &mut self,
        _: &SelectAll,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.has_active_ime_composition() {
            return;
        }
        if !self.dispatch_host_action(SourceLineHostAction::SelectAll, window, cx) {
            self.selected_range = 0..self.text.len();
            self.selection_reversed = false;
            cx.emit(SourceLineEvent::SelectionChanged {
                range: self.selected_range.clone(),
                reversed: false,
            });
            cx.notify();
        }
    }
}
