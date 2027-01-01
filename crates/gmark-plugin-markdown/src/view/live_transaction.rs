// @author kongweiguang

//! Live 块树提交编排：普通输入走根块范围事务，结构变化走分组替换，失败进入待恢复输入。
//!
//! 视图只序列化受影响的顶层根块；根块源码范围与修订号来自完整投影安装的基线。
//! 旧修订或无法证明归属时不改写权威正文，保留可见树与待恢复载荷，直到重试成功或
//! 复制备份回读一致后才恢复权威投影。

use std::ops::Range;

use gpui::{ClipboardItem, Context, Entity, SharedString};

use crate::blocks::Block;
use crate::projection::{
    PreparedProjection, ProjectionBudget, ProjectionUpdate, ProjectionUpdateRequest,
};
use gmark_document::DocumentSnapshot as ResidentDocumentSnapshot;
use gmark_document_core::DocumentMutationMap;

use crate::tree::DocumentTree;
use crate::tree::live_range::{
    LiveEditPlan, LiveRootBaseline, LiveRootUpdate, LiveSourceText, map_live_range_through_chain,
    plan_root_edits, plan_structural_edits, root_update_unchanged,
};

use super::context_menu::clipboard_paste::PastedImageFile;
use super::{MarkdownView, MarkdownViewEvent};

/// 旧修订内容提交时把基线范围沿连续 mutation 链映射到当前快照读取原文。
struct RelocatedLiveSource<'a> {
    snapshot: &'a ResidentDocumentSnapshot,
    chain: &'a [DocumentMutationMap],
}

impl LiveSourceText for RelocatedLiveSource<'_> {
    fn source_range(&self, range: Range<u64>) -> Option<String> {
        let mapped = map_live_range_through_chain(&range, self.chain)?;
        let start = usize::try_from(mapped.start).ok()?;
        let end = usize::try_from(mapped.end).ok()?;
        self.snapshot.text_for_range(start..end).ok()
    }
}

/// 单个视图尚未进入权威正文的待恢复输入。
pub(crate) struct PendingLiveRecovery {
    pub base_revision: u64,
    pub reason: String,
    pub edits: Vec<LiveEditPlan>,
    pub visible_markdown: String,
    /// 本次图片粘贴提交失败后由待恢复状态代持的新建文件守卫；重试成功保留引用，
    /// 取消或复制恢复时按权威正文/备份文本的实际引用或指纹边界安全清理。
    pub owned_images: Vec<PastedImageFile>,
}

impl PendingLiveRecovery {
    /// 提交成功后可见树已成为权威正文，资源引用应保留，因此解除全部图片清理守卫。
    fn release_owned_images(&mut self) {
        for file in &mut self.owned_images {
            file.disarm();
        }
    }

    /// 仅解除仍被给定文本引用的图片守卫；未引用者保持 armed，由 Drop 在确认
    /// “本任务新建且字节未变”后删除，避免误删备份链接或用户修改的文件。
    fn retain_referenced_images(&mut self, text: &str) {
        for file in &mut self.owned_images {
            file.retain_if_referenced_by(text);
        }
    }

    /// 整树回退重试前暂存图片守卫，避免清空待恢复字段时过早清理仍可能提交的文件。
    fn take_owned_images(&mut self) -> Vec<PastedImageFile> {
        std::mem::take(&mut self.owned_images)
    }

    /// 整树回退重试再次失败时把原图片守卫挂回新的待恢复输入。
    fn restore_owned_images(&mut self, images: Vec<PastedImageFile>) {
        self.owned_images = images;
    }
}

impl MarkdownView {
    /// 返回当前视图是否存在尚未提交或备份的 Live 待恢复输入。
    #[must_use]
    pub fn has_pending_recovery_input(&self) -> bool {
        self.pending_live_recovery.is_some()
            || self
                .document
                .live_recovery
                .view_is_pending(self.document.view_id())
    }

    /// 返回待恢复原因（共享文档范围内任意视图待恢复时同样可见）。
    #[must_use]
    pub fn pending_recovery_error(&self) -> Option<String> {
        self.pending_live_recovery
            .as_ref()
            .map(|pending| pending.reason.clone())
            .or_else(|| {
                self.document
                    .live_recovery
                    .view_reason(self.document.view_id())
            })
            .or_else(|| self.document.live_recovery.any_reason())
    }

