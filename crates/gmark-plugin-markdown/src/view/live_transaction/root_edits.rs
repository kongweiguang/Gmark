// @author kongweiguang

use super::*;

impl MarkdownView {
    /// 根身份序列未变时只刷新并序列化活动根块；不克隆基线列表也不扫描全部根文本。
    /// 待恢复期间若规划为空则放弃载荷，但仍为已有权威脏编辑保留恢复日志调度。
    pub(super) fn commit_selected_root_changes(
        &mut self,
        base_revision: u64,
        cx: &mut Context<Self>,
    ) {
        let pending = self.pending_live_recovery.is_some();
        let mut indices = Vec::new();
        if pending {
            // 已处于待恢复状态时以完整可见树为准刷新确认载荷，恢复路径允许全根扫描。
            indices.extend(0..self.tree.root_count());
        } else if let Some(index) = self.active_root_index(cx) {
            indices.push(index);
        }
        if indices.is_empty() {
            indices.extend(0..self.tree.root_count());
        }
        indices.sort_unstable();
        indices.dedup();

        let Some(snapshot) = self.document.resident_snapshot() else {
            self.enter_pending_live_recovery(
                base_revision,
                "live range transaction requires a resident snapshot".to_owned(),
                Vec::new(),
                cx,
            );
            return;
        };
        let chain = if snapshot.revision().get() == base_revision {
            Vec::new()
        } else {
            match self
                .document
                .mutation_chain_for_revisions(base_revision, snapshot.revision().get())
            {
                Some(chain) => chain,
                None => {
                    self.enter_pending_live_recovery(
                        base_revision,
                        "stale revision mutation chain is unavailable".to_owned(),
                        Vec::new(),
                        cx,
                    );
                    return;
                }
            }
        };
        let source = RelocatedLiveSource {
            snapshot: &snapshot,
            chain: &chain,
        };
        let mut baselines = Vec::with_capacity(indices.len());
        let mut updates = Vec::with_capacity(indices.len());
        for &index in &indices {
            let Some(baseline) = self.tree.live_root_baseline_at_current(index) else {
                self.enter_pending_live_recovery(
                    base_revision,
                    "live root mapping could not be verified".to_owned(),
                    Vec::new(),
                    cx,
                );
                return;
            };
            let Some(update) = self.tree.refresh_root_update_at(index, cx) else {
                self.enter_pending_live_recovery(
                    base_revision,
                    "live root update could not be refreshed".to_owned(),
                    Vec::new(),
                    cx,
                );
                return;
            };
            baselines.push(baseline);
            updates.push(update);
        }
        let mut edits = match plan_root_edits(&source, &baselines, &updates) {
            Ok(edits) => edits,
            Err(()) => {
                self.enter_pending_live_recovery(
                    base_revision,
                    "live root mapping could not be verified".to_owned(),
                    Vec::new(),
                    cx,
                );
                return;
            }
        };
        // 结构命令可能不更新 active_block_id；只在元数据重建或表格单元数变化时，
        // 用 O(1) 元数据指纹筛选候选根块，普通输入不扫描全部根文本。
        if edits.is_empty() && self.pending_live_recovery.is_none() {
            let metadata_probe = self.tree.metadata_rebuilt_since_binding()
                || self.table_cells.len() != self.live_observed_table_cell_count;
            if metadata_probe {
                let mut probe_indices = Vec::new();
                for index in 0..self.tree.root_count() {
                    let Some(baseline_tag) = self.tree.live_root_meta_tag_at(index) else {
                        continue;
                    };
                    let Some(current_tag) = self.tree.root_meta_tag_at(index, cx) else {
                        continue;
                    };
                    if baseline_tag != current_tag {
                        probe_indices.push(index);
                    }
                }
                if !probe_indices.is_empty() {
                    indices = probe_indices;
                    baselines.clear();
                    updates.clear();
                    for &index in &indices {
                        let Some(baseline) = self.tree.live_root_baseline_at_current(index) else {
                            self.enter_pending_live_recovery(
                                base_revision,
                                "live root mapping could not be verified".to_owned(),
                                Vec::new(),
                                cx,
                            );
                            return;
                        };
                        let Some(update) = self.tree.refresh_root_update_at(index, cx) else {
                            continue;
                        };
                        baselines.push(baseline);
                        updates.push(update);
                    }
                    match plan_root_edits(&source, &baselines, &updates) {
                        Ok(found) => edits = found,
                        Err(()) => {
                            self.enter_pending_live_recovery(
                                base_revision,
                                "live root mapping could not be verified".to_owned(),
                                Vec::new(),
                                cx,
                            );
                            return;
                        }
                    }
                }
            }
            self.tree.clear_live_metadata_rebuilt();
            self.live_observed_table_cell_count = self.table_cells.len();
        }
        if edits.is_empty() {
            if pending {
                self.clear_pending_live_recovery_after_abandon();
                // 无差异载荷被放弃后，已有权威脏编辑仍须回到恢复日志调度，
                // 否则清除待恢复门禁会同时取消防抖任务而漏写日志。
                self.schedule_recovery_persist(cx);
                cx.notify();
            }
            return;
        }
        match self.document.commit_live_edits(base_revision, &edits, true) {
            Ok(Some((revision, _))) => {
                let relocated = revision.0 != base_revision.saturating_add(1);
                self.clear_pending_live_recovery_fields();
                if relocated {
                    // 旧修订重定位成功后权威正文可能包含兄弟视图的其他编辑，必须重建投影校正
                    // 所有根块归属，不能继续沿用旧基线平移后的范围。
                    self.finish_live_commit_rebuilt(revision.0, cx);
                } else {
                    if !self
                        .tree
                        .apply_live_root_edits_incremental(&indices, &updates, &edits, revision.0)
                    {
                        self.tree.clear_live_root_bindings();
                    }
                    self.finish_live_commit_success(revision.0, cx);
                }
            }
            Ok(None) => {}
            Err(error) => {
                self.enter_pending_live_recovery(base_revision, error.to_string(), edits, cx);
            }
        }
    }

