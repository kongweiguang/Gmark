// @author kongweiguang

//! `SharedMarkdownDocument` 的写入事务、撤销/重做、保存队列、重载与会话构造辅助函数。

use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use gmark_document::LineEnding;
use gmark_document_core::{
    DocumentBackendKind, DocumentFormat, DocumentRevision, FormatId, LoadingPolicy,
    OpenPolicyResolver, SourceAffinity, SourceEdit, SourceSelection, TextEncoding, Transaction,
    TypingGroupId,
};
use gmark_document_runtime::{
    ControllerError, DocumentCommand as RuntimeCommand, DocumentEvent, DocumentId,
    DocumentSaveSnapshot, DocumentSession, DocumentStore, ExternalConflictReason,
    ExternalSyncResolution, FileIdentity, ResidentDocument, SaveFailureCode, TransactionId,
};
use gmark_paged_document::{
    ExternalChange, FileSource, OpenProbe, PagedDocumentError, prepare_utf8_source,
};

use crate::blocks::UndoCaptureKind;

use super::shared_doc::SharedMarkdownDocument;

pub(super) const TYPING_COALESCE_WINDOW: Duration = Duration::from_millis(600);

#[derive(Clone, Copy, Debug)]
pub(super) struct TypingGroupState {
    pub(super) group_id: TypingGroupId,
    pub(super) last_edit_at: Instant,
    pub(super) last_caret: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct TypingCoalesceState {
    pub(super) active: Option<TypingGroupState>,
    pub(super) pending_capture_kind: Option<UndoCaptureKind>,
}

pub(super) fn is_single_char_typing_insertion(range: &Range<u64>, replacement: &str) -> bool {
    range.is_empty()
        && !replacement.is_empty()
        && !replacement.contains('\n')
        && !replacement.contains('\r')
        && replacement.chars().count() == 1
}

impl SharedMarkdownDocument {
    /// 记录即将提交的块级编辑撤销边界类型（供 `BlockEvent::PrepareUndo` 接线）；
    /// `NonCoalescible` 与 `ImeCompositionCommit` 立即断开当前打字合并组。
    pub fn record_undo_capture_kind(&self, kind: UndoCaptureKind) {
        if let Ok(mut state) = self.typing_state.lock() {
            state.pending_capture_kind = Some(kind);
            if matches!(
                kind,
                UndoCaptureKind::NonCoalescible | UndoCaptureKind::ImeCompositionCommit
            ) {
                state.active = None;
            }
        }
    }

    /// 显式清空本视图实例的连续打字合并状态与挂起边界标记。
    pub fn clear_typing_group(&self) {
        if let Ok(mut state) = self.typing_state.lock() {
            state.active = None;
            state.pending_capture_kind = None;
        }
    }

    /// 返回本视图实例独立维护的选区。
    #[must_use]
    pub fn selection(&self) -> SourceSelection {
        self.handle
            .lock()
            .ok()
            .and_then(|ctrl| ctrl.view_selection(self.view_id))
            .unwrap_or_default()
    }

    /// 更新本视图实例选区，绝不影响兄弟视图。
    pub fn set_selection(&self, selection: SourceSelection) -> Result<()> {
        if !self.registered.load(Ordering::Acquire) {
            return Ok(());
        }
        if let Ok(mut state) = self.typing_state.lock()
            && let Some(active) = state.active
            && selection != SourceSelection::collapsed(active.last_caret, SourceAffinity::After)
        {
            state.active = None;
        }
        let mut controller = self
            .handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        controller.set_view_selection(self.view_id, selection);
        Ok(())
    }

    /// 原子替换指定 UTF-8 字节范围并推进文档修订号。
    pub fn replace_range(
        &self,
        range: Range<u64>,
        replacement: impl Into<Arc<str>>,
    ) -> Result<(DocumentRevision, SourceSelection)> {
        self.replace_range_inner(range, replacement, false)
    }

    /// 连续单字符文本输入在 600ms 窗口内复用同一 `TypingGroupId` 走 `ApplyTypingTransaction` 合并撤销粒度；
    /// 多字粘贴、IME 提交、自动配对、`NonCoalescible`、非连续、换行或删除自动断组走普通事务。
    pub fn replace_range_coalesced(
        &self,
        range: Range<u64>,
        replacement: impl Into<Arc<str>>,
    ) -> Result<(DocumentRevision, SourceSelection)> {
        self.replace_range_inner(range, replacement, true)
    }

