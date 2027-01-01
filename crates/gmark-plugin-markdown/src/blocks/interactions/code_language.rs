// @author kongweiguang

use gmark_ui::text_editing::{
    MultiClickDragState, SelectionGranularity, extend_unit_selection, word_range_at,
};

use super::*;

impl Block {
    pub fn on_code_language_move_left(
        &mut self,
        _: &MoveLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_code_language_focused(window) {
            return;
        }
        cx.stop_propagation();
        if self.code_state_mut().language_selected_range.is_empty() {
            self.move_code_language_to(
                self.previous_code_language_boundary(self.code_language_cursor_offset()),
                cx,
            );
        } else {
            let start = self.code_state_mut().language_selected_range.start;
            self.move_code_language_to(start, cx);
        }
    }

    pub fn on_code_language_move_right(
        &mut self,
        _: &MoveRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_code_language_focused(window) {
            return;
        }
        cx.stop_propagation();
        if self.code_state_mut().language_selected_range.is_empty() {
            self.move_code_language_to(
                self.next_code_language_boundary(self.code_language_cursor_offset()),
                cx,
            );
        } else {
            let end = self.code_state_mut().language_selected_range.end;
            self.move_code_language_to(end, cx);
        }
    }

    pub fn on_code_language_home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_code_language_focused(window) {
            return;
        }
        cx.stop_propagation();
        self.move_code_language_to(0, cx);
    }

    pub fn on_code_language_end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_code_language_focused(window) {
            return;
        }
        cx.stop_propagation();
        self.move_code_language_to(self.code_language_text().len(), cx);
    }

    pub fn on_code_language_select_left(
        &mut self,
        _: &SelectLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_code_language_focused(window) {
            return;
        }
        cx.stop_propagation();
        self.select_code_language_to(
            self.previous_code_language_boundary(self.code_language_cursor_offset()),
            cx,
        );
    }

    pub fn on_code_language_select_right(
        &mut self,
        _: &SelectRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_code_language_focused(window) {
            return;
        }
        cx.stop_propagation();
        self.select_code_language_to(
            self.next_code_language_boundary(self.code_language_cursor_offset()),
            cx,
        );
    }

    pub fn on_code_language_select_all(
        &mut self,
        _: &SelectAll,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_code_language_focused(window) {
            return;
        }
        cx.stop_propagation();
        self.move_code_language_to(0, cx);
        self.select_code_language_to(self.code_language_text().len(), cx);
    }

    pub fn on_code_language_copy(&mut self, _: &Copy, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_code_language_focused(window) {
            return;
        }
        cx.stop_propagation();
        let range = self
            .code_state()
            .map_or(0..0, |c| c.language_selected_range.clone());
        if !range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.code_language_text()[range].to_string(),
            ));
        }
    }

    pub fn on_code_language_cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_code_language_focused(window) {
            return;
        }
        cx.stop_propagation();
        if self.is_read_only() {
            return;
        }
        if self.has_ime_composition() {
            self.defer_subfield_clipboard_command(BlockImeInteraction::CodeLanguageCut, window, cx);
            return;
        }
        self.cut_code_language_selection(cx);
    }

    /// The cut operation is only performed after the native clipboard is successfully checked; requests in IME are replayed by the queue after reaching the final state.
    fn cut_code_language_selection(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() || self.has_ime_composition() {
            return;
        }
        let range = self.code_state_mut().language_selected_range.clone();
        let Some(text) = self
            .code_language_text()
            .get(range.clone())
            .map(str::to_owned)
        else {
            return;
        };
        if text.is_empty() {
            return;
        }
        if !crate::blocks::interactions::deletion_clipboard::accept_native_cut_clipboard(cx, &text)
        {
            cx.emit(BlockEvent::RequestClipboardFailure);
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.replace_code_language_text_in_range(range, "", None, false, cx);
    }

    /// The paste of sub-fields and intelligent paste share the same bounded snapshot, and are submitted after the final state of the IME combination.
    pub(crate) fn replay_code_language_cut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_code_language_focused(window) && !self.has_ime_composition() {
            self.cut_code_language_selection(cx);
        }
    }

    pub fn on_code_language_paste(
        &mut self,
        _: &Paste,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_code_language_focused(window) {
            return;
        }
        cx.stop_propagation();
        if self.is_read_only() {
            return;
        }
        if self.has_ime_composition() {
            self.defer_subfield_clipboard_command(
                BlockImeInteraction::CodeLanguagePaste,
                window,
                cx,
            );
            return;
        }
        self.paste_code_language_from_clipboard(cx);
    }

    fn paste_code_language_from_clipboard(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() || self.has_ime_composition() {
            return;
        }
        match crate::blocks::interactions::deletion_clipboard::read_bounded_plain_text_clipboard(cx) {
            crate::blocks::interactions::deletion_clipboard::BoundedPlainTextClipboard::Text(text) => {
                let range = self.code_state_mut().language_selected_range.clone();
                self.replace_code_language_text_in_range(range, &text, None, false, cx);
            }
            crate::blocks::interactions::deletion_clipboard::BoundedPlainTextClipboard::Oversized => {
                cx.emit(BlockEvent::RequestPasteTooLarge);
            }
            crate::blocks::interactions::deletion_clipboard::BoundedPlainTextClipboard::Empty => {}
        }
    }

    pub(crate) fn replay_code_language_paste(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_code_language_focused(window) && !self.has_ime_composition() {
            self.paste_code_language_from_clipboard(cx);
        }
    }

    pub fn on_code_language_focus_content(
        &mut self,
        _: &FocusPrev,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_code_language_focused(window) {
            return;
        }
        cx.stop_propagation();
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub fn on_code_language_focus_next(
        &mut self,
        _: &FocusNext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_code_language_focused(window) {
            return;
        }
        cx.stop_propagation();
        // Down from the language field leaves the code block: the editor focuses
        // the block below, creating a trailing paragraph first when the code
        // block is the last block. Enter does not exit (see on_code_language_newline).
        cx.emit(BlockEvent::RequestFocusNext { preferred_x: None });
    }

    pub fn on_code_language_indent(
        &mut self,
        _: &IndentBlock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_code_language_focused(window) {
            cx.stop_propagation();
        }
    }

    pub fn on_code_language_outdent(
        &mut self,
        _: &OutdentBlock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_code_language_focused(window) {
            cx.stop_propagation();
        }
    }

    /// When the mouse presses down on the code block language input box: Supports Shift-select, double-click for word selection, and triple-click for full selection (RC4).
    pub fn on_code_language_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.code_state_mut().language_is_selecting = true;
        let handle = self.ensure_code_language_focus_handle(cx);
        handle.focus(window, cx);
        let offset = self.code_language_index_for_mouse_position(event.position);
        if event.modifiers.shift {
            self.code_state_mut().language_drag_state = None;
            self.select_code_language_to(offset, cx);
        } else if event.click_count >= 3 {
            let len = self.code_language_text().len();
            self.code_state_mut().language_drag_state = Some(MultiClickDragState {
                anchor_unit: 0..len,
                granularity: SelectionGranularity::Line,
            });
            self.move_code_language_to(0, cx);
            if len > 0 {
                self.select_code_language_to(len, cx);
            }
        } else if event.click_count == 2 {
            let text = self.code_language_text();
            let word = word_range_at(text, offset);
            self.code_state_mut().language_drag_state = Some(MultiClickDragState {
                anchor_unit: word.clone(),
                granularity: SelectionGranularity::Word,
            });
            self.move_code_language_to(word.start, cx);
            if word.end > word.start {
                self.select_code_language_to(word.end, cx);
            }
        } else {
            self.code_state_mut().language_drag_state = None;
            self.move_code_language_to(offset, cx);
        }
    }

    pub fn on_code_language_mouse_up(
        &mut self,
        _: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.code_state_mut().language_is_selecting = false;
        self.code_state_mut().language_drag_state = None;
    }

    pub fn on_code_language_mouse_up_out(
        &mut self,
        _: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // GPUI dispatches mouse_up_out during capture; do not stop propagation
        // here, or controls under the pointer cannot synthesize on_click.
        if self.code_state_mut().language_is_selecting
            || self.code_state_mut().language_drag_state.is_some()
        {
            self.code_state_mut().language_is_selecting = false;
            self.code_state_mut().language_drag_state = None;
            cx.notify();
        }
    }

    pub fn on_code_language_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.code_state_mut().language_is_selecting {
            // A stale selecting flag can survive a missed mouse-up. Only extend
            // the selection while the platform still reports an active drag.
            if !event.dragging() {
                self.code_state_mut().language_is_selecting = false;
                self.code_state_mut().language_drag_state = None;
                cx.notify();
                return;
            }
            cx.stop_propagation();
            let offset = self.code_language_index_for_mouse_position(event.position);
            if let Some(drag) = self.code_state_mut().language_drag_state.clone() {
                let text = self.code_language_text();
                let (range, reversed) =
                    extend_unit_selection(text, drag.anchor_unit, offset, drag.granularity);
                if reversed {
                    self.move_code_language_to(range.end, cx);
                    self.select_code_language_to(range.start, cx);
                } else {
                    self.move_code_language_to(range.start, cx);
                    if range.end > range.start {
                        self.select_code_language_to(range.end, cx);
                    }
                }
            } else {
                self.select_code_language_to(offset, cx);
            }
        }
    }
}