    /// 根身份序列变化时只为本地区间构造合成快照规划编辑；未变根块不克隆、不序列化，
    /// 提交成功后原位替换绑定并用总字节偏移平移后续范围。
    pub(super) fn commit_structural_root_changes(
        &mut self,
        base_revision: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = self.document.resident_snapshot() else {
            self.enter_pending_live_recovery(
                base_revision,
                "structural live edit requires a resident snapshot".to_owned(),
                Vec::new(),
                cx,
            );
            return;
        };
        if snapshot.revision().get() != base_revision {
            self.enter_pending_live_recovery(
                base_revision,
                "stale revision while applying structural live edit".to_owned(),
                Vec::new(),
                cx,
            );
            return;
        }
        if !self.tree.metadata_rebuilt_since_binding() {
            self.tree.rebuild_metadata_and_snapshot(cx);
        }
        let old_len = self.tree.live_root_bindings().len();
        if old_len == 0 || self.tree.live_baseline_revision() != Some(base_revision) {
            self.commit_live_tree_full_fallback(cx);
            return;
        }
        let new_roots = self.tree.root_blocks().to_vec();
        let new_len = new_roots.len();
        let old_ids: Vec<u128> = self
            .tree
            .live_root_bindings()
            .iter()
            .map(|binding| binding.block_id)
            .collect();
        let new_ids: Vec<u128> = new_roots
            .iter()
            .map(|root| root.read(cx).record.id.as_u128())
            .collect();
        let mut prefix = 0usize;
        while prefix < old_len && prefix < new_len && old_ids[prefix] == new_ids[prefix] {
            prefix += 1;
        }
        let mut suffix = 0usize;
        while suffix < old_len.saturating_sub(prefix)
            && suffix < new_len.saturating_sub(prefix)
            && old_ids[old_len - 1 - suffix] == new_ids[new_len - 1 - suffix]
        {
            suffix += 1;
        }
        let mut old_start = prefix;
        let mut old_end = old_len - suffix;
        let mut new_start = prefix;
        let mut new_end = new_len - suffix;
        let mut left_update: Option<LiveRootUpdate> = None;
        let mut right_update: Option<LiveRootUpdate> = None;
        // 邻接根可能随结构操作改内容（如回车拆分/退格合并），将其纳入局部区间，
        // 两侧保持真正未变锚点，保证分隔符编辑只落在极小区间。
        while old_start > 0 && new_start > 0 {
            let update = DocumentTree::live_root_update_for_entity(&new_roots[new_start - 1], cx);
            let old = self.tree.live_root_bindings().get(old_start - 1);
            if old.is_some_and(|old| {
                old.block_id == update.block_id && root_update_unchanged(old, &update)
            }) {
                left_update = Some(update);
                break;
            }
            old_start -= 1;
            new_start -= 1;
        }
        while old_end < old_len && new_end < new_len {
            let update = DocumentTree::live_root_update_for_entity(&new_roots[new_end], cx);
            let old = self.tree.live_root_bindings().get(old_end);
            if old.is_some_and(|old| {
                old.block_id == update.block_id && root_update_unchanged(old, &update)
            }) {
                right_update = Some(update);
                break;
            }
            old_end += 1;
            new_end += 1;
        }
        let left_anchor = if old_start > 0 && new_start > 0 { 1 } else { 0 };
        let right_anchor = if old_end < old_len && new_end < new_len {
            1
        } else {
            0
        };
        let syn_old_start = old_start.saturating_sub(left_anchor);
        let syn_old_end = old_end.saturating_add(right_anchor).min(old_len);
        let syn_new_start = new_start.saturating_sub(left_anchor);
        let syn_new_end = new_end.saturating_add(right_anchor).min(new_len);
        let mut old_baselines = Vec::new();
        for index in syn_old_start..syn_old_end {
            let Some(baseline) = self.tree.live_root_baseline_at_current(index) else {
                self.commit_live_tree_full_fallback(cx);
                return;
            };
            old_baselines.push(baseline);
        }
        let (Some(first), Some(last)) = (old_baselines.first(), old_baselines.last()) else {
            self.commit_live_tree_full_fallback(cx);
            return;
        };
        let origin = first.range.start;
        let end_byte = last.range.end;
        if end_byte < origin {
            self.commit_live_tree_full_fallback(cx);
            return;
        }
        let Ok(start_usize) = usize::try_from(origin) else {
            self.commit_live_tree_full_fallback(cx);
            return;
        };
        let Ok(end_usize) = usize::try_from(end_byte) else {
            self.commit_live_tree_full_fallback(cx);
            return;
        };
        if end_usize.saturating_sub(start_usize) > 256 * 1024 {
            self.commit_live_tree_full_fallback(cx);
            return;
        }
        let Ok(old_slice) = snapshot.text_for_range(start_usize..end_usize) else {
            self.commit_live_tree_full_fallback(cx);
            return;
        };
        let synthetic_baseline: Vec<LiveRootBaseline> = old_baselines
            .into_iter()
            .map(|mut baseline| {
                baseline.range = baseline.range.start.saturating_sub(origin)
                    ..baseline.range.end.saturating_sub(origin);
                baseline
            })
            .collect();
        let mut synthetic_updates = Vec::with_capacity(syn_new_end - syn_new_start);
        for (offset, root) in new_roots[syn_new_start..syn_new_end].iter().enumerate() {
            let index = syn_new_start + offset;
            let update = if left_anchor == 1 && index + 1 == new_start {
                left_update
                    .clone()
                    .unwrap_or_else(|| DocumentTree::live_root_update_for_entity(root, cx))
            } else if right_anchor == 1 && index == new_end {
                right_update
                    .clone()
                    .unwrap_or_else(|| DocumentTree::live_root_update_for_entity(root, cx))
            } else {
                DocumentTree::live_root_update_for_entity(root, cx)
            };
            synthetic_updates.push(update);
        }
        // 仅为局部区间生成规划；若锚点区间以外有根块变化则保守回退完整规划。
        let Some(mut plan) =
            plan_structural_edits(&old_slice, &synthetic_baseline, &synthetic_updates)
        else {
            self.commit_live_tree_full_fallback(cx);
            return;
        };
        if plan.new_bindings.len() != syn_new_end - syn_new_start {
            self.commit_live_tree_full_fallback(cx);
            return;
        }
        let middle_len = new_end - new_start;
        let available = plan.new_bindings.len().saturating_sub(left_anchor);
        let Some(drain_end) = left_anchor.checked_add(middle_len) else {
            self.commit_live_tree_full_fallback(cx);
            return;
        };
        if drain_end > plan.new_bindings.len() || middle_len > available {
            self.commit_live_tree_full_fallback(cx);
            return;
        }
        let mut middle_bindings: Vec<LiveRootBaseline> =
            plan.new_bindings.drain(left_anchor..drain_end).collect();
        if middle_bindings.len() != middle_len {
            self.commit_live_tree_full_fallback(cx);
            return;
        }
        for binding in &mut middle_bindings {
            binding.range = binding.range.start.saturating_add(origin)
                ..binding.range.end.saturating_add(origin);
        }
        for edit in &mut plan.edits {
            edit.root_range = edit.root_range.start.saturating_add(origin)
                ..edit.root_range.end.saturating_add(origin);
            edit.edit_range = edit.edit_range.start.saturating_add(origin)
                ..edit.edit_range.end.saturating_add(origin);
        }
        let total_delta: i128 = plan.edits.iter().fold(0i128, |total, edit| {
            total + edit.replacement.len() as i128
                - (edit.edit_range.end - edit.edit_range.start) as i128
        });
        let Ok(suffix_delta) = i64::try_from(total_delta) else {
            self.commit_live_tree_full_fallback(cx);
            return;
        };
        if plan.edits.is_empty() {
            let _ = self.tree.apply_local_structural_root_plan(
                old_start,
                old_end,
                middle_bindings,
                suffix_delta,
                base_revision,
            );
            self.refresh_footnote_registry(cx);
            return;
        }
        match self
            .document
            .commit_live_edits(base_revision, &plan.edits, false)
        {
            Ok(Some((revision, _))) => {
                self.clear_pending_live_recovery_fields();
                let applied = self.tree.apply_local_structural_root_plan(
                    old_start,
                    old_end,
                    middle_bindings,
                    suffix_delta,
                    revision.0,
                );
                if !applied || revision.0 != base_revision.saturating_add(1) {
                    self.tree.clear_live_root_bindings();
                    self.finish_live_commit_rebuilt(revision.0, cx);
                } else {
                    self.finish_live_commit_success(revision.0, cx);
                }
            }
            Ok(None) => {}
            Err(error) => {
                self.enter_pending_live_recovery(base_revision, error.to_string(), plan.edits, cx);
            }
        }
    }

