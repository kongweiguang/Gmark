// @author kongweiguang

//! Live 文档级事务校验、DocumentMutationMap 连续链重定位与待恢复输入门禁。
//!
//! 共享文档继续保持唯一权威正文与历史：范围事务在控制器锁内校验产生范围时的快照；
//! 当前修订前进时只允许沿连续 revision 且与受保护根块无交叠的 `DocumentMutationMap`
//! 链重定位，再核对根块身份/原文字节与行边界。缺少完整链或任一交叠编辑即拒绝写入，
//! 由视图保留待恢复输入，文档层暂停保存、丢弃、重载、编码/换行修改与撤销。

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Result as AnyResult, bail};
use gmark_document::DocumentSnapshot as ResidentDocumentSnapshot;
use gmark_document_core::{
    DocumentMutationMap, DocumentRevision, SourceAffinity, SourceAnchor, SourceEdit,
    SourceSelection, Transaction, TypingGroupId,
};
use gmark_document_runtime::{
    DocumentCommand as RuntimeCommand, DocumentController, DocumentEvent,
    DocumentEventSubscription, DocumentHandle, DocumentViewInstanceId, WeakDocumentHandle,
};

use crate::tree::live_range::LiveEditPlan;

use super::shared_doc::SharedMarkdownDocument;
use super::shared_doc_ops::{
    TYPING_COALESCE_WINDOW, TypingGroupState, is_single_char_typing_insertion,
};

/// 保留的最近变更链上限，防止长时间运行积累无界历史；旧基线超出即拒绝重定位。
const MAX_MUTATION_CHAIN_REVISIONS: usize = 512;

/// 挂在共享 `DocumentHandle` 上的待恢复视图登记表；任一视图未备份输入时共享保存必须拒绝。
pub(super) struct LiveRecoveryRegistry {
    /// 弱持共享句柄：该登记表挂在 handle.shared_extensions 上，强持会形成释放环。
    handle: WeakDocumentHandle,
    pending: Mutex<HashMap<DocumentViewInstanceId, String>>,
}

impl LiveRecoveryRegistry {
    /// 绑定共享句柄弱引用，使登记变化同时写入控制器保存门禁，覆盖嵌入 Source 等旁路入口。
    pub(super) fn new(handle: WeakDocumentHandle) -> Self {
        Self {
            handle,
            pending: Mutex::new(HashMap::new()),
        }
    }

    /// 把首条待恢复原因同步到控制器；锁毒化时保留保守阻塞原因。
    fn sync_controller_gate(&self) {
        let reason = match self.pending.lock() {
            Ok(pending) => pending.values().next().cloned(),
            Err(_) => Some("pending live recovery input (registry poisoned)".to_owned()),
        };
        let Some(handle) = self.handle.upgrade() else {
            return;
        };
        if let Ok(mut controller) = handle.lock() {
            controller.set_save_blocked_reason(reason);
        }
    }

    /// 登记某个视图进入待恢复状态及原因，供其它视图与保存入口统一门禁。
    pub(super) fn mark(&self, view_id: DocumentViewInstanceId, reason: String) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.insert(view_id, reason);
            drop(pending);
            self.sync_controller_gate();
        } else {
            self.sync_controller_gate();
        }
    }

    /// 复制备份成功或重试成功后移除该视图的待恢复登记；仅最后一个视图解除门禁。
    pub(super) fn clear(&self, view_id: DocumentViewInstanceId) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&view_id);
            drop(pending);
        }
        self.sync_controller_gate();
    }

    /// 锁中毒时按“仍有待恢复输入”处理，避免保存门禁因内部错误静默放开。
    #[must_use]
    pub(super) fn has_pending(&self) -> bool {
        self.pending
            .lock()
            .map(|pending| !pending.is_empty())
            .unwrap_or(true)
    }

    #[must_use]
    pub(super) fn pending_count(&self) -> usize {
        self.pending
            .lock()
            .map(|pending| pending.len())
            .unwrap_or(1)
    }

    #[must_use]
    pub(super) fn any_reason(&self) -> Option<String> {
        self.pending
            .lock()
            .ok()
            .and_then(|pending| pending.values().next().cloned())
    }

    #[must_use]
    pub(super) fn view_reason(&self, view_id: DocumentViewInstanceId) -> Option<String> {
        self.pending
            .lock()
            .ok()
            .and_then(|pending| pending.get(&view_id).cloned())
    }

    pub(super) fn view_is_pending(&self, view_id: DocumentViewInstanceId) -> bool {
        self.pending
            .lock()
            .map(|pending| pending.contains_key(&view_id))
            .unwrap_or(true)
    }
}

