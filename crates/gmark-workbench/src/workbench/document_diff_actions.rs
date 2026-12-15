// @author kongweiguang

//! 差异对比在保存、关闭与退出冲突流程中的共用接线：捕获、取消、刷新、合并应用与落盘双检。
//!
//! 三种场景（外部冲突、恢复对比、普通文件对比）共用同一审阅状态机与按钮动作；共享场景的
//! 合并必须先以精确新修订绑定事务，再在写入磁盘前重新观察目标与磁盘身份，目标或磁盘再次
//! 变化时刷新并重新确认，绝不绕过旧弹窗直接覆盖。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gmark_application::workflows::ExternalConflictDecision;
use gmark_document_core::DocumentRevision;
use gmark_document_runtime::{DocumentId, atomic_write};
use gpui::{App, AppContext as _, Context, PathPromptOptions, SharedString, Window};

use crate::contracts::{
    AnyPaneItem, CommandDispatchResult, DocumentCommand, DocumentDiffHostHandle, DocumentEditBlock,
    NoticeLevel, PaneItemId,
};
use crate::document_diff::{
    AppliedMerge, BlockChoice, BoundWriteError, DEFAULT_DIFF_BUDGET, DiffCancellation, DiffCapture,
    DiffDialogState, DiffError, DiffOutcome, DiffReview, DiffScenario, DocumentDiffHost,
    MergeError, MergeTarget, TargetObservation, build_merge_draft_cancellable, compute_diff,
    degraded_oversize_outcome,
};
use crate::i18n::{current_i18n, is_chinese_strings};
use crate::overlay::{
    DocumentDiffAction, DocumentDiffModal, ExternalConflictModal, ModalDialogState,
};

use super::Workbench;

/// 一次差异捕获请求的完整参数，刷新或取消后仍可重建同一场景的后台任务。
#[derive(Clone, Debug)]
pub(super) struct DiffRequest {
    pub(super) scenario: DiffScenario,
    pub(super) document_id: Option<DocumentId>,
    pub(super) target_path: PathBuf,
    pub(super) left_path: Option<PathBuf>,
    pub(super) right_path: Option<PathBuf>,
}

/// 后台一次性返回的已计算差异；拆分结构体避免复杂元组并保持结果与捕获绑定。
struct ComputedDiff {
    capture: DiffCapture,
    outcome: DiffOutcome,
}

/// 当前窗口进行中的差异任务与审阅状态；`generation` 与取消标记防止迟到结果安装。
#[derive(Clone)]
pub(super) struct ActiveDocumentDiff {
    pub(super) request: DiffRequest,
    /// 发起本次冲突审阅的视图项；用于区分目标视图只读与同文档纯预览兄弟窗格。
    pub(super) target_item_id: Option<PaneItemId>,
    pub(super) dialog: Arc<DiffDialogState>,
    pub(super) generation: u64,
    pub(super) cancel: DiffCancellation,
    /// 当前后台合并预览任务的取消标记；每次选择变化都替换并取消旧任务。
    pub(super) preview_cancel: DiffCancellation,
    /// 后台预览任务序号；每次启动新任务递增，用于丢弃同一选择 A→B→A 的旧任务。
    pub(super) preview_generation: u64,
    pub(super) close_flow: bool,
    pub(super) auto_opened: bool,
}

/// 关闭流程显式覆盖失败的分类：目标迟到变化需要重新捕获确认，其余安全中止关闭。
#[derive(Clone, Debug)]
pub(super) enum CloseConflictOverwriteError {
    Stale(String),
    Failed(String),
}

/// 关闭流程里保留的写入绑定：合并后走精确新修订，显式覆盖走捕获时的基线修订。
#[derive(Clone, Debug)]
pub(super) enum PendingDiffWrite {
    Target(MergeTarget),
    Applied(AppliedMerge),
}

impl PendingDiffWrite {
    /// 返回绑定的目标文档标识，供关闭流程在落盘前复核实际目标。
    pub(super) fn document_id(&self) -> DocumentId {
        self.target().document_id
    }

    /// 返回捕获时的目标身份、路径与磁盘身份绑定。
    pub(super) fn target(&self) -> &MergeTarget {
        match self {
            Self::Target(target) => target,
            Self::Applied(applied) => applied.target(),
        }
    }

