// @author kongweiguang

//! Editing mutations, Undo/Redo, clipboard transfers, and `SourceLine` event/host-action handlers.

use std::ops::Range;

use gmark_document_core::{RecoveryAction, SourceAffinity, SourceSelection};
use gmark_paged_document::{
    MAX_SYSTEM_CLIPBOARD_BYTES, SelectionTransfer, selection_transfer_for_len,
};
use gmark_ui::text::SourceLineEvent;
use gmark_ui::text_editing::clamp_grapheme_boundary;
use gpui::{App, ClipboardItem, Context, Focusable as _, Pixels, ScrollStrategy, Window};

use crate::i18n;

use super::selection::{SourceTextPoint, SourceTextRange, extract_cross_line_edit_replacement};
use super::{SourceSurfaceEvent, SourceSurfaceView};

/// Bounded clipboard result for Source paste; oversized must be reported rather
/// than silently treated as an empty clipboard.
enum BoundedSourceClipboard {
    Empty,
    Text(String),
    Oversized,
}

/// Tests use the isolated GPUI clipboard; production first proves the native
/// clipboard accepted the write before Cut is allowed to delete selected text.
fn accept_native_clipboard_write(cx: &App, text: &str) -> bool {
    if cx.is_test() {
        return true;
    }
    arboard::Clipboard::new()
        .and_then(|mut clipboard| clipboard.set_text(text.to_owned()))
        .is_ok()
}

/// Converts the CRLF characters in the clipboard text, along with any isolated CR characters, into the standard LF format required for documents.
///
/// Shares the same boundary with the Markdown clipboard entry: Simply replacing CRLF will cause
/// isolated CR characters to directly enter the Resident text, resulting in inconsistent line
/// indexing and reanalysis results; LF input remains unallocated.
fn normalize_clipboard_line_endings(text: String) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text
    }
}

#[cfg(target_os = "windows")]
/// Decodes UTF-16LE clipboard text only up to `max_bytes`; an embedded NUL
/// terminates the Win32 string, while overflow returns Err before retention.
fn decode_bounded_utf16(bytes: &[u8], max_bytes: usize) -> Result<Option<String>, ()> {
    let mut text = String::new();
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|chunk| u16::from_le_bytes(*chunk))
        .take_while(|unit| *unit != 0);
    for decoded in char::decode_utf16(units) {
        let character = decoded.unwrap_or(char::REPLACEMENT_CHARACTER);
        if text.len().saturating_add(character.len_utf8()) > max_bytes {
            return Err(());
        }
        text.push(character);
    }
    if text.is_empty() {
        return Ok(None);
    }
    let text = normalize_clipboard_line_endings(text);
    if text.len() > max_bytes {
        return Err(());
    }
    Ok(Some(text))
}

#[cfg(target_os = "windows")]
/// Reads CF_UNICODETEXT from one native clipboard open after checking the
/// declared global size, avoiding the unbounded allocation of a plain GPUI read.
fn read_windows_clipboard_text() -> BoundedSourceClipboard {
    const CF_UNICODETEXT: u32 = 13;
    let Ok(_clipboard) = clipboard_win::Clipboard::new_attempts(3) else {
        return BoundedSourceClipboard::Empty;
    };
    let max_bytes = usize::try_from(MAX_SYSTEM_CLIPBOARD_BYTES).unwrap_or(usize::MAX);
    let max_raw = max_bytes.saturating_mul(2).saturating_add(2);
    let Some(raw_size) = clipboard_win::raw::size(CF_UNICODETEXT).map(|size| size.get()) else {
        return BoundedSourceClipboard::Empty;
    };
    if raw_size > max_raw {
        return BoundedSourceClipboard::Oversized;
    }
    if raw_size == 0 {
        return BoundedSourceClipboard::Empty;
    }
    let mut bytes = vec![0u8; raw_size];
    let Ok(copied) = clipboard_win::raw::get(CF_UNICODETEXT, &mut bytes) else {
        return BoundedSourceClipboard::Empty;
    };
    if copied != raw_size {
        return BoundedSourceClipboard::Empty;
    }
    match decode_bounded_utf16(&bytes, max_bytes) {
        Ok(Some(text)) => BoundedSourceClipboard::Text(text),
        Ok(None) => BoundedSourceClipboard::Empty,
        Err(()) => BoundedSourceClipboard::Oversized,
    }
}

