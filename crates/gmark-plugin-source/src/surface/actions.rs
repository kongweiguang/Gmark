// @author kongweiguang

//! Editing mutations, Undo/Redo, clipboard transfers, and `SourceLine` event/host-action handlers.

use std::ops::Range;

use gmark_document_core::{RecoveryAction, SourceAffinity, SourceSelection};
use gmark_paged_document::{
    MAX_SYSTEM_CLIPBOARD_BYTES, SelectionTransfer, selection_transfer_for_len,
};
use gmark_ui::text::{LineOperation, SourceLineEvent, SourceLineHostAction, plan_line_operation};
use gpui::{ClipboardItem, Context, Focusable as _, ScrollStrategy, Window};

use super::{SourceSurfaceEvent, SourceSurfaceView};

impl SourceSurfaceView {
    /// Commits a byte-range replacement on the shared document with read-only & reload guards.
    pub fn replace_document_range(
        &mut self,
        range: Range<u64>,
        replacement: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.encoding_read_only_locked {
            self.error =
                Some("Non-UTF-8 file is read-only. Convert to UTF-8 before editing.".into());
            cx.notify();
            return false;
        }
        if self.reloading {
            return false;
        }
        let base_revision = self.document.revision();
        let start_line = self
            .document
            .line_for_offset(range.start.min(self.document.len()))
            .unwrap_or(0) as usize;
        let end_line = self
            .document
            .line_for_offset(range.end.min(self.document.len()))
            .unwrap_or(start_line as u64) as usize;

        let (revision_after, selection_after) =
            match self.document.replace_range(range.clone(), replacement) {
                Ok(result) => result,
                Err(error) => {
                    self.error = Some(error.to_string().into());
                    cx.notify();
                    return false;
                }
            };

        self.last_observed_revision = revision_after.0;
        self.fold_projection
            .apply_source_edit(range.clone(), start_line, end_line, replacement);
        self.enqueue_recovery_edit(base_revision, range, replacement, Some(selection_after));
        self.after_local_mutation(selection_after, cx);
        true
    }

    /// Executes Undo on the shared document and refreshes mounted rows and highlights.
    pub fn perform_undo(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_read_only() {
            return false;
        }
        let changed = match self.document.undo() {
            Ok(changed) => changed,
            Err(error) => {
                self.error = Some(error.to_string().into());
                cx.notify();
                return false;
            }
        };
        if changed {
            let selection = self.document.selection();
            self.last_observed_revision = self.document.revision();
            self.enqueue_recovery_action(RecoveryAction::Undo, Some(selection));
            self.after_local_mutation(selection, cx);
        }
        changed
    }

    /// Executes Redo on the shared document and refreshes mounted rows and highlights.
    pub fn perform_redo(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_read_only() {
            return false;
        }
        let changed = match self.document.redo() {
            Ok(changed) => changed,
            Err(error) => {
                self.error = Some(error.to_string().into());
                cx.notify();
                return false;
            }
        };
        if changed {
            let selection = self.document.selection();
            self.last_observed_revision = self.document.revision();
            self.enqueue_recovery_action(RecoveryAction::Redo, Some(selection));
            self.after_local_mutation(selection, cx);
        }
        changed
    }

    /// Selects the entire document across all logical lines.
    pub fn select_all_document(&mut self, cx: &mut Context<Self>) {
        let len = self.document.len();
        let line_count = self.line_count();
        let selection = SourceSelection::from_range(0..len, false);
        let _ = self.document.set_selection(selection);
        self.selection_anchor_line = Some(0);
        self.selected_lines = Some(0..line_count);
        self.sync_projected_selections(cx);
        cx.emit(SourceSurfaceEvent::SelectionChanged(selection));
        cx.notify();
    }

    /// Copies the active document selection to the clipboard when within clipboard size limits.
    pub fn copy_selection(&mut self, cx: &mut Context<Self>) {
        let range = self.document.selection().range();
        if range.is_empty() {
            return;
        }
        let byte_len = range.end.saturating_sub(range.start);
        if selection_transfer_for_len(byte_len) == SelectionTransfer::ExportFile {
            self.error = Some("Selection exceeds clipboard limit.".into());
            cx.notify();
            return;
        }
        if let Ok(bytes) = self.document.read_range(range) {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.error = None;
            cx.notify();
        }
    }

    /// Cuts the active selection to the clipboard and deletes it from the shared document.
    pub fn cut_selection(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        let range = self.document.selection().range();
        if range.is_empty() {
            return;
        }
        self.copy_selection(cx);
        let _ = self.replace_document_range(range, "", cx);
    }

    /// Pastes clipboard text into the active selection with oversized-payload protection.
    pub fn paste_from_clipboard(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        if u64::try_from(text.len()).map_or(true, |bytes| bytes > MAX_SYSTEM_CLIPBOARD_BYTES) {
            self.error = Some("Clipboard payload exceeds safe paste limit.".into());
            cx.notify();
            return;
        }
        let range = self.document.selection().range();
        let _ = self.replace_document_range(range, &text, cx);
    }