    fn replace_range_inner(
        &self,
        range: Range<u64>,
        replacement: impl Into<Arc<str>>,
        coalesce_typing: bool,
    ) -> Result<(DocumentRevision, SourceSelection)> {
        let replacement = replacement.into();
        let caret = range.start.saturating_add(replacement.len() as u64);
        let after = SourceSelection::collapsed(caret, SourceAffinity::After);
        let transaction_id = self.next_transaction_id()?;
        let base_revision = DocumentRevision(self.revision());
        let pending_kind = self
            .typing_state
            .lock()
            .ok()
            .and_then(|mut state| state.pending_capture_kind.take());
        let allow_by_kind = !matches!(
            pending_kind,
            Some(UndoCaptureKind::NonCoalescible | UndoCaptureKind::ImeCompositionCommit)
        );
        let single_char_insert = coalesce_typing
            && allow_by_kind
            && is_single_char_typing_insertion(&range, replacement.as_ref());
        let expected_before = if range.is_empty() {
            SourceSelection::collapsed(range.start, SourceAffinity::After)
        } else {
            SourceSelection::from_range(range.clone(), false)
        };
        let current_selection = self.selection();

        if single_char_insert {
            let now = Instant::now();
            let (group_id, reusing_group) = self
                .typing_state
                .lock()
                .ok()
                .and_then(|state| {
                    state.active.and_then(|active| {
                        (active.last_caret == range.start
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
            let transaction =
                Transaction::new(base_revision, vec![SourceEdit::new(range, replacement)]);
            let mut controller = self
                .handle
                .lock()
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            controller
                .dispatch(RuntimeCommand::ApplyTypingTransaction {
                    view_id: self.view_id,
                    transaction_id,
                    transaction,
                    selection_before: before,
                    selection_after: after,
                    group_id,
                })
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            drop(controller);
            if let Ok(mut state) = self.typing_state.lock() {
                state.active = Some(TypingGroupState {
                    group_id,
                    last_edit_at: now,
                    last_caret: caret,
                });
            }
            return Ok((DocumentRevision(self.revision()), after));
        }

        self.clear_typing_group();
        let before = if current_selection.range() == range {
            current_selection
        } else {
            expected_before
        };
        let transaction =
            Transaction::new(base_revision, vec![SourceEdit::new(range, replacement)]);
        let mut controller = self
            .handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        controller
            .dispatch(RuntimeCommand::ApplyTransaction {
                view_id: self.view_id,
                transaction_id,
                transaction,
                selection_before: before,
                selection_after: after,
            })
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        drop(controller);
        Ok((DocumentRevision(self.revision()), after))
    }

    /// 使用最小差分编辑把整篇规范化文本提交到共享控制器，避免整文替换破坏兄弟视图选区，
    /// 并对连续单行文本输入自动启用 600ms 窗口撤销合并。
    ///
    /// 实现改为在同一把控制器锁内读取快照并派发，防止并发编辑在半途插入后被整篇覆盖；
    /// 存在待恢复输入时拒绝整树写入，错误由调用方向用户呈现。
    pub fn commit_minimal_text_change(
        &self,
        updated: &str,
    ) -> Result<Option<(DocumentRevision, SourceSelection)>> {
        self.commit_minimal_text_change_internal(None, updated)
    }

    /// 以明确的基础修订提交整篇替换，修订失配时拒绝写入而不是把旧文本重新套到新正文上。
    pub fn commit_minimal_text_change_at(
        &self,
        expected_revision: u64,
        updated: &str,
    ) -> Result<Option<(DocumentRevision, SourceSelection)>> {
        self.commit_minimal_text_change_internal(Some(expected_revision), updated)
    }

    /// 执行共享控制器 Undo，返回是否实际改变文档修订号。
    pub fn undo(&self) -> Result<bool> {
        if self.live_recovery.has_pending() {
            return Ok(false);
        }
        self.clear_typing_group();
        let before = self.revision();
        let transaction_id = self.next_transaction_id()?;
        let mut controller = self
            .handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        controller
            .dispatch(RuntimeCommand::Undo {
                view_id: self.view_id,
                transaction_id,
            })
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        drop(controller);
        Ok(self.revision() != before)
    }

    /// 执行共享控制器 Redo，返回是否实际改变文档修订号。
    pub fn redo(&self) -> Result<bool> {
        if self.live_recovery.has_pending() {
            return Ok(false);
        }
        self.clear_typing_group();
        let before = self.revision();
        let transaction_id = self.next_transaction_id()?;
        let mut controller = self
            .handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        controller
            .dispatch(RuntimeCommand::Redo {
                view_id: self.view_id,
                transaction_id,
            })
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        drop(controller);
        Ok(self.revision() != before)
    }

    /// 规范化常驻文档换行符；作为共享无坐标事务广播，确保兄弟视图与恢复日志同步。
    pub fn normalize_line_endings(&self, ending: LineEnding) -> Result<bool> {
        self.ensure_no_pending_live_recovery()?;
        self.clear_typing_group();
        let before = self.revision();
        let selection = self.selection();
        let transaction_id = self.next_transaction_id()?;
        let mut controller = self
            .handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        controller
            .dispatch(RuntimeCommand::NormalizeLineEndings {
                view_id: self.view_id,
                transaction_id,
                ending,
                selection_before: selection,
                selection_after: selection,
            })
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        drop(controller);
        Ok(self.revision() != before)
    }

    /// 显式切换文档编码（例如将非 UTF-8 转为 UTF-8 解锁编辑）。
    pub fn set_encoding(&self, encoding: TextEncoding) -> Result<DocumentRevision> {
        self.ensure_no_pending_live_recovery()?;
        let transaction_id = self.next_transaction_id()?;
        self.handle
            .set_encoding(self.view_id, transaction_id, encoding)
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }

    /// 入队并获取不可变保存快照；待恢复的 Live 输入尚未进入权威正文时禁止保存。
    pub fn request_save_snapshot(&self) -> Result<Option<DocumentSaveSnapshot>> {
        self.ensure_no_pending_live_recovery()?;
        self.handle
            .request_save_snapshot()
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }

    /// 标记保存成功并更新基线身份。
    pub fn complete_save(&self, revision: DocumentRevision, identity: FileIdentity) -> Result<()> {
        self.handle
            .complete_save(revision, identity)
            .map(|_| ())
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }

    /// 标记保存失败并保持脏状态不丢失。
    pub fn fail_save(&self, revision: DocumentRevision, code: SaveFailureCode) -> Result<()> {
        self.handle
            .fail_save(revision, code)
            .map(|_| ())
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }

    /// 在核对预期持有租约数后丢弃当前未保存修改；待恢复输入会阻止丢弃以免静默丢字。
    pub fn discard_for_owned_leases(
        &self,
        expected_owned_leases: usize,
    ) -> Result<bool, Box<ControllerError>> {
        if self.live_recovery.has_pending() {
            return Err(Box::new(ControllerError::Mutation(
                "pending live recovery input blocks discarding changes".to_owned(),
            )));
        }
        self.handle
            .discard_current_changes_for_owned_leases(expected_owned_leases)
            .map_err(Box::new)
    }

    /// 安装从磁盘重新准备好的 `DocumentSession`。
    pub fn reload_prepared_after_confirmation(
        &self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        prepared: DocumentSession,
    ) -> Result<()> {
        self.ensure_no_pending_live_recovery()?;
        let mut controller = self
            .handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        controller
            .reload_prepared_document_after_confirmation(
                expected_revision,
                expected_identity,
                prepared,
            )
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }

    /// 检查磁盘文件相对打开基线是否发生外部变更。
    pub fn external_change(&self) -> Result<ExternalChange, PagedDocumentError> {
        self.with_session(DocumentSession::external_change)
            .map_err(|error| PagedDocumentError::InvalidTransaction(error.to_string()))?
    }

    fn next_transaction_id(&self) -> Result<TransactionId> {
        self.handle
            .next_transaction_id()
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }
}

/// 为指定 Markdown 磁盘路径构建常驻 `DocumentSession`（供打开与重载共用）。
pub fn build_markdown_session_for_path(
    path: &Path,
    probe: &OpenProbe,
    policy: LoadingPolicy,
) -> Result<DocumentSession> {
    let original = FileSource::open(path)?;
    let prepared = prepare_utf8_source(original.clone(), probe.encoding.clone())?;
    let source_identity = original.identity()?;
    let mut profile = probe.profile();
    profile.format = DocumentFormat::Markdown;
    let plan = OpenPolicyResolver.resolve(policy, &profile);
    if plan.backend != DocumentBackendKind::Resident {
        bail!("markdown file '{}' requires Paged backend", path.display());
    }
    let runtime_identity = FileIdentity::from(&source_identity);
    let utf8_source = prepared.source();
    let len = utf8_source.identity()?.len;
    let bytes = utf8_source.read_range(0, len)?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| anyhow::anyhow!("prepared markdown source is not valid UTF-8"))?;
    let store = DocumentStore::Resident(Box::new(ResidentDocument::new(
        text,
        probe.encoding.clone(),
        source_identity,
    )));
    DocumentSession::new(profile, store, plan, runtime_identity)
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}

/// 过滤控制器事件，判断目标共享文档正文是否发生变化。
#[must_use]
pub fn events_include_body_change(events: &[DocumentEvent], document_id: DocumentId) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            DocumentEvent::RevisionChanged {
                document_id: id,
                ..
            } if *id == document_id
        )
    })
}

/// 过滤控制器事件，判断目标共享文档是否收到外部磁盘冲突通知。
#[must_use]
pub fn events_include_external_conflict(events: &[DocumentEvent], document_id: DocumentId) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            DocumentEvent::ExternalConflict {
                document_id: id,
                ..
            } if *id == document_id
        )
    })
}