    /// 源码归属缺失或结构无法规划时回退整树最小差分；失败同样进入待恢复门禁，绝不丢字。
    pub(super) fn commit_live_tree_full_fallback(&mut self, cx: &mut Context<Self>) {
        if self.pending_live_recovery.is_some() {
            let visible_markdown = self.tree.markdown_text(cx);
            if let Some(pending) = self.pending_live_recovery.as_mut() {
                pending.visible_markdown = visible_markdown;
            }
            return;
        }
        let base_revision = self.document.revision();
        self.tree.rebuild_metadata_and_snapshot(cx);
        self.refresh_footnote_registry(cx);
        let serialized = self.tree.markdown_text(cx);
        match self.document.commit_minimal_text_change(&serialized) {
            Ok(Some((revision, _))) => {
                self.clear_pending_live_recovery_fields();
                // 完整回退后同步安装新投影与源码绑定，避免下一次普通输入再次落入整树回退；
                // 保留旧基线供对齐复用实体，仅在新绑定安装失败时保守清空。
                self.rebuild_projection_from_document_synchronously(cx);
                if self.tree.live_baseline_revision() != Some(revision.0) {
                    self.tree.clear_live_root_bindings();
                }
                self.finish_live_commit_success(revision.0, cx);
            }
            Ok(None) => {}
            Err(error) => {
                self.enter_pending_live_recovery(base_revision, error.to_string(), Vec::new(), cx);
            }
        }
    }

