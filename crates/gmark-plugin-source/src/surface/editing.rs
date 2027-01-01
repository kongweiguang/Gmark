// @author kongweiguang

//! Peer synchronization, external conflicts, scrolling, and mounted-row pruning.

use std::ops::Range;
use std::time::Duration;

use crate::i18n;
use crate::shared_doc::{
    events_include_body_change, events_latest_external_conflict_sequence,
    events_latest_external_sync_conflict, events_latest_external_sync_resolution,
    events_saved_identity,
};
use crate::window::{BoundedLineWindow, SOURCE_LIST_WINDOW_ROWS, source_list_origin_for_target};
use gmark_document_core::DocumentRevision;
use gmark_document_runtime::{
    ControllerError, DocumentId, ExternalConflictReason, ExternalSyncResolution,
};
use gmark_paged_document::ExternalChange;
use gmark_plugin_sdk::{NoticeLevel, OverlayRequest, PaneItemEvent};
use gpui::{App, Context, ScrollStrategy, Task};

const SOURCE_WINDOW_REBALANCE_MARGIN: usize = 5_000;

use super::SourceSurfaceView;

impl SourceSurfaceView {
    /// Drops non-composing `SourceLine` entities (used after fold projection or full reload).
    pub(super) fn prune_row_lines_except_ime(&mut self, cx: &App) {
        let keep: Vec<usize> = self
            .row_lines
            .iter()
            .filter_map(|(&line, entity)| entity.read(cx).has_ime_composition().then_some(line))
            .collect();
        self.row_lines.retain(|line, _| keep.contains(line));
        self.row_subscriptions.retain(|line, _| keep.contains(line));
    }

    /// Bounds mounted row entities while preserving every active editing interaction.
    ///
    /// Distance pruning runs only above 256 rows and retains a 96-line guard band around the
    /// viewport. The active caret, IME compositions, and an active drag anchor are independent
    /// of that band because dropping them would corrupt selection or commit stale IME text.
    pub fn prune_distant_row_lines(&mut self, visible: Range<usize>, cx: &App) {
        if self.row_lines.len() <= 256 {
            return;
        }
        let retain = visible.start.saturating_sub(96)..visible.end.saturating_add(96);
        let drag_anchor = self
            .pointer_drag
            .as_ref()
            .filter(|drag| drag.active)
            .map(|drag| drag.anchor_line);
        self.row_lines.retain(|line, entity| {
            retain.contains(line)
                || *line == self.active_line
                || Some(*line) == drag_anchor
                || entity.read(cx).has_ime_composition()
        });
        self.row_subscriptions
            .retain(|line, _| self.row_lines.contains_key(line));
    }

    /// The validate window still corresponds to the same line of the current document as the
    /// original text. When there is a revision drift but the original text remains unchanged, it is
    /// necessary for the caller to confirm that the line range has not changed. If there is a
    /// mismatch in content or boundary, the local diff will be rejected from being written back to
    /// the shared text.
    pub(super) fn row_window_matches_document(
        &self,
        line: usize,
        row_win: &BoundedLineWindow,
    ) -> bool {
        let Some(line_range) = self.document.line_range(line as u64) else {
            return false;
        };
        if !row_win.leading_truncated && row_win.content_range.start != line_range.start {
            return false;
        }
        if !row_win.trailing_truncated && row_win.replace_range.end != line_range.end {
            return false;
        }
        if row_win.content_range.start > row_win.content_range.end
            || row_win.content_range.end > self.document.len()
        {
            return false;
        }
        self.document
            .read_range(row_win.content_range.clone())
            .is_ok_and(|bytes| bytes == row_win.text.as_bytes())
    }