/// 单个 revision 的权威变更映射。
#[derive(Clone)]
struct MutationRevision {
    revision: u64,
    mutation: DocumentMutationMap,
}

/// 共享文档上的唯一事件订阅与有界 mutation map 历史。
///
/// 订阅只消费 `RevisionChanged.mutation`，不复制正文；poll 在控制器锁外进入，
/// 因此可在提交前刷新链而不会重入同一把锁。
pub(super) struct SharedMutationLog {
    subscription: Mutex<Option<DocumentEventSubscription>>,
    history: Mutex<VecDeque<MutationRevision>>,
    resync_epoch: AtomicU64,
}

impl SharedMutationLog {
    fn new(subscription: DocumentEventSubscription) -> Self {
        Self {
            subscription: Mutex::new(Some(subscription)),
            history: Mutex::new(VecDeque::new()),
            resync_epoch: AtomicU64::new(0),
        }
    }

    /// 读取控制器中尚未消费的 revision 事件并写入有界历史；订阅落后时在同一控制器锁内
    /// 原子重订阅、清空旧链并推进 epoch，让各视图重同步而不是永久失联。
    fn poll_new_events(&self) -> bool {
        let events = {
            let Ok(mut guard) = self.subscription.lock() else {
                return false;
            };
            let Some(subscription) = guard.as_mut() else {
                return false;
            };
            match subscription.poll() {
                Ok(events) => events,
                Err(_) => match subscription.resubscribe() {
                    Ok(_snapshot) => {
                        if let Ok(mut history) = self.history.lock() {
                            history.clear();
                        }
                        self.resync_epoch.fetch_add(1, Ordering::AcqRel);
                        Vec::new()
                    }
                    Err(_) => return false,
                },
            }
        };
        let Ok(mut history) = self.history.lock() else {
            return false;
        };
        for event in events {
            let DocumentEvent::RevisionChanged {
                revision, mutation, ..
            } = event
            else {
                continue;
            };
            record_mutation_locked(&mut history, revision.0, mutation);
        }
        true
    }

    /// 记录由本 crate 事务派发产生的新 revision 映射，避免普通输入为了维持链游标而额外锁控制器。
    fn record_local_mutation(&self, revision: u64, mutation: DocumentMutationMap) {
        if let Ok(mut history) = self.history.lock() {
            record_mutation_locked(&mut history, revision, mutation);
        }
    }

    #[must_use]
    fn resync_epoch(&self) -> u64 {
        self.resync_epoch.load(Ordering::Acquire)
    }

    /// 取出从 `base_revision` 到 `actual_revision` 的连续 revision 变更映射链。
    fn chain_from(
        &self,
        base_revision: u64,
        actual_revision: u64,
    ) -> Result<Vec<DocumentMutationMap>, LiveCommitError> {
        if actual_revision < base_revision {
            return Err(LiveCommitError::StaleRevision {
                expected: base_revision,
                actual: actual_revision,
            });
        }
        if actual_revision == base_revision {
            return Ok(Vec::new());
        }
        let Some(mut expected) = base_revision.checked_add(1) else {
            return Err(LiveCommitError::MutationChainUnavailable {
                base: base_revision,
                actual: actual_revision,
            });
        };
        let Ok(history) = self.history.lock() else {
            return Err(LiveCommitError::MutationChainUnavailable {
                base: base_revision,
                actual: actual_revision,
            });
        };
        let mut chain = Vec::new();
        for entry in history.iter() {
            if entry.revision < expected {
                continue;
            }
            if entry.revision > expected {
                return Err(LiveCommitError::MutationChainUnavailable {
                    base: base_revision,
                    actual: actual_revision,
                });
            }
            chain.push(entry.mutation.clone());
            if expected == actual_revision {
                expected = actual_revision.saturating_add(1);
                break;
            }
            expected = entry.revision.saturating_add(1);
        }
        if expected <= actual_revision || chain.len() as u64 != actual_revision - base_revision {
            return Err(LiveCommitError::MutationChainUnavailable {
                base: base_revision,
                actual: actual_revision,
            });
        }
        Ok(chain)
    }
}

