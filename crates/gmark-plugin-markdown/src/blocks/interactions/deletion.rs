// @author kongweiguang

use super::*;

const MAX_PASTE_OUTPUT_BYTES: usize = 64 * 1024 * 1024;

/// Use the result of paste after replacing the selection with estimated values calculated using "checked minus addition" to prevent abnormal ranges or lengths from bypassing the 64 MiB gate.
pub(crate) fn checked_paste_output_len(
    source_len: usize,
    selected_range: &std::ops::Range<usize>,
    text_len: usize,
) -> Option<usize> {
    if selected_range.end > source_len {
        return None;
    }
    let selected_len = selected_range.end.checked_sub(selected_range.start)?;
    source_len.checked_sub(selected_len)?.checked_add(text_len)
}

impl Block {
    /// Use the checked arithmetic to estimate the size of the current block after replacing the selection, thereby constraining both the paste limit and the input value.
    pub(crate) fn paste_output_exceeds_limit(&self, text: &str) -> bool {
        checked_paste_output_len(self.display_text().len(), &self.selected_range, text.len())
            .is_none_or(|output| output > MAX_PASTE_OUTPUT_BYTES)
    }

    /// First complete the session of the original input method and then validate the read-only status again. This prevents normal deletion from being interpreted as a candidate result.
    pub fn on_delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.guard_input_command(crate::blocks::BlockInputCommand::Delete, window, cx) {
            return;
        }
        if self.kind() == BlockKind::MermaidBlock
            && self.mermaid_view_mode() == MermaidViewMode::Preview
        {
            cx.emit(BlockEvent::RequestDelete);
            return;
        }

        if self.is_table_cell() {
            if self.selected_range.is_empty() {
                let next = self.next_boundary(self.cursor_offset());
                if next == self.cursor_offset() {
                    return;
                }
                self.select_to(next, cx);
            }
            self.replace_text_in_range(None, "", window, cx);
            return;
        }

        if self.is_source_raw_mode() {
            if self.selected_range.is_empty() {
                self.select_to(self.next_boundary(self.cursor_offset()), cx);
            }
            self.replace_text_in_range(None, "", window, cx);
            return;
        }

        if self.downgrade_leaf_callout_to_quote_at_start(cx)
            || self.downgrade_empty_leaf_quote_to_paragraph(cx)
        {
            return;
        }

        if self.kind().is_separator() {
            self.convert_to_paragraph(cx);
            return;
        }

        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor_offset()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    /// First complete the session of the original input method and then validate the read-only status again. This prevents normal deletion from being interpreted as a candidate result.
    pub fn on_word_delete_back(
        &mut self,
        _: &WordDeleteBack,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.guard_input_command(crate::blocks::BlockInputCommand::WordDeleteBack, window, cx) {
            return;
        }
        if self.selected_range.is_empty() {
            if self.cursor_offset() == 0 {
                // Nothing to the left in this block; defer to grapheme
                // backspace, which handles block merge and downgrades.
                self.on_delete_back(&DeleteBack, window, cx);
                return;
            }
            self.select_to(self.previous_word_start(self.cursor_offset()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    /// First complete the session of the original input method and then validate the read-only status again. This prevents normal deletion from being interpreted as a candidate result.
    pub fn on_word_delete_forward(
        &mut self,
        _: &WordDeleteForward,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.guard_input_command(
            crate::blocks::BlockInputCommand::WordDeleteForward,
            window,
            cx,
        ) {
            return;
        }
        if self.selected_range.is_empty() {
            if self.cursor_offset() == self.visible_len() {
                // Nothing to the right in this block; defer to grapheme
                // delete, which handles block merge and separator removal.
                self.on_delete(&Delete, window, cx);
                return;
            }
            self.select_to(self.next_word_start(self.cursor_offset()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    /// Keeps a collapsed local caret as text input; selected rows and hosted fields
    /// retain owner routing.
    pub fn on_indent_block(
        &mut self,
        _: &IndentBlock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_read_only() {
            return;
        }
        if self.handle_contextual_editing_action("tab", window, cx) {
            return;
        }
        if self.uses_raw_text_editing() || self.kind().is_code_block() {
            if self.selected_range.is_empty() {
                self.replace_text_in_range(None, "    ", window, cx);
            } else {
                self.apply_raw_line_operation(
                    gmark_ui::text::line_edit::LineOperation::Indent,
                    window,
                    cx,
                );
            }
            return;
        }
        if self.is_table_cell() {
            cx.emit(BlockEvent::RequestTableTabAdvance);
            return;
        }
        if self.can_adjust_list_nesting() {
            cx.emit(BlockEvent::RequestIndent);
            return;
        }
        if self.kind() == BlockKind::Paragraph || self.kind().is_code_block() {
            self.replace_text_in_range(None, "    ", window, cx);
        }
    }

    /// Uses the same row planner as multi-line Outdent so CRLF and the active selection remain stable.
    pub fn on_outdent_block(
        &mut self,
        _: &OutdentBlock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_read_only() {
            return;
        }
        if self.uses_raw_text_editing() || self.kind().is_code_block() {
            self.apply_raw_line_operation(
                gmark_ui::text::line_edit::LineOperation::Outdent,
                window,
                cx,
            );
            return;
        }
        if self.is_table_cell() {
            cx.emit(BlockEvent::RequestTableCellMoveHorizontal { delta: -1 });
            return;
        }
        if self.can_outdent_list_nesting() {
            cx.emit(BlockEvent::RequestOutdent);
        }
    }

    pub fn on_block_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.math_state_mut().edit_session.is_some()
            || self.math_state_mut().edit_inline_range.is_some()
            || self.kind() == BlockKind::MathBlock
        {
            let modifiers = event.keystroke.modifiers;
            if event.keystroke.key == "enter"
                && (modifiers.platform || modifiers.control)
                && !modifiers.alt
            {
                self.exit_math_edit(window, cx);
                cx.stop_propagation();
                return;
            }
            if event.keystroke.key == "escape" {
                self.exit_math_edit(window, cx);
                cx.stop_propagation();
                return;
            }
        }
        if event.keystroke.key == "escape" {
            if crate::blocks::dismiss_all_transient_block_menus(cx) {
                cx.refresh_windows();
                cx.stop_propagation();
                return;
            }
            if self.cancel_image_selection(cx) {
                cx.stop_propagation();
                return;
            }
        }
        // Press Shift+Enter within a table cell to insert a soft line wrap `<br>`.
        if self.is_table_cell()
            && !self.is_read_only()
            && event.keystroke.key == "enter"
            && event.keystroke.modifiers.shift
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.platform
            && !event.keystroke.modifiers.alt
        {
            self.replace_text_in_range(None, "<br>", window, cx);
            cx.stop_propagation();
            return;
        }
        // Task list items can be quickly checked or unchecked using Ctrl/Cmd+Enter.
        if self.kind().is_task_list_item()
            && !self.is_read_only()
            && event.keystroke.key == "enter"
            && (event.keystroke.modifiers.control || event.keystroke.modifiers.platform)
            && !event.keystroke.modifiers.alt
        {
            cx.emit(BlockEvent::ToggleTaskChecked);
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key != "tab" {
            return;
        }

        let modifiers = event.keystroke.modifiers;
        if modifiers.control || modifiers.platform || modifiers.alt || modifiers.function {
            return;
        }

        if self.is_code_language_focused(window) {
            return;
        }

        if modifiers.shift {
            self.on_outdent_block(&OutdentBlock, window, cx);
        } else {
            self.on_indent_block(&IndentBlock, window, cx);
        }
        cx.stop_propagation();
    }
}