/// 取目标文档最近一次保存完成携带的修订、文件身份与事件序号。
///
/// 只匹配 `Saved` 而不匹配单独 `IdentityChanged`：后者也会由重载/外部接受产生。
/// 保存后置清理必须同时拿到 `revision`，否则迟到事件会按当前更新的修订误清
/// 保存期间继续输入产生的新恢复日志。
#[must_use]
pub fn events_saved_identity(
    events: &[DocumentEvent],
    document_id: DocumentId,
) -> Option<(u64, DocumentRevision, FileIdentity)> {
    events.iter().rev().find_map(|event| match event {
        DocumentEvent::Saved {
            sequence,
            document_id: id,
            revision,
            identity,
            ..
        } if *id == document_id => Some((*sequence, *revision, identity.clone())),
        _ => None,
    })
}

/// 取目标文档最近一次外部冲突事件的序号，供轮询器与同批 `Saved` 比较先后。
#[must_use]
pub fn events_latest_external_conflict_sequence(
    events: &[DocumentEvent],
    document_id: DocumentId,
) -> Option<u64> {
    events
        .iter()
        .filter_map(|event| match event {
            DocumentEvent::ExternalConflict {
                sequence,
                document_id: id,
                ..
            } if *id == document_id => Some(*sequence),
            _ => None,
        })
        .max()
}