fn record_mutation_locked(
    history: &mut VecDeque<MutationRevision>,
    revision: u64,
    mutation: DocumentMutationMap,
) {
    if history
        .back()
        .is_some_and(|entry| entry.revision >= revision)
    {
        return;
    }
    history.push_back(MutationRevision { revision, mutation });
    while history.len() > MAX_MUTATION_CHAIN_REVISIONS {
        history.pop_front();
    }
}

/// 共享文档安装 mutation 链日志；多个视图共享同一订阅，避免后续视图错过历史。
pub(super) fn shared_mutation_log(handle: &DocumentHandle) -> AnyResult<Arc<SharedMutationLog>> {
    if let Some(existing) = handle
        .shared_extension::<SharedMutationLog>()
        .map_err(|error| anyhow::anyhow!(error.to_string()))?
    {
        return Ok(existing);
    }
    let (_snapshot, subscription) = handle
        .subscribe_with_snapshot()
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    let candidate = Arc::new(SharedMutationLog::new(subscription));
    handle
        .install_shared_extension(candidate)
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}

/// Live 范围事务被拒绝的原因；调用方据此保留待恢复输入并阻止后续保存。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LiveCommitError {
    StaleRevision { expected: u64, actual: u64 },
    MutationChainUnavailable { base: u64, actual: u64 },
    MutationOverlap { base: u64, actual: u64 },
    UnverifiableRange { start: u64, end: u64 },
    MissingResidentSnapshot,
    Dispatch(String),
}

impl fmt::Display for LiveCommitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleRevision { expected, actual } => {
                write!(
                    formatter,
                    "stale document revision: expected {expected}, got {actual}"
                )
            }
            Self::MutationChainUnavailable { base, actual } => {
                write!(
                    formatter,
                    "no proven DocumentMutationMap chain from revision {base} to {actual}"
                )
            }
            Self::MutationOverlap { base, actual } => {
                write!(
                    formatter,
                    "interleaved edit overlaps protected source range between revision {base} and {actual}"
                )
            }
            Self::UnverifiableRange { start, end } => {
                write!(
                    formatter,
                    "source range {start}..{end} cannot be verified against the authoritative snapshot"
                )
            }
            Self::MissingResidentSnapshot => {
                write!(
                    formatter,
                    "live range transaction requires a resident snapshot"
                )
            }
            Self::Dispatch(message) => {
                write!(formatter, "live transaction dispatch failed: {message}")
            }
        }
    }
}

impl SharedMarkdownDocument {
    /// 返回当前共享文档是否存在尚未备份的 Live 待恢复输入。
    #[must_use]
    pub fn has_pending_recovery_input(&self) -> bool {
        self.live_recovery.has_pending()
    }

    /// 返回登记了待恢复输入的视图数量。
    #[must_use]
    pub fn pending_recovery_view_count(&self) -> usize {
        self.live_recovery.pending_count()
    }

    pub(super) fn mark_live_recovery_pending(&self, reason: String) {
        self.live_recovery.mark(self.view_id, reason);
    }

    pub(super) fn clear_live_recovery_pending(&self) {
        self.live_recovery.clear(self.view_id);
    }

    /// 测试辅助：先消费当前事件游标再清空 mutation 历史，模拟无法取得连续变更链。
    #[cfg(test)]
    pub(super) fn forget_live_mutation_chain_for_test(&self) {
        let _ = self.live_mutations.poll_new_events();
        if let Ok(mut history) = self.live_mutations.history.lock() {
            history.clear();
        }
    }

    pub(super) fn ensure_no_pending_live_recovery(&self) -> AnyResult<()> {
        if self.live_recovery.has_pending() {
            let reason = self
                .live_recovery
                .any_reason()
                .unwrap_or_else(|| "uncommitted live input".to_owned());
            bail!(
                "pending live recovery input must be retried or backed up before continuing: {reason}"
            );
        }
        Ok(())
    }

