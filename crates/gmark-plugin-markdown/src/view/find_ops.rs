// @author kongweiguang

//! `MarkdownView` 查找替换操作、Go-To-Line 跳转、大纲导航历史与 GFM 表格插入。

use gmark_document_core::{SourceAffinity, SourceSelection};
use gpui::{App, Context, EntityId, Focusable as _, SharedString, Window};

use crate::find_replace::{
    FindSearchJob, MarkdownFindOptions, apply_replace_all, apply_replace_single,
    is_complex_regex_search,
};

use super::mode::MarkdownNavigationEntry;
use super::{CrossBlockSelection, MarkdownView, MarkdownViewEvent};

const MAX_NAVIGATION_HISTORY: usize = 32;

impl MarkdownView {
    /// 打开查找栏（可选展开替换行，只读态下自动抑制替换行）并将焦点置于查找 `TextInput`。
    pub fn open_find(&mut self, with_replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.go_to_visible = false;
        self.find_state.sync_localized_placeholders(cx);
        self.find_state
            .open(with_replace && !self.is_editing_blocked());
        if self.is_editing_blocked() {
            self.find_state.replace_visible = false;
        }
        let focus = self.find_state.query_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.refresh_find_matches_async(cx);
        self.bump_accessibility_revision();
        cx.notify();
    }