    /// 生成恢复复制载荷：权威全文在前，未提交的可见 Live 内容与待应用编辑在后。
    ///
    /// 先完整保留权威正文，避免用户只拿到局部片段而无法人工核对；载荷只用于剪贴板备份，
    /// 不写回共享历史，也不作为派生投影的输入。
    #[must_use]
    pub fn pending_recovery_backup_text(&self) -> Option<String> {
        let pending = self.pending_live_recovery.as_ref()?;
        let authoritative = self.document.text();
        let edits = if pending.edits.is_empty() {
            String::from("<!-- no verified range edits: structural mapping could not be proven -->")
        } else {
            pending
                .edits
                .iter()
                .map(|edit| {
                    format!(
                        "<!-- edit {}..{} -->\n{}",
                        edit.edit_range.start, edit.edit_range.end, edit.replacement
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        Some(format!(
            "<!-- GMark Live recovery backup -->\n<!-- authoritative document -->\n{authoritative}\n<!-- uncommitted visible content -->\n{}\n<!-- pending edits -->\n{edits}\n",
            pending.visible_markdown
        ))
    }

    /// 同一动作内复制备份到剪贴板并回读校验；只有回读一致才清理待恢复状态并恢复权威投影。
    ///
    /// 回读失败时保留待恢复状态，避免用户失去尚未进入共享历史的文字；清理成功后按当前
    /// 权威正文重新安排恢复日志写入，避免待恢复期间被取消防抖的既有脏编辑漏写日志。
    pub fn backup_pending_recovery_to_clipboard(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(backup) = self.pending_recovery_backup_text() else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(backup.clone()));
        let readback = cx.read_from_clipboard().and_then(|item| item.text());
        if readback.as_deref() != Some(backup.as_str()) {
            let reason = "clipboard backup readback mismatch; pending live input kept".to_owned();
            if let Some(pending) = self.pending_live_recovery.as_mut() {
                pending.reason = reason.clone();
            }
            self.document.mark_live_recovery_pending(reason.clone());
            self.error = Some(SharedString::from(reason));
            cx.notify();
            return false;
        }
        self.clear_pending_live_recovery_after_backup(&backup);
        self.last_observed_revision = self.document.revision();
        self.sync_source_surface_from_shared(cx);
        self.rebuild_projection_from_document(cx);
        self.refresh_footnote_registry(cx);
        self.sync_derived_after_tree_ready(cx);
        // 备份恢复的是权威投影而不是待恢复可见内容；调度会按当前 dirty/discarded 状态
        // 决定重新写日志、清理干净日志或直接忽略已丢弃文档，不复活已清理内容。
        self.schedule_recovery_persist(cx);
        self.bump_accessibility_revision();
        cx.notify();
        true
    }

    /// 兼容入口：与 [`Self::backup_pending_recovery_to_clipboard`] 相同的复制备份语义。
    pub fn copy_pending_recovery_backup(&mut self, cx: &mut Context<Self>) -> bool {
        self.backup_pending_recovery_to_clipboard(cx)
    }

    /// 重试尚未提交的 Live 载荷；只有当前快照可验证或可唯一重定位时才写入权威正文与历史。
    /// 成功清除待恢复状态后，若整树提交未产生新修订而权威正文仍脏，也要重新调度恢复日志。
    pub fn retry_pending_recovery_commit(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(pending) = self.pending_live_recovery.as_ref() else {
            return false;
        };
        let base_revision = pending.base_revision;
        let edits = pending.edits.clone();
        if edits.is_empty() {
            if self.document.revision() != base_revision {
                return false;
            }
            let revision_before_commit = self.document.revision();
            let owned_images = self
                .pending_live_recovery
                .as_mut()
                .map(PendingLiveRecovery::take_owned_images)
                .unwrap_or_default();
            // 先清空待恢复字段让整树回退可以重建并提交；图片守卫暂存本地，失败时挂回。
            self.reset_pending_live_recovery_state();
            self.commit_live_tree_change(cx);
            if let Some(pending) = self.pending_live_recovery.as_mut() {
                pending.restore_owned_images(owned_images);
                return false;
            }
            for mut file in owned_images {
                file.disarm();
            }
            if self.document.revision() == revision_before_commit {
                // 整树提交没有产生实际差异时不会走提交收尾；若权威正文仍为脏，
                // 必须在此重新安排恢复日志，避免清除待恢复状态时漏写既有权威编辑。
                self.schedule_recovery_persist(cx);
            }
            return true;
        }
        match self.document.commit_live_edits(base_revision, &edits, true) {
            Ok(Some((revision, _))) => {
                self.clear_pending_live_recovery_fields();
                self.finish_live_commit_rebuilt(revision.0, cx);
                true
            }
            Ok(None) => false,
            Err(error) => {
                self.refresh_pending_failure_reason(error.to_string(), cx);
                false
            }
        }
    }

    /// 将当前块树变更提交到共享文档；普通内容编辑只处理受影响的根块范围。
    pub(super) fn commit_live_tree_change(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        let Some(base_revision) = self.tree.live_baseline_revision() else {
            self.commit_live_tree_full_fallback(cx);
            return;
        };
        let root_count = self.tree.root_count();
        let baseline_len = self.tree.live_root_bindings().len();
        if baseline_len == 0 {
            self.commit_live_tree_full_fallback(cx);
            return;
        }
        let metadata_dirty = self.tree.metadata_rebuilt_since_binding();
        if self.tree.is_virtual() && metadata_dirty {
            // 结构命令改变了虚拟窗口根序列；在接入方按最新投影重构完整根序前冻结提交，
            // 用权威全文 + 当前窗口可恢复内容进入待恢复门禁，绝不拿局部窗口覆盖正文。
            let reason = "virtual structural live edit requires rematerialized root window";
            self.cancel_projection_tasks();
            let visible_markdown =
                DocumentTree::markdown_text_for_roots(self.tree.root_blocks(), cx);
            let owned_images = self
                .pending_live_recovery
                .as_mut()
                .map(PendingLiveRecovery::take_owned_images)
                .unwrap_or_default();
            self.pending_live_recovery = Some(PendingLiveRecovery {
                base_revision,
                reason: reason.to_owned(),
                edits: Vec::new(),
                visible_markdown,
                owned_images,
            });
            self.document.mark_live_recovery_pending(reason.to_owned());
            self.error = Some(SharedString::from(reason));
            cx.notify();
            return;
        }
        let identities_match = if self.tree.is_virtual() {
            // 虚拟模式只物化窗口实体，逻辑根身份由轻量绑定维护；普通编辑直接走活动根范围事务。
            !metadata_dirty && baseline_len == root_count
        } else if !metadata_dirty && baseline_len == root_count {
            true
        } else {
            baseline_len == root_count
                && self
                    .tree
                    .root_blocks()
                    .iter()
                    .zip(self.tree.live_root_bindings().iter())
                    .all(|(root, binding)| root.read(cx).record.id.as_u128() == binding.block_id)
        };
        if identities_match {
            self.commit_selected_root_changes(base_revision, cx);
        } else {
            self.commit_structural_root_changes(base_revision, cx);
        }
    }

    /// 虚拟模式局部结构事务：只把目标逻辑根区间替换为局部实体序列化结果写回权威快照，
    /// 随后用增量投影重建有限窗口，避免为回车/合并/多行粘贴升级整棵实体树。
    pub(super) fn commit_virtual_local_root_replacement(
        &mut self,
        old_ordinals: Range<usize>,
        new_roots: &[Entity<Block>],
        focus_source_byte: Option<u64>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.pending_live_recovery.is_some() || old_ordinals.is_empty() {
            return false;
        }
        let Some(base_revision) = self.tree.live_baseline_revision() else {
            return false;
        };
        let Some(snapshot) = self.document.resident_snapshot() else {
            return false;
        };
        if snapshot.revision().get() != base_revision {
            return false;
        }
        let first = old_ordinals.start;
        let last = old_ordinals.end.saturating_sub(1);
        let Some(start_range) = self.tree.live_root_range_at(first) else {
            return false;
        };
        let Some(end_range) = self.tree.live_root_range_at(last) else {
            return false;
        };
        let Some(root_block_id) = self
            .tree
            .live_root_bindings()
            .get(first)
            .map(|binding| binding.block_id)
        else {
            return false;
        };
        let (Ok(start), Ok(end)) = (
            usize::try_from(start_range.start),
            usize::try_from(end_range.end),
        ) else {
            return false;
        };
        if end < start || end > snapshot.len() {
            return false;
        }
        let Ok(old_slice) = snapshot.text_for_range(start..end) else {
            return false;
        };
        let replacement = DocumentTree::markdown_text_for_roots(new_roots, cx);
        if replacement == old_slice {
            return true;
        }
        let edit = LiveEditPlan {
            root_block_id,
            root_range: start as u64..end as u64,
            root_expected_source: old_slice.clone(),
            edit_range: start as u64..end as u64,
            expected_source: old_slice,
            replacement,
        };
        match self
            .document
            .commit_live_edits(base_revision, std::slice::from_ref(&edit), false)
        {
            Ok(Some((revision, _))) => {
                self.clear_pending_live_recovery_fields();
                self.last_observed_revision = revision.0;
                let refreshed = self.refresh_projection_from_shared(false, cx);
                if !refreshed || self.prepared_projection_revision() != Some(revision.0) {
                    self.cancel_projection_tasks();
                    let installed = if let (Some(document_id), Some(previous), Some(snapshot)) = (
                        self.document.document_id(),
                        self.prepared_projection.clone(),
                        self.document.resident_snapshot(),
                    ) && let Some(mutation) =
                        self.document.mutation_for_revision(revision.0)
                    {
                        let result = PreparedProjection::try_update_incremental(
                            &previous,
                            ProjectionUpdateRequest {
                                document_id,
                                base_revision: previous.revision(),
                                snapshot: &snapshot,
                                mutation: &mutation,
                                budget: ProjectionBudget::default(),
                            },
                        );
                        if let Ok(ProjectionUpdate::Applied {
                            projection,
                            stats,
                            dependencies,
                        }) = result
                        {
                            self.publish_and_install_projection(
                                *projection,
                                Some(stats),
                                Some(dependencies),
                                false,
                                true,
                                cx,
                            )
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if !installed && self.prepared_projection_revision() != Some(revision.0) {
                        self.rebuild_projection_from_document_synchronously(cx);
                    }
                }
                if let Some(offset) = focus_source_byte {
                    let clamped = offset.min(self.document.len());
                    let line = self.document.line_for_offset(clamped).unwrap_or(0) as usize;
                    self.jump_to_source_line(line, None, cx);
                    if let Some(entity_id) = self.block_entity_for_source_line(line, cx) {
                        self.pending_focus_block = Some(entity_id);
                        self.pending_rendered_scroll_target = Some(entity_id);
                        self.pending_rendered_scroll_source_line = Some(line);
                        self.sync_live_cursor_and_selection(cx);
                    }
                }
                self.finish_live_commit_success(revision.0, cx);
                true
            }
            Ok(None) => false,
            Err(error) => {
                self.enter_pending_live_recovery(base_revision, error.to_string(), vec![edit], cx);
                false
            }
        }
    }
}

impl MarkdownView {
    /// 根身份序列未变时只刷新并序列化活动根块；不克隆基线列表也不扫描全部根文本。
    /// 待恢复期间若规划为空则放弃载荷，但仍为已有权威脏编辑保留恢复日志调度。
    fn commit_selected_root_changes(&mut self, base_revision: u64, cx: &mut Context<Self>) {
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
    fn commit_structural_root_changes(&mut self, base_revision: u64, cx: &mut Context<Self>) {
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
    fn commit_live_tree_full_fallback(&mut self, cx: &mut Context<Self>) {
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
    fn finish_live_commit_rebuilt(&mut self, revision: u64, cx: &mut Context<Self>) {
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
    fn finish_live_commit_success(&mut self, revision: u64, cx: &mut Context<Self>) {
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
    fn enter_pending_live_recovery(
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

    fn refresh_pending_failure_reason(&mut self, reason: String, cx: &mut Context<Self>) {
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
    pub(super) fn retain_pending_recovery_image(&mut self, mut file: PastedImageFile) {
        if let Some(pending) = self.pending_live_recovery.as_mut() {
            pending.owned_images.push(file);
        } else {
            file.disarm();
        }
    }

    /// 复制备份已回读一致时清理待恢复状态：仍被备份文本（包含权威全文、可见全文与
    /// 待应用编辑）引用的新建图片保留，确保用户之后粘贴备份时图片链接仍有效；
    /// 未引用者保持 armed，随状态释放按新建且字节未变的指纹边界清理。
    fn clear_pending_live_recovery_after_backup(&mut self, backup: &str) {
        if let Some(pending) = self.pending_live_recovery.as_mut() {
            pending.retain_referenced_images(backup);
        }
        self.reset_pending_live_recovery_state();
    }

    /// 视图关闭或待恢复载荷被放弃时清理：仅保留权威正文仍引用的新建图片，
    /// 其余交给守卫按任务新建、字节未变边界自动删除，不触碰用户文件或有效引用。
    pub(super) fn clear_pending_live_recovery_after_abandon(&mut self) {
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

    fn clear_pending_live_recovery_fields(&mut self) {
        if let Some(pending) = self.pending_live_recovery.as_mut() {
            pending.release_owned_images();
        }
        self.reset_pending_live_recovery_state();
    }

    fn reset_pending_live_recovery_state(&mut self) {
        self.pending_live_recovery = None;
        self.document.clear_live_recovery_pending();
        self.error = None;
    }

    /// 原子捕获当前常驻正文快照文本与 revision，供整树命令提交前校验基础修订。
    pub(super) fn text_snapshot_with_revision(&self) -> Option<(String, u64)> {
        let snapshot = self.document.resident_snapshot()?;
        let revision = snapshot.revision().get();
        Some((snapshot.text(), revision))
    }

    fn active_root_index(&self, _cx: &gpui::App) -> Option<usize> {
        let active_id = self.active_block_id?;
        if let Some(index) = self.tree.root_index_for_entity(active_id) {
            return Some(index);
        }
        let binding = self.table_cells.get(&active_id)?;
        self.tree
            .root_index_for_entity(binding.table_block.entity_id())
    }
}
