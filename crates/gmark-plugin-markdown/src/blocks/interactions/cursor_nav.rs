// @author kongweiguang

//! Block-based direction navigation, selection expansion, copying, and basic key controls for code language input.

use super::*;

impl Block {
    pub fn on_focus_prev(&mut self, _: &FocusPrev, window: &mut Window, cx: &mut Context<Self>) {
        if self.handle_contextual_editing_action("up", window, cx) {
            return;
        }
        let preferred_x = self.vertical_anchor_x();
        if !self.move_cursor_vertically(-1, preferred_x, cx) {
            if self.is_table_cell() {
                cx.emit(BlockEvent::RequestTableCellMoveVertical { delta: -1 });
                return;
            }
            cx.emit(BlockEvent::RequestFocusPrev {
                preferred_x: Some(f32::from(self.preferred_visual_x())),
            });
        }
    }

    pub fn on_focus_next(&mut self, _: &FocusNext, window: &mut Window, cx: &mut Context<Self>) {
        if self.handle_contextual_editing_action("down", window, cx) {
            return;
        }
        let preferred_x = self.vertical_anchor_x();
        if !self.move_cursor_vertically(1, preferred_x, cx) {
            if self.is_table_cell() {
                cx.emit(BlockEvent::RequestTableCellMoveVertical { delta: 1 });
                return;
            }
            // In a code block, Down from the last content line steps into the
            // language field rather than leaving the block, so the language is
            // reachable by keyboard. A further Down there exits the block.
            if self.kind().is_code_block() && !self.is_code_language_focused(window) {
                let handle = self.ensure_code_language_focus_handle(cx);
                handle.focus(window, cx);
                cx.notify();
                return;
            }
            cx.emit(BlockEvent::RequestFocusNext {
                preferred_x: Some(f32::from(self.preferred_visual_x())),
            });
        }
    }

    pub fn on_move_left(&mut self, _: &MoveLeft, window: &mut Window, cx: &mut Context<Self>) {
        if self.handle_contextual_editing_action("left", window, cx) {
            return;
        }
        if self.selected_range.is_empty() {
            if let Some((target, affinity)) = self.projected_move_left_target(self.cursor_offset())
            {
                self.assign_collapsed_selection_offset(target, affinity, None);
                self.cursor_blink_epoch = std::time::Instant::now();
                cx.notify();
            } else {
                let previous = self.previous_boundary(self.cursor_offset());
                // At the start of a table cell, step into the previous cell
                // rather than stalling at the edge (same path as Shift+Tab).
                if previous == self.cursor_offset() && self.is_table_cell() {
                    cx.emit(BlockEvent::RequestTableCellMoveHorizontal { delta: -1 });
                    return;
                }
                self.move_to(previous, cx);
            }
        } else {
            self.move_to(self.selected_range.start, cx);
        }
    }

    pub fn on_move_right(&mut self, _: &MoveRight, window: &mut Window, cx: &mut Context<Self>) {
        if self.handle_contextual_editing_action("right", window, cx) {
            return;
        }
        if self.selected_range.is_empty() {
            if let Some((target, affinity)) =
                self.projected_move_right_target(self.selected_range.end)
            {
                self.assign_collapsed_selection_offset(target, affinity, None);
                self.cursor_blink_epoch = std::time::Instant::now();
                cx.notify();
            } else {
                let next = self.next_boundary(self.selected_range.end);
                // At the end of a table cell, step into the next cell rather
                // than stalling at the edge (same path as Tab).
                if next == self.selected_range.end && self.is_table_cell() {
                    cx.emit(BlockEvent::RequestTableCellMoveHorizontal { delta: 1 });
                    return;
                }
                self.move_to(next, cx);
            }
        } else {
            self.move_to(self.selected_range.end, cx);
        }
    }

