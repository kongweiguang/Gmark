// @author kongweiguang

//! Buffer mutation, undo/redo, clipboard, and pointer selection helpers for [`TextInput`].

use std::ops::Range;

use gpui::{ClipboardItem, Context, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Window};

use super::ime::clamp_ime_range;
use super::input::{TextInput, TextInputEvent, TextInputSnapshot};
use crate::text_editing::{
    MultiClickDragState, SelectionGranularity, extend_unit_selection, word_range_at,
};

impl TextInput {
    /// Replaces `range` with `replacement` while enforcing read-only, newline sanitization, and `max_len`.
    pub fn replace_text_in_utf8_range(
        &mut self,
        range: Range<usize>,
        replacement: &str,
        record_undo: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.options.read_only {
            return false;
        }
        let range = clamp_ime_range(&self.text, range);
        let sanitized = if self.options.sanitize_newlines {
            super::ime::sanitize_single_line_text(replacement)
        } else {
            replacement.to_owned()
        };

        let inserted = if let Some(max_len) = self.options.max_len {
            let kept_chars =
                self.text[..range.start].chars().count() + self.text[range.end..].chars().count();
            let remaining = max_len.saturating_sub(kept_chars);
            let cut = sanitized
                .char_indices()
                .nth(remaining)
                .map_or(sanitized.len(), |(idx, _)| idx);
            &sanitized[..cut]
        } else {
            sanitized.as_str()
        };

        if range.is_empty() && inserted.is_empty() {
            return false;
        }
        if record_undo {
            self.push_undo_snapshot();
        }
        self.text.replace_range(range.clone(), inserted);
        let caret = range.start.saturating_add(inserted.len());
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        cx.emit(TextInputEvent::Changed(self.text.clone().into()));
        cx.notify();
        true
    }

    /// Reverts to the previous recorded undo snapshot if available.
    pub fn undo(&mut self, cx: &mut Context<Self>) -> bool {
        if self.options.read_only || self.ime.has_active_ime_composition() {
            return false;
        }
        let Some(previous) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(TextInputSnapshot {
            text: self.text.clone(),
            selected_range: self.selected_range.clone(),
            selection_reversed: self.selection_reversed,
        });
        self.text = previous.text;
        self.selected_range = clamp_ime_range(&self.text, previous.selected_range);
        self.selection_reversed = previous.selection_reversed && !self.selected_range.is_empty();
        cx.emit(TextInputEvent::Changed(self.text.clone().into()));
        cx.notify();
        true
    }

    /// Reapplies the most recently undone snapshot if available.
    pub fn redo(&mut self, cx: &mut Context<Self>) -> bool {
        if self.options.read_only || self.ime.has_active_ime_composition() {
            return false;
        }
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(TextInputSnapshot {
            text: self.text.clone(),
            selected_range: self.selected_range.clone(),
            selection_reversed: self.selection_reversed,
        });
        self.text = next.text;
        self.selected_range = clamp_ime_range(&self.text, next.selected_range);
        self.selection_reversed = next.selection_reversed && !self.selected_range.is_empty();
        cx.emit(TextInputEvent::Changed(self.text.clone().into()));
        cx.notify();
        true
    }

    /// Copies the currently selected substring into the platform clipboard.
    pub fn copy_selection(&self, cx: &mut Context<Self>) -> bool {
        if self.selected_range.is_empty() {
            return false;
        }
        if let Some(slice) = self.text.get(self.selected_range.clone()) {
            cx.write_to_clipboard(ClipboardItem::new_string(slice.to_owned()));
            return true;
        }
        false
    }

