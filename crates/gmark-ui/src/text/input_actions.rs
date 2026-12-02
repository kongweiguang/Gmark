// @author kongweiguang

//! Keyboard action handlers for navigation, deletion, clipboard, undo/redo, and submit/cancel on [`TextInput`].

use gpui::{Context, Window};

use super::input::{TextInput, TextInputEvent, TextInputHostAction};
use crate::actions::{
    Copy, Cut, Delete, DeleteBack, DismissTransientUi, End, FocusNext, FocusPrev, Home,
    IndentBlock, MoveLeft, MoveRight, Newline, OutdentBlock, Paste, PasteAsPlainText, Redo,
    SelectAll, SelectEnd, SelectHome, SelectLeft, SelectRight, Undo, WordDeleteBack,
    WordDeleteForward, WordMoveLeft, WordMoveRight, WordSelectLeft, WordSelectRight,
};
use crate::text_editing::{
    next_grapheme_boundary, next_word_boundary, previous_grapheme_boundary, previous_word_boundary,
};

impl TextInput {
    pub(super) fn on_move_left(
        &mut self,
        _: &MoveLeft,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.has_active_ime_composition() {
            return;
        }
        let target = if !self.selected_range.is_empty() {
            self.selected_range.start
        } else {
            previous_grapheme_boundary(&self.text, self.cursor_offset())
        };
        self.move_cursor_to(target, false, cx);
    }

    pub(super) fn on_move_right(
        &mut self,
        _: &MoveRight,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.has_active_ime_composition() {
            return;
        }
        let target = if !self.selected_range.is_empty() {
            self.selected_range.end
        } else {
            next_grapheme_boundary(&self.text, self.cursor_offset())
        };
        self.move_cursor_to(target, false, cx);
    }

    pub(super) fn on_word_move_left(
        &mut self,
        _: &WordMoveLeft,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.has_active_ime_composition() {
            return;
        }
        let target = previous_word_boundary(&self.text, self.cursor_offset());
        self.move_cursor_to(target, false, cx);
    }

    pub(super) fn on_word_move_right(
        &mut self,
        _: &WordMoveRight,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.has_active_ime_composition() {
            return;
        }
        let target = next_word_boundary(&self.text, self.cursor_offset());
        self.move_cursor_to(target, false, cx);
    }

    pub(super) fn on_home(&mut self, _: &Home, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.ime.has_active_ime_composition() {
            self.move_cursor_to(0, false, cx);
        }
    }

    pub(super) fn on_end(&mut self, _: &End, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.ime.has_active_ime_composition() {
            self.move_cursor_to(self.text.len(), false, cx);
        }
    }

    pub(super) fn on_select_left(
        &mut self,
        _: &SelectLeft,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ime.has_active_ime_composition() {
            let target = previous_grapheme_boundary(&self.text, self.cursor_offset());
            self.move_cursor_to(target, true, cx);
        }
    }

    pub(super) fn on_select_right(
        &mut self,
        _: &SelectRight,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ime.has_active_ime_composition() {
            let target = next_grapheme_boundary(&self.text, self.cursor_offset());
            self.move_cursor_to(target, true, cx);
        }
    }

    pub(super) fn on_word_select_left(
        &mut self,
        _: &WordSelectLeft,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ime.has_active_ime_composition() {
            let target = previous_word_boundary(&self.text, self.cursor_offset());
            self.move_cursor_to(target, true, cx);
        }
    }

    pub(super) fn on_word_select_right(
        &mut self,
        _: &WordSelectRight,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ime.has_active_ime_composition() {
            let target = next_word_boundary(&self.text, self.cursor_offset());
            self.move_cursor_to(target, true, cx);
        }
    }

    pub(super) fn on_select_home(
        &mut self,
        _: &SelectHome,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ime.has_active_ime_composition() {
            self.move_cursor_to(0, true, cx);
        }
    }

    pub(super) fn on_select_end(
        &mut self,
        _: &SelectEnd,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ime.has_active_ime_composition() {
            self.move_cursor_to(self.text.len(), true, cx);
        }
    }

    pub(super) fn on_select_all(
        &mut self,
        _: &SelectAll,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ime.has_active_ime_composition() {
            self.select_all(cx);
        }
    }