    /// 关闭查找与替换栏，清理高亮并将焦点还给主文档视图。
    pub fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_state.close();
        self.clear_find_highlights(cx);
        window.focus(&self.focus_handle, cx);
        self.bump_accessibility_revision();
        cx.notify();
    }

    /// 切换查找选项（大小写 / 全词 / 正则）并即时重算高亮。
    pub fn toggle_find_option(
        &mut self,
        mutate: impl FnOnce(&mut MarkdownFindOptions),
        cx: &mut Context<Self>,
    ) {
        mutate(&mut self.find_state.options);
        self.refresh_find_matches_async(cx);
        cx.notify();
    }

    /// 重新计算查找：关闭时跳过；普通查询同步完成，复杂正则只保留单飞后台任务。
    pub(super) fn refresh_find_matches_async(&mut self, cx: &mut Context<Self>) {
        if !self.find_state.visible {
            self.find_state.cancel_background_search();
            return;
        }
        let query = self.find_state.query(cx);
        let options = self.find_state.options;
        let snapshot = self.document.resident_snapshot();
        let text_len = snapshot
            .as_ref()
            .map(|snapshot| snapshot.len())
            .unwrap_or_else(|| self.document.len() as usize);
        if query.is_empty() || !is_complex_regex_search(&query, options, text_len) {
            self.recompute_find_highlights(cx);
            return;
        }
        let Some(snapshot) = snapshot else {
            self.recompute_find_highlights(cx);
            return;
        };
        let revision = snapshot.revision().get();
        let Some(job) = self
            .find_state
            .begin_background_search(&query, options, revision, cx)
        else {
            self.sync_find_highlights_to_surfaces(cx);
            cx.notify();
            return;
        };
        let worker_job: FindSearchJob = job.clone();
        let task = cx.spawn(async move |weak_view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let text = snapshot.text();
                    crate::find_replace::compute_find_matches(
                        &text,
                        &worker_job.query,
                        worker_job.options,
                    )
                })
                .await;
            let _ = weak_view.update(cx, |this, cx| {
                let current_revision = this.document.revision();
                if this
                    .find_state
                    .complete_background_search(&job, result, current_revision, cx)
                {
                    this.find_matches_revision = current_revision;
                    this.sync_find_highlights_to_surfaces(cx);
                    cx.notify();
                }
            });
        });
        self.find_state.background_task = Some(task);
        self.sync_find_highlights_to_surfaces(cx);
        cx.notify();
    }

    /// 派生状态确认修订变化后，仅在复杂正则查询可见时启动/替换单飞后台任务。
    pub(super) fn schedule_pending_find_background(&mut self, cx: &mut Context<Self>) {
        if !self.find_state.visible {
            return;
        }
        let query = self.find_state.query(cx);
        if query.is_empty() {
            return;
        }
        let snapshot = self.document.resident_snapshot();
        let text_len = snapshot
            .as_ref()
            .map(|snapshot| snapshot.len())
            .unwrap_or_else(|| self.document.len() as usize);
        if is_complex_regex_search(&query, self.find_state.options, text_len) {
            self.refresh_find_matches_async(cx);
        }
    }

    /// 文档变化后的查找刷新：关闭时不做全文物化，复杂正则交给单飞后台任务。
    pub(super) fn refresh_find_after_document_change(&mut self, cx: &mut Context<Self>) {
        if !self.find_state.visible {
            return;
        }
        if self.find_state.background_search_pending() {
            self.sync_find_highlights_to_surfaces(cx);
            return;
        }
        self.recompute_find_highlights(cx);
        self.schedule_pending_find_background(cx);
    }

    /// 跳转到下一条或上一条查找命中，同步更新共享文档选区与高亮。
    pub fn step_find(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        let Some(hit) = self.find_state.step(forward).cloned() else {
            return false;
        };
        let selection = SourceSelection::from_range(
            (hit.byte_range.start as u64)..(hit.byte_range.end as u64),
            false,
        );
        let _ = self.document.set_selection(selection);
        self.active_source_line = hit.line;
        self.live_cursor_position = None;
        self.live_selection_chars = None;
        if self.tree.is_virtual() {
            let line = hit.line;
            let _ = self.ensure_virtual_root_for_source_line(line, cx);
            if let Some(entity_id) = self.block_entity_for_source_line(line, cx) {
                self.active_block_id = Some(entity_id);
                self.pending_rendered_scroll_target = Some(entity_id);
                self.pending_rendered_scroll_source_line = Some(line);
                self.pending_rendered_scroll_line_settle = None;
            }
        }
        self.sync_find_highlights_to_surfaces(cx);
        self.request_typewriter_scroll();
        cx.notify();
        true
    }

    /// 替换当前激活查找命中并同步共享文档与兄弟窗格。
    pub fn replace_current_match(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_editing_blocked() || self.has_pending_recovery_input() {
            return false;
        }
        if self.document.revision() != self.find_matches_revision {
            self.recompute_find_highlights(cx);
            return false;
        }
        let Some((text, revision)) = self.text_snapshot_with_revision() else {
            return false;
        };
        if revision != self.find_matches_revision {
            self.recompute_find_highlights(cx);
            return false;
        }
        let replacement = self.find_state.replacement(cx);
        let Some((updated, caret)) = apply_replace_single(
            &text,
            &self.find_state.matches,
            self.find_state.active_index,
            &replacement,
        ) else {
            return false;
        };
        self.commit_replaced_text_at(revision, &updated, caret, cx)
    }

    /// 一次性替换全部查找命中，返回替换次数。
    pub fn replace_all_matches(&mut self, cx: &mut Context<Self>) -> usize {
        if self.is_editing_blocked() || self.has_pending_recovery_input() {
            return 0;
        }
        if self.document.revision() != self.find_matches_revision {
            self.recompute_find_highlights(cx);
            return 0;
        }
        let Some((text, revision)) = self.text_snapshot_with_revision() else {
            return 0;
        };
        if revision != self.find_matches_revision {
            self.recompute_find_highlights(cx);
            return 0;
        }
        let replacement = self.find_state.replacement(cx);
        let Some((updated, count)) =
            apply_replace_all(&text, &self.find_state.matches, &replacement)
        else {
            return 0;
        };
        if self.commit_replaced_text_at(revision, &updated, 0, cx) {
            count
        } else {
            0
        }
    }

    /// 打开 Go-To-Line 浮动输入栏并聚焦其 `TextInput`。
    pub fn open_go_to_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_state.close();
        self.go_to_visible = true;
        let placeholder =
            SharedString::from(crate::i18n::markdown_strings(cx).go_to_line_placeholder);
        self.go_to_input.update(cx, |input, cx| {
            if input.options().placeholder != placeholder {
                input.set_placeholder(placeholder, cx);
            }
        });
        let focus = self.go_to_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.bump_accessibility_revision();
        cx.notify();
    }

    /// 跳转到指定 0-based 源码行并记录导航历史（供大纲跳转与 Go-To-Line 共用）。
    ///
    /// 同时驱动源码列（`source_scroll_handle`）按源码行号居中滚动与渲染列（`rendered_scroll_handle`）
    /// 按目标块对应的可见渲染行索引滚入视野，确保 `Live` / `Preview` / `Split` / `Source` 四种模式均真实滚动。
    pub fn jump_to_source_line(
        &mut self,
        zero_based_line: usize,
        heading_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let (prev_line, prev_col) = self.cursor_line_and_column();
        self.push_back_history(MarkdownNavigationEntry {
            line: prev_line,
            column: prev_col,
            heading_id: None,
        });
        let clamped_line =
            zero_based_line.min(self.document.line_count().saturating_sub(1) as usize);
        let _ = self.ensure_virtual_root_for_source_line(clamped_line, cx);
        self.active_source_line = clamped_line;
        if let Some(range) = self.document.line_range(clamped_line as u64) {
            let selection = SourceSelection::collapsed(range.start, SourceAffinity::Before);
            let _ = self.document.set_selection(selection);
        }
        let heading_entity = heading_id.as_deref().and_then(|target_id| {
            self.tree
                .visible_blocks()
                .iter()
                .find(|visible| {
                    visible
                        .entity
                        .read(cx)
                        .presentation_fold_key
                        .as_ref()
                        .map(gpui::SharedString::as_ref)
                        == Some(target_id)
                })
                .map(|visible| visible.entity.entity_id())
        });
        let target_entity =
            heading_entity.or_else(|| self.block_entity_for_source_line(clamped_line, cx));
        if let Some(entity_id) = target_entity {
            // 任何导航入口（大纲点击、标题锚点、虚拟跳转与 Go-To-Line）在解析/物化目标后、
            // 计算渲染滚动偏移前统一展开折叠祖先，避免目标仍隐藏或被包含在内。
            self.expand_collapsed_heading_ancestors(entity_id, cx);
            self.active_block_id = Some(entity_id);
            if heading_entity.is_some() {
                self.sync_live_cursor_and_selection(cx);
            } else {
                // GoToLine / 行号跳转允许落到多行块内部，保留共享文档精确行号而非回退到块首行。
                self.live_cursor_position = None;
                self.live_selection_chars = None;
            }
            self.pending_rendered_scroll_target = Some(entity_id);
            self.pending_rendered_scroll_source_line = Some(clamped_line);
            // 显式 GoToLine 请求取代旧的行级 settle，防止旧目标残留到下一次渲染。
            self.pending_rendered_scroll_line_settle = None;
        } else {
            self.live_cursor_position = None;
            self.live_selection_chars = None;
            self.pending_rendered_scroll_target = None;
            self.pending_rendered_scroll_source_line = None;
            self.pending_rendered_scroll_line_settle = None;
        }
        self.source_surface.update(cx, |source, cx| {
            source.navigate_to_line_and_column(clamped_line, 0, cx);
        });
        self.request_typewriter_scroll();
        self.bump_accessibility_revision();
        cx.notify();
    }

    /// 将 0-based 源码行号解析到所属 `DocumentTree` 块实体，优先用当前修订 `PreparedProjection`
    /// 的按行定位接口，缺失或过期时回退至块首行扫描。
    pub(super) fn block_entity_for_source_line(
        &self,
        zero_based_line: usize,
        cx: &App,
    ) -> Option<EntityId> {
        if self
            .prepared_projection
            .as_ref()
            .is_some_and(|projection| projection.revision().get() == self.document.revision())
            && let Some(descriptor) = self.source_line_descriptor(zero_based_line)
            && let Some(entity_id) = descriptor.entity_id
        {
            return Some(entity_id);
        }

        let visible = self.tree.visible_blocks();
        let mut best: Option<EntityId> = None;
        for item in visible {
            let entity_id = item.entity.entity_id();
            let start_line = self.block_start_line_zero_based(entity_id, cx);
            if start_line <= zero_based_line {
                best = Some(entity_id);
            } else {
                break;
            }
        }
        best.or_else(|| visible.first().map(|item| item.entity.entity_id()))
    }

    /// 在文档末尾插入指定行列数的 GFM 表格并提交到共享文档。
    pub fn insert_gfm_table(
        &mut self,
        rows: usize,
        columns: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_editing_blocked() {
            return false;
        }
        if !self.ensure_full_tree_for_structural_command(cx) {
            return false;
        }
        let rows = rows.max(1);
        let columns = columns.max(1);
        let header = (1..=columns)
            .map(|idx| format!("Column {idx}"))
            .collect::<Vec<_>>()
            .join(" | ");
        let divider = vec!["---"; columns].join(" | ");
        let mut lines = vec![format!("| {header} |"), format!("| {divider} |")];
        for _ in 0..rows {
            let cells = vec![" "; columns].join(" | ");
            lines.push(format!("| {cells} |"));
        }
        let table_md = lines.join("\n");
        let Some((current, revision)) = self.text_snapshot_with_revision() else {
            return false;
        };
        let next = if current.trim().is_empty() {
            format!("{table_md}\n")
        } else if current.ends_with("\n\n") {
            format!("{current}{table_md}\n")
        } else if current.ends_with('\n') {
            format!("{current}\n{table_md}\n")
        } else {
            format!("{current}\n\n{table_md}\n")
        };
        self.commit_replaced_text_at(revision, &next, next.len(), cx)
    }

    /// 测试辅助：以当前修订提交整文替换，保留待恢复拒绝与查找命中刷新语义。
    #[cfg(test)]
    pub(super) fn commit_replaced_text(
        &mut self,
        updated: &str,
        caret: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let revision = self.document.revision();
        self.commit_replaced_text_at(revision, updated, caret, cx)
    }

    /// 以调用方读取正文时的 revision 提交整树替换；修订前进或待恢复时拒绝写入并刷新查找命中。
    pub(super) fn commit_replaced_text_at(
        &mut self,
        expected_revision: u64,
        updated: &str,
        caret: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.has_pending_recovery_input() {
            return false;
        }
        let Ok(Some((revision, _))) = self
            .document
            .commit_minimal_text_change_at(expected_revision, updated)
        else {
            if self.document.revision() != expected_revision {
                self.recompute_find_highlights(cx);
            }
            return false;
        };
        self.last_observed_revision = revision.0;
        let selection = SourceSelection::collapsed(caret as u64, SourceAffinity::After);
        let _ = self.document.set_selection(selection);
        self.sync_source_surface_from_shared(cx);
        self.rebuild_projection_from_document(cx);
        self.refresh_footnote_registry(cx);
        self.sync_derived_after_tree_ready(cx);
        self.schedule_recovery_persist(cx);
        self.bump_accessibility_revision();
        cx.emit(MarkdownViewEvent::ContentChanged {
            revision: revision.0,
            dirty: self.document.is_dirty(),
        });
        cx.notify();
        true
    }

    /// 返回完整 Markdown 规范源码快照，供桌面宿主导出 HTML / PDF / PNG 直接读取。
    #[must_use]
    pub fn markdown_source_snapshot(&self, _cx: &App) -> String {
        self.document.text()
    }

    /// 返回当前选中范围对应的 Markdown 片段（支持单块选区、跨块选区与源码选区），供导出选区使用。
    #[must_use]
    pub fn selected_markdown_snapshot(&self, cx: &App) -> Option<String> {
        if let Some(cross) = &self.cross_block_selection {
            let selected = self.collect_cross_block_selected_markdown(cross, cx);
            if !selected.is_empty() {
                return Some(selected);
            }
        }
        if self.view_mode == super::MarkdownViewMode::Source
            && let Some(selected) = self.source_surface.read(cx).selected_text_snapshot(cx)
        {
            return Some(selected);
        }
        if let Some(active_id) = self.active_block_id
            && let Some(block) = self.tree.block_entity_by_id(active_id)
        {
            let blk = block.read(cx);
            let range = blk.selected_range.clone();
            if !range.is_empty() {
                let text = blk.selectable_display_text();
                let start = range.start.min(text.len());
                let end = range.end.min(text.len()).max(start);
                if text.is_char_boundary(start) && text.is_char_boundary(end) && end > start {
                    return Some(text[start..end].to_owned());
                }
            }
        }
        let source_range = self.document.selection().range();
        if source_range.end > source_range.start {
            let full = self.document.text();
            let start = (source_range.start as usize).min(full.len());
            let end = (source_range.end as usize).min(full.len()).max(start);
            if full.is_char_boundary(start) && full.is_char_boundary(end) && end > start {
                return Some(full[start..end].to_owned());
            }
        }
        None
    }

    fn collect_cross_block_selected_markdown(
        &self,
        selection: &CrossBlockSelection,
        cx: &App,
    ) -> String {
        if self.tree.is_virtual() {
            return self
                .virtual_cross_block_selected_markdowns(selection, cx)
                .join("\n");
        }
        let visible = self.visible_blocks_after_folds(cx);
        let Some(anchor_idx) = visible
            .iter()
            .position(|item| item.entity.entity_id() == selection.anchor_block)
        else {
            return String::new();
        };
        let Some(head_idx) = visible
            .iter()
            .position(|item| item.entity.entity_id() == selection.head_block)
        else {
            return String::new();
        };
        let (start_idx, start_off, end_idx, end_off) = if anchor_idx <= head_idx {
            (
                anchor_idx,
                selection.anchor_offset,
                head_idx,
                selection.head_offset,
            )
        } else {
            (
                head_idx,
                selection.head_offset,
                anchor_idx,
                selection.anchor_offset,
            )
        };
        let mut parts = Vec::new();
        for (idx, item) in visible
            .iter()
            .enumerate()
            .skip(start_idx)
            .take(end_idx - start_idx + 1)
        {
            let text = item.entity.read(cx).selectable_clean_text().to_owned();
            let slice = if idx == start_idx && idx == end_idx {
                safe_utf8_slice(&text, start_off, end_off)
            } else if idx == start_idx {
                safe_utf8_slice(&text, start_off, text.len())
            } else if idx == end_idx {
                safe_utf8_slice(&text, 0, end_off)
            } else {
                text.as_str()
            };
            parts.push(slice.to_owned());
        }
        parts.join("\n")
    }

    fn push_back_history(&mut self, entry: MarkdownNavigationEntry) {
        self.back_history.push(entry);
        if self.back_history.len() > MAX_NAVIGATION_HISTORY {
            let excess = self.back_history.len() - MAX_NAVIGATION_HISTORY;
            self.back_history.drain(0..excess);
        }
        self.forward_history.clear();
    }
}

fn safe_utf8_slice(text: &str, start: usize, end: usize) -> &str {
    let mut s = start.min(text.len());
    while s > 0 && !text.is_char_boundary(s) {
        s -= 1;
    }
    let mut e = end.min(text.len()).max(s);
    while e < text.len() && !text.is_char_boundary(e) {
        e += 1;
    }
    &text[s..e]
}
