// @author kongweiguang

//! Bounded logical-row decoding, `SourceLine` mounting, and cache invalidation.

use std::sync::Arc;

use gmark_ui::text::{SourceLayoutIdentity, SourceLine, SourceLineEvent};
use gpui::{AppContext as _, Context, Entity};

use crate::highlight::highlight_language_key;
use crate::window::{BoundedLineWindow, MAX_SOURCE_CACHED_ROWS, read_bounded_line_window};

use super::SourceSurfaceView;

impl SourceSurfaceView {
    /// Decodes (or fetches cached) bounded window for logical `line`.
    pub fn ensure_row_window(&mut self, line: usize) -> Option<Arc<BoundedLineWindow>> {
        if let Some(existing) = self.row_cache.get(&line) {
            return Some(Arc::clone(existing));
        }
        let window =
            read_bounded_line_window(&self.document, line as u64, self.source_window_start)
                .ok()
                .flatten()?;
        let arc = Arc::new(window);
        if self.row_cache.len() >= MAX_SOURCE_CACHED_ROWS
            && let Some(first_key) = self.row_cache.keys().next().copied()
        {
            self.row_cache.remove(&first_key);
        }
        self.row_cache.insert(line, Arc::clone(&arc));
        Some(arc)
    }

    /// Mounts or refreshes the `Entity<SourceLine>` backing logical `line`.
    ///
    /// Existing IME compositions win over stale text sync; layout identity and revision checks
    /// prevent a late row event from writing an old snapshot into a newer shared document.
    pub(super) fn ensure_row_line(
        &mut self,
        line: usize,
        cx: &mut Context<Self>,
    ) -> Option<Entity<SourceLine>> {
        let window_row = self.ensure_row_window(line)?;
        let identity = SourceLayoutIdentity {
            document_epoch: self.document_epoch,
            document_revision: self.document.revision(),
            source_range: window_row.content_range.clone(),
            column_window_start: self.source_window_start,
            show_line_endings: self.show_line_endings,
        };
        let lang_key = highlight_language_key(self.source_language);
        let (syntax_ctx, syntax_spans) = self.highlight.line_highlight(line);
        let read_only = self.is_read_only();
        let soft_wrap = self.soft_wrap_enabled();

        if let Some(existing) = self.row_lines.get(&line).cloned() {
            let had_ime_conflict = {
                let source_line = existing.read(cx);
                source_line.text() != window_row.text.as_ref() && source_line.has_ime_composition()
            };
            let window_text = window_row.text.clone();
            self.suppress_line_edit_sync = true;
            existing.update(cx, |source_line, cx| {
                if had_ime_conflict {
                    source_line.reject_ime_conflict(cx);
                }
                source_line.set_layout_identity(identity);
                source_line.set_read_only(read_only);
                source_line.set_soft_wrap(soft_wrap, cx);
                source_line.set_syntax_highlight(lang_key, syntax_ctx, syntax_spans, cx);
                let needs_text_sync = source_line.text() != window_text.as_ref()
                    && (had_ime_conflict || !source_line.has_ime_composition());
                if needs_text_sync {
                    let old_len = source_line.text().len();
                    let cur = source_line.selected_range();
                    source_line.replace_text_in_visible_range(
                        0..old_len,
                        window_text.as_ref(),
                        Some(cur),
                        false,
                        cx,
                    );
                }
            });
            self.suppress_line_edit_sync = false;
            return Some(existing);
        }

        let initial_text = window_row.text.to_string();
        let entity = cx.new(|cx| {
            let mut source_line = SourceLine::new(initial_text, cx);
            source_line.set_inherit_host_font(true);
            source_line.set_layout_identity(identity);
            source_line.set_read_only(read_only);
            source_line.set_soft_wrap(soft_wrap, cx);
            source_line.set_syntax_highlight(lang_key, syntax_ctx, syntax_spans, cx);
            source_line
        });

        let weak_self = cx.weak_entity();
        let weak_self_drag = cx.weak_entity();
        entity.update(cx, |source_line, _| {
            source_line.set_host_action_handler(move |action, window, cx| {
                let _ = weak_self.update(cx, |view, cx| {
                    view.handle_line_host_action(line, action, window, cx);
                });
            });
            source_line.set_pointer_drag_handler(move |event, window, cx| {
                let _ = weak_self_drag.update(cx, |view, cx| {
                    view.handle_line_pointer_drag(line, event, window, cx);
                });
            });
        });

        let sub = cx.subscribe(&entity, move |this, _, event: &SourceLineEvent, cx| {
            this.handle_line_event(line, event, cx);
        });
        self.row_lines.insert(line, entity.clone());
        self.row_subscriptions.insert(line, sub);
        Some(entity)
    }

    /// Clears decoded rows and every cache whose identity depends on revision or viewport state.
    pub(super) fn invalidate_row_cache(&mut self) {
        self.row_cache.clear();
        self.h_width_cache_key = None;
        self.reading_aids_key = None;
        self.highlight.invalidate();
        self.invalidate_symbols();
    }
}
