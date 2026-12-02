// @author kongweiguang

//! Find, Replace, and Go-To-Line / Go-To-Byte navigation for `SourceSurfaceView` (BUG-05 fix).
//!
//! Uses `gmark_ui::text::TextInput` for search/replace/go-to inputs and projects match ranges
//! onto `SourceLine::set_search_highlights` so matches paint with `find_match_bg` and
//! `find_match_active_bg` without overlapping blue selection quads.

use std::ops::Range;
use std::sync::Arc;

use gmark_document_core::{SourceAffinity, SourceEdit, SourceSelection};
use gmark_paged_document::{SearchCancellation, SearchMatch};
use gpui::{AppContext as _, Context, Focusable as _, ScrollStrategy, Window};

use crate::i18n;
use crate::window::source_window_start_for_anchor;

use super::{SourceSurfaceEvent, SourceSurfaceView};

impl SourceSurfaceView {
    /// Opens the Find bar and focuses its `TextInput` inside this pane only (BUG-05).
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_visible = true;
        self.go_to_visible = false;
        self.go_to_error = None;
        let handle = self.search_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.search_input.update(cx, |input, cx| {
            input.select_all(cx);
        });
        cx.notify();
    }

    /// Opens the Find & Replace bar (replace row stays hidden in read-only mode).
    pub fn open_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_visible = true;
        self.replace_visible = !self.is_read_only();
        self.go_to_visible = false;
        self.go_to_error = None;
        let handle = self.search_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.search_input.update(cx, |input, cx| {
            input.select_all(cx);
        });
        cx.notify();
    }

    /// Closes the Find / Replace bar and clears search highlights on mounted lines.
    pub fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_visible = false;
        self.replace_visible = false;
        if let Some(cancel) = self.search_cancellation.take() {
            cancel.cancel();
        }
        self.search_running = false;
        self.clear_search_highlights(cx);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Opens the Go-To-Line / Go-To-Byte bar and focuses its `TextInput` inside this pane only.
    pub fn open_go_to_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.go_to_visible = true;
        self.go_to_error = None;
        let handle = self.go_to_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.go_to_input.update(cx, |input, cx| {
            input.select_all(cx);
        });
        cx.notify();
    }

    /// Closes the Go-To-Line / Go-To-Byte bar and returns focus to the source surface.
    pub fn close_go_to_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.go_to_visible = false;
        self.go_to_error = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Updates the find query programmatically and triggers search.
    pub fn set_search_query(&mut self, query: impl Into<String>, cx: &mut Context<Self>) {
        let query = query.into();
        self.search_input.update(cx, |input, cx| {
            input.set_text_silent(query.clone(), cx);
        });
        self.run_search_for_query(query, cx);
    }

    /// Updates the replace text programmatically.
    pub fn set_replace_text(&mut self, replacement: impl Into<String>, cx: &mut Context<Self>) {
        let replacement = replacement.into();
        self.replace_input.update(cx, |input, cx| {
            input.set_text_silent(replacement, cx);
        });
        cx.notify();
    }

    /// Toggles a search option flag (`case_sensitive`, `whole_word`, `regex`) and re-runs search.
    pub fn toggle_search_option(
        &mut self,
        mutate: impl FnOnce(&mut gmark_paged_document::SearchOptions),
        cx: &mut Context<Self>,
    ) {
        mutate(&mut self.search_options);
        let query = self.search_input.read(cx).text().to_owned();
        self.run_search_for_query(query, cx);
    }

    /// Runs document search for `query` (synchronous for small Resident docs, background for Paged).
    pub(super) fn run_search_for_query(&mut self, query: String, cx: &mut Context<Self>) {
        if let Some(cancel) = self.search_cancellation.take() {
            cancel.cancel();
        }
        self.search_generation = self.search_generation.wrapping_add(1);
        self.search_error = None;
        if query.is_empty() {
            self.search_results.clear();
            self.search_selected = 0;
            self.search_running = false;
            self.clear_search_highlights(cx);
            cx.notify();
            return;
        }

        let options = self.search_options;
        if !self.is_paged() && self.document.len() <= 512 * 1024 {
            let cancel = SearchCancellation::default();
            match self.document.search(&query, options, &cancel) {
                Ok(matches) => {
                    self.install_search_results(matches, cx);
                }
                Err(error) => {
                    self.search_results.clear();
                    self.search_selected = 0;
                    self.search_error = Some(error.to_string().into());
                    self.clear_search_highlights(cx);
                    cx.notify();
                }
            }
            return;
        }

        let generation = self.search_generation;
        let cancel = SearchCancellation::default();
        let worker_cancel = cancel.clone();
        self.search_cancellation = Some(cancel);
        self.search_running = true;
        let doc = self.document.clone();
        self.search_task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { doc.search(&query, options, &worker_cancel) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.search_generation != generation {
                    return;
                }
                view.search_cancellation = None;
                view.search_running = false;
                match result {
                    Ok(matches) => view.install_search_results(matches, cx),
                    Err(error) => {
                        view.search_results.clear();
                        view.search_selected = 0;
                        view.search_error = Some(error.to_string().into());
                        view.clear_search_highlights(cx);
                        cx.notify();
                    }
                }
            });
        });
        cx.notify();
    }

    fn install_search_results(&mut self, matches: Vec<SearchMatch>, cx: &mut Context<Self>) {
        self.search_results = matches;
        self.search_running = false;
        if self.search_results.is_empty() {
            self.search_selected = 0;
            self.clear_search_highlights(cx);
            cx.notify();
            return;
        }
        let anchor = self.document.selection().range().start;
        let next_idx = self
            .search_results
            .iter()
            .position(|hit| hit.range.start >= anchor)
            .unwrap_or(0);
        self.search_selected = next_idx;
        if let Some(hit) = self.search_results.get(next_idx).cloned() {
            self.select_search_match(&hit, cx);
        }
    }

    /// Advances to the next match (wrapping around).
    pub fn find_next(&mut self, cx: &mut Context<Self>) {
        if self.search_results.is_empty() {
            return;
        }
        self.search_selected = (self.search_selected + 1) % self.search_results.len();
        if let Some(hit) = self.search_results.get(self.search_selected).cloned() {
            self.select_search_match(&hit, cx);
        }
    }

    /// Moves to the previous match (wrapping around).
    pub fn find_previous(&mut self, cx: &mut Context<Self>) {
        if self.search_results.is_empty() {
            return;
        }
        self.search_selected = if self.search_selected == 0 {
            self.search_results.len().saturating_sub(1)
        } else {
            self.search_selected - 1
        };
        if let Some(hit) = self.search_results.get(self.search_selected).cloned() {
            self.select_search_match(&hit, cx);
        }
    }

    /// Replaces the currently active search match with `replace_input` text.
    pub fn replace_current(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_read_only() {
            self.error = Some(i18n::read_only_replace_error(cx));
            cx.notify();
            return false;
        }
        let Some(hit) = self.search_results.get(self.search_selected).cloned() else {
            return false;
        };
        let replacement = self.replace_input.read(cx).text().to_owned();
        self.replace_document_range(hit.range, &replacement, cx)
    }

    /// Replaces all current search matches in ONE atomic document transaction (1 Undo + 1 re-search).
    pub fn replace_all(&mut self, cx: &mut Context<Self>) -> usize {
        if self.is_read_only() || self.search_results.is_empty() {
            return 0;
        }
        let replacement = self.replace_input.read(cx).text().to_owned();
        let mut sorted: Vec<SearchMatch> = self.search_results.clone();
        sorted.sort_by_key(|hit| hit.range.start);
        let mut matches: Vec<SearchMatch> = Vec::with_capacity(sorted.len());
        for hit in sorted {
            if matches
                .last()
                .is_none_or(|prev| hit.range.start >= prev.range.end)
            {
                matches.push(hit);
            }
        }
        let (Some(first), Some(last)) = (matches.first(), matches.last()) else {
            return 0;
        };
        let count = matches.len();
        let span_start = first.range.start;
        let span_end = last.range.end;
        const MAX_SINGLE_SLICE_BYTES: u64 = 32 * 1024 * 1024;
        if span_end.saturating_sub(span_start) <= MAX_SINGLE_SLICE_BYTES
            && let Ok(bytes) = self.document.read_range(span_start..span_end)
            && let Ok(original) = std::str::from_utf8(&bytes)
        {
            let mut rebuilt = String::with_capacity(original.len());
            let mut cursor = 0usize;
            for hit in &matches {
                let rel_start = (hit.range.start - span_start) as usize;
                let rel_end = (hit.range.end - span_start) as usize;
                if let Some(gap) = original.get(cursor..rel_start) {
                    rebuilt.push_str(gap);
                }
                rebuilt.push_str(&replacement);
                cursor = rel_end;
            }
            if let Some(tail) = original.get(cursor..) {
                rebuilt.push_str(tail);
            }
            return if self.replace_document_range(span_start..span_end, &rebuilt, cx) {
                count
            } else {
                0
            };
        }
        let rep_arc: Arc<str> = Arc::from(replacement);
        let edits: Vec<SourceEdit> = matches
            .iter()
            .map(|hit| SourceEdit::new(hit.range.clone(), Arc::clone(&rep_arc)))
            .collect();
        let selection_after = SourceSelection::collapsed(span_start, SourceAffinity::After);
        if self.apply_multi_edit_transaction(edits, selection_after, cx) {
            count
        } else {
            0
        }
    }

    /// Parses and executes a Go-To-Line (`"42"`, `"42:8"`) or Go-To-Byte (`":1024"`, byte mode) query.
    pub fn apply_go_to_input(&mut self, raw: &str, cx: &mut Context<Self>) -> bool {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            self.go_to_error = Some(i18n::go_to_empty_error(cx));
            cx.notify();
            return false;
        }
        if self.go_to_is_byte || trimmed.starts_with(':') {
            let digits = trimmed.trim_start_matches(':');
            let Ok(byte_offset) = digits.parse::<u64>() else {
                self.go_to_error = Some(i18n::go_to_invalid_byte_error(cx));
                cx.notify();
                return false;
            };
            self.go_to_error = None;
            self.go_to_visible = false;
            self.navigate_to_byte_offset(byte_offset, cx);
            return true;
        }

        let (line_part, col_part) = match trimmed.split_once(':') {
            Some((l, c)) => (l.trim(), Some(c.trim())),
            None => (trimmed, None),
        };
        let Ok(one_based_line) = line_part.parse::<usize>() else {
            self.go_to_error = Some(i18n::go_to_invalid_line_error(cx));
            cx.notify();
            return false;
        };
        let col_offset = match col_part {
            Some(c) if !c.is_empty() => match c.parse::<usize>() {
                Ok(col) => col.saturating_sub(1),
                Err(_) => {
                    self.go_to_error = Some(i18n::go_to_invalid_column_error(cx));
                    cx.notify();
                    return false;
                }
            },
            _ => 0,
        };
        let target_line = one_based_line
            .saturating_sub(1)
            .min(self.line_count().saturating_sub(1));
        self.go_to_error = None;
        self.go_to_visible = false;
        self.navigate_to_line_and_column(target_line, col_offset, cx);
        true
    }

    /// Navigates directly to zero-based `line` and byte `column`, unfolding ancestors if hidden.
    pub fn navigate_to_line_and_column(
        &mut self,
        line: usize,
        column: usize,
        cx: &mut Context<Self>,
    ) {
        let clamped_line = line.min(self.line_count().saturating_sub(1));
        let Some(line_range) = self.document.line_range(clamped_line as u64) else {
            return;
        };
        let target_offset = line_range
            .start
            .saturating_add(column as u64)
            .min(line_range.end);
        self.navigate_to_byte_offset(target_offset, cx);
    }

    /// Navigates directly to `byte_offset`, unfolding hidden lines and centering horizontal window.
    pub fn navigate_to_byte_offset(&mut self, byte_offset: u64, cx: &mut Context<Self>) {
        let clamped = byte_offset.min(self.document.len());
        let target_line = self
            .document
            .line_for_offset(clamped)
            .unwrap_or(0)
            .min(usize::MAX as u64) as usize;
        self.fold_projection.ensure_line_visible(target_line);
        if let Some(line_range) = self.document.line_range(target_line as u64) {
            let line_len = line_range.end.saturating_sub(line_range.start);
            let rel = clamped.saturating_sub(line_range.start);
            self.source_window_start = source_window_start_for_anchor(line_len, rel);
        }
        self.row_cache.clear();
        self.active_line = target_line;
        self.selection_anchor_line = Some(target_line);
        self.selected_lines = Some(target_line..target_line.saturating_add(1));
        let selection = SourceSelection::collapsed(clamped, SourceAffinity::After);
        let _ = self.document.set_selection(selection);
        self.scroll_to_real_line(target_line, ScrollStrategy::Center);
        let _ = self.ensure_row_line(target_line, cx);
        if let Some(line_range) = self.document.line_range(target_line as u64) {
            let rel_col = clamped.saturating_sub(line_range.start);
            self.ensure_horizontal_column_visible(target_line, rel_col, cx);
        }
        self.sync_projected_selections(cx);
        cx.emit(SourceSurfaceEvent::SelectionChanged(selection));
        cx.notify();
    }

    fn select_search_match(&mut self, hit: &SearchMatch, cx: &mut Context<Self>) {
        let target_line = self
            .document
            .line_for_offset(hit.range.start)
            .unwrap_or(0)
            .min(usize::MAX as u64) as usize;
        self.fold_projection.ensure_line_visible(target_line);
        let selection = SourceSelection::from_range(hit.range.clone(), false);
        let _ = self.document.set_selection(selection);
        self.active_line = target_line;
        self.selection_anchor_line = Some(target_line);
        self.selected_lines = Some(target_line..target_line.saturating_add(1));
        self.scroll_to_real_line(target_line, ScrollStrategy::Center);
        if let Some(line_range) = self.document.line_range(target_line as u64) {
            let rel_col = hit.range.start.saturating_sub(line_range.start);
            self.ensure_horizontal_column_visible(target_line, rel_col, cx);
        }
        let _ = self.ensure_row_line(target_line, cx);
        self.apply_search_highlights_to_mounted_lines(cx);
        self.sync_projected_selections(cx);
        cx.emit(SourceSurfaceEvent::SelectionChanged(selection));
        cx.notify();
    }

    pub(super) fn apply_search_highlights_to_mounted_lines(&mut self, cx: &mut Context<Self>) {
        let active_match = self.search_results.get(self.search_selected);
        for (&line, entity) in &self.row_lines {
            let Some(row_win) = self.row_cache.get(&line) else {
                continue;
            };
            let mut ranges: Vec<Range<usize>> = Vec::new();
            let mut active_idx: Option<usize> = None;
            for hit in &self.search_results {
                if hit.range.end <= row_win.content_range.start
                    || hit.range.start >= row_win.content_range.end
                {
                    continue;
                }
                let start = (hit.range.start.max(row_win.content_range.start)
                    - row_win.content_range.start) as usize;
                let end = (hit.range.end.min(row_win.content_range.end)
                    - row_win.content_range.start) as usize;
                if start < end {
                    if active_match.is_some_and(|a| a.range == hit.range) {
                        active_idx = Some(ranges.len());
                    }
                    ranges.push(start..end);
                }
            }
            let unchanged = entity.read(cx).search_highlights() == (ranges.as_slice(), active_idx);
            if !unchanged {
                entity.update(cx, |source_line, cx| {
                    source_line.set_search_highlights(ranges, active_idx, cx);
                });
            }
        }
    }

    pub(super) fn clear_search_highlights(&mut self, cx: &mut Context<Self>) {
        for entity in self.row_lines.values() {
            entity.update(cx, |source_line, cx| {
                source_line.set_search_highlights(Vec::new(), None, cx);
            });
        }
    }
}