    /// Selects logical line range and projects highlights onto mounted `SourceLine` views.
    pub fn select_line_range(
        &mut self,
        lines: Range<usize>,
        reversed: bool,
        cx: &mut Context<Self>,
    ) {
        if lines.is_empty() {
            return;
        }
        let start = self
            .document
            .line_range(lines.start as u64)
            .map(|r| r.start)
            .unwrap_or(0);
        let end = lines
            .end
            .checked_sub(1)
            .and_then(|last| self.document.line_range(last as u64))
            .map(|r| r.end)
            .unwrap_or(start);
        let selection = SourceSelection::from_range(start..end, reversed);
        let _ = self.document.set_selection(selection);
        self.active_line = if reversed {
            lines.start
        } else {
            lines.end.saturating_sub(1)
        };
        self.selection_anchor_line = Some(if reversed {
            lines.end.saturating_sub(1)
        } else {
            lines.start
        });
        self.selected_lines = Some(lines);
        self.sync_projected_selections(cx);
        cx.emit(SourceSurfaceEvent::SelectionChanged(selection));
        cx.notify();
    }

    /// Focuses and moves caret onto logical `line` at byte `local_offset`.
    pub fn focus_line_at(
        &mut self,
        line: usize,
        local_offset: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clamped_line = line.min(self.line_count().saturating_sub(1));
        self.fold_projection.ensure_line_visible(clamped_line);
        self.active_line = clamped_line;
        self.selection_anchor_line = Some(clamped_line);
        self.selected_lines = Some(clamped_line..clamped_line.saturating_add(1));
        if let Some(row_win) = self.ensure_row_window(clamped_line) {
            let clamped_local = local_offset.min(row_win.text.len());
            let doc_offset = row_win
                .content_range
                .start
                .saturating_add(clamped_local as u64);
            let sel = SourceSelection::collapsed(doc_offset, SourceAffinity::After);
            let _ = self.document.set_selection(sel);
        }
        self.scroll_to_real_line(clamped_line, ScrollStrategy::Center);
        if let Some(entity) = self.ensure_row_line(clamped_line, cx) {
            entity.update(cx, |source_line, cx| {
                source_line.move_to_with_preferred_x(local_offset, None, cx);
                let handle = source_line.focus_handle(cx);
                window.focus(&handle, cx);
            });
        }
        self.sync_projected_selections(cx);
        cx.notify();
    }

    pub(super) fn handle_line_event(
        &mut self,
        line: usize,
        event: &SourceLineEvent,
        cx: &mut Context<Self>,
    ) {
        if self.suppress_line_edit_sync {
            return;
        }
        match event {
            SourceLineEvent::Edited {
                text, selection, ..
            } => {
                let Some(row_win) = self.ensure_row_window(line) else {
                    return;
                };
                if row_win.text.as_ref() == text.as_str() {
                    return;
                }
                let content_range = row_win.content_range.clone();
                if self.replace_document_range(content_range.clone(), text, cx) {
                    let caret = content_range
                        .start
                        .saturating_add(selection.end as u64)
                        .min(self.document.len());
                    let _ = self
                        .document
                        .set_selection(SourceSelection::collapsed(caret, SourceAffinity::After));
                    self.active_line = line;
                }
            }
            SourceLineEvent::SelectionChanged { range, reversed } => {
                self.active_line = line;
                self.selection_anchor_line = Some(line);
                self.selected_lines = Some(line..line.saturating_add(1));
                if let Some(row_win) = self.ensure_row_window(line) {
                    let start = row_win
                        .content_range
                        .start
                        .saturating_add(range.start as u64);
                    let end = row_win.content_range.start.saturating_add(range.end as u64);
                    let sel = SourceSelection::from_range(start..end, *reversed);
                    let _ = self.document.set_selection(sel);
                    cx.emit(SourceSurfaceEvent::SelectionChanged(sel));
                }
                cx.notify();
            }
            SourceLineEvent::ImeCompositionEnded { .. }
            | SourceLineEvent::ImeCompositionFinishFailed => {
                cx.notify();
            }
        }
    }