    /// Keeps Home inside the active wrapped row and leaves an in-progress IME candidate untouched.
    pub fn on_home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_ime_composition() {
            cx.stop_propagation();
            return;
        }
        if self.handle_contextual_editing_action("home", window, cx) {
            return;
        }
        self.move_to(self.current_visual_line_boundary(false), cx);
    }

    /// Keeps End inside the active wrapped row and leaves an in-progress IME candidate untouched.
    pub fn on_end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_ime_composition() {
            cx.stop_propagation();
            return;
        }
        if self.handle_contextual_editing_action("end", window, cx) {
            return;
        }
        self.move_to(self.current_visual_line_boundary(true), cx);
    }

    pub fn on_select_left(&mut self, _: &SelectLeft, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some((target, _)) = self.projected_move_left_target(self.cursor_offset()) {
            self.select_to(target, cx);
        } else {
            self.select_to(self.previous_boundary(self.cursor_offset()), cx);
        }
    }

    pub fn on_select_right(
        &mut self,
        _: &SelectRight,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((target, _)) = self.projected_move_right_target(self.cursor_offset()) {
            self.select_to(target, cx);
        } else {
            self.select_to(self.next_boundary(self.cursor_offset()), cx);
        }
    }

    pub fn on_word_move_left(
        &mut self,
        _: &WordMoveLeft,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_to(self.previous_word_start(self.cursor_offset()), cx);
    }

    pub fn on_word_move_right(
        &mut self,
        _: &WordMoveRight,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_to(self.next_word_start(self.cursor_offset()), cx);
    }

    pub fn on_word_select_left(
        &mut self,
        _: &WordSelectLeft,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.previous_word_start(self.cursor_offset()), cx);
    }

    pub fn on_word_select_right(
        &mut self,
        _: &WordSelectRight,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.next_word_start(self.cursor_offset()), cx);
    }

    pub fn on_block_up(&mut self, _: &BlockUp, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(BlockEvent::RequestBlockUp);
    }

    pub fn on_block_down(&mut self, _: &BlockDown, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(BlockEvent::RequestBlockDown);
    }

    fn select_all_text(&mut self, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.visible_len(), cx);
    }

    /// All documents are selected for processing, pending completion of the original selection process. For individual input fields, only local text is selected.
    pub fn on_select_all(&mut self, _: &SelectAll, _window: &mut Window, cx: &mut Context<Self>) {
        if self.guard_input_command(crate::blocks::BlockInputCommand::SelectAll, _window, cx) {
            return;
        }
        if self.is_read_only() {
            // The read-only surface still allows selection; an event is upgraded to the full selection of the document it belongs to.
            self.select_all_text(cx);
            cx.emit(BlockEvent::RequestRenderedSelectAll);
            return;
        }

        if self.is_source_raw_mode() {
            self.select_all_text(cx);
        } else {
            cx.emit(BlockEvent::RequestRenderedSelectAll);
        }
    }

    /// Extends from the existing anchor to the current visual row start without displacing IME preedit.
    pub fn on_select_home(&mut self, _: &SelectHome, _window: &mut Window, cx: &mut Context<Self>) {
        if self.has_ime_composition() {
            cx.stop_propagation();
            return;
        }
        self.select_to(self.current_visual_line_boundary(false), cx);
    }

    /// Extends from the existing anchor to the current visual row end without displacing IME preedit.
    pub fn on_select_end(&mut self, _: &SelectEnd, _window: &mut Window, cx: &mut Context<Self>) {
        if self.has_ime_composition() {
            cx.stop_propagation();
            return;
        }
        self.select_to(self.current_visual_line_boundary(true), cx);
    }

    pub fn on_copy(&mut self, _: &Copy, _window: &mut Window, cx: &mut Context<Self>) {
        // When cross-block selections exist, the entire content of these selections is copied by the upper-level MarkdownView (GPUI on_action must be explicitly propagated).
        if self.editor_selection_range.is_some() {
            cx.propagate();
            return;
        }
        if !self.selected_range.is_empty() {
            let text = self.selectable_display_text();
            let lo = super::super::render::rich_selection::clamp_utf8_boundary(
                text,
                self.selected_range.start.min(self.selected_range.end),
            );
            let hi = super::super::render::rich_selection::clamp_utf8_boundary(
                text,
                self.selected_range.start.max(self.selected_range.end),
            );
            if hi > lo {
                cx.write_to_clipboard(ClipboardItem::new_string(text[lo..hi].to_string()));
                return;
            }
        }
        cx.propagate();
    }

    pub fn on_copy_as_markdown(
        &mut self,
        _: &CopyAsMarkdown,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editor_selection_range.is_some() {
            cx.propagate();
            return;
        }
        if self.selected_range.is_empty() {
            cx.propagate();
            return;
        }

        let markdown = if self.uses_raw_text_editing() || self.kind().is_code_block() {
            let text = self.selectable_display_text();
            let lo = super::super::render::rich_selection::clamp_utf8_boundary(
                text,
                self.selected_range.start.min(self.selected_range.end),
            );
            let hi = super::super::render::rich_selection::clamp_utf8_boundary(
                text,
                self.selected_range.start.max(self.selected_range.end),
            );
            text[lo..hi].to_owned()
        } else {
            let range = self.selection_clean_range();
            let (_, tail) = self.record.title.split_at(range.start);
            let (selected, _) = tail.split_at(range.end.saturating_sub(range.start));
            selected.serialize_markdown()
        };
        cx.write_to_clipboard(ClipboardItem::new_string(markdown));
    }

    pub fn on_code_language_newline(
        &mut self,
        _: &Newline,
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

    pub fn on_code_language_dismiss(
        &mut self,
        _: &DismissTransientUi,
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

    pub fn on_code_language_delete_back(
        &mut self,
        _: &DeleteBack,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_code_language_focused(window) {
            return;
        }
        cx.stop_propagation();
        if self.code_state_mut().language_selected_range.is_empty() {
            let previous = self.previous_code_language_boundary(self.code_language_cursor_offset());
            self.select_code_language_to(previous, cx);
        }
        let range = self.code_state_mut().language_selected_range.clone();
        self.replace_code_language_text_in_range(range, "", None, false, cx);
    }

    pub fn on_code_language_delete(
        &mut self,
        _: &Delete,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_code_language_focused(window) {
            return;
        }
        cx.stop_propagation();
        if self.code_state_mut().language_selected_range.is_empty() {
            let next = self.next_code_language_boundary(self.code_language_cursor_offset());
            self.select_code_language_to(next, cx);
        }
        let range = self.code_state_mut().language_selected_range.clone();
        self.replace_code_language_text_in_range(range, "", None, false, cx);
    }
}
