// @author kongweiguang

use super::*;

const MAX_PASTE_OUTPUT_BYTES: usize = 64 * 1024 * 1024;

/// 用 checked 减加估算替换选区后的粘贴结果，防止异常范围或长度绕过 64 MiB 门禁。
fn checked_paste_output_len(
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
    /// 在触发资源识别、换行拆分或源码事务前拒绝超出上限的粘贴，避免大剪贴板内容
    /// 先复制多份再阻塞 GPUI；弹窗让拒绝原因对用户可见且不会改变当前选择。
    pub(super) fn show_paste_limit_error(&self, window: &mut Window, cx: &mut Context<Self>) {
        let strings = cx.global::<gmark_ui::i18n::I18nManager>().strings().clone();
        let buttons = [strings.info_dialog_ok.as_str()];
        let prompt = window.prompt(
            PromptLevel::Critical,
            &strings.image_paste_failed_title,
            Some("粘贴内容超过 64 MiB 安全限制"),
            &buttons,
            cx,
        );
        cx.spawn(async move |_, _| {
            let _ = prompt.await;
        })
        .detach();
    }

    /// 用 checked 算术估算当前块替换选区后的大小，使粘贴上限同时约束输入和结果。
    pub(super) fn paste_output_exceeds_limit(&self, text: &str) -> bool {
        checked_paste_output_len(self.display_text().len(), &self.selected_range, text.len())
            .is_none_or(|output| output > MAX_PASTE_OUTPUT_BYTES)
    }

    /// 在复制图片进入资源物化前检查原始字节，避免解码和编码阶段放大超限剪贴板。
    pub(super) fn clipboard_image_exceeds_limit(item: &ClipboardItem) -> bool {
        item.entries().iter().any(|entry| {
            matches!(
                entry,
                ClipboardEntry::Image(image) if image.bytes().len() > MAX_PASTE_OUTPUT_BYTES
            )
        })
    }

    /// 先完成原输入法会话并再次校验只读状态，避免普通删除被解释为候选结果。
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

    /// 先完成原输入法会话并再次校验只读状态，避免普通删除被解释为候选结果。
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

    /// 先完成原输入法会话并再次校验只读状态，避免普通删除被解释为候选结果。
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
        if self.math_edit_session.is_some()
            || self.math_edit_inline_range.is_some()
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
        // 表格单元格内 Shift+Enter 插入软换行 `<br>`。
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
        // 任务列表项支持 Ctrl/Cmd+Enter 快捷切换勾选状态。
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

        if self.code_language_focus_handle.is_focused(window) {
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