    /// 权威正文可能含其它视图编辑时同步重建投影与根块归属，避免留下新的分帧待办
    /// 让连续输入继续落到旧树基线而进入待恢复；随后仍走统一提交收尾。
    pub(super) fn finish_live_commit_rebuilt(&mut self, revision: u64, cx: &mut Context<Self>) {
        self.last_observed_revision = revision;
        self.live_observed_table_cell_count = self.table_cells.len();
        self.sync_source_surface_from_shared(cx);
        self.rebuild_projection_from_document_synchronously(cx);
        self.refresh_footnote_registry(cx);
        self.sync_derived_after_tree_ready(cx);
        self.schedule_recovery_persist(cx);
        self.bump_accessibility_revision();
        cx.emit(MarkdownViewEvent::ContentChanged {
            revision,
            dirty: self.document.is_dirty(),
        });
        cx.notify();
    }

    /// 成功提交后的统一收尾：选区/查找/恢复/事件与无障碍修订保持既有契约。
    pub(super) fn finish_live_commit_success(&mut self, revision: u64, cx: &mut Context<Self>) {
        self.last_observed_revision = revision;
        self.live_observed_table_cell_count = self.table_cells.len();
        self.error = None;
        self.update_prepared_projection_after_local_commit(cx);
        self.refresh_footnote_registry(cx);
        self.sync_derived_state(cx);
        self.sync_source_surface_from_shared(cx);
        self.refresh_find_after_document_change(cx);
        self.schedule_recovery_persist(cx);
        self.bump_accessibility_revision();
        cx.emit(MarkdownViewEvent::ContentChanged {
            revision,
            dirty: self.document.is_dirty(),
        });
        cx.notify();
    }

