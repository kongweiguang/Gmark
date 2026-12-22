// @author kongweiguang

//! Background source formatting, cancellation, and incremental/paged folding for `SourceSurfaceView`.

use std::sync::Arc;

use gmark_paged_document::{PagedDocumentError, SearchCancellation};
use gmark_source_tools::{dedup_scope_headers, fold_ranges_and_scopes_in_window, format_source};
use gpui::{AppContext as _, Context, Task};

use crate::folding::fold_regions_from_ranges;
use crate::i18n;

use super::SourceSurfaceView;

const PAGED_FOLD_OVERSCAN_ROWS: usize = 2_048;
const PAGED_FOLD_WINDOW_BYTES: u64 = 4 * 1024 * 1024;
const MAX_RETAINED_OUTER_HEADERS: usize = 64;

impl SourceSurfaceView {
    /// Starts cancellable built-in source formatting (JSON / JSONL on Resident documents).
    pub fn start_formatting(&mut self, selection_only: bool, cx: &mut Context<Self>) {
        if self.is_read_only() {
            self.error = Some(i18n::cannot_format_read_only(cx));
            cx.notify();
            return;
        }
        if self.is_paged() {
            self.error = Some(i18n::formatting_unavailable_paged(cx));
            cx.notify();
            return;
        }
        let range = if selection_only {
            let sel = self.document.selection().range();
            if sel.is_empty() {
                self.error = Some(i18n::select_text_to_format(cx));
                cx.notify();
                return;
            }
            sel
        } else {
            0..self.document.len()
        };

        self.cancel_formatting(cx);
        self.format_generation = self.format_generation.wrapping_add(1);
        let generation = self.format_generation;
        let cancel = SearchCancellation::default();
        let worker_cancel = cancel.clone();
        self.format_cancellation = Some(cancel);
        self.format_running = true;
        self.status_message = Some(i18n::formatting_status(cx));
        let revision = self.document.revision();
        let language = self.source_language;
        let read_range = range.clone();

        // Acquire the document clone inside the task via WeakEntity so an unpolled cancelled
        // runnable cannot pin a closed DocumentHandle or recovery worker.
        self.format_task = cx.spawn(async move |this, cx| {
            let Ok(doc) = this.read_with(cx, |view, _| view.document.clone()) else {
                return;
            };
            let formatted = cx
                .background_spawn(async move {
                    let bytes = doc
                        .read_range_cancellable(read_range, &worker_cancel)
                        .map_err(|e| e.to_string())?;
                    if worker_cancel.is_cancelled() {
                        return Err("cancelled".to_owned());
                    }
                    let text =
                        std::str::from_utf8(&bytes).map_err(|_| "invalid utf-8".to_owned())?;
                    format_source(language, text).map_err(|e| e.to_string())
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.format_generation != generation {
                    return;
                }
                view.format_cancellation = None;
                view.format_running = false;
                view.status_message = None;
                match formatted {
                    Ok(result) if result.changed => {
                        if view.document.revision() == revision
                            && view.replace_document_range(range, &result.text, cx)
                        {
                            view.mark_wrapped_full_remeasure_and_invalidate_scopes();
                        }
                    }
                    Ok(_) => cx.notify(),
                    Err(msg) if msg == "cancelled" => cx.notify(),
                    Err(msg) => {
                        view.error = Some(msg.into());
                        cx.notify();
                    }
                }
            });
        });
        cx.notify();
    }

    /// Cancels any active formatting task cleanly.
    pub fn cancel_formatting(&mut self, cx: &mut Context<Self>) {
        self.format_generation = self.format_generation.wrapping_add(1);
        if let Some(cancel) = self.format_cancellation.take() {
            cancel.cancel();
        }
        self.format_running = false;
        self.format_task = Task::ready(());
        let active_label = i18n::formatting_status(cx);
        if self.status_message.as_ref().is_some_and(|msg| {
            msg.as_ref() == active_label.as_ref() || msg.as_ref() == "Formatting…"
        }) {
            self.status_message = None;
        }
        cx.notify();
    }