    /// 复核当前观察；任一字段变化返回 `TargetChanged`，旧绑定必须由刷新差异替换。
    pub(super) fn validate(&mut self, observation: &TargetObservation) -> Result<(), MergeError> {
        match self {
            Self::Target(target) => {
                let changes = target.detect_changes(target.base_revision, observation);
                if changes.any() {
                    Err(MergeError::TargetChanged(changes))
                } else {
                    Ok(())
                }
            }
            Self::Applied(applied) => applied.validate_before_disk_write(observation),
        }
    }
}

/// 返回当前语言下的简短提示文本，避免为临时错误引入额外翻译键。
fn notice_text(cx: &App, zh: &str, en: &str) -> SharedString {
    let zh_mode = is_chinese_strings(&current_i18n(cx));
    SharedString::from(if zh_mode { zh } else { en })
}

/// 将编辑门禁原因映射为可见提示，确保只读、编码锁定与 IME 拒绝都有明确下一步。
fn edit_block_notice(cx: &App, block: DocumentEditBlock) -> SharedString {
    match block {
        DocumentEditBlock::ReadOnly => notice_text(
            cx,
            "当前视图为只读模式，无法应用差异合并",
            "Current view is read-only; cannot apply diff merge",
        ),
        DocumentEditBlock::EncodingLocked => notice_text(
            cx,
            "非 UTF-8 编码文档需先确认编码策略，无法直接合并或覆盖磁盘",
            "Confirm the encoding policy before merging or overwriting a non-UTF-8 document",
        ),
        DocumentEditBlock::Reloading => notice_text(
            cx,
            "文档正在从磁盘重载，请稍后重试",
            "The document is reloading from disk; retry after it finishes",
        ),
        DocumentEditBlock::Saving => notice_text(
            cx,
            "文档正在保存，请等待保存完成",
            "A save is in progress; wait for it to finish",
        ),
        DocumentEditBlock::ActiveIme => notice_text(
            cx,
            "当前存在活动 IME 组合输入，请先提交或取消后再合并",
            "Finish or cancel the active IME composition before merging",
        ),
    }
}

impl Workbench {
    /// 按共享文档标识定位代表条目，优先使用关闭流程固定的单标签目标。
    ///
    /// 此辅助同时服务同步确认钩子（只持有 `&App`）与普通 UI 处理器，因此直接按 `DocumentId`
    /// 扫描标签，避免把 `Context<Workbench>` 的借用范围扩散到插件契约。
    fn find_diff_target_item(&self, document_id: DocumentId, cx: &App) -> Option<AnyPaneItem> {
        let matches = |entry: &crate::pane_tree::PaneTabEntry| {
            let effective = entry
                .item
                .shared_document_id(cx)
                .unwrap_or_else(|| DocumentId::from_uuid(entry.tab_id.as_uuid()));
            effective == document_id
        };
        let single_target = self
            .active_close
            .as_ref()
            .and_then(|workflow| workflow.single_target);
        if let Some(entry) = single_target.and_then(|(pane, tab)| self.pane_tree.tab(pane, tab))
            && matches(entry)
        {
            return Some(entry.item.clone());
        }
        self.pane_tree
            .all_tabs()
            .into_iter()
            .find(|(_, entry)| matches(entry))
            .map(|(_, entry)| entry.item.clone())
    }

    /// 收集同一共享文档的全部挂载视图，确保多窗格任一门禁命中都不会被首个子视图掩盖。
    fn diff_gate_items(&self, document_id: DocumentId, cx: &App) -> Vec<AnyPaneItem> {
        let mut items = self
            .pane_tree
            .items_for_document(document_id, cx)
            .into_iter()
            .map(|(_, _, item)| item)
            .collect::<Vec<_>>();
        if let Some(primary) = self.find_diff_target_item(document_id, cx)
            && !items.iter().any(|item| item.item_id() == primary.item_id())
        {
            items.push(primary);
        }
        items
    }