    /// 记录待恢复输入并登记到共享文档门禁；保留最新可见树供复制与重试。
    pub(super) fn enter_pending_live_recovery(
        &mut self,
        base_revision: u64,
        reason: String,
        edits: Vec<LiveEditPlan>,
        cx: &mut Context<Self>,
    ) {
        self.cancel_projection_tasks();
        let visible_markdown = self.tree.markdown_text(cx);
        let mut previous = self.pending_live_recovery.take();
        let owned_images = previous
            .as_mut()
            .map(PendingLiveRecovery::take_owned_images)
            .unwrap_or_default();
        let edits = if edits.is_empty() {
            previous.map(|pending| pending.edits).unwrap_or_default()
        } else {
            edits
        };
        self.pending_live_recovery = Some(PendingLiveRecovery {
            base_revision,
            reason: reason.clone(),
            edits,
            visible_markdown,
            owned_images,
        });
        self.document.mark_live_recovery_pending(reason.clone());
        self.error = Some(SharedString::from(reason));
        cx.notify();
    }

    pub(super) fn refresh_pending_failure_reason(
        &mut self,
        reason: String,
        cx: &mut Context<Self>,
    ) {
        let visible_markdown = self.tree.markdown_text(cx);
        if let Some(pending) = self.pending_live_recovery.as_mut() {
            pending.reason = reason.clone();
            pending.visible_markdown = visible_markdown;
        }
        self.document.mark_live_recovery_pending(reason.clone());
        self.error = Some(SharedString::from(reason));
        cx.notify();
    }

    /// 待恢复图片提交失败后把守卫移交给当前待恢复状态代持；若未进入待恢复则保守保留
    /// 文件，避免破坏仍留在可见树中的图片引用。
    pub(in super::super) fn retain_pending_recovery_image(&mut self, mut file: PastedImageFile) {
        if let Some(pending) = self.pending_live_recovery.as_mut() {
            pending.owned_images.push(file);
        } else {
            file.disarm();
        }
    }

    /// 复制备份已回读一致时清理待恢复状态：仍被备份文本（包含权威全文、可见全文与
    /// 待应用编辑）引用的新建图片保留，确保用户之后粘贴备份时图片链接仍有效；
    /// 未引用者保持 armed，随状态释放按新建且字节未变的指纹边界清理。
    pub(super) fn clear_pending_live_recovery_after_backup(&mut self, backup: &str) {
        if let Some(pending) = self.pending_live_recovery.as_mut() {
            pending.retain_referenced_images(backup);
        }
        self.reset_pending_live_recovery_state();
    }

    /// 视图关闭或待恢复载荷被放弃时清理：仅保留权威正文仍引用的新建图片，
    /// 其余交给守卫按任务新建、字节未变边界自动删除，不触碰用户文件或有效引用。
    pub(in super::super) fn clear_pending_live_recovery_after_abandon(&mut self) {
        let has_owned_images = self
            .pending_live_recovery
            .as_ref()
            .is_some_and(|pending| !pending.owned_images.is_empty());
        if has_owned_images {
            let authority = self.document.text();
            if let Some(pending) = self.pending_live_recovery.as_mut() {
                pending.retain_referenced_images(&authority);
            }
        }
        self.reset_pending_live_recovery_state();
    }

    pub(super) fn clear_pending_live_recovery_fields(&mut self) {
        if let Some(pending) = self.pending_live_recovery.as_mut() {
            pending.release_owned_images();
        }
        self.reset_pending_live_recovery_state();
    }

    pub(super) fn reset_pending_live_recovery_state(&mut self) {
        self.pending_live_recovery = None;
        self.document.clear_live_recovery_pending();
        self.error = None;
    }

    /// 原子捕获当前常驻正文快照文本与 revision，供整树命令提交前校验基础修订。
    pub(in super::super) fn text_snapshot_with_revision(&self) -> Option<(String, u64)> {
        let snapshot = self.document.resident_snapshot()?;
        let revision = snapshot.revision().get();
        Some((snapshot.text(), revision))
    }

    pub(super) fn active_root_index(&self, _cx: &gpui::App) -> Option<usize> {
        let active_id = self.active_block_id?;
        if let Some(index) = self.tree.root_index_for_entity(active_id) {
            return Some(index);
        }
        let binding = self.table_cells.get(&active_id)?;
        self.tree
            .root_index_for_entity(binding.table_block.entity_id())
    }
}