    /// Pulls peer controller updates immediately (also invoked by background event polling).
    pub fn sync_from_shared_document(&mut self, cx: &mut Context<Self>) {
        let current_revision = self.document.revision();
        if current_revision == self.last_observed_revision {
            return;
        }
        self.last_observed_revision = current_revision;
        self.document_epoch = self.document_epoch.wrapping_add(1);
        self.fold_projection.set_real_line_count(self.line_count());
        self.mark_wrapped_full_remeasure_and_invalidate_scopes();
        self.invalidate_row_cache();
        let selection = self.document.selection();
        if let Some(line) = self.document.line_for_offset(selection.head.byte_offset) {
            self.active_line = (line as usize).min(self.line_count().saturating_sub(1));
        }
        let active_lines: Vec<usize> = self.row_lines.keys().copied().collect();
        for line in active_lines {
            if line < self.line_count() {
                let _ = self.ensure_row_line(line, cx);
            }
        }
        self.sync_projected_selections(cx);
        cx.notify();
    }

    /// Polls shared controller events; on a lagging cursor atomically resubscribes and syncs body.
    pub(super) fn poll_shared_document_events(
        &mut self,
        document_id: DocumentId,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(subscription) = self.controller_events.as_mut() else {
            return true;
        };
        let events = match subscription.poll() {
            Ok(events) => events,
            Err(ControllerError::SubscriptionLagged { .. }) => {
                let Ok(snapshot) = subscription.resubscribe() else {
                    return true;
                };
                if snapshot.dirty || snapshot.revision.0 != self.last_observed_revision {
                    self.sync_from_shared_document(cx);
                }
                return false;
            }
            Err(_) => return true,
        };
        if events.is_empty() {
            return false;
        }
        let changed = events_include_body_change(&events, document_id);
        let observed_before = self.last_observed_revision;
        if changed {
            self.sync_from_shared_document(cx);
        }
        let synced_body = changed && observed_before != self.document.revision();
        let saved = events_saved_identity(&events, document_id);
        let conflict_sequence = events_latest_external_conflict_sequence(&events, document_id);
        let sync_conflict = events_latest_external_sync_conflict(&events, document_id);
        let sync_resolved = events_latest_external_sync_resolution(&events, document_id);
        let saved_sequence = saved.as_ref().map(|(sequence, _, _)| *sequence);
        let external_sequence = conflict_sequence
            .into_iter()
            .chain(sync_conflict.as_ref().map(|(sequence, _)| *sequence))
            .chain(sync_resolved.as_ref().map(|(sequence, _, _, _)| *sequence))
            .max();
        let external_active = external_sequence
            .is_some_and(|sequence| saved_sequence.is_none_or(|saved| sequence > saved));
        let saved_present = saved.is_some();
        if let Some((_, revision, identity)) = saved {
            let target_path = if identity.canonical_path.as_os_str().is_empty() {
                self.file_path.clone()
            } else {
                Some(identity.canonical_path)
            };
            if let Some(target_path) = target_path
                && !target_path.as_os_str().is_empty()
            {
                self.apply_save_completion(&target_path, revision, cx);
            }
        }
        if external_active {
            let sequence = external_sequence.unwrap_or(0);
            if conflict_sequence == Some(sequence) {
                self.handle_external_conflict_detected(cx);
            } else if let Some((conflict_seq, reason)) = sync_conflict
                && conflict_seq == sequence
            {
                self.apply_external_sync_conflict(reason, cx);
            } else if let Some((resolved_seq, revision, dirty, resolution)) = sync_resolved
                && resolved_seq == sequence
            {
                self.apply_external_sync_resolution(revision, dirty, resolution, cx);
            }
        }
        if synced_body || external_active || saved_present {
            self.sync_recovery_after_external_change(cx);
        }
        false
    }

    /// Watch the layer to report silent conflicts: Keep the edit/focus/resume logs. Only stop automatic writing of this document, without displaying the old-style modal dialog.
    pub fn apply_external_sync_conflict(
        &mut self,
        reason: ExternalConflictReason,
        cx: &mut Context<Self>,
    ) {
        self.set_external_conflict_reason(Some(reason));
        cx.notify();
    }