/// Reads bounded plain text via the native path on Windows and the GPUI
/// clipboard in tests/non-Windows, keeping paste allocation bounded everywhere.
fn read_bounded_clipboard_text(cx: &App) -> BoundedSourceClipboard {
    #[cfg(target_os = "windows")]
    {
        if !cx.is_test() {
            return read_windows_clipboard_text();
        }
    }
    let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
        return BoundedSourceClipboard::Empty;
    };
    let max_bytes = usize::try_from(MAX_SYSTEM_CLIPBOARD_BYTES).unwrap_or(usize::MAX);
    if text.len() > max_bytes {
        BoundedSourceClipboard::Oversized
    } else if text.is_empty() {
        BoundedSourceClipboard::Empty
    } else {
        BoundedSourceClipboard::Text(text)
    }
}

impl SourceSurfaceView {
    /// Commits a byte-range replacement on the shared document with read-only & reload guards.
    pub fn replace_document_range(
        &mut self,
        range: Range<u64>,
        replacement: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.explicit_read_only || self.encoding_read_only_locked {
            self.error = Some(i18n::read_only_edit_error(cx));
            cx.notify();
            return false;
        }
        if self.reloading {
            return false;
        }
        let base_revision = self.document.revision();
        let doc_len = self.document.len();
        let clamped_start = range.start.min(doc_len);
        let clamped_end = range.end.min(doc_len);
        let start_line_u64 = self.document.line_for_offset(clamped_start).unwrap_or(0);
        let end_line_u64 = self
            .document
            .line_for_offset(clamped_end)
            .unwrap_or(start_line_u64);
        let start_line = start_line_u64 as usize;
        let end_line = end_line_u64 as usize;
        let edit_starts_at_col0 = self
            .document
            .line_range(start_line_u64)
            .is_some_and(|r| r.start == clamped_start);
        let edit_ends_at_col0 = self
            .document
            .line_range(end_line_u64)
            .is_some_and(|r| r.start == clamped_end);
        let start_vis = self.fold_projection.visible_line_for_real(start_line);
        let old_end_vis = self
            .fold_projection
            .visible_line_for_real(end_line)
            .saturating_add(1)
            .min(self.fold_projection.visible_line_count());

        let (revision_after, selection_after) =
            match self.document.replace_range(range.clone(), replacement) {
                Ok(result) => result,
                Err(error) => {
                    self.error = Some(error.to_string().into());
                    cx.notify();
                    return false;
                }
            };

        let inserted_lines = replacement.bytes().filter(|b| *b == b'\n').count();
        self.typing_group = None;
        self.preferred_visual_x = None;
        self.last_observed_revision = revision_after.0;
        self.fold_projection
            .apply_source_edit(range.clone(), start_line, end_line, replacement);
        self.scrollbars.wrapped_dirty.record_splice(
            start_vis,
            old_end_vis,
            start_vis.saturating_add(inserted_lines).saturating_add(1),
        );
        super::sticky::shift_scope_headers_for_edit(
            &mut self.scope_headers,
            start_line,
            end_line,
            edit_starts_at_col0,
            edit_ends_at_col0,
            replacement,
        );
        self.enqueue_recovery_edit(base_revision, range, replacement, Some(selection_after), cx);
        self.after_local_mutation(selection_after, Some(start_line), cx);
        true
    }

