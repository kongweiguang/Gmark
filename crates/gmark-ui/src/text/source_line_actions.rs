// @author kongweiguang

//! Keyboard editing, navigation, line-operation, and pointer-selection handlers for [`SourceLine`].

use gpui::{Context, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Window};

use super::ime::clamp_ime_range;
use super::source_line::{
    SourceLine, SourceLineEvent, SourceLineHostAction, SourceLinePointerDrag,
};
use crate::actions::{
    End, FocusNext, FocusPrev, Home, MoveLeft, MoveRight, SelectAll, SelectDown, SelectEnd,
    SelectHome, SelectLeft, SelectRight, SelectUp, WordMoveLeft, WordMoveRight, WordSelectLeft,
    WordSelectRight,
};
use crate::text_editing::{
    MultiClickDragState, SelectionGranularity, extend_unit_selection, line_range_at,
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
        self.reset_cursor_blink();
        cx.emit(SourceLineEvent::SelectionChanged {
            range: self.selected_range.clone(),
            reversed: self.selection_reversed,
        });
        cx.notify();
    }

    /// Clears local pointer-drag state after mouse release or a dropped drag sequence.
    pub(super) fn clear_pointer_drag_state(&mut self) {
        self.is_selecting = false;
        self.drag_anchor = None;
        self.multi_click_drag = None;
    }

    /// Handles left-button clicks, stops propagation so parent containers cannot reset the
    /// selection to `0..0`, and captures word/line anchor units for multi-click drag selection.
    pub(super) fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.effective_focus_handle().focus(window, cx);
        // Clicking is caret activity even when the offset or IME state does not change.
        self.reset_cursor_blink();
        if self.ime.has_active_ime_composition() {
            return;
        }
        let offset = self.index_for_point(event.position);
        let (anchor_unit, granularity, shift) = if event.click_count >= 3 {
            let line = line_range_at(self.text.as_ref(), offset);
            self.selected_range = line.clone();
            self.selection_reversed = false;
            self.is_selecting = true;
            self.drag_anchor = Some(line.start);
            self.multi_click_drag = Some(MultiClickDragState {
                anchor_unit: line.clone(),
                granularity: SelectionGranularity::Line,
            });
            self.update_preferred_visual_x_from_layout();
            cx.emit(SourceLineEvent::SelectionChanged {
                range: self.selected_range.clone(),
                reversed: false,
            });
            cx.notify();
            (line, SelectionGranularity::Line, false)
        } else if event.click_count == 2 {
            let word = word_range_at(self.text.as_ref(), offset);
            self.selected_range = word.clone();
            self.selection_reversed = false;
            self.is_selecting = true;
            self.drag_anchor = Some(word.start);
            self.multi_click_drag = Some(MultiClickDragState {
                anchor_unit: word.clone(),
                granularity: SelectionGranularity::Word,
            });
            self.update_preferred_visual_x_from_layout();
            cx.emit(SourceLineEvent::SelectionChanged {
                range: self.selected_range.clone(),
                reversed: false,
            });
            cx.notify();
            (word, SelectionGranularity::Word, false)
        } else if event.modifiers.shift {
            self.apply_cursor_move(offset, true, true, cx);
            let anchor = if self.selection_reversed {
                self.selected_range.end
            } else {
                self.selected_range.start
            };
            self.is_selecting = true;
            self.drag_anchor = Some(anchor);
            self.multi_click_drag = None;
            (anchor..anchor, SelectionGranularity::Character, true)
        } else {
            self.apply_cursor_move(offset, false, true, cx);
            self.is_selecting = true;
            self.drag_anchor = Some(offset);
            self.multi_click_drag = None;
            (offset..offset, SelectionGranularity::Character, false)
        };
        // Double/triple-click assign selection directly, so reconcile after the branch as well.
        self.reset_cursor_blink();
        self.dispatch_pointer_drag(
            SourceLinePointerDrag::Start {
                position: event.position,
                offset,
                anchor_unit,
                granularity,
                shift,
            },
            window,
            cx,
        );
    }

    /// Extends the active character, word, or line selection as the pointer drags and forwards
    /// coordinates to any registered multi-line host drag callback.
    pub(super) fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_selecting {
            return;
        }
        if !event.dragging() {
            self.clear_pointer_drag_state();
            self.dispatch_pointer_drag(SourceLinePointerDrag::End, window, cx);
            return;
        }
        let focus = self.index_for_point(event.position);
        let granularity = if let Some(drag_state) = self.multi_click_drag.as_ref() {
            let (range, reversed) = extend_unit_selection(
                self.text.as_ref(),
                drag_state.anchor_unit.clone(),
                focus,
                drag_state.granularity,
            );
            self.selected_range = range;
            self.selection_reversed = reversed;
            drag_state.granularity
        } else if let Some(anchor) = self.drag_anchor {
            if focus < anchor {
                self.selected_range = focus..anchor;
                self.selection_reversed = true;
            } else {
                self.selected_range = anchor..focus;
                self.selection_reversed = false;
            }
            SelectionGranularity::Character
        } else {
            return;
        };
        self.update_preferred_visual_x_from_layout();
        self.reset_cursor_blink();
        cx.emit(SourceLineEvent::SelectionChanged {
            range: self.selected_range.clone(),
            reversed: self.selection_reversed,
        });
        self.dispatch_pointer_drag(
            SourceLinePointerDrag::Move {
                position: event.position,
                granularity,
            },
            window,
            cx,
        );
        cx.notify();
    }

    /// Ends an active pointer drag on either in-bounds `mouse_up` or out-of-bounds `mouse_up_out`.
    pub(super) fn handle_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_selecting {
            return;
        }
        self.clear_pointer_drag_state();
        self.dispatch_pointer_drag(SourceLinePointerDrag::End, window, cx);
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
            self.reset_cursor_blink();
            cx.emit(SourceLineEvent::SelectionChanged {
                range: self.selected_range.clone(),
                reversed: false,
            });
            cx.notify();
        }
    }
}