    /// After the watch layer completes silent refreshing/merging/resolving conflicts, it clears the status. When the disk has accepted the main content, it deletes the old copies. The content is synchronized according to the type, and the restored copies are also updated accordingly.
    pub fn apply_external_sync_resolution(
        &mut self,
        _revision: DocumentRevision,
        _dirty: bool,
        resolution: ExternalSyncResolution,
        cx: &mut Context<Self>,
    ) {
        self.set_external_conflict_reason(None);
        if matches!(resolution, ExternalSyncResolution::AutoMerged) {
            self.write_merge_backup_journal(cx);
        } else if matches!(
            resolution,
            ExternalSyncResolution::IdenticalContent | ExternalSyncResolution::Reloaded
        ) {
            self.clear_merge_backup_journal_async(cx);
        }
        if matches!(
            resolution,
            ExternalSyncResolution::Reloaded | ExternalSyncResolution::AutoMerged
        ) {
            self.sync_from_shared_document(cx);
        }
        if matches!(resolution, ExternalSyncResolution::IdenticalContent) {
            self.queue_pane_event(PaneItemEvent::DirtyChanged {
                item_id: self.item_id,
                dirty: self.document.is_dirty(),
            });
        }
        cx.notify();
    }

    /// Automatically convert the local snapshot before merging into an independent, replayable recovery log. This avoids performing creation/fsync operations on the GPUI UI thread.
    ///
    /// Using `merge_backup_generation` to prevent expired writes: If the backup is deleted or
    /// replaced by a new backup before the write operation is completed, the background task will
    /// immediately delete the orphan log files it generated, preventing any contamination of
    /// `self.merge_backup_journal`.
    fn write_merge_backup_journal(&mut self, cx: &mut Context<Self>) {
        self.clear_merge_backup_journal_async(cx);
        let Some(recovery_dir) = self.recovery_dir.clone() else {
            return;
        };
        let backup = self
            .document
            .handle()
            .lock()
            .ok()
            .and_then(|mut controller| controller.take_external_merge_backup());
        let Some(backup) = backup else {
            return;
        };
        let Some(format) = backup.source_format.clone() else {
            return;
        };
        let file_path = self.file_path.clone().or_else(|| {
            let path = backup.identity.canonical_path.clone();
            (!path.as_os_str().is_empty()).then_some(path)
        });
        let format_id = self.format_id.as_str().to_owned();
        let generation = self.merge_backup_generation;

        cx.spawn(async move |this, cx| {
            let written_path = cx
                .background_executor()
                .spawn(async move {
                    let bytes = backup.read_all().ok()?;
                    let source = String::from_utf8(bytes).ok()?;
                    match gmark_document_runtime::ResidentRecoveryJournal::create_formatted(
                        &recovery_dir,
                        file_path,
                        source,
                        format,
                    ) {
                        Ok(journal) => {
                            let mut journal = journal.with_format_id(format_id);
                            match journal.persist_initial_base() {
                                Ok(()) => Some(journal.path().to_path_buf()),
                                Err(error) => {
                                    eprintln!("source merge recovery backup write failed: {error}");
                                    None
                                }
                            }
                        }
                        Err(error) => {
                            eprintln!("source merge recovery backup create failed: {error}");
                            None
                        }
                    }
                })
                .await;

            let Some(path) = written_path else {
                return;
            };
            let accepted = this
                .update(cx, |view, _| {
                    if view.merge_backup_generation == generation {
                        view.merge_backup_journal = Some(path.clone());
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if !accepted {
                cx.background_executor()
                    .spawn(async move { remove_merge_backup_file(&path) })
                    .detach();
            }
        })
        .detach();
    }

    /// Asyncronously clean up the saved/discarded/reloaded recovery copies of merged files that are no longer needed, to avoid blocking the UI thread while deleting files.
    pub(super) fn clear_merge_backup_journal_async(&mut self, cx: &mut Context<Self>) {
        self.merge_backup_generation = self.merge_backup_generation.wrapping_add(1);
        if let Some(path) = self.merge_backup_journal.take() {
            cx.background_executor()
                .spawn(async move { remove_merge_backup_file(&path) })
                .detach();
        }
    }

    /// Sync the cleanup process and restore the copies before merging (only applicable to discard checkpoint paths that do not contain `Context`). Similarly, increment the generation number to invalidate any writes that occurred after the merge.
    pub(super) fn clear_merge_backup_journal(&mut self) {
        self.merge_backup_generation = self.merge_backup_generation.wrapping_add(1);
        if let Some(path) = self.merge_backup_journal.take() {
            remove_merge_backup_file(&path);
        }
    }

    /// After external synchronization, retain/refresh the shared recovery copy: dirty documents are immediately added to the latest snapshot. When returning to a clean state, the logs will be cleared.
    fn sync_recovery_after_external_change(&mut self, cx: &mut Context<Self>) {
        if self.recovery_dir.is_none() || self.document.recovery_state().is_discarded() {
            return;
        }
        let selection = self.document.selection();
        self.enqueue_recovery_snapshot(Some(selection), cx);
    }

    /// Probes the disk file for external changes relative to the opened baseline and enters
    /// conflict state when the file has changed, been truncated, replaced, or removed.
    pub fn poll_external_change(&mut self, cx: &mut Context<Self>) -> bool {
        if self.file_path.is_none() || self.saving || self.reloading {
            return false;
        }
        let changed = matches!(
            self.document.external_change(),
            Ok(ExternalChange::Modified
                | ExternalChange::Truncated { .. }
                | ExternalChange::Replaced
                | ExternalChange::Appended { .. })
        );
        if changed && !self.has_external_conflict {
            self.set_external_conflict_reason(Some(ExternalConflictReason::DiskChanged));
            cx.notify();
        }
        changed
    }

    pub(super) fn handle_external_conflict_detected(&mut self, cx: &mut Context<Self>) {
        let first_conflict = !self.has_external_conflict;
        self.has_external_conflict = true;
        self.external_conflict_reason = Some(ExternalConflictReason::DiskChanged);
        let warning = i18n::external_conflict_save_warning(cx);
        self.status_message = Some(warning.clone());
        if first_conflict {
            let title = i18n::external_conflict_modal_title(cx);
            let detail = i18n::external_conflict_modal_detail(cx, self.file_path.as_deref());
            self.queue_pane_event(PaneItemEvent::Notice {
                item_id: self.item_id,
                level: NoticeLevel::Warning,
                message: warning,
            });
            self.queue_pane_event(PaneItemEvent::RequestOverlay {
                item_id: self.item_id,
                request: OverlayRequest::OpenCustomModal {
                    kind: "external_conflict".into(),
                    title,
                    detail,
                },
            });
        }
        cx.notify();
    }

    /// Scrolls `real_line` into view using exact global pixel offsets in unwrapped mode so
    /// `source_list_origin` and `scroll_handle` update atomically while honoring Sticky Scroll
    /// top inset and bottom clearance.
    pub(super) fn scroll_to_real_line(&mut self, real_line: usize, strategy: ScrollStrategy) {
        let visible_total = self.fold_projection.visible_line_count().max(1);
        let visible_target = self.fold_projection.visible_line_for_real(real_line);
        self.clear_pending_soft_wrap_scroll_intent();
        self.pending_soft_wrap_anchor = None;
        if self.soft_wrap_enabled() {
            if visible_target + 1 >= visible_total && matches!(strategy, ScrollStrategy::Bottom) {
                self.scrollbars.pending_soft_wrap_at_end = true;
                self.wrapped_list_state.scroll_to_end();
            } else {
                if f32::from(self.wrapped_list_state.viewport_bounds().size.height) <= 1.0 {
                    // Preserve real-line intent until wrapped viewport height is measured.
                    self.pending_soft_wrap_anchor = Some(real_line);
                }
                if matches!(strategy, ScrollStrategy::Top) {
                    self.wrapped_list_state.scroll_to(gpui::ListOffset {
                        item_ix: visible_target,
                        offset_in_item: gpui::px(0.0),
                    });
                } else {
                    self.wrapped_list_state
                        .scroll_to_reveal_item(visible_target);
                }
            }
            return;
        }
        let row_height = if self.source_row_height.is_finite() && self.source_row_height > 0.0 {
            self.source_row_height
        } else {
            crate::window::FALLBACK_SOURCE_ROW_HEIGHT
        };
        let sticky_inset_px = self.effective_sticky_inset_px();
        let viewport_h = f32::from(
            self.scroll_handle
                .0
                .borrow()
                .base_handle
                .bounds()
                .size
                .height,
        );
        if viewport_h > 1.0 {
            let bottom_pad = self.scrollbars.last_bottom_padding_px;
            let total_content_h = visible_total as f64 * row_height as f64 + bottom_pad as f64;
            let max_global_px = (total_content_h - viewport_h as f64).max(0.0);
            let item_top_px = visible_target as f64 * row_height as f64;
            let item_bottom_px = item_top_px + row_height as f64;
            let top_inset = (sticky_inset_px as f64)
                .clamp(0.0, (viewport_h as f64 - row_height as f64).max(0.0));
            let bottom_clearance = bottom_pad as f64;
            let usable_h =
                (viewport_h as f64 - top_inset - bottom_clearance).max(row_height as f64);
            let current_global_px = self.global_scroll_offset_y();

            let target_global_px = match strategy {
                ScrollStrategy::Top => item_top_px - top_inset,
                ScrollStrategy::Center => {
                    let visible_top_px = current_global_px + top_inset;
                    let visible_bottom_px =
                        current_global_px + (viewport_h as f64 - bottom_clearance);
                    // Visibility-first: keep scroll stationary when the full row is already clear
                    // of both Sticky Scroll and bottom clearance (e.g. clicking a visible gutter
                    // line or stepping between visible rows must not recenter away from pointer).
                    if item_top_px >= visible_top_px - 0.01
                        && item_bottom_px <= visible_bottom_px + 0.01
                    {
                        return;
                    }
                    item_top_px - top_inset - (usable_h - row_height as f64) * 0.5
                }
                ScrollStrategy::Bottom => {
                    if visible_target + 1 >= visible_total {
                        max_global_px
                    } else {
                        item_bottom_px - (viewport_h as f64 - bottom_clearance)
                    }
                }
                ScrollStrategy::Nearest => {
                    let visible_top_px = current_global_px + top_inset;
                    let visible_bottom_px =
                        current_global_px + (viewport_h as f64 - bottom_clearance);
                    if item_top_px < visible_top_px - 0.01 {
                        item_top_px - top_inset
                    } else if item_bottom_px > visible_bottom_px + 0.01 {
                        item_bottom_px - (viewport_h as f64 - bottom_clearance)
                    } else {
                        return;
                    }
                }
            };
            if (target_global_px.clamp(0.0, max_global_px) - current_global_px).abs() <= 0.25 {
                return;
            }
            self.scroll_unwrapped_to_global_px(
                target_global_px,
                visible_total,
                row_height,
                bottom_pad,
            );
            return;
        }
        let sticky_rows = (sticky_inset_px / row_height).ceil() as usize;
        self.source_list_origin = source_list_origin_for_target(visible_total, visible_target);
        let local_idx = visible_target.saturating_sub(self.source_list_origin);
        self.scroll_handle
            .scroll_to_item_with_offset(local_idx, strategy, sticky_rows);
    }

    /// Slides `source_list_origin` and compensates `scroll_offset_y` when wheel scrolling approaches
    /// either edge of the 50,000-row GPUI `uniform_list` window, preventing large files from stalling.
    pub(super) fn rebalance_source_list_window(
        &mut self,
        visible_total: usize,
        row_height: f32,
    ) -> bool {
        if self.soft_wrap_enabled()
            || visible_total <= SOURCE_LIST_WINDOW_ROWS
            || !row_height.is_finite()
            || row_height <= 0.0
        {
            return false;
        }
        // `deferred_scroll_to_item` has not been consumed by `UniformList::prepaint` yet.
        // `offset.y` remains in its original position. If a rebalancing occurs now, the error that
        // was previously moved to the end of the text will be brought back to the top. This will
        // affect `source_list_origin`, which is currently at the end of the text.
        if self
            .scroll_handle
            .0
            .borrow()
            .deferred_scroll_to_item
            .is_some()
        {
            return false;
        }
        let max_origin = visible_total.saturating_sub(SOURCE_LIST_WINDOW_ROWS);
        let scroll = self.scroll_handle.0.borrow().base_handle.clone();
        let bounds = scroll.bounds();
        let viewport_h = f32::from(bounds.size.height);
        if viewport_h <= 1.0 {
            return false;
        }
        let visible_rows = (viewport_h / row_height).ceil().max(1.0) as usize;
        let offset = scroll.offset();
        let local_top = (-f32::from(offset.y) / row_height).max(0.0).floor() as usize;
        let near_bottom = self.source_list_origin < max_origin
            && local_top
                .saturating_add(visible_rows)
                .saturating_add(SOURCE_WINDOW_REBALANCE_MARGIN)
                >= SOURCE_LIST_WINDOW_ROWS;
        let near_top = self.source_list_origin > 0 && local_top < SOURCE_WINDOW_REBALANCE_MARGIN;
        if !near_bottom && !near_top {
            return false;
        }
        let global_top = self
            .source_list_origin
            .saturating_add(local_top)
            .min(visible_total.saturating_sub(1));
        let next_origin = source_list_origin_for_target(visible_total, global_top);
        if next_origin == self.source_list_origin {
            return false;
        }
        let delta_rows = next_origin as isize - self.source_list_origin as isize;
        self.source_list_origin = next_origin;
        let compensated_y = (f32::from(offset.y) + delta_rows as f32 * row_height).min(0.0);
        scroll.set_offset(gpui::point(offset.x, gpui::px(compensated_y)));
        true
    }

    /// Projects the shared document's active selection onto all currently mounted `SourceLine` rows.
    ///
    /// Covers multi-line slices (`start_col..line_len`, full `0..line_len` middle rows, `0..end_col`)
    /// as well as host-initiated single-line selections (such as `Ctrl+A` or gutter line select)
    /// that differ from a row's local `selected_range`, clearing stale projections everywhere else.
    pub(super) fn sync_projected_selections(&mut self, cx: &mut Context<Self>) {
        let selection = self.document.selection();
        let sel_range = selection.range();
        let reversed = selection.reversed();
        let multi_line = self.has_cross_line_selection();
        let mounted_lines: Vec<usize> = self.row_lines.keys().copied().collect();
        for line in &mounted_lines {
            let _ = self.ensure_row_window(*line);
        }

        for line in mounted_lines {
            let Some(entity) = self.row_lines.get(&line).cloned() else {
                continue;
            };
            let local_slice = if !sel_range.is_empty() {
                self.row_cache.get(&line).and_then(|row_win| {
                    let start = sel_range.start.max(row_win.content_range.start);
                    let end = sel_range.end.min(row_win.content_range.end);
                    (start < end).then(|| {
                        let local_start = (start - row_win.content_range.start) as usize;
                        let local_end = (end - row_win.content_range.start) as usize;
                        local_start..local_end
                    })
                })
            } else {
                None
            };
            let projected = if multi_line {
                local_slice
            } else {
                local_slice.filter(|slice| entity.read(cx).selected_range() != *slice)
            };
            entity.update(cx, |source_line, cx| {
                source_line.set_projected_selection(projected, reversed, cx);
            });
        }
    }

    pub(super) fn sync_localized_placeholders(&mut self, cx: &mut Context<Self>) {
        let find_ph = i18n::find_placeholder(cx);
        let replace_ph = i18n::replace_placeholder(cx);
        let goto_ph = i18n::go_to_placeholder(cx);
        self.search_input
            .update(cx, |input, cx| input.set_placeholder(find_ph, cx));
        self.replace_input
            .update(cx, |input, cx| input.set_placeholder(replace_ph, cx));
        self.go_to_input
            .update(cx, |input, cx| input.set_placeholder(goto_ph, cx));
    }

    pub(super) fn start_controller_event_subscription(&mut self, cx: &mut Context<Self>) {
        self.controller_event_task = Task::ready(());
        self.controller_events = None;
        let Ok((document_id, subscription)) = self.document.subscribe_events() else {
            return;
        };
        self.controller_events = Some(subscription);
        self.controller_event_task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                let stop = this
                    .update(cx, |view, cx| {
                        view.poll_shared_document_events(document_id, cx)
                    })
                    .unwrap_or(true);
                if stop {
                    break;
                }
            }
        });
    }
}

/// Restore the backup file before merging; if it no longer exists, it is considered an idempotent success.
fn remove_merge_backup_file(path: &std::path::Path) {
    if let Err(error) = std::fs::remove_file(path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("source merge recovery backup cleanup failed: {error}");
    }
}
