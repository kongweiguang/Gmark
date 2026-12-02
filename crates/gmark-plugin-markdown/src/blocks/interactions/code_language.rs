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
        if !self.code_language_focus_handle.is_focused(window) {
            return;
        }
        cx.stop_propagation();
        if self.code_language_selected_range.is_empty() {
            self.move_code_language_to(
                self.previous_code_language_boundary(self.code_language_cursor_offset()),
                cx,
            );
        } else {
            self.move_code_language_to(self.code_language_selected_range.start, cx);
        }
    }

    pub fn on_code_language_move_right(
        &mut self,
        _: &MoveRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.code_language_focus_handle.is_focused(window) {
            return;
        }
        cx.stop_propagation();
        if self.code_language_selected_range.is_empty() {
            self.move_code_language_to(
                self.next_code_language_boundary(self.code_language_cursor_offset()),
                cx,
            );
        } else {
            self.move_code_language_to(self.code_language_selected_range.end, cx);
        }
    }

    pub fn on_code_language_home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        if !self.code_language_focus_handle.is_focused(window) {
            return;
        }
        cx.stop_propagation();
        self.move_code_language_to(0, cx);
    }

    pub fn on_code_language_end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        if !self.code_language_focus_handle.is_focused(window) {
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
        if !self.code_language_focus_handle.is_focused(window) {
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
        if !self.code_language_focus_handle.is_focused(window) {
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
        if !self.code_language_focus_handle.is_focused(window) {
            return;
        }
        cx.stop_propagation();
        self.move_code_language_to(0, cx);
        self.select_code_language_to(self.code_language_text().len(), cx);
    }

    pub fn on_code_language_copy(&mut self, _: &Copy, window: &mut Window, cx: &mut Context<Self>) {
        if !self.code_language_focus_handle.is_focused(window) {
            return;
        }
        cx.stop_propagation();
        if !self.code_language_selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.code_language_text()[self.code_language_selected_range.clone()].to_string(),
            ));
        }
    }

    pub fn on_code_language_cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.code_language_focus_handle.is_focused(window) {
            return;
        }
        cx.stop_propagation();
        if !self.code_language_selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.code_language_text()[self.code_language_selected_range.clone()].to_string(),
            ));
            self.replace_code_language_text_in_range(
                self.code_language_selected_range.clone(),
                "",
                None,
                false,
                cx,
            );
        }
    }

    pub fn on_code_language_paste(
        &mut self,
        _: &Paste,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.code_language_focus_handle.is_focused(window) {
            return;
        }
        cx.stop_propagation();
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace_code_language_text_in_range(
                self.code_language_selected_range.clone(),
                &text,
                None,
                false,
                cx,
            );
        }
    }

    pub fn on_code_language_focus_content(
        &mut self,
        _: &FocusPrev,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.code_language_focus_handle.is_focused(window) {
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
        if !self.code_language_focus_handle.is_focused(window) {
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
        if self.code_language_focus_handle.is_focused(window) {
            cx.stop_propagation();
        }
    }

    pub fn on_code_language_outdent(
        &mut self,
        _: &OutdentBlock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.code_language_focus_handle.is_focused(window) {
            cx.stop_propagation();
        }
    }

    /// 代码块语言输入框鼠标按下：支持 Shift 扩选、双击按词选中与三击全选（RC4）。
    pub fn on_code_language_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.code_language_is_selecting = true;
        self.code_language_focus_handle.focus(window, cx);
        let offset = self.code_language_index_for_mouse_position(event.position);
        if event.modifiers.shift {
            self.code_language_drag_state = None;
            self.select_code_language_to(offset, cx);
        } else if event.click_count >= 3 {
            let len = self.code_language_text().len();
            self.code_language_drag_state = Some(MultiClickDragState {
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
            self.code_language_drag_state = Some(MultiClickDragState {
                anchor_unit: word.clone(),
                granularity: SelectionGranularity::Word,
            });
            self.move_code_language_to(word.start, cx);
            if word.end > word.start {
                self.select_code_language_to(word.end, cx);
            }
        } else {
            self.code_language_drag_state = None;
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
        self.code_language_is_selecting = false;
        self.code_language_drag_state = None;
    }

    pub fn on_code_language_mouse_up_out(
        &mut self,
        _: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // GPUI dispatches mouse_up_out during capture; do not stop propagation
        // here, or controls under the pointer cannot synthesize on_click.
        if self.code_language_is_selecting || self.code_language_drag_state.is_some() {
            self.code_language_is_selecting = false;
            self.code_language_drag_state = None;
            cx.notify();
        }
    }

    pub fn on_code_language_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.code_language_is_selecting {
            // A stale selecting flag can survive a missed mouse-up. Only extend
            // the selection while the platform still reports an active drag.
            if !event.dragging() {
                self.code_language_is_selecting = false;
                self.code_language_drag_state = None;
                cx.notify();
                return;
            }
            cx.stop_propagation();
            let offset = self.code_language_index_for_mouse_position(event.position);
            if let Some(drag) = self.code_language_drag_state.clone() {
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