    pub(super) fn handle_line_host_action(
        &mut self,
        line: usize,
        action: SourceLineHostAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            SourceLineHostAction::MoveUp { .. } => {
                if let Some(prev) = line.checked_sub(1) {
                    self.focus_line_at(prev, 0, window, cx);
                }
            }
            SourceLineHostAction::MoveDown { .. } => {
                let next = line.saturating_add(1);
                if next < self.line_count() {
                    self.focus_line_at(next, 0, window, cx);
                }
            }
            SourceLineHostAction::MoveLeftBoundary { .. } => {
                if let Some(prev) = line.checked_sub(1) {
                    let end = self
                        .ensure_row_window(prev)
                        .map(|w| w.text.len())
                        .unwrap_or(0);
                    self.focus_line_at(prev, end, window, cx);
                }
            }
            SourceLineHostAction::MoveRightBoundary { .. } => {
                let next = line.saturating_add(1);
                if next < self.line_count() {
                    self.focus_line_at(next, 0, window, cx);
                }
            }
            SourceLineHostAction::PageUp { .. } => {
                self.focus_line_at(line.saturating_sub(24), 0, window, cx);
            }
            SourceLineHostAction::PageDown { .. } => {
                self.focus_line_at(line.saturating_add(24), 0, window, cx);
            }
            SourceLineHostAction::MoveToDocumentStart { .. } => {
                self.focus_line_at(0, 0, window, cx);
            }
            SourceLineHostAction::MoveToDocumentEnd { .. } => {
                let last = self.line_count().saturating_sub(1);
                let end = self
                    .ensure_row_window(last)
                    .map(|w| w.text.len())
                    .unwrap_or(0);
                self.focus_line_at(last, end, window, cx);
            }
            SourceLineHostAction::InsertNewline => {
                let range = self.document.selection().range();
                if self.replace_document_range(range, "\n", cx) {
                    self.focus_line_at(line.saturating_add(1), 0, window, cx);
                }
            }
            SourceLineHostAction::BackspaceAtStart => {
                if let Some(prev) = line.checked_sub(1)
                    && let Some(prev_win) = self.ensure_row_window(prev)
                    && prev_win.content_range.end < prev_win.replace_range.end
                {
                    let prev_len = prev_win.text.len();
                    let range = prev_win.content_range.end..prev_win.replace_range.end;
                    if self.replace_document_range(range, "", cx) {
                        self.focus_line_at(prev, prev_len, window, cx);
                    }
                }
            }
            SourceLineHostAction::DeleteAtEnd => {
                if let Some(cur_win) = self.ensure_row_window(line)
                    && cur_win.content_range.end < cur_win.replace_range.end
                {
                    let cur_len = cur_win.text.len();
                    let range = cur_win.content_range.end..cur_win.replace_range.end;
                    if self.replace_document_range(range, "", cx) {
                        self.focus_line_at(line, cur_len, window, cx);
                    }
                }
            }
            SourceLineHostAction::Copy => self.copy_selection(cx),
            SourceLineHostAction::Cut => self.cut_selection(cx),
            SourceLineHostAction::Paste => self.paste_from_clipboard(cx),
            SourceLineHostAction::Undo => {
                self.perform_undo(cx);
            }
            SourceLineHostAction::Redo => {
                self.perform_redo(cx);
            }
            SourceLineHostAction::SelectAll => self.select_all_document(cx),
            SourceLineHostAction::LineOperation(op) => {
                self.apply_line_operation_on_row(line, op, cx);
            }
        }
    }

    fn apply_line_operation_on_row(
        &mut self,
        line: usize,
        op: LineOperation,
        cx: &mut Context<Self>,
    ) {
        let Some(row_win) = self.ensure_row_window(line) else {
            return;
        };
        let sel = self
            .row_lines
            .get(&line)
            .map(|e| e.read(cx).selected_range())
            .unwrap_or(0..0);
        let Some(edit) = plan_line_operation(row_win.text.as_ref(), sel, false, op) else {
            return;
        };
        let doc_start = row_win
            .content_range
            .start
            .saturating_add(edit.range.start as u64);
        let doc_end = row_win
            .content_range
            .start
            .saturating_add(edit.range.end as u64);
        let _ = self.replace_document_range(doc_start..doc_end, &edit.replacement, cx);
    }

    pub(super) fn after_local_mutation(
        &mut self,
        selection: SourceSelection,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        self.fold_projection.set_real_line_count(self.line_count());
        self.invalidate_row_cache();
        if let Some(line) = self
            .document
            .line_for_offset(selection.head.byte_offset.min(self.document.len()))
        {
            let line_idx = line.min(usize::MAX as u64) as usize;
            self.active_line = line_idx;
            self.selection_anchor_line = Some(line_idx);
            self.selected_lines = Some(line_idx..line_idx.saturating_add(1));
        }
        let mounted: Vec<usize> = self.row_lines.keys().copied().collect();
        for row_idx in mounted {
            if row_idx < self.line_count() {
                let _ = self.ensure_row_line(row_idx, cx);
            }
        }
        self.sync_projected_selections(cx);
        if self.search_visible {
            let query = self.search_input.read(cx).text().to_owned();
            if !query.is_empty() {
                self.run_search_for_query(query, cx);
            }
        }
        cx.emit(SourceSurfaceEvent::ContentChanged {
            revision: self.document.revision(),
            dirty: self.document.is_dirty(),
        });
        cx.notify();
    }
}