    /// Executes Undo on the shared document and refreshes mounted rows and highlights.
    pub fn perform_undo(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_read_only() {
            return false;
        }
        self.typing_group = None;
        self.preferred_visual_x = None;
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
            self.mark_wrapped_full_remeasure_and_invalidate_scopes();
            self.enqueue_recovery_action(RecoveryAction::Undo, Some(selection), cx);
            self.after_local_mutation(selection, None, cx);
        }
        changed
    }

    /// Executes Redo on the shared document and refreshes mounted rows and highlights.
    pub fn perform_redo(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_read_only() {
            return false;
        }
        self.typing_group = None;
        self.preferred_visual_x = None;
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
            self.mark_wrapped_full_remeasure_and_invalidate_scopes();
            self.enqueue_recovery_action(RecoveryAction::Redo, Some(selection), cx);
            self.after_local_mutation(selection, None, cx);
        }
        changed
    }

    /// Selects the entire document across all logical lines and projects onto visible rows.
    pub fn select_all_document(&mut self, cx: &mut Context<Self>) {
        self.finish_pointer_drag(cx);
        let len = self.document.len();
        let line_count = self.line_count().max(1);
        let last_line = line_count.saturating_sub(1);
        let last_col = self
            .ensure_row_window(last_line)
            .map(|w| w.text.len())
            .unwrap_or(0);
        let selection = SourceSelection::from_range(0..len, false);
        let _ = self.document.set_selection(selection);
        self.active_line = last_line;
        self.selection_anchor_line = Some(0);
        self.selected_lines = Some(0..line_count);
        self.cross_line_selection = (len > 0).then_some(SourceTextRange::new(
            SourceTextPoint::new(0, 0),
            SourceTextPoint::new(last_line, last_col),
        ));
        self.sync_projected_selections(cx);
        cx.emit(SourceSurfaceEvent::SelectionChanged(selection));
        cx.notify();
    }

    /// Copies the active document selection to the clipboard via bounded chunked reads.
    pub fn copy_selection(&mut self, cx: &mut Context<Self>) {
        let _ = self.copy_selection_inner(cx);
    }

    /// Writes the active selection to the clipboard, returning `true` only when writing succeeded.
    ///
    /// Preserves `self.error` when the selection exceeds clipboard limits or fails to read so
    /// [`Self::cut_selection`] never silently deletes uncopied text.
    fn copy_selection_inner(&mut self, cx: &mut Context<Self>) -> bool {
        let range = self.document.selection().range();
        if range.is_empty() {
            return false;
        }
        let byte_len = range.end.saturating_sub(range.start);
        if selection_transfer_for_len(byte_len) == SelectionTransfer::ExportFile {
            self.error = Some(i18n::selection_clipboard_limit_error(cx));
            cx.notify();
            return false;
        }
        if let Some(text) = self.read_bounded_selection_text(range, MAX_SYSTEM_CLIPBOARD_BYTES) {
            if !accept_native_clipboard_write(cx, &text) {
                self.error = Some(i18n::clipboard_copy_failed_error(cx));
                cx.notify();
                return false;
            }
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.error = None;
            cx.notify();
            return true;
        }
        false
    }

    /// Cuts the active selection to the clipboard and deletes it only if copying succeeded.
    pub fn cut_selection(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        let range = self.document.selection().range();
        if range.is_empty() {
            return;
        }
        if self.copy_selection_inner(cx) {
            let _ = self.replace_document_range(range, "", cx);
        }
    }

    /// Defers paste behind an active native IME composition, then commits once
    /// the terminal event arrives, sharing the same bounded snapshot path.
    pub fn paste_from_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        if self.has_active_ime_composition(cx) {
            if matches!(window.finish_ime_composition(), Ok(true)) {
                self.pending_paste_after_ime = true;
            }
            cx.notify();
            return;
        }
        self.paste_from_clipboard_now(cx);
    }

    /// Applies the bounded clipboard text to the active selection only after
    /// the caller confirmed no IME composition owns the target.
    fn paste_from_clipboard_now(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        match read_bounded_clipboard_text(cx) {
            BoundedSourceClipboard::Text(text) => {
                let text = normalize_clipboard_line_endings(text);
                let range = self.document.selection().range();
                let _ = self.replace_document_range(range, &text, cx);
            }
            BoundedSourceClipboard::Oversized => {
                self.error = Some(i18n::clipboard_paste_limit_error(cx));
                cx.notify();
            }
            BoundedSourceClipboard::Empty => {}
        }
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
        let last_line = lines
            .end
            .saturating_sub(1)
            .min(self.line_count().saturating_sub(1));
        let start_line = lines.start.min(last_line);
        let start = self
            .document
            .line_range(start_line as u64)
            .map(|r| r.start)
            .unwrap_or(0);
        let end = self
            .document
            .line_range(last_line as u64)
            .map(|r| r.end)
            .unwrap_or(start);
        let last_col = self
            .ensure_row_window(last_line)
            .map(|w| w.text.len())
            .unwrap_or(0);
        let selection = SourceSelection::from_range(start..end, reversed);
        let _ = self.document.set_selection(selection);
        self.active_line = if reversed { start_line } else { last_line };
        self.selection_anchor_line = Some(if reversed { last_line } else { start_line });
        self.selected_lines = Some(start_line..last_line.saturating_add(1));
        let range = if reversed {
            SourceTextRange::new(
                SourceTextPoint::new(last_line, last_col),
                SourceTextPoint::new(start_line, 0),
            )
        } else {
            SourceTextRange::new(
                SourceTextPoint::new(start_line, 0),
                SourceTextPoint::new(last_line, last_col),
            )
        };
        self.cross_line_selection = (!range.is_empty()).then_some(range);
        self.sync_projected_selections(cx);
        cx.emit(SourceSurfaceEvent::SelectionChanged(selection));
        cx.notify();
    }

    /// Focuses and moves caret onto logical `line` at grapheme-aligned byte `local_offset`.
    pub fn focus_line_at(
        &mut self,
        line: usize,
        local_offset: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_line_at_with_preferred_x(line, local_offset, None, window, cx);
    }

    /// Focuses logical `line` at `local_offset` while optionally preserving vertical navigation `preferred_x`.
    pub(super) fn focus_line_at_with_preferred_x(
        &mut self,
        line: usize,
        local_offset: usize,
        preferred_x: Option<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_pointer_drag(cx);
        self.typing_group = None;
        self.preferred_visual_x = preferred_x;
        let clamped_line = line.min(self.line_count().saturating_sub(1));
        self.fold_projection.ensure_line_visible(clamped_line);
        self.clear_cross_line_selection(Some(clamped_line), cx);
        self.active_line = clamped_line;
        self.selection_anchor_line = Some(clamped_line);
        self.selected_lines = Some(clamped_line..clamped_line.saturating_add(1));
        let mut clamped_local = local_offset;
        if let Some(row_win) = self.ensure_row_window(clamped_line) {
            clamped_local = clamp_grapheme_boundary(row_win.text.as_ref(), local_offset, false);
            let doc_offset = row_win
                .content_range
                .start
                .saturating_add(clamped_local as u64);
            let sel = SourceSelection::collapsed(doc_offset, SourceAffinity::After);
            let _ = self.document.set_selection(sel);
        }
        self.scroll_to_real_line(clamped_line, ScrollStrategy::Center);
        self.ensure_horizontal_column_visible(
            clamped_line,
            self.source_window_start
                .saturating_add(clamped_local as u64),
            cx,
        );
        if let Some(entity) = self.ensure_row_line(clamped_line, cx) {
            self.suppress_line_edit_sync = true;
            entity.update(cx, |source_line, cx| {
                source_line.move_to_with_preferred_x(clamped_local, preferred_x, cx);
                let handle = source_line.focus_handle(cx);
                window.focus(&handle, cx);
            });
            self.suppress_line_edit_sync = false;
        }
        self.sync_projected_selections(cx);
        cx.notify();
    }

    /// Focuses the active `SourceLine` for the current `self.document.selection()` WITHOUT
    /// collapsing the selection range.
    ///
    /// Designed for programmatic insertions (such as Typst snippets with selected placeholders)
    /// where the active `SourceLine` must receive keyboard/IME focus immediately while keeping
    /// its single-line or cross-line selection intact so typing replaces the placeholder.
    pub fn focus_active_selection_line_preserving_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_pointer_drag(cx);
        self.typing_group = None;
        self.preferred_visual_x = None;

        let selection = self.document.selection();
        let anchor = self.point_for_doc_offset(selection.anchor.byte_offset);
        let focus = self.point_for_doc_offset(selection.head.byte_offset);
        let text_range = SourceTextRange::new(anchor, focus);
        let (start_pt, end_pt) = text_range.ordered();
        let active_line = focus.line.min(self.line_count().saturating_sub(1));

        self.fold_projection.ensure_line_visible(active_line);
        if text_range.is_multi_line() {
            self.cross_line_selection = (!text_range.is_empty()).then_some(text_range);
        } else {
            self.clear_cross_line_selection(Some(active_line), cx);
        }

        self.active_line = active_line;
        self.selection_anchor_line = Some(anchor.line);
        self.selected_lines = Some(text_range.line_span());

        self.scroll_to_real_line(active_line, ScrollStrategy::Center);
        self.ensure_horizontal_column_visible(
            active_line,
            self.source_window_start
                .saturating_add(focus.byte_col as u64),
            cx,
        );

        if let Some(entity) = self.ensure_row_line(active_line, cx) {
            self.suppress_line_edit_sync = true;
            entity.update(cx, |source_line, cx| {
                if text_range.is_multi_line() {
                    source_line.move_to_with_preferred_x(focus.byte_col, None, cx);
                } else {
                    source_line.set_selection(
                        start_pt.byte_col..end_pt.byte_col,
                        text_range.is_reversed(),
                        cx,
                    );
                }
                let handle = source_line.focus_handle(cx);
                window.focus(&handle, cx);
            });
            self.suppress_line_edit_sync = false;
        }

        self.sync_projected_selections(cx);
        cx.emit(SourceSurfaceEvent::SelectionChanged(selection));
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
                let line_entity = self.row_lines.get(&line).cloned();
                let base_revision = line_entity.as_ref().and_then(|entity| {
                    entity
                        .read(cx)
                        .layout_identity()
                        .map(|identity| identity.document_revision)
                });
                let base_matches = base_revision == Some(self.document.revision())
                    && self.row_window_matches_document(line, &row_win);
                if !base_matches {
                    // The line has been overwritten or changed by the brother view. Therefore, the
                    // diff calculated based on the old line window will be rejected. The IME
                    // combination will be aborted, and the line entities will be re-synchronized
                    // with the current authoritative text. Any changes made by the brother will not
                    // be overwritten.
                    if let Some(entity) = line_entity {
                        entity.update(cx, |source_line, cx| source_line.reject_ime_conflict(cx));
                    }
                    self.invalidate_row_cache();
                    let _ = self.ensure_row_line(line, cx);
                    self.error =
                        Some("source row changed in another view; stale edit rejected".into());
                    cx.notify();
                    return;
                }
                if self.has_cross_line_selection() {
                    let doc_range = self.document.selection().range();
                    let projected = self
                        .cross_line_selection
                        .and_then(|r| r.projected_range_for_line(line, row_win.text.len()))
                        .unwrap_or(0..0);
                    let replacement =
                        extract_cross_line_edit_replacement(row_win.text.as_ref(), projected, text);
                    let _ = self.replace_document_range(doc_range, &replacement, cx);
                    return;
                }
                let content_range = row_win.content_range.clone();
                let Some((local_range, inserted)) = super::typing_and_vertical::minimal_line_diff(
                    row_win.text.as_ref(),
                    text.as_str(),
                ) else {
                    return;
                };
                let doc_range = content_range.start.saturating_add(local_range.start as u64)
                    ..content_range.start.saturating_add(local_range.end as u64);
                let from_ime = self
                    .row_lines
                    .get(&line)
                    .is_some_and(|entity| entity.read(cx).last_edit_from_ime());
                let committed = if from_ime {
                    self.replace_document_range(doc_range, inserted, cx)
                } else {
                    self.replace_document_range_typing(doc_range, inserted, cx)
                };
                if committed {
                    let caret = content_range
                        .start
                        .saturating_add(selection.end as u64)
                        .min(self.document.len());
                    let target_sel = SourceSelection::collapsed(caret, SourceAffinity::After);
                    if self.document.selection() != target_sel {
                        let _ = self.document.set_selection(target_sel);
                    }
                    self.active_line = line;
                }
            }
            SourceLineEvent::SelectionChanged { range, reversed } => {
                if self.is_pointer_drag_active() {
                    return;
                }
                self.typing_group = None;
                self.preferred_visual_x = None;
                self.pending_shift_anchor = Some(self.current_selection_anchor_point());
                self.clear_cross_line_selection(Some(line), cx);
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
                    let head_local = if *reversed { range.start } else { range.end };
                    self.ensure_horizontal_column_visible(
                        line,
                        self.source_window_start.saturating_add(head_local as u64),
                        cx,
                    );
                    cx.emit(SourceSurfaceEvent::SelectionChanged(sel));
                }
                cx.notify();
            }
            SourceLineEvent::ImeCompositionEnded { .. } => {
                self.typing_group = None;
                if self.pending_paste_after_ime
                    && !self.is_read_only()
                    && !self.has_active_ime_composition(cx)
                {
                    self.pending_paste_after_ime = false;
                    self.paste_from_clipboard_now(cx);
                }
                cx.notify();
            }
            SourceLineEvent::ImeCompositionFinishFailed => {
                cx.notify();
            }
        }
    }

    pub(super) fn after_local_mutation(
        &mut self,
        selection: SourceSelection,
        dirty_start_line: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        self.finish_pointer_drag(cx);
        self.cross_line_selection = None;
        self.error = None;
        self.fold_projection.set_real_line_count(self.line_count());
        match dirty_start_line {
            Some(line) => self.invalidate_row_cache_from_line(line),
            None => self.invalidate_row_cache(),
        }
        let caret = self.point_for_doc_offset(selection.head.byte_offset);
        self.active_line = caret.line;
        self.selection_anchor_line = Some(caret.line);
        self.selected_lines = Some(caret.line..caret.line.saturating_add(1));
        let mounted: Vec<usize> = self.row_lines.keys().copied().collect();
        for row_idx in mounted {
            if row_idx < self.line_count() {
                let _ = self.ensure_row_line(row_idx, cx);
            }
        }
        if let Some(entity) = self.row_lines.get(&caret.line).cloned() {
            self.suppress_line_edit_sync = true;
            entity.update(cx, |source_line, cx| {
                source_line.move_to_with_preferred_x(caret.byte_col, None, cx);
            });
            self.suppress_line_edit_sync = false;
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
