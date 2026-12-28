// @author kongweiguang

//! Worker event reconciliation and deferred view-state restore for [`TypstPreviewView`].

use gpui::*;

use super::TypstPreviewView;
use super::cache::PageCacheKey;
use super::layout::TypstFitMode;
use super::worker::TypstWorkerEvent;

impl TypstPreviewView {
    /// Applies a batch of worker events directly (also usable in tests for deterministic verification).
    ///
    /// Guards against out-of-order stale revisions after empty-source resets so older compilations
    /// can never regress `last_compiled_revision` or flash stale pages/diagnostics, and keeps
    /// `compiling = true` whenever a newer revision is already queued on the worker.
    pub fn apply_worker_events(&mut self, events: Vec<TypstWorkerEvent>, cx: &mut Context<Self>) {
        let mut need_render_queue = false;
        for event in events {
            match event {
                TypstWorkerEvent::CompileStarted { revision } => {
                    if self.is_stale_compile_revision(revision) {
                        continue;
                    }
                    self.compiling = true;
                }
                TypstWorkerEvent::Compiled {
                    revision,
                    document,
                    pages,
                    outline,
                    diagnostics,
                } => {
                    if self.is_stale_compile_revision(revision) {
                        continue;
                    }
                    self.compiling = self
                        .latest_submitted_revision
                        .is_some_and(|latest| revision < latest);
                    self.last_compiled_revision = Some(revision);
                    self.diagnostics = diagnostics;
                    self.diagnostic_cursor = 0;
                    self.sync_diagnostic_row_focus_handles(cx);
                    if self.diagnostics.is_empty() {
                        self.diagnostics_expanded = false;
                    }
                    // Zero white-screen on syntax errors: ONLY replace active pages & outline when
                    // compilation produced a valid `CompiledTypstDoc`.
                    if let Some(doc) = document {
                        if self.latest_submitted_revision.is_none() && !pages.is_empty() {
                            self.source_empty = false;
                        }
                        self.last_compiled_doc_revision = Some(revision);
                        self.compiled_doc = Some(doc);
                        self.outline = outline;
                        self.cache.sync_pages(&pages);
                        self.layout.set_pages(pages);
                        if self
                            .jump_highlight
                            .is_some_and(|(p, _)| p >= self.layout.page_count())
                        {
                            self.jump_highlight = None;
                            self._highlight_task = None;
                        }
                        self.try_apply_pending_restore();
                        need_render_queue = true;
                    }
                }
                TypstWorkerEvent::PageRendered {
                    page_index,
                    content_hash,
                    scale_milli,
                    tone,
                    bitmap,
                } => {
                    if self.source_empty || tone != self.preview_tone {
                        continue;
                    }
                    let key = PageCacheKey::with_tone(page_index, content_hash, scale_milli, tone);
                    self.cache.insert_page(key, bitmap);
                    need_render_queue = true;
                }
            }
        }
        let mut jump_called_request_pages = false;
        if let Some((target_rev, byte_offset)) = self.pending_source_jump
            && self
                .last_compiled_revision
                .is_some_and(|rev| rev >= target_rev)
        {
            self.pending_source_jump = None;
            if self.last_compiled_doc_revision == self.last_compiled_revision
                && self.compiled_doc.is_some()
            {
                jump_called_request_pages = self.jump_to_source_offset(byte_offset, cx);
            } else {
                // Requested revision (or newer) failed to compile; expand diagnostics instead of
                // mapping new byte offsets against a retained stale document.
                self.expand_diagnostics(cx);
            }
        }
        if need_render_queue && !jump_called_request_pages {
            self.request_wanted_pages();
        }
        cx.notify();
    }

    /// Returns `true` when `revision` is strictly older than an already-completed revision
    /// (including empty-source resets) or superseded while in the empty-source state.
    fn is_stale_compile_revision(&self, revision: u64) -> bool {
        if self
            .last_compiled_revision
            .is_some_and(|done| revision < done)
        {
            return true;
        }
        self.source_empty
            && self
                .latest_submitted_revision
                .is_some_and(|latest| revision < latest)
    }

    pub(super) fn sync_diagnostic_row_focus_handles(&mut self, cx: &mut Context<Self>) {
        let needed = self.diagnostics.len();
        if self.diag_row_focus_handles.len() > needed {
            self.diag_row_focus_handles.truncate(needed);
        }
        while self.diag_row_focus_handles.len() < needed {
            self.diag_row_focus_handles.push(cx.focus_handle());
        }
    }

    pub(super) fn try_apply_pending_restore(&mut self) -> bool {
        let (vw, vh) = self.layout.viewport_size();
        if self.layout.page_count() > 0
            && vw > 1.0
            && vh > 1.0
            && let Some(restored) = self.pending_restore.take()
        {
            let pending_y_pt = self.pending_jump_y_pt.take();
            self.layout
                .apply_initial_zoom(restored.fit_mode, restored.zoom);
            if let Some(y_pt) = pending_y_pt {
                self.layout.scroll_to_page_offset(restored.page, y_pt);
                return true;
            }
            if restored.fit_mode == TypstFitMode::Page {
                self.layout.scroll_to_page(restored.page);
            }
            if restored.scroll_y > 1.0 || restored.scroll_x > 1.0 {
                self.layout
                    .set_scroll(restored.scroll_x, f64::from(restored.scroll_y));
            } else if restored.page > 0 {
                self.layout.scroll_to_page(restored.page);
            }
            return true;
        }
        false
    }
}
