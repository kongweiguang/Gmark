// @author kongweiguang

//! Background, lexically continuous syntax highlighting for visible source rows.

use std::ops::Range;

use gpui::{AppContext as _, Context};

use crate::highlight::{
    HighlightPrefixContext, compute_highlight_batch_with_checkpoint_entries, highlight_language_key,
};
use crate::window::split_source_lines;

use super::SourceSurfaceView;

const HIGHLIGHT_PREFIX_SCAN_LINES: usize = 8_192;
const MAX_HIGHLIGHT_PREFIX_BYTES: u64 = 4 * 1024 * 1024;

impl SourceSurfaceView {
    /// Highlight the subsequent lines that can be canceled for the currently visible row.
    ///
    /// Whether it's Resident mode or Paged mode, prefix scanning is strictly limited by the most
    /// recent valid checkpoint or the bounded window defined by `HIGHLIGHT_PREFIX_SCAN_LINES` /
    /// `MAX_HIGHLIGHT_PREFIX_BYTES`. This ensures that even for a document of 250,000 lines, full
    /// re-scans from line 0 are completely avoided.
    pub(super) fn schedule_highlight_for_visible(
        &mut self,
        visible: Range<usize>,
        cx: &mut Context<Self>,
    ) {
        let Some(language_key) = highlight_language_key(self.source_language) else {
            return;
        };
        if visible.is_empty() {
            return;
        }
        let revision = self.document.revision();
        if self.highlight.covers(revision, &visible) {
            self.highlight.cancel_in_flight();
            return;
        }
        if self.highlight.is_pending_for(revision, &visible) {
            return;
        }
        let visible = visible.start..visible.end.min(self.line_count()).max(visible.start);
        if visible.is_empty() {
            return;
        }
        let mut rows = Vec::with_capacity(visible.len());
        for line in visible.clone() {
            let Some(row_win) = self.ensure_row_window(line) else {
                return;
            };
            rows.push((line, row_win.text.to_string()));
        }

        let nearest = self
            .highlight
            .nearest_valid_checkpoint(revision, visible.start)
            .filter(|(line, _)| visible.start.saturating_sub(*line) <= HIGHLIGHT_PREFIX_SCAN_LINES);
        let mut prefix_start = nearest.map_or_else(
            || visible.start.saturating_sub(HIGHLIGHT_PREFIX_SCAN_LINES),
            |(line, _)| line,
        );
        let prefix_end = self
            .document
            .line_range(visible.start as u64)
            .map(|range| range.start)
            .unwrap_or(self.document.len());
        let mut prefix_byte_start = self
            .document
            .line_range(prefix_start as u64)
            .map(|range| range.start)
            .unwrap_or(prefix_end);
        let mut initial_checkpoint = nearest;
        if prefix_end.saturating_sub(prefix_byte_start) > MAX_HIGHLIGHT_PREFIX_BYTES {
            let bounded = prefix_end.saturating_sub(MAX_HIGHLIGHT_PREFIX_BYTES);
            prefix_start = self
                .document
                .line_for_offset(bounded)
                .unwrap_or(prefix_start as u64)
                .min(usize::MAX as u64) as usize;
            prefix_byte_start = self
                .document
                .line_range(prefix_start as u64)
                .map(|range| range.start)
                .unwrap_or(bounded)
                .max(prefix_byte_start);
            // If the maximum number of bytes is reduced, the previous checkpoints will no longer be available. It's important to avoid using the state of these old checkpoints for later stages of the process.
            if initial_checkpoint.is_some_and(|(cp_line, _)| cp_line < prefix_start) {
                initial_checkpoint = None;
            }
        }
        let prefix_range = prefix_byte_start..prefix_end;
        let checkpoints = self.highlight.checkpoints.clone();
        let language = self.source_language;
        let (generation, cancel_flag) = self.highlight.begin_batch_for(revision, visible.clone());
        // Acquire the document clone inside the task via WeakEntity so an unpolled cancelled
        // runnable cannot pin a closed DocumentHandle or recovery worker.
        self.highlight.task = cx.spawn(async move |this, cx| {
            let Ok(document) = this.read_with(cx, |view, _| view.document.clone()) else {
                return;
            };
            let output = cx
                .background_spawn(async move {
                    let prefix_lines = if prefix_range.is_empty() {
                        Vec::new()
                    } else {
                        let bytes = document.read_range(prefix_range).ok()?;
                        let text = std::str::from_utf8(&bytes).ok()?;
                        split_source_lines(text)
                            .into_iter()
                            .map(str::to_owned)
                            .collect::<Vec<_>>()
                    };
                    compute_highlight_batch_with_checkpoint_entries(
                        language,
                        revision,
                        &rows,
                        visible.start,
                        HighlightPrefixContext {
                            lines: &prefix_lines,
                            start: prefix_start,
                            checkpoints,
                            rebuild_checkpoints: false,
                        },
                        initial_checkpoint,
                        &cancel_flag,
                    )
                })
                .await;
            let Some(output) = output else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                if view.document.revision() != output.revision {
                    return;
                }
                if view.highlight.install_batch(generation, visible, output) {
                    for (&line, entity) in &view.row_lines {
                        let (ctx, spans) = view.highlight.line_highlight(line);
                        entity.update(cx, |source_line, cx| {
                            source_line.set_syntax_highlight(Some(language_key), ctx, spans, cx);
                        });
                    }
                    cx.notify();
                }
            });
        });
    }
}