    /// Schedules background fold discovery (full incremental for Resident, 4 MiB window for Paged).
    pub(super) fn maybe_schedule_fold_refresh(&mut self, cx: &mut Context<Self>) {
        if !self.folding_enabled || !self.source_language.supports_folding() {
            self.sticky_overlay_height_px = 0.0;
            self.sticky_highlights.clear();
            self.scope_headers.clear();
            return;
        }
        let revision = self.document.revision();
        let line_count = self.line_count().max(1);
        let paged = self.is_paged();
        let (line_window, byte_range) = if paged {
            let visible = self.last_visible_lines.clone();
            let start = visible.start.saturating_sub(PAGED_FOLD_OVERSCAN_ROWS);
            let end = visible
                .end
                .saturating_add(PAGED_FOLD_OVERSCAN_ROWS)
                .min(line_count)
                .max(start.saturating_add(1));
            if self.fold_snapshot_revision == Some(revision)
                && self
                    .fold_window
                    .as_ref()
                    .is_some_and(|w| w.start <= visible.start && w.end >= visible.end)
            {
                return;
            }
            let Some(start_byte) = self.document.line_range(start as u64).map(|r| r.start) else {
                return;
            };
            let end_byte = self
                .document
                .line_range(end.saturating_sub(1) as u64)
                .map(|r| r.end)
                .unwrap_or(self.document.len())
                .min(start_byte.saturating_add(PAGED_FOLD_WINDOW_BYTES));
            (start..end, start_byte..end_byte)
        } else {
            if self.fold_snapshot_revision == Some(revision) && self.fold_window.is_none() {
                return;
            }
            (0..line_count, 0..self.document.len())
        };

        if let Some(cancel) = self.fold_cancellation.take() {
            cancel.cancel();
        }
        self.fold_generation = self.fold_generation.wrapping_add(1);
        let generation = self.fold_generation;
        let cancel = SearchCancellation::default();
        let worker_cancel = cancel.clone();
        self.fold_cancellation = Some(cancel);

        let language = self.source_language;
        let epoch = self.document_epoch;
        let parser = Arc::clone(&self.fold_parser);
        let byte_base = byte_range.start;
        let line_base = line_window.start;
        let reaches_eof = byte_range.end >= self.document.len();
        let requested_window = line_window.clone();

        // Acquire the document clone inside the task via WeakEntity so an unpolled cancelled
        // runnable cannot pin a closed DocumentHandle or recovery worker.
        self.fold_task = cx.spawn(async move |this, cx| {
            let Ok(doc) = this.read_with(cx, |view, _| view.document.clone()) else {
                return;
            };
            let parsed = cx
                .background_spawn(async move {
                    let mut bytes = doc.read_range_cancellable(byte_range, &worker_cancel)?;
                    if worker_cancel.is_cancelled() {
                        return Err(PagedDocumentError::Cancelled);
                    }
                    if paged && !reaches_eof {
                        let complete_end =
                            bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
                        bytes.truncate(complete_end);
                    }
                    let source =
                        String::from_utf8(bytes).map_err(|_| PagedDocumentError::Binary)?;
                    let complete_lines = source.bytes().filter(|b| *b == b'\n').count()
                        + usize::from(reaches_eof && !source.is_empty() && !source.ends_with('\n'));
                    let parsed_window = line_base..line_base.saturating_add(complete_lines);
                    let (regions, headers) = if paged {
                        let (ranges, headers) = fold_ranges_and_scopes_in_window(
                            language, &source, line_base, byte_base,
                        );
                        (fold_regions_from_ranges(ranges), headers)
                    } else {
                        let (ranges, headers) = parser
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .parse_folds_and_scopes(epoch, language, &source);
                        (fold_regions_from_ranges(ranges), headers)
                    };
                    Ok::<_, PagedDocumentError>((regions, headers, parsed_window))
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.fold_generation != generation {
                    return;
                }
                view.fold_cancellation = None;
                // Reject parses produced for a superseded revision or language so stale scopes
                // can never overwrite newer edits or lock `fold_snapshot_revision`.
                if view.document.revision() != revision || view.source_language != language {
                    view.fold_snapshot_revision = None;
                    cx.notify();
                    return;
                }
                if let Ok((regions, headers, parsed_window)) = parsed {
                    let total = view.line_count();
                    if paged {
                        view.fold_projection.replace_window_regions(
                            total,
                            parsed_window.clone(),
                            regions,
                        );
                        // Keep only enclosing ancestors from before `parsed_window.start`, dropping
                        // completed or stale post-window headers so long paged scrolling stays bounded.
                        view.scope_headers.retain(|header| {
                            header.start_line < parsed_window.start
                                && header.end_line >= parsed_window.start
                        });
                        if view.scope_headers.len() > MAX_RETAINED_OUTER_HEADERS {
                            view.scope_headers.sort_by_key(|header| header.start_line);
                            let drop_count = view.scope_headers.len() - MAX_RETAINED_OUTER_HEADERS;
                            view.scope_headers.drain(..drop_count);
                        }
                        view.scope_headers.extend(headers);
                        dedup_scope_headers(&mut view.scope_headers);
                        view.rebuild_scope_index();
                        view.fold_window = Some(requested_window);
                    } else {
                        view.fold_projection.set_regions(total, regions);
                        view.scope_headers = headers;
                        view.rebuild_scope_index();
                        view.fold_window = None;
                    }
                    for id in &view.pending_collapsed_folds {
                        view.fold_projection.set_collapsed(*id, true);
                    }
                    view.fold_snapshot_revision = Some(revision);
                    cx.notify();
                }
            });
        });
    }