    pub(super) fn on_delete_back(
        &mut self,
        _: &DeleteBack,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.has_active_ime_composition() || self.options.read_only {
            return;
        }
        let range = if !self.selected_range.is_empty() {
            self.selected_range.clone()
        } else {
            let start = previous_grapheme_boundary(&self.text, self.cursor_offset());
            start..self.cursor_offset()
        };
        let _ = self.replace_text_in_utf8_range(range, "", true, cx);
    }

    pub(super) fn on_delete_forward(
        &mut self,
        _: &Delete,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.has_active_ime_composition() || self.options.read_only {
            return;
        }
        let range = if !self.selected_range.is_empty() {
            self.selected_range.clone()
        } else {
            let end = next_grapheme_boundary(&self.text, self.cursor_offset());
            self.cursor_offset()..end
        };
        let _ = self.replace_text_in_utf8_range(range, "", true, cx);
    }

    pub(super) fn on_word_delete_back(
        &mut self,
        _: &WordDeleteBack,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.has_active_ime_composition() || self.options.read_only {
            return;
        }
        let range = if !self.selected_range.is_empty() {
            self.selected_range.clone()
        } else {
            let start = previous_word_boundary(&self.text, self.cursor_offset());
            start..self.cursor_offset()
        };
        let _ = self.replace_text_in_utf8_range(range, "", true, cx);
    }

    pub(super) fn on_word_delete_forward(
        &mut self,
        _: &WordDeleteForward,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.has_active_ime_composition() || self.options.read_only {
            return;
        }
        let range = if !self.selected_range.is_empty() {
            self.selected_range.clone()
        } else {
            let end = next_word_boundary(&self.text, self.cursor_offset());
            self.cursor_offset()..end
        };
        let _ = self.replace_text_in_utf8_range(range, "", true, cx);
    }

    pub(super) fn on_copy(&mut self, _: &Copy, _window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.copy_selection(cx);
    }

    pub(super) fn on_cut(&mut self, _: &Cut, _window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.cut_selection(cx);
    }

    pub(super) fn on_paste(&mut self, _: &Paste, _window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.paste_from_clipboard(cx);
    }

    pub(super) fn on_paste_plain(
        &mut self,
        _: &PasteAsPlainText,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.paste_from_clipboard(cx);
    }

    pub(super) fn on_undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        if self.ime.has_active_ime_composition() {
            let _ = self.finish_ime_composition(window, cx);
            return;
        }
        let _ = self.undo(cx);
    }

    pub(super) fn on_redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        if self.ime.has_active_ime_composition() {
            let _ = self.finish_ime_composition(window, cx);
            return;
        }
        let _ = self.redo(cx);
    }

    pub(super) fn on_submit_action(
        &mut self,
        _: &Newline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.has_active_ime_composition() {
            return;
        }
        let value: gpui::SharedString = self.text.clone().into();
        cx.emit(TextInputEvent::Submitted(value.clone()));
        if let Some(callback) = self.on_submit_cb.clone() {
            window.defer(cx, move |window, cx| {
                callback(value.as_ref(), window, cx);
            });
        }
    }

    pub(super) fn on_cancel_action(
        &mut self,
        _: &DismissTransientUi,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.has_active_ime_composition() {
            return;
        }
        cx.emit(TextInputEvent::Cancelled);
        if let Some(callback) = self.on_cancel_cb.clone() {
            window.defer(cx, move |window, cx| {
                callback(window, cx);
            });
        }
    }

    pub(super) fn on_focus_prev(
        &mut self,
        _: &FocusPrev,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.emit(TextInputEvent::HostAction(TextInputHostAction::FocusPrev));
    }

    pub(super) fn on_focus_next(
        &mut self,
        _: &FocusNext,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.emit(TextInputEvent::HostAction(TextInputHostAction::FocusNext));
    }

    pub(super) fn on_tab(&mut self, _: &IndentBlock, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(TextInputEvent::HostAction(TextInputHostAction::Tab));
    }

    pub(super) fn on_back_tab(
        &mut self,
        _: &OutdentBlock,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.emit(TextInputEvent::HostAction(TextInputHostAction::BackTab));
    }
}