    /// 取出指定 revision 对应的权威 `DocumentMutationMap`，供 PreparedProjection 增量更新消费。
    ///
    /// 读取前刷新共享事件订阅，将尚未记录的控制器事件并入有界历史；无链时返回 `None`，
    /// 由投影调度器保守回退到后台完整解析。
    pub(super) fn mutation_for_revision(&self, revision: u64) -> Option<DocumentMutationMap> {
        let _ = self.live_mutations.poll_new_events();
        let history = self.live_mutations.history.lock().ok()?;
        history
            .iter()
            .rev()
            .find(|entry| entry.revision == revision)
            .map(|entry| entry.mutation.clone())
    }

    /// 返回共享 mutation 日志的 lag 重同步代次；视图用它触发一次完整投影重同步。
    pub(super) fn mutation_resync_epoch(&self) -> u64 {
        self.live_mutations.resync_epoch()
    }

    /// 取出 base→target 的连续 mutation 链；缺链返回 None，供实体对齐保守拒绝复用。
    pub(super) fn mutation_chain_for_revisions(
        &self,
        base: u64,
        target: u64,
    ) -> Option<Vec<DocumentMutationMap>> {
        if target == base {
            return Some(Vec::new());
        }
        if target < base {
            return None;
        }
        let _ = self.live_mutations.poll_new_events();
        let history = self.live_mutations.history.lock().ok()?;
        let mut expected = base.checked_add(1)?;
        let mut chain = Vec::new();
        for entry in history.iter() {
            if entry.revision < expected {
                continue;
            }
            if entry.revision != expected {
                return None;
            }
            chain.push(entry.mutation.clone());
            if expected == target {
                return Some(chain);
            }
            expected = expected.checked_add(1)?;
        }
        None
    }
}

