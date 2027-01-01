// @author kongweiguang

use super::*;

impl Block {
    /// Source is assigned to the input target; table cells are captured from authoritative source code and undone, to avoid any irregularities in row operations that are not related to Markdown.
    pub fn apply_raw_line_operation(
        &mut self,
        operation: gmark_ui::text::line_edit::LineOperation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_code_language_focused(window) {
            cx.stop_propagation();
            return true;
        }
        if self.is_read_only() {
            return self.uses_raw_text_editing()
                || self.kind().is_code_block()
                || self.is_table_cell();
        }
        if !self.uses_raw_text_editing() && !self.kind().is_code_block() && !self.is_table_cell() {
            return false;
        }
        if self.has_ime_composition() {
            return false;
        }

        let text = self.display_text().to_owned();
        let Some(mut edit) = gmark_ui::text::line_edit::plan_line_operation(
            &text,
            self.selected_range.clone(),
            self.selection_reversed,
            operation,
        ) else {
            cx.stop_propagation();
            return true;
        };
        if self.is_table_cell() {
            // The GFM table cell is saved in a logical row; when concatenating text, it maintains immediate display while keeping the undo results consistent.
            edit.replacement = edit.replacement.replace('\n', " ");
        }
        if text.get(edit.range.clone()) == Some(edit.replacement.as_str())
            && edit.selection == self.selected_range
        {
            cx.stop_propagation();
            return true;
        }
        let Some(selection_start) = edit.selection.start.checked_sub(edit.range.start) else {
            cx.stop_propagation();
            return true;
        };
        let Some(selection_end) = edit.selection.end.checked_sub(edit.range.start) else {
            cx.stop_propagation();
            return true;
        };
        if selection_end > edit.replacement.len()
            || !edit.replacement.is_char_boundary(selection_start)
            || !edit.replacement.is_char_boundary(selection_end)
        {
            cx.stop_propagation();
            return true;
        }

        let selected_relative = selection_start..selection_end;
        if self.is_table_cell() {
            cx.emit(crate::blocks::BlockEvent::PrepareUndoFromSourceSnapshot {
                kind: UndoCaptureKind::NonCoalescible,
                markdown_selection: self
                    .current_range_to_markdown_range(self.selected_range.clone()),
                reversed: self.selection_reversed,
            });
        } else {
            self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
        }
        self.replace_text_in_visible_range_with_direction(
            edit.range,
            &edit.replacement,
            Some(selected_relative),
            false,
            Some(edit.reversed),
            cx,
        );
        cx.stop_propagation();
        true
    }
}
