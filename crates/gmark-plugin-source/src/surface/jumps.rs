// @author kongweiguang

//! UTF-8-safe source jumps and forced cursor-history event emission.

use std::time::Duration;

use gmark_document_core::{SourceAffinity, SourceSelection};
use gmark_paged_document::SearchMatch;
use gmark_plugin_sdk::PaneItemEvent;
use gmark_ui::text_editing::clamp_grapheme_boundary;
use gpui::{Context, ScrollStrategy};

use crate::window::{
    MAX_RENDERED_LINE_BYTES, read_bounded_line_window, source_line_content_boundary,
    source_window_start_for_anchor,
};

use super::{SourceSurfaceEvent, SourceSurfaceView};

const JUMP_FLASH_DURATION: Duration = Duration::from_millis(750);

impl SourceSurfaceView {
    /// Navigates directly to zero-based `line` and byte `column`, unfolding ancestors if hidden.
    ///
    /// Columns clamp to content rather than the terminator and then to a grapheme boundary, so an
    /// oversized column on an empty or CJK line can never spill into the following line.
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
        let (content_end, _, _) = source_line_content_boundary(&self.document, line_range.clone())
            .unwrap_or((line_range.end, 0, ""));
        let requested_start = (column as u64).saturating_sub(MAX_RENDERED_LINE_BYTES / 2);
        let Ok(Some(row)) =
            read_bounded_line_window(&self.document, clamped_line as u64, requested_start)
        else {
            return;
        };
        let requested_offset = line_range
            .start
            .saturating_add(column as u64)
            .min(content_end);
        let local = requested_offset
            .saturating_sub(row.content_range.start)
            .min(row.text.len() as u64) as usize;
        let local = clamp_grapheme_boundary(row.text.as_ref(), local, false);
        let target_offset = row
            .content_range
            .start
            .saturating_add(local as u64)
            .min(content_end);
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
        self.handle_viewport_scroll(cx);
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
        let column = self
            .document
            .line_range(target_line as u64)
            .map(|range| clamped.saturating_sub(range.start))
            .unwrap_or(0)
            .min(usize::MAX as u64) as usize;
        self.queue_pane_event(PaneItemEvent::CursorJumped {
            item_id: self.item_id,
            file_path: self.file_path.clone(),
            line: target_line,
            column,
            forced: true,
        });
        cx.emit(SourceSurfaceEvent::SelectionChanged(selection));
        self.trigger_jump_flash(target_line, cx);
        cx.notify();
    }

    /// Starts a subtle destination-row highlight whose stale timers cannot clear newer jumps.
    pub(super) fn trigger_jump_flash(&mut self, line: usize, cx: &mut Context<Self>) {
        self.jump_flash_generation = self.jump_flash_generation.wrapping_add(1);
        let generation = self.jump_flash_generation;
        self.jump_flash_line = Some(line);
        self.jump_flash_task = None;
        self.jump_flash_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(JUMP_FLASH_DURATION).await;
            let _ = this.update(cx, |view, cx| {
                if view.jump_flash_generation != generation {
                    return;
                }
                view.jump_flash_line = None;
                view.jump_flash_task = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Selects one search hit and records its exact start as a forced navigation spot.
    pub(super) fn select_search_match(&mut self, hit: &SearchMatch, cx: &mut Context<Self>) {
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
        self.handle_viewport_scroll(cx);
        self.scroll_to_real_line(target_line, ScrollStrategy::Center);
        let target_column = if let Some(line_range) = self.document.line_range(target_line as u64) {
            let rel_col = hit.range.start.saturating_sub(line_range.start);
            self.ensure_horizontal_column_visible(target_line, rel_col, cx);
            rel_col.min(usize::MAX as u64) as usize
        } else {
            0
        };
        let _ = self.ensure_row_line(target_line, cx);
        self.apply_search_highlights_to_mounted_lines(cx);
        self.sync_projected_selections(cx);
        self.queue_pane_event(PaneItemEvent::CursorJumped {
            item_id: self.item_id,
            file_path: self.file_path.clone(),
            line: target_line,
            column: target_column,
            forced: true,
        });
        cx.emit(SourceSurfaceEvent::SelectionChanged(selection));
        self.trigger_jump_flash(target_line, cx);
        cx.notify();
    }
}
