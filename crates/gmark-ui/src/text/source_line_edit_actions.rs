// @author kongweiguang

//! Deletion, newline, clipboard, undo/redo, and line-operation action handlers for [`SourceLine`].

use gpui::{ClipboardItem, Context, Window};

use super::line_edit::LineOperation;
use super::source_line::{SourceLine, SourceLineHostAction};
use crate::actions::{
    Copy, Cut, Delete, DeleteBack, DeleteLine, DuplicateLine, IndentBlock, MoveLineDown,
    MoveLineUp, MoveToDocumentEnd, MoveToDocumentStart, Newline, OutdentBlock, PageDown, PageUp,
    Paste, PasteAsPlainText, Redo, SelectPageDown, SelectPageUp, SelectToDocumentEnd,
    SelectToDocumentStart, Undo, WordDeleteBack, WordDeleteForward,
};
use crate::text_editing::{
    next_grapheme_boundary, next_word_boundary, previous_grapheme_boundary, previous_word_boundary,
};

impl SourceLine {
    pub(super) fn on_page_up(&mut self, _: &PageUp, window: &mut Window, cx: &mut Context<Self>) {
        let _ =
            self.dispatch_host_action(SourceLineHostAction::PageUp { extend: false }, window, cx);
    }

    pub(super) fn on_page_down(
        &mut self,
        _: &PageDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ =
            self.dispatch_host_action(SourceLineHostAction::PageDown { extend: false }, window, cx);
    }

    pub(super) fn on_select_page_up(
        &mut self,
        _: &SelectPageUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ =
            self.dispatch_host_action(SourceLineHostAction::PageUp { extend: true }, window, cx);
    }

    pub(super) fn on_select_page_down(
        &mut self,
        _: &SelectPageDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ =
            self.dispatch_host_action(SourceLineHostAction::PageDown { extend: true }, window, cx);
    }

    pub(super) fn on_doc_start(
        &mut self,
        _: &MoveToDocumentStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.dispatch_host_action(
            SourceLineHostAction::MoveToDocumentStart { extend: false },
            window,
            cx,
        );
    }

    pub(super) fn on_doc_end(
        &mut self,
        _: &MoveToDocumentEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.dispatch_host_action(
            SourceLineHostAction::MoveToDocumentEnd { extend: false },
            window,
            cx,
        );
    }

    pub(super) fn on_select_doc_start(
        &mut self,
        _: &SelectToDocumentStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.dispatch_host_action(
            SourceLineHostAction::MoveToDocumentStart { extend: true },
            window,
            cx,
        );
    }

    pub(super) fn on_select_doc_end(
        &mut self,
        _: &SelectToDocumentEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.dispatch_host_action(
            SourceLineHostAction::MoveToDocumentEnd { extend: true },
            window,
            cx,
        );
    }