    /// Cuts the currently selected substring into the clipboard unless read-only.
    pub fn cut_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if self.options.read_only || self.selected_range.is_empty() {
            return false;
        }
        if self.copy_selection(cx) {
            let range = self.selected_range.clone();
            return self.replace_text_in_utf8_range(range, "", true, cx);
        }
        false
    }

    /// Inserts clipboard text over the current selection unless read-only.
    pub fn paste_from_clipboard(&mut self, cx: &mut Context<Self>) -> bool {
        if self.options.read_only || self.ime.has_active_ime_composition() {
            return false;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return false;
        };
        let range = self.selected_range.clone();
        self.replace_text_in_utf8_range(range, &text, true, cx)
    }

    pub(super) fn move_cursor_to(&mut self, offset: usize, extend: bool, cx: &mut Context<Self>) {
        let target = clamp_ime_range(&self.text, offset..offset).start;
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
        cx.notify();
    }

    fn index_for_x(&self, x: Pixels) -> usize {
        let Some(bounds) = self.last_bounds else {
            return self.text.len();
        };
        let Some(layout) = self.last_layout.as_ref() else {
            return self.text.len();
        };
        let relative_x = x - bounds.left() + self.horizontal_offset;
        let index = layout.closest_index_for_x(relative_x).min(self.text.len());
        clamp_ime_range(&self.text, index..index).start
    }

    /// Clears active pointer-drag state after mouse release, blur, or a dropped drag sequence.
    pub(super) fn clear_pointer_drag_state(&mut self) {
        self.is_selecting = false;
        self.drag_anchor = None;
        self.multi_click_drag = None;
    }

    /// Handles left-button clicks, stops propagation so parent containers cannot steal or reset
    /// the selection, and initiates word/all multi-click drags for double and triple clicks.
    pub(super) fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.focus_handle.focus(window, cx);
        if self.ime.has_active_ime_composition() {
            return;
        }
        let offset = self.index_for_x(event.position.x);
        if event.click_count >= 3 {
            let full = 0..self.text.len();
            self.selected_range = full.clone();
            self.selection_reversed = false;
            self.is_selecting = true;
            self.drag_anchor = Some(0);
            self.multi_click_drag = Some(MultiClickDragState {
                anchor_unit: full,
                granularity: SelectionGranularity::Line,
            });
            cx.notify();
        } else if event.click_count == 2 {
            let word = word_range_at(&self.text, offset);
            self.selected_range = word.clone();
            self.selection_reversed = false;
            self.is_selecting = true;
            self.drag_anchor = Some(word.start);
            self.multi_click_drag = Some(MultiClickDragState {
                anchor_unit: word,
                granularity: SelectionGranularity::Word,
            });
            cx.notify();
        } else if event.modifiers.shift {
            self.move_cursor_to(offset, true, cx);
            self.is_selecting = true;
            self.drag_anchor = Some(if self.selection_reversed {
                self.selected_range.end
            } else {
                self.selected_range.start
            });
            self.multi_click_drag = None;
        } else {
            self.selected_range = offset..offset;
            self.selection_reversed = false;
            self.is_selecting = true;
            self.drag_anchor = Some(offset);
            self.multi_click_drag = None;
            cx.notify();
        }
    }

    /// Extends the active character or multi-click word/line selection while the pointer drags.
    pub(super) fn handle_mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !self.is_selecting {
            return;
        }
        if !event.dragging() {
            self.clear_pointer_drag_state();
            return;
        }
        let focus = self.index_for_x(event.position.x);
        if let Some(drag_state) = self.multi_click_drag.as_ref() {
            let (range, reversed) = extend_unit_selection(
                &self.text,
                drag_state.anchor_unit.clone(),
                focus,
                drag_state.granularity,
            );
            self.selected_range = range;
            self.selection_reversed = reversed;
        } else if let Some(anchor) = self.drag_anchor {
            if focus < anchor {
                self.selected_range = focus..anchor;
                self.selection_reversed = true;
            } else {
                self.selected_range = anchor..focus;
                self.selection_reversed = false;
            }
        } else {
            return;
        }
        cx.notify();
    }

    /// Ends an active pointer drag on either `mouse_up` or `mouse_up_out`.
    pub(super) fn handle_mouse_up(&mut self, _event: &MouseUpEvent, _cx: &mut Context<Self>) {
        self.clear_pointer_drag_state();
    }
}