    /// 综合插件精确门禁、分离保护与能力集判断当前条目能否执行差异合并。
    fn document_edit_block(item: &AnyPaneItem, cx: &App) -> Option<DocumentEditBlock> {
        if let Some(block) = item.edit_block(cx) {
            return Some(block);
        }
        if let Some(block) = item.can_detach(cx).edit_block() {
            return Some(block);
        }
        (!item.capabilities(cx).editable).then_some(DocumentEditBlock::ReadOnly)
    }

    /// 解析本次差异动作的目标视图项：优先事件归属项，其次关闭流程目标/焦点/代表项。
    fn diff_target_item_id(
        &self,
        target_item_id: Option<PaneItemId>,
        items: &[AnyPaneItem],
    ) -> Option<PaneItemId> {
        if let Some(target) = target_item_id
            && items.iter().any(|item| item.item_id() == target)
        {
            return Some(target);
        }
        if let Some(single_target) = self
            .active_close
            .as_ref()
            .and_then(|workflow| workflow.single_target)
            && let Some(entry) = self.pane_tree.tab(single_target.0, single_target.1)
            && items
                .iter()
                .any(|item| item.item_id() == entry.item.item_id())
        {
            return Some(entry.item.item_id());
        }
        if let Some(focused) = self.focused_item()
            && items.iter().any(|item| item.item_id() == focused.item_id())
        {
            return Some(focused.item_id());
        }
        items.first().map(AnyPaneItem::item_id)
    }

    /// 汇总差异合并/落盘门禁：目标只读禁止写入，纯预览兄弟窗格不阻断可编辑目标；
    /// 未确认编码与活动 IME 在合并前对同文档全部视图始终阻断。
    fn evaluate_diff_gate(
        &self,
        document_id: DocumentId,
        target_item_id: Option<PaneItemId>,
        merge: bool,
        allow_encoding_lock: bool,
        cx: &App,
    ) -> Result<Option<DocumentEditBlock>, ()> {
        let items = self.diff_gate_items(document_id, cx);
        if items.is_empty() {
            return Err(());
        }
        let target_id = self.diff_target_item_id(target_item_id, &items);
        for item in items {
            let Some(block) = Self::document_edit_block(&item, cx) else {
                continue;
            };
            let is_target = target_id == Some(item.item_id());
            let blocked = match block {
                DocumentEditBlock::ReadOnly => is_target,
                DocumentEditBlock::EncodingLocked => {
                    if merge {
                        true
                    } else {
                        !allow_encoding_lock
                    }
                }
                DocumentEditBlock::Reloading
                | DocumentEditBlock::Saving
                | DocumentEditBlock::ActiveIme => true,
            };
            if blocked {
                return Ok(Some(block));
            }
        }
        Ok(None)
    }

    /// 合并事务前遍历同一文档的全部视图，任一编辑门禁命中即拒绝。
    fn block_diff_merge_if_needed(
        &mut self,
        document_id: DocumentId,
        target_item_id: Option<PaneItemId>,
        cx: &mut Context<Self>,
    ) -> bool {
        match self.evaluate_diff_gate(document_id, target_item_id, true, false, cx) {
            Err(()) => {
                self.push_notice(
                    NoticeLevel::Error,
                    notice_text(
                        cx,
                        "找不到目标文档视图，无法应用合并",
                        "Target document view is unavailable; cannot apply merge",
                    ),
                    cx,
                );
                true
            }
            Ok(Some(block)) => {
                self.push_notice(NoticeLevel::Warning, edit_block_notice(cx, block), cx);
                true
            }
            Ok(None) => false,
        }
    }

    /// 磁盘覆盖前遍历同一文档的全部视图，拦截任一窗格的保存/重载/IME 与未确认编码锁定。
    fn block_diff_write_if_needed(
        &mut self,
        document_id: DocumentId,
        target_item_id: Option<PaneItemId>,
        allow_encoding_lock: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        match self.evaluate_diff_gate(document_id, target_item_id, false, allow_encoding_lock, cx) {
            Err(()) => {
                self.push_notice(
                    NoticeLevel::Error,
                    notice_text(
                        cx,
                        "找不到目标文档视图，无法写入磁盘",
                        "Target document view is unavailable; cannot write to disk",
                    ),
                    cx,
                );
                true
            }
            Ok(Some(block)) => {
                self.push_notice(NoticeLevel::Warning, edit_block_notice(cx, block), cx);
                true
            }
            Ok(None) => false,
        }
    }