    pub(super) fn on_newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only || self.ime.has_active_ime_composition() {
            return;
        }
        if !self.dispatch_host_action(SourceLineHostAction::InsertNewline, window, cx) {
            let range = self.selected_range.clone();
            self.replace_text_in_visible_range(range, "\n", None, true, cx);
        }
    }

    pub(super) fn on_delete_back(
        &mut self,
        _: &DeleteBack,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only || self.ime.has_active_ime_composition() {
            return;
        }
        if self.selected_range.is_empty() && self.cursor_offset() == 0 {
            let _ = self.dispatch_host_action(SourceLineHostAction::BackspaceAtStart, window, cx);
            return;
        }
        let range = if !self.selected_range.is_empty() {
            self.selected_range.clone()
        } else {
            let start = previous_grapheme_boundary(self.text.as_ref(), self.cursor_offset());
            start..self.cursor_offset()
        };
        self.replace_text_in_visible_range(range, "", None, true, cx);
    }

    pub(super) fn on_delete_forward(
        &mut self,
        _: &Delete,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only || self.ime.has_active_ime_composition() {
            return;
        }
        if self.selected_range.is_empty() && self.cursor_offset() >= self.text.len() {
            let _ = self.dispatch_host_action(SourceLineHostAction::DeleteAtEnd, window, cx);
            return;
        }
        let range = if !self.selected_range.is_empty() {
            self.selected_range.clone()
        } else {
            let end = next_grapheme_boundary(self.text.as_ref(), self.cursor_offset());
            self.cursor_offset()..end
        };
        self.replace_text_in_visible_range(range, "", None, true, cx);
    }

    pub(super) fn on_word_delete_back(
        &mut self,
        _: &WordDeleteBack,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only || self.ime.has_active_ime_composition() {
            return;
        }
        let range = if !self.selected_range.is_empty() {
            self.selected_range.clone()
        } else {
            let start = previous_word_boundary(self.text.as_ref(), self.cursor_offset());
            start..self.cursor_offset()
        };
        self.replace_text_in_visible_range(range, "", None, true, cx);
    }

    pub(super) fn on_word_delete_forward(
        &mut self,
        _: &WordDeleteForward,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only || self.ime.has_active_ime_composition() {
            return;
        }
        let range = if !self.selected_range.is_empty() {
            self.selected_range.clone()
        } else {
            let end = next_word_boundary(self.text.as_ref(), self.cursor_offset());
            self.cursor_offset()..end
        };
        self.replace_text_in_visible_range(range, "", None, true, cx);
    }

    pub(super) fn on_copy(&mut self, _: &Copy, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dispatch_host_action(SourceLineHostAction::Copy, window, cx)
            && !self.selected_range.is_empty()
            && let Some(slice) = self.text.as_ref().get(self.selected_range.clone())
        {
            cx.write_to_clipboard(ClipboardItem::new_string(slice.to_owned()));
        }
    }

    pub(super) fn on_cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        if !self.dispatch_host_action(SourceLineHostAction::Cut, window, cx)
            && !self.selected_range.is_empty()
            && let Some(slice) = self.text.as_ref().get(self.selected_range.clone())
        {
            cx.write_to_clipboard(ClipboardItem::new_string(slice.to_owned()));
            let range = self.selected_range.clone();
            self.replace_text_in_visible_range(range, "", None, true, cx);
        }
    }

    pub(super) fn on_paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only || self.ime.has_active_ime_composition() {
            return;
        }
        if !self.dispatch_host_action(SourceLineHostAction::Paste, window, cx)
            && let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
        {
            let range = self.selected_range.clone();
            self.replace_text_in_visible_range(range, &text, None, true, cx);
        }
    }

    pub(super) fn on_paste_plain(
        &mut self,
        _: &PasteAsPlainText,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_paste(&Paste, window, cx);
    }

    pub(super) fn on_undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        if self.ime.has_active_ime_composition() {
            let _ = self.finish_ime_composition(window, cx);
            return;
        }
        let _ = self.dispatch_host_action(SourceLineHostAction::Undo, window, cx);
    }

    pub(super) fn on_redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        if self.ime.has_active_ime_composition() {
            let _ = self.finish_ime_composition(window, cx);
            return;
        }
        let _ = self.dispatch_host_action(SourceLineHostAction::Redo, window, cx);
    }

    fn run_or_delegate_line_op(
        &mut self,
        op: LineOperation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only || self.ime.has_active_ime_composition() {
            return;
        }
        if !self.dispatch_host_action(SourceLineHostAction::LineOperation(op), window, cx) {
            let _ = self.apply_line_operation(op, cx);
        }
    }

    pub(super) fn on_indent(
        &mut self,
        _: &IndentBlock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_or_delegate_line_op(LineOperation::Indent, window, cx);
    }

    pub(super) fn on_outdent(
        &mut self,
        _: &OutdentBlock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_or_delegate_line_op(LineOperation::Outdent, window, cx);
    }

    pub(super) fn on_duplicate_line(
        &mut self,
        _: &DuplicateLine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_or_delegate_line_op(LineOperation::Duplicate, window, cx);
    }

    pub(super) fn on_delete_line(
        &mut self,
        _: &DeleteLine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_or_delegate_line_op(LineOperation::Delete, window, cx);
    }

    pub(super) fn on_move_line_up(
        &mut self,
        _: &MoveLineUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_or_delegate_line_op(LineOperation::MoveUp, window, cx);
    }

    pub(super) fn on_move_line_down(
        &mut self,
        _: &MoveLineDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_or_delegate_line_op(LineOperation::MoveDown, window, cx);
    }
}
