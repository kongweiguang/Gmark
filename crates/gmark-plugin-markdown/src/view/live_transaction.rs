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

mod root_edits;