impl SharedMarkdownDocument {
    /// 提交一组基于旧快照/范围产生的 Live 编辑。
    ///
    /// 同修订时逐字节校验根块与编辑源码；修订已前进时必须取得连续 revision 的
    /// `DocumentMutationMap` 链，确认链上的每个编辑都不与受保护根块交叠后再映射范围，
    /// 并重新验证身份原文字节与行边界；缺链、交叠或验证失败一律拒绝写入。
    pub(super) fn commit_live_edits(
        &self,
        base_revision: u64,
        edits: &[LiveEditPlan],
        coalesce_typing: bool,
    ) -> Result<Option<(DocumentRevision, SourceSelection)>, LiveCommitError> {
        if edits.is_empty() {
            return Ok(None);
        }
        let mut poll_attempts = 0usize;
        let mut polled = false;
        loop {
            if polled {
                let _ = self.live_mutations.poll_new_events();
            }
            let mut controller = self
                .handle
                .lock()
                .map_err(|error| LiveCommitError::Dispatch(error.to_string()))?;
            let snapshot = controller
                .session()
                .resident_snapshot()
                .ok_or(LiveCommitError::MissingResidentSnapshot)?;
            let actual_revision = snapshot.revision().get();
            if actual_revision < base_revision {
                return Err(LiveCommitError::StaleRevision {
                    expected: base_revision,
                    actual: actual_revision,
                });
            }
            if actual_revision != base_revision && !polled {
                drop(controller);
                polled = true;
                continue;
            }
            let chain = if actual_revision == base_revision {
                Vec::new()
            } else {
                match self
                    .live_mutations
                    .chain_from(base_revision, actual_revision)
                {
                    Ok(chain) => chain,
                    Err(LiveCommitError::MutationChainUnavailable { .. }) if poll_attempts < 2 => {
                        drop(controller);
                        poll_attempts += 1;
                        polled = true;
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            };
            let resolved =
                self.resolve_live_edits(&snapshot, &chain, base_revision, actual_revision, edits)?;
            if resolved.is_empty() {
                return Ok(None);
            }
            let (revision, selection) =
                self.dispatch_resolved_edits(&mut controller, &resolved, coalesce_typing)?;
            return Ok(Some((revision, selection)));
        }
    }

    /// 在已取得的不可变快照上校验并映射范围编辑，保证映射后的变更有序且无交叠。
    fn resolve_live_edits(
        &self,
        snapshot: &ResidentDocumentSnapshot,
        chain: &[DocumentMutationMap],
        base_revision: u64,
        actual_revision: u64,
        edits: &[LiveEditPlan],
    ) -> Result<Vec<SourceEdit>, LiveCommitError> {
        let mut resolved = Vec::with_capacity(edits.len());
        for plan in edits {
            let mapped_root = if chain.is_empty() {
                let root_text = read_snapshot_text(snapshot, &plan.root_range).ok_or(
                    LiveCommitError::UnverifiableRange {
                        start: plan.root_range.start,
                        end: plan.root_range.end,
                    },
                )?;
                if root_text != plan.root_expected_source {
                    return Err(LiveCommitError::UnverifiableRange {
                        start: plan.root_range.start,
                        end: plan.root_range.end,
                    });
                }
                plan.root_range.clone()
            } else {
                let mapped = map_range_through_chain(
                    &plan.root_range,
                    chain,
                    base_revision,
                    actual_revision,
                )?;
                let root_text = read_snapshot_text(snapshot, &mapped).ok_or(
                    LiveCommitError::UnverifiableRange {
                        start: mapped.start,
                        end: mapped.end,
                    },
                )?;
                if root_text != plan.root_expected_source
                    || !root_has_line_boundaries(snapshot, &mapped)
                {
                    return Err(LiveCommitError::UnverifiableRange {
                        start: mapped.start,
                        end: mapped.end,
                    });
                }
                mapped
            };
            let rel_start = plan
                .edit_range
                .start
                .checked_sub(plan.root_range.start)
                .ok_or(LiveCommitError::UnverifiableRange {
                    start: plan.edit_range.start,
                    end: plan.edit_range.end,
                })?;
            let rel_end = plan
                .edit_range
                .end
                .checked_sub(plan.root_range.start)
                .ok_or(LiveCommitError::UnverifiableRange {
                    start: plan.edit_range.start,
                    end: plan.edit_range.end,
                })?;
            if rel_start > rel_end
                || usize::try_from(rel_end)
                    .map(|rel_end| rel_end > plan.root_expected_source.len())
                    .unwrap_or(true)
            {
                return Err(LiveCommitError::UnverifiableRange {
                    start: plan.edit_range.start,
                    end: plan.edit_range.end,
                });
            }
            let mapped_start = mapped_root.start.checked_add(rel_start).ok_or(
                LiveCommitError::UnverifiableRange {
                    start: plan.edit_range.start,
                    end: plan.edit_range.end,
                },
            )?;
            let mapped_end = mapped_root.start.checked_add(rel_end).ok_or(
                LiveCommitError::UnverifiableRange {
                    start: plan.edit_range.start,
                    end: plan.edit_range.end,
                },
            )?;
            let mapped_range = mapped_start..mapped_end;
            let expected = read_snapshot_text(snapshot, &mapped_range).ok_or(
                LiveCommitError::UnverifiableRange {
                    start: mapped_range.start,
                    end: mapped_range.end,
                },
            )?;
            if expected != plan.expected_source {
                return Err(LiveCommitError::UnverifiableRange {
                    start: mapped_range.start,
                    end: mapped_range.end,
                });
            }
            resolved.push(SourceEdit::new(mapped_range, plan.replacement.clone()));
        }
        for window in resolved.windows(2) {
            if window[1].range.start < window[0].range.end {
                return Err(LiveCommitError::Dispatch(
                    "relocated edits overlap or are out of order".to_owned(),
                ));
            }
        }
        Ok(resolved)
    }

    /// 在同一把控制器锁内读取权威快照并提交整树最小差分，避免旧文本覆盖并发编辑。
    pub(super) fn commit_minimal_text_change_internal(
        &self,
        expected_revision: Option<u64>,
        updated: &str,
    ) -> AnyResult<Option<(DocumentRevision, SourceSelection)>> {
        self.ensure_no_pending_live_recovery()?;
        let mut controller = self
            .handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        let snapshot = controller.session().resident_snapshot().ok_or_else(|| {
            anyhow::anyhow!("markdown whole-document commit requires a resident document")
        })?;
        let actual_revision = snapshot.revision().get();
        if let Some(expected) = expected_revision
            && expected != actual_revision
        {
            bail!(
                "stale document revision for whole-tree commit: expected {expected}, got {actual_revision}"
            );
        }
        let current = snapshot.text();
        let Some(edit) = crate::source_mapping::minimal_projection_edit(&current, updated) else {
            return Ok(None);
        };
        let range = (edit.range().start as u64)..(edit.range().end as u64);
        let source_edit = SourceEdit::new(range, edit.replacement().to_owned());
        let (revision, selection) = self
            .dispatch_resolved_edits(&mut controller, &[source_edit], true)
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        Ok(Some((revision, selection)))
    }

    /// 统一派发已经过校验的源码编辑，保留连续单字符输入的撤销合并与方向选区语义。
    fn dispatch_resolved_edits(
        &self,
        controller: &mut DocumentController,
        resolved: &[SourceEdit],
        coalesce_typing: bool,
    ) -> Result<(DocumentRevision, SourceSelection), LiveCommitError> {
        let transaction_id = controller.next_transaction_id();
        let base_revision = DocumentRevision(controller.session().revision());
        let pending_kind = self
            .typing_state
            .lock()
            .ok()
            .and_then(|mut state| state.pending_capture_kind.take());
        let allow_by_kind = !matches!(
            pending_kind,
            Some(
                crate::blocks::UndoCaptureKind::NonCoalescible
                    | crate::blocks::UndoCaptureKind::ImeCompositionCommit
            )
        );
        let first = resolved.first().ok_or_else(|| {
            LiveCommitError::Dispatch("live transaction contains no edits".to_owned())
        })?;
        let single_char_insert = coalesce_typing
            && allow_by_kind
            && resolved.len() == 1
            && is_single_char_typing_insertion(&first.range, first.replacement.as_ref());
        let expected_before = if resolved.len() == 1 {
            if first.range.is_empty() {
                SourceSelection::collapsed(first.range.start, SourceAffinity::After)
            } else {
                SourceSelection::from_range(first.range.clone(), false)
            }
        } else {
            SourceSelection::collapsed(first.range.start, SourceAffinity::Before)
        };
        let current_selection = controller.view_selection(self.view_id).unwrap_or_default();
        let selection_after = selection_after_for_edits(resolved)?;

        if single_char_insert {
            let edit = first;
            let now = Instant::now();
            let (group_id, reusing_group) = self
                .typing_state
                .lock()
                .ok()
                .and_then(|state| {
                    state.active.and_then(|active| {
                        (active.last_caret == edit.range.start
                            && now.saturating_duration_since(active.last_edit_at)
                                <= TYPING_COALESCE_WINDOW
                            && current_selection == expected_before)
                            .then_some((active.group_id, true))
                    })
                })
                .unwrap_or_else(|| (TypingGroupId::new(), false));
            let before = if reusing_group {
                current_selection
            } else {
                expected_before
            };
            let transaction = Transaction::new(base_revision, resolved.to_vec());
            let mutation = DocumentMutationMap::from_transaction(&transaction);
            controller
                .dispatch(RuntimeCommand::ApplyTypingTransaction {
                    view_id: self.view_id,
                    transaction_id,
                    transaction,
                    selection_before: before,
                    selection_after,
                    group_id,
                })
                .map_err(|error| LiveCommitError::Dispatch(error.to_string()))?;
            let revision = DocumentRevision(controller.session().revision());
            self.live_mutations
                .record_local_mutation(revision.0, mutation);
            let caret = edit
                .range
                .start
                .checked_add(edit.replacement.len() as u64)
                .ok_or_else(|| LiveCommitError::Dispatch("caret offset overflow".to_owned()))?;
            if let Ok(mut state) = self.typing_state.lock() {
                state.active = Some(TypingGroupState {
                    group_id,
                    last_edit_at: now,
                    last_caret: caret,
                });
            }
            return Ok((revision, selection_after));
        }

        self.clear_typing_group();
        let before = if resolved.len() == 1 && current_selection.range() == first.range {
            current_selection
        } else {
            expected_before
        };
        let transaction = Transaction::new(base_revision, resolved.to_vec());
        let mutation = DocumentMutationMap::from_transaction(&transaction);
        controller
            .dispatch(RuntimeCommand::ApplyTransaction {
                view_id: self.view_id,
                transaction_id,
                transaction,
                selection_before: before,
                selection_after,
            })
            .map_err(|error| LiveCommitError::Dispatch(error.to_string()))?;
        let revision = DocumentRevision(controller.session().revision());
        self.live_mutations
            .record_local_mutation(revision.0, mutation);
        Ok((revision, selection_after))
    }
}

fn selection_after_for_edits(resolved: &[SourceEdit]) -> Result<SourceSelection, LiveCommitError> {
    let mut delta = 0_i128;
    let mut caret = 0u64;
    for edit in resolved {
        let shifted = i128::from(edit.range.start) + delta;
        let start = u64::try_from(shifted)
            .map_err(|_| LiveCommitError::Dispatch("selection offset overflow".to_owned()))?;
        caret = start
            .checked_add(edit.replacement.len() as u64)
            .ok_or_else(|| LiveCommitError::Dispatch("selection offset overflow".to_owned()))?;
        delta += edit.replacement.len() as i128 - (edit.range.end - edit.range.start) as i128;
    }
    Ok(SourceSelection::collapsed(caret, SourceAffinity::After))
}

/// 沿连续 mutation 链映射受保护根块范围；链内编辑若交叠根块内容或边界即拒绝。
fn map_range_through_chain(
    range: &Range<u64>,
    chain: &[DocumentMutationMap],
    base_revision: u64,
    actual_revision: u64,
) -> Result<Range<u64>, LiveCommitError> {
    let mut mapped = range.clone();
    if mapped.start > mapped.end {
        return Err(LiveCommitError::UnverifiableRange {
            start: mapped.start,
            end: mapped.end,
        });
    }
    for mutation in chain {
        let edits = mutation.edits();
        for window in edits.windows(2) {
            if window[1].range.start < window[0].range.end {
                return Err(LiveCommitError::MutationChainUnavailable {
                    base: base_revision,
                    actual: actual_revision,
                });
            }
        }
        for edit in edits {
            if edit.range.start == edit.range.end {
                if edit.range.start >= mapped.start && edit.range.start <= mapped.end {
                    return Err(LiveCommitError::MutationOverlap {
                        base: base_revision,
                        actual: actual_revision,
                    });
                }
            } else if edit.range.start < mapped.end && edit.range.end > mapped.start {
                return Err(LiveCommitError::MutationOverlap {
                    base: base_revision,
                    actual: actual_revision,
                });
            }
        }
        let start = mutation
            .map_anchor(SourceAnchor::new(mapped.start, SourceAffinity::After))
            .byte_offset;
        let end = mutation
            .map_anchor(SourceAnchor::new(mapped.end, SourceAffinity::Before))
            .byte_offset;
        if start > end {
            return Err(LiveCommitError::MutationChainUnavailable {
                base: base_revision,
                actual: actual_revision,
            });
        }
        mapped = start..end;
    }
    Ok(mapped)
}

/// 重定位后要求根块仍落在行边界上，避免删除/插入后把范围贴到相邻根块行内。
fn root_has_line_boundaries(snapshot: &ResidentDocumentSnapshot, range: &Range<u64>) -> bool {
    let len = snapshot.len() as u64;
    if range.start > range.end || range.end > len {
        return false;
    }
    let start_ok = if range.start == 0 {
        true
    } else {
        snapshot
            .text_for_range((range.start - 1) as usize..range.start as usize)
            .ok()
            == Some("\n".to_owned())
    };
    if !start_ok {
        return false;
    }
    if range.end == len {
        return true;
    }
    snapshot
        .text_for_range(range.end as usize..(range.end + 1) as usize)
        .ok()
        == Some("\n".to_owned())
}

fn read_snapshot_text(snapshot: &ResidentDocumentSnapshot, range: &Range<u64>) -> Option<String> {
    let start = usize::try_from(range.start).ok()?;
    let end = usize::try_from(range.end).ok()?;
    if start > end || end > snapshot.len() {
        return None;
    }
    snapshot.text_for_range(start..end).ok()
}

impl std::error::Error for LiveCommitError {}
