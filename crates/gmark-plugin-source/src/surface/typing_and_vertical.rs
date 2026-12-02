// @author kongweiguang

//! Typing-transaction Undo coalescing, IME composition queries, and vertical `preferred_visual_x`
//! navigation helpers for [`SourceSurfaceView`].

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gmark_document_core::{
    DocumentRevision, SourceAffinity, SourceEdit, SourceSelection, Transaction, TypingGroupId,
};
use gmark_ui::text_editing::clamp_grapheme_boundary;
use gpui::{Context, Pixels, Window, px};

use crate::i18n;

use super::SourceSurfaceView;

const TYPING_COALESCE_WINDOW: Duration = Duration::from_millis(600);

impl SourceSurfaceView {
    /// Restores focus and caret to the active document selection line (e.g. after Undo/Redo).
    pub fn focus_active_selection_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let caret = self.point_for_doc_offset(self.document.selection().head.byte_offset);
        self.focus_line_at(caret.line, caret.byte_col, window, cx);
    }

    /// Commits a minimal single-character typing edit via `ApplyTypingTransaction` (600ms coalescing),
    /// falling back to an ordinary transaction for multi-char pastes, IME commits, newlines, or deletions.
    pub fn replace_document_range_typing(
        &mut self,
        range: Range<u64>,
        replacement: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let is_single_char_insert = range.is_empty()
            && !replacement.is_empty()
            && !replacement.contains('\n')
            && !replacement.contains('\r')
            && replacement.chars().count() == 1;
        if !is_single_char_insert {
            return self.replace_document_range(range, replacement, cx);
        }
        if self.explicit_read_only || self.encoding_read_only_locked {
            self.error = Some(i18n::read_only_edit_error(cx));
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
        let now = Instant::now();
        let expected_before = SourceSelection::collapsed(range.start, SourceAffinity::After);
        let current_selection = self.document.selection();
        let (group_id, reusing_group) = self
            .typing_group
            .filter(|&(_, last_at, last_caret)| {
                last_caret == range.start
                    && now.saturating_duration_since(last_at) <= TYPING_COALESCE_WINDOW
                    && current_selection == expected_before
            })
            .map(|(group_id, _, _)| (group_id, true))
            .unwrap_or_else(|| (TypingGroupId::new(), false));
        let selection_before = if reusing_group {
            current_selection
        } else {
            expected_before
        };
        let caret = range.start.saturating_add(replacement.len() as u64);
        let selection_after = SourceSelection::collapsed(caret, SourceAffinity::After);
        let transaction_id = match self.document.next_transaction_id() {
            Ok(id) => id,
            Err(error) => {
                self.error = Some(error.to_string().into());
                cx.notify();
                return false;
            }
        };
        let transaction = Transaction::new(
            DocumentRevision(base_revision),
            vec![SourceEdit::new(range.clone(), Arc::<str>::from(replacement))],
        );
        if let Err(error) = self.document.apply_typing_transaction(
            transaction_id,
            transaction,
            selection_before,
            selection_after,
            group_id,
        ) {
            self.typing_group = None;
            self.error = Some(error.to_string().into());
            cx.notify();
            return false;
        }
        self.preferred_visual_x = None;
        self.typing_group = Some((group_id, now, caret));
        self.last_observed_revision = self.document.revision();
        self.fold_projection
            .apply_source_edit(range.clone(), start_line, end_line, replacement);
        self.enqueue_recovery_edit(base_revision, range, replacement, Some(selection_after), cx);
        self.after_local_mutation(selection_after, cx);
        true
    }

    /// Moves or extends selection vertically from `from_line` to `target_line`, keeping `preferred_visual_x`.
    pub(super) fn move_vertically_to_line(
        &mut self,
        from_line: usize,
        target_line: usize,
        extend: bool,
        preferred_x: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from_bottom = target_line < from_line;
        let desired_x = self.resolve_vertical_desired_x(from_line, preferred_x, cx);
        let col = self.vertical_entry_offset_for_line(target_line, from_bottom, desired_x, cx);
        if extend {
            self.preferred_visual_x = Some(desired_x);
            self.extend_selection_to_point(
                super::selection::SourceTextPoint::new(target_line, col),
                window,
                cx,
            );
        } else {
            self.focus_line_at_with_preferred_x(
                target_line,
                col,
                Some(desired_x),
                window,
                cx,
            );
        }
    }

    /// Resolves or initializes the persistent horizontal visual X used across vertical arrow moves.
    pub(super) fn resolve_vertical_desired_x(
        &mut self,
        line: usize,
        preferred_x: Pixels,
        cx: &Context<Self>,
    ) -> Pixels {
        if let Some(existing) = self.preferred_visual_x {
            return existing;
        }
        let has_layout = self
            .row_lines
            .get(&line)
            .is_some_and(|entity| entity.read(cx).last_bounds().is_some());
        let resolved = if has_layout || preferred_x > px(0.0) {
            preferred_x
        } else {
            let offset = self
                .row_lines
                .get(&line)
                .map(|entity| entity.read(cx).cursor_offset())
                .unwrap_or(0);
            self.estimate_visual_x_for_line_offset(line, offset)
        };
        self.preferred_visual_x = Some(resolved);
        resolved
    }

    /// Resolves the entry byte offset on `target_line` for vertical navigation preserving `desired_x`.
    /// Uses shaped layout when mounted and falls back to monospace width estimation when unlaid out.
    pub(super) fn vertical_entry_offset_for_line(
        &mut self,
        target_line: usize,
        from_bottom: bool,
        desired_x: Pixels,
        cx: &mut Context<Self>,
    ) -> usize {
        if let Some(entity) = self.ensure_row_line(target_line, cx)
            && entity.read(cx).last_bounds().is_some()
        {
            return entity
                .read(cx)
                .entry_offset_for_vertical_focus(from_bottom, Some(desired_x));
        }
        self.estimate_offset_for_visual_x(target_line, desired_x)
    }

    /// Estimates horizontal pixel X for `byte_offset` on `line` when layout is not yet available.
    fn estimate_visual_x_for_line_offset(&mut self, line: usize, byte_offset: usize) -> Pixels {
        let Some(row_win) = self.ensure_row_window(line) else {
            return px(0.0);
        };
        let text = row_win.text.as_ref();
        let clamped = clamp_grapheme_boundary(text, byte_offset, false);
        let cell_width = (self.source_row_height * 0.4).max(7.0);
        let cells: f32 = text[..clamped]
            .chars()
            .map(|ch| if ch.is_ascii() { 1.0 } else { 2.0 })
            .sum();
        px(cells * cell_width)
    }

    fn estimate_offset_for_visual_x(&mut self, line: usize, desired_x: Pixels) -> usize {
        let Some(row_win) = self.ensure_row_window(line) else {
            return 0;
        };
        let text = row_win.text.as_ref();
        let target = f32::from(desired_x).max(0.0);
        let cell_width = (self.source_row_height * 0.4).max(7.0);
        let mut x = 0.0f32;
        let mut best_offset = 0usize;
        let mut best_dist = target;
        for (idx, ch) in text.char_indices() {
            let next_offset = idx + ch.len_utf8();
            x += if ch.is_ascii() {
                cell_width
            } else {
                cell_width * 2.0
            };
            let dist = (x - target).abs();
            if dist <= best_dist {
                best_dist = dist;
                best_offset = next_offset;
            }
        }
        clamp_grapheme_boundary(text, best_offset, false)
    }
}

/// Computes the minimal UTF-8 char-boundary-safe replacement transforming `old` into `new`.
pub(super) fn minimal_line_diff<'a>(old: &str, new: &'a str) -> Option<(Range<usize>, &'a str)> {
    if old == new {
        return None;
    }
    let old_bytes = old.as_bytes();
    let new_bytes = new.as_bytes();
    let min_len = old_bytes.len().min(new_bytes.len());
    let mut prefix = 0usize;
    while prefix < min_len && old_bytes[prefix] == new_bytes[prefix] {
        prefix += 1;
    }
    while prefix > 0 && (!old.is_char_boundary(prefix) || !new.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    let mut suffix = 0usize;
    let max_suffix = min_len.saturating_sub(prefix);
    while suffix < max_suffix
        && old_bytes[old_bytes.len() - 1 - suffix] == new_bytes[new_bytes.len() - 1 - suffix]
    {
        suffix += 1;
    }
    while suffix > 0
        && (!old.is_char_boundary(old.len() - suffix) || !new.is_char_boundary(new.len() - suffix))
    {
        suffix -= 1;
    }
    Some((prefix..old.len() - suffix, &new[prefix..new.len() - suffix]))
}