/// 取目标文档最近一次监听层静默冲突的序号与分类。
pub fn events_latest_external_sync_conflict(
    events: &[DocumentEvent],
    document_id: DocumentId,
) -> Option<(u64, ExternalConflictReason)> {
    events
        .iter()
        .filter_map(|event| match event {
            DocumentEvent::ExternalSyncConflict {
                sequence,
                document_id: id,
                reason,
                ..
            } if *id == document_id => Some((*sequence, *reason)),
            _ => None,
        })
        .max_by_key(|(sequence, _)| *sequence)
}

/// 取目标文档最近一次外部同步解除/刷新/自动合并事件的关键信息。
pub fn events_latest_external_sync_resolution(
    events: &[DocumentEvent],
    document_id: DocumentId,
) -> Option<(u64, DocumentRevision, bool, ExternalSyncResolution)> {
    events
        .iter()
        .filter_map(|event| match event {
            DocumentEvent::ExternalSyncResolved {
                sequence,
                document_id: id,
                revision,
                dirty,
                resolution,
                ..
            } if *id == document_id => Some((*sequence, *revision, *dirty, *resolution)),
            _ => None,
        })
        .max_by_key(|(sequence, _, _, _)| *sequence)
}

/// 返回面向用户展示的编码名称标签。
#[must_use]
pub fn markdown_encoding_label(encoding: &TextEncoding) -> String {
    match encoding {
        TextEncoding::Utf8 { bom: false } => "UTF-8".to_owned(),
        TextEncoding::Utf8 { bom: true } => "UTF-8 BOM".to_owned(),
        TextEncoding::Utf16Le => "UTF-16 LE".to_owned(),
        TextEncoding::Utf16Be => "UTF-16 BE".to_owned(),
        TextEncoding::Legacy(label) => label.to_ascii_uppercase(),
    }
}

/// 返回 Markdown 插件承接的规范格式标识。
#[must_use]
pub const fn markdown_format_id() -> FormatId {
    FormatId::MARKDOWN
}