    /// 宿主持久写盘成功后同步通知同一文档的全部视图清理冲突与恢复状态。
    fn acknowledge_bound_save(
        &self,
        document_id: DocumentId,
        target_path: &std::path::Path,
        saved_revision: DocumentRevision,
        cx: &mut App,
    ) {
        for item in self.diff_gate_items(document_id, cx) {
            item.acknowledge_bound_save(target_path, saved_revision, cx);
        }
        self.forget_diff_document_state(document_id, cx);
    }

    /// 清除指定文档的差异恢复种子与路由；保存完成或明确关闭后调用。
    pub(super) fn forget_diff_document_state(&self, document_id: DocumentId, cx: &App) {
        if let Some(host) = Self::document_diff_host(cx) {
            host.forget_document(document_id);
        }
    }

    /// 文档在窗口内已无挂载视图时清除差异恢复状态，多窗格仍持有租约则保留。
    pub(super) fn forget_diff_document_if_unmounted(&self, document_id: DocumentId, cx: &App) {
        if self
            .pane_tree
            .items_for_document(document_id, cx)
            .is_empty()
        {
            self.forget_diff_document_state(document_id, cx);
        }
    }

    /// 为冲突所属文档定向发起另存为，绝不能因焦点在其他标签而保存错误文档。
    pub(super) fn request_conflict_save_as(
        &mut self,
        document_id: Option<DocumentId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document_id) = document_id else {
            let _ = self.dispatch_document_command(DocumentCommand::SaveAs, window, cx);
            return;
        };
        if self.host_hooks.on_save_as_request.is_some() {
            if !self.trigger_host_save_as(false, Some(document_id), window, cx) {
                self.push_notice(
                    NoticeLevel::Error,
                    notice_text(
                        cx,
                        "找不到冲突所属文档视图，无法另存为",
                        "Conflict target document view is unavailable; cannot Save As",
                    ),
                    cx,
                );
            }
            return;
        }
        // 无宿主文件对话框的无头环境只在焦点确实命中目标文档时派发，避免误存后台标签。
        if self
            .focused_item()
            .and_then(|item| item.shared_document_id(cx))
            == Some(document_id)
        {
            let _ = self.dispatch_document_command(DocumentCommand::SaveAs, window, cx);
            return;
        }
        let message = if self.find_diff_target_item(document_id, cx).is_some() {
            notice_text(
                cx,
                "后台冲突文档另存为需要宿主文件对话框",
                "Save As for a background conflict requires the host file dialog",
            )
        } else {
            notice_text(
                cx,
                "找不到冲突所属文档视图，无法另存为",
                "Conflict target document view is unavailable; cannot Save As",
            )
        };
        self.push_notice(NoticeLevel::Error, message, cx);
    }

    /// 读取宿主注入的差异桥接；无头测试或未安装宿主时返回 None 以保留旧弹窗回退。
    pub(super) fn document_diff_host(cx: &App) -> Option<Arc<dyn DocumentDiffHost>> {
        cx.try_global::<DocumentDiffHostHandle>()
            .map(DocumentDiffHostHandle::host_arc)
    }

    /// 拒绝没有捕获目标绑定的旧弹窗覆盖请求，避免绕过磁盘身份证明。
    pub(super) fn reject_unverified_overwrite(&mut self, cx: &mut Context<Self>) {
        self.push_notice(
            NoticeLevel::Error,
            notice_text(
                cx,
                "无法证明磁盘目标身份，已拒绝覆盖；请重新触发保存或冲突确认以刷新差异",
                "Cannot prove the disk target identity; overwrite refused. Retry save to refresh the diff.",
            ),
            cx,
        );
    }

    /// 取消并移除当前差异任务；取消标记通知后台计算在下一检查点退出。
    pub(super) fn clear_document_diff_state(&mut self) {
        if let Some(active) = self.modal_aux.document_diff.take() {
            active.cancel.cancel();
            active.preview_cancel.cancel();
        }
    }
}

mod capture;
mod merge;
#[cfg(test)]
#[path = "../../tests/unit/document_diff_actions.rs"]
mod tests;

mod save_and_reload;
