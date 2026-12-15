// @author kongweiguang

//! Virtual row cache, `SourceLine` mounting, peer synchronization, and background syntax highlighting.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use gmark_document_core::DocumentRevision;
use gmark_document_runtime::{
    ControllerError, DocumentId, ExternalConflictReason, ExternalSyncResolution,
};
use gmark_paged_document::ExternalChange;
use gmark_plugin_sdk::{NoticeLevel, OverlayRequest, PaneItemEvent};
use gmark_ui::text::{SourceLayoutIdentity, SourceLine, SourceLineEvent};
use gpui::{App, AppContext as _, Context, Entity, ScrollStrategy, Task};

use crate::highlight::{compute_highlight_batch, highlight_language_key};
use crate::i18n;
use crate::shared_doc::{
    events_include_body_change, events_latest_external_conflict_sequence,
    events_latest_external_sync_conflict, events_latest_external_sync_resolution,
    events_saved_identity,
};
use crate::window::{
    BoundedLineWindow, MAX_SOURCE_CACHED_ROWS, SOURCE_LIST_WINDOW_ROWS, read_bounded_line_window,
    source_list_origin_for_target,
};

const HIGHLIGHT_CONTEXT_PADDING_LINES: usize = 48;
const SOURCE_WINDOW_REBALANCE_MARGIN: usize = 5_000;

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
        let soft_wrap = self.soft_wrap;

        if let Some(existing) = self.row_lines.get(&line).cloned() {
            // 同行文档内容变化与活跃 IME 组合态冲突时必须先拒绝组合，避免旧组合文本
            // 在提交时按新行窗口反向 diff 覆盖兄弟视图刚写入的内容；拒绝后仍同步行文本。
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

    /// Clears decoded line windows while keeping any `SourceLine` with an active IME session alive.
    pub(super) fn invalidate_row_cache(&mut self) {
        self.row_cache.clear();
        self.h_width_cache_key = None;
        self.highlight.invalidate();
    }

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

    /// 校验行窗口仍对应当前文档的同一行与原文；修订漂移但原文未变时需由调用方
    /// 先确认行范围未移动，内容或边界失配则拒绝把本地 diff 写回共享正文。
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

    /// 监听层上报静默冲突：保留编辑/焦点/恢复日志，只停该文档自动写盘，不弹旧式模态。
    pub fn apply_external_sync_conflict(
        &mut self,
        reason: ExternalConflictReason,
        cx: &mut Context<Self>,
    ) {
        self.set_external_conflict_reason(Some(reason));
        cx.notify();
    }

    /// 监听层完成静默刷新/合并/冲突解除后清理状态并在磁盘已接纳正文时清理旧副本，按类型同步内容与恢复副本。
    pub fn apply_external_sync_resolution(
        &mut self,
        _revision: DocumentRevision,
        _dirty: bool,
        resolution: ExternalSyncResolution,
        cx: &mut Context<Self>,
    ) {
        self.set_external_conflict_reason(None);
        if matches!(resolution, ExternalSyncResolution::AutoMerged) {
            self.write_merge_backup_journal();
        } else if matches!(
            resolution,
            ExternalSyncResolution::IdenticalContent | ExternalSyncResolution::Reloaded
        ) {
            self.clear_merge_backup_journal();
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

    /// 将自动合并前本地快照写成独立可重放恢复日志，确保仍可找回合并前版本；
    /// 当前文档的恢复主日志继续记录合并后的脏内容。
    fn write_merge_backup_journal(&mut self) {
        self.clear_merge_backup_journal();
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
        let Ok(bytes) = backup.read_all() else {
            return;
        };
        let Ok(source) = String::from_utf8(bytes) else {
            return;
        };
        let file_path = self.file_path.clone().or_else(|| {
            let path = backup.identity.canonical_path.clone();
            (!path.as_os_str().is_empty()).then_some(path)
        });
        let format_id = self.format_id.as_str().to_owned();
        match gmark_document_runtime::ResidentRecoveryJournal::create_formatted(
            &recovery_dir,
            file_path,
            source,
            format,
        ) {
            Ok(journal) => {
                let mut journal = journal.with_format_id(format_id);
                match journal.persist_initial_base() {
                    Ok(()) => self.merge_backup_journal = Some(journal.path().to_path_buf()),
                    Err(error) => {
                        eprintln!("source merge recovery backup write failed: {error}")
                    }
                }
            }
            Err(error) => {
                eprintln!("source merge recovery backup create failed: {error}")
            }
        }
    }

    /// 清理已保存/丢弃/重载不再需要的合并前恢复副本，避免陈旧会话残留。
    pub(super) fn clear_merge_backup_journal(&mut self) {
        if let Some(path) = self.merge_backup_journal.take()
            && let Err(error) = std::fs::remove_file(&path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("source merge recovery backup cleanup failed: {error}");
        }
    }

    /// 外部同步后保留/刷新共享恢复副本：脏文档立即入队最新快照，回到干净态则清理日志。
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

    pub(super) fn scroll_to_real_line(&mut self, real_line: usize, strategy: ScrollStrategy) {
        let visible_total = self.fold_projection.visible_line_count().max(1);
        let visible_target = self.fold_projection.visible_line_for_real(real_line);
        self.source_list_origin = source_list_origin_for_target(visible_total, visible_target);
        let local_idx = visible_target.saturating_sub(self.source_list_origin);
        self.scroll_handle.scroll_to_item(local_idx, strategy);
    }

    /// Slides `source_list_origin` and compensates `scroll_offset_y` when wheel scrolling approaches
    /// either edge of the 50,000-row GPUI `uniform_list` window, preventing large files from stalling.
    pub(super) fn rebalance_source_list_window(
        &mut self,
        visible_total: usize,
        row_height: f32,
    ) -> bool {
        if visible_total <= SOURCE_LIST_WINDOW_ROWS || !row_height.is_finite() || row_height <= 0.0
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

    /// Schedules cancellable background syntax highlighting for the currently visible lines.
    ///
    /// Cancels any stale in-flight batch when `visible` already hits `covers()` and skips
    /// restarting when an identical or superset batch is already pending, preventing ping-pong
    /// redraw loops between GPUI measurement probes and scrolled viewports.
    pub(super) fn schedule_highlight_for_visible(
        &mut self,
        visible: Range<usize>,
        cx: &mut Context<Self>,
    ) {
        let Some(language) = highlight_language_key(self.source_language) else {
            return;
        };
        let revision = self.document.revision();
        if self.highlight.covers(revision, &visible) {
            self.highlight.cancel_in_flight();
            return;
        }
        if self.highlight.is_pending_for(revision, &visible) {
            return;
        }
        let total_lines = self.line_count();
        let context_start = visible
            .start
            .saturating_sub(HIGHLIGHT_CONTEXT_PADDING_LINES);
        let context_end = visible
            .end
            .saturating_add(HIGHLIGHT_CONTEXT_PADDING_LINES)
            .min(total_lines);
        let mut rows = Vec::with_capacity(context_end.saturating_sub(context_start));
        for line in context_start..context_end {
            if let Some(row_win) = self.ensure_row_window(line) {
                rows.push((line, row_win.text.to_string()));
            }
        }
        let (generation, cancel_flag) = self.highlight.begin_batch_for(revision, visible.clone());
        self.highlight.task = cx.spawn(async move |this, cx| {
            let output = cx
                .background_spawn(async move {
                    compute_highlight_batch(Some(language), revision, &rows, &cancel_flag)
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
                    let lang_key = highlight_language_key(view.source_language);
                    for (&line, entity) in &view.row_lines {
                        let (ctx, spans) = view.highlight.line_highlight(line);
                        entity.update(cx, |source_line, cx| {
                            source_line.set_syntax_highlight(lang_key, ctx, spans, cx);
                        });
                    }
                    cx.notify();
                }
            });
        });
    }
}