    /// Toggles collapse state of the fold region starting at `line`.
    pub fn toggle_fold_at_line(&mut self, line: usize, cx: &mut Context<Self>) {
        if !self.folding_enabled {
            return;
        }
        let Some(id) = self.fold_projection.region_starting(line).map(|r| r.id) else {
            return;
        };
        if self.fold_projection.toggle(id) {
            if self.fold_projection.is_collapsed(id) {
                self.pending_collapsed_folds.insert(id);
            } else {
                self.pending_collapsed_folds.remove(&id);
            }
            self.prune_row_lines_except_ime(cx);
            cx.notify();
        }
    }

    /// Explicitly collapses or expands the fold region enclosing `line`.
    pub fn set_fold_at_line(&mut self, line: usize, collapsed: bool, cx: &mut Context<Self>) {
        if collapsed && !self.folding_enabled {
            return;
        }
        let Some(id) = self
            .fold_projection
            .region_at_or_enclosing(line)
            .map(|r| r.id)
        else {
            return;
        };
        if self.fold_projection.set_collapsed(id, collapsed) {
            if collapsed {
                self.pending_collapsed_folds.insert(id);
            } else {
                self.pending_collapsed_folds.remove(&id);
            }
            self.prune_row_lines_except_ime(cx);
            cx.notify();
        }
    }

    /// Collapses all discovered fold regions.
    pub fn collapse_all_folds(&mut self, cx: &mut Context<Self>) {
        if !self.folding_enabled {
            return;
        }
        self.fold_projection.collapse_all();
        self.pending_collapsed_folds = self.fold_projection.collapsed_ids();
        self.prune_row_lines_except_ime(cx);
        cx.notify();
    }

    /// Expands all collapsed fold regions.
    pub fn expand_all_folds(&mut self, cx: &mut Context<Self>) {
        self.fold_projection.expand_all();
        self.pending_collapsed_folds.clear();
        self.prune_row_lines_except_ime(cx);
        cx.notify();
    }
}
