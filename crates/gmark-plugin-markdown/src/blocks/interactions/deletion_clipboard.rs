// @author kongweiguang

use super::*;

mod clipboard_snapshot;
pub(crate) mod smart_paste;

pub(crate) use clipboard_snapshot::{
    BoundedPlainTextClipboard, read_bounded_plain_text_clipboard, read_paste_clipboard,
};

impl gpui::EventEmitter<smart_paste::PasteIntent> for Block {}

/// Test the use of GPUI in the app for an isolated clipboard. Ensure that native writing is
/// successful before the calling party can delete the selection, to prevent text from being
/// silently lost when the clipboard is occupied.
///
/// Use `cx.is_test()` instead of `cfg(test)` so that the actual GPUI test window in the independent
/// integration test also uses an isolated clipboard, without touching the host system's clipboard.
pub(crate) fn accept_native_cut_clipboard(cx: &App, text: &str) -> bool {
    if cx.is_test() {
        return true;
    }
    arboard::Clipboard::new()
        .and_then(|mut clipboard| clipboard.set_text(text.to_owned()))
        .is_ok()
}

impl Block {
    /// Treats native clipboard acceptance as a precondition so a failed Cut never loses selected text.
    pub fn on_cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor_selection_range.is_some() {
            cx.propagate();
            return;
        }
        if self.guard_input_command(crate::blocks::BlockInputCommand::Cut, window, cx) {
            return;
        }
        if self.selected_range.is_empty() {
            return;
        }
        let Some(selected_text) = self
            .display_text()
            .get(self.selected_range.clone())
            .map(str::to_owned)
        else {
            cx.stop_propagation();
            return;
        };
        if !accept_native_cut_clipboard(cx, &selected_text) {
            cx.emit(BlockEvent::RequestClipboardFailure);
            cx.stop_propagation();
            return;
        }

        self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
        cx.write_to_clipboard(ClipboardItem::new_string(selected_text));
        self.replace_text_in_range(None, "", window, cx);
        cx.stop_propagation();
    }

    /// The keyboard and menu paste are both read from the snapshot once by the view, and then distributed. The block only validates the input of the gate.
    pub fn on_paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if self.guard_input_command(crate::blocks::BlockInputCommand::Paste, window, cx) {
            return;
        }
        if self.kind().is_separator() && !self.uses_raw_text_editing() {
            return;
        }
        cx.emit(smart_paste::PasteIntent::Smart);
    }

    /// Explicit plain text paste and regular paste share the same view snapshot reading, with only the assignment intention being changed.
    pub fn on_paste_as_plain_text(
        &mut self,
        _: &PasteAsPlainText,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.guard_input_command(
            crate::blocks::BlockInputCommand::PasteAsPlainText,
            window,
            cx,
        ) {
            return;
        }
        if self.kind().is_separator() && !self.uses_raw_text_editing() {
            return;
        }
        cx.emit(smart_paste::PasteIntent::PlainText);
    }

    /// The application has recognized and limited the inline Markdown text, preventing the clipboard from being read again within the block.
    pub(crate) fn apply_pasted_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.is_read_only() || self.has_ime_composition() {
            return;
        }
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        if self.is_table_cell() {
            let flattened = normalized.replace('\n', " ");
            self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
            let range = self.selected_range.clone();
            self.replace_text_in_visible_range(range, &flattened, None, false, cx);
            return;
        }
        if !self.uses_raw_text_editing() && normalized.contains('\n') {
            // The view has processed the normal multi-line block splitting; the existing line wrap semantics are retained within the quotes.
            self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
            let range = self.selected_range.clone();
            self.replace_text_in_visible_range(range, &normalized, None, false, cx);
            return;
        }
        self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
        let range = self.selected_range.clone();
        self.replace_text_in_visible_range(range, &normalized, None, false, cx);
    }

    /// Parse the converted inline Markdown links/pictures into inline segments and replace the current selection.
    pub(crate) fn paste_inline_markdown(&mut self, markdown: &str, cx: &mut Context<Self>) {
        if self.is_read_only() || self.has_ime_composition() {
            return;
        }
        if self.editor_selection_range.is_some() {
            cx.emit(BlockEvent::RequestReplaceCrossBlockSelection {
                text: markdown.to_owned(),
                selected_range_relative: None,
                mark_inserted_text: false,
                undo_kind: UndoCaptureKind::NonCoalescible,
            });
            return;
        }
        if self.is_table_cell() || self.uses_raw_text_editing() {
            self.apply_pasted_text(markdown, cx);
            return;
        }
        let clean_selected = self.selection_clean_range();
        let (leading, tail) = self.record.title.split_at(clean_selected.start);
        let (_, trailing) = tail.split_at(clean_selected.end.saturating_sub(clean_selected.start));
        let mut next_title = leading;
        next_title.append_tree(InlineTextTree::from_markdown(markdown));
        let caret = next_title.visible_text().len();
        next_title.append_tree(trailing);
        self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
        self.apply_title_edit(
            next_title,
            caret,
            crate::blocks::TitleEditOptions::default(),
            cx,
        );
    }

    /// Map block types to the input semantic scenarios of the pure recognition model, with table cells taking precedence over the original pattern.
    pub(crate) fn smart_paste_surface(&self) -> smart_paste::PasteSurface {
        if self.is_table_cell() {
            return smart_paste::PasteSurface::TableCell;
        }
        match self.kind() {
            BlockKind::MathBlock => smart_paste::PasteSurface::Formula,
            BlockKind::CodeBlock { .. } | BlockKind::MermaidBlock => {
                smart_paste::PasteSurface::Code
            }
            _ if self.uses_raw_text_editing() || self.is_source_raw_mode() => {
                smart_paste::PasteSurface::Source
            }
            _ => smart_paste::PasteSurface::Live,
        }
    }
}
