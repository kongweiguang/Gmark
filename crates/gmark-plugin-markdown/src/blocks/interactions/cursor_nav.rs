// @author kongweiguang

//! 块内方向导航、选区扩展、复制与代码语言输入基础键控。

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
                preferred_x: Some(f32::from(preferred_x)),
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
            if self.kind().is_code_block() && !self.code_language_focus_handle.is_focused(window) {
                self.code_language_focus_handle.focus(window, cx);
                cx.notify();
                return;
            }
            cx.emit(BlockEvent::RequestFocusNext {
                preferred_x: Some(f32::from(preferred_x)),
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

    /// 文档全选等待原候选结束；独立输入字段仍只选择本地文字。
    pub fn on_select_all(&mut self, _: &SelectAll, _window: &mut Window, cx: &mut Context<Self>) {
        if self.guard_input_command(crate::blocks::BlockInputCommand::SelectAll, _window, cx) {
            return;
        }
        if self.is_read_only() {
            // 只读表面仍允许选择；事件一次升级为所属文档的全文选区。
            self.select_all_text(cx);
            cx.emit(BlockEvent::RequestRenderedSelectAll);
            return;
        }

        // 独立的 SourceRaw Block 也用于大文件行编辑、查找和跳转输入框；它没有
        // Editor 级跨块选择订阅，Ctrl+A 必须留在本地文本内，否则会选中整份大文件。
        if self.compact_source_host()
            && self.selected_range == (0..self.visible_len())
            && !self.display_text().is_empty()
        {
            cx.emit(BlockEvent::RequestRenderedSelectAll);
        } else if self.show_source_line_numbers() || self.is_source_raw_mode() {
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
        // 跨块选区存在时交由上层 MarkdownView 统一复制完整跨块内容（GPUI on_action 需显式 propagate）。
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
        if !self.code_language_focus_handle.is_focused(window) {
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
        if !self.code_language_focus_handle.is_focused(window) {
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
        if !self.code_language_focus_handle.is_focused(window) {
            return;
        }
        cx.stop_propagation();
        if self.code_language_selected_range.is_empty() {
            let previous = self.previous_code_language_boundary(self.code_language_cursor_offset());
            self.select_code_language_to(previous, cx);
        }
        self.replace_code_language_text_in_range(
            self.code_language_selected_range.clone(),
            "",
            None,
            false,
            cx,
        );
    }

    pub fn on_code_language_delete(
        &mut self,
        _: &Delete,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.code_language_focus_handle.is_focused(window) {
            return;
        }
        cx.stop_propagation();
        if self.code_language_selected_range.is_empty() {
            let next = self.next_code_language_boundary(self.code_language_cursor_offset());
            self.select_code_language_to(next, cx);
        }
        self.replace_code_language_text_in_range(
            self.code_language_selected_range.clone(),
            "",
            None,
            false,
            cx,
        );
    }
}
