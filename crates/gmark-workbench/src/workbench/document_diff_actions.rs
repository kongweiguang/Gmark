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

    /// 启动后台捕获与差异计算；相同 generation 之外的迟到结果会被完成回调丢弃。
    fn begin_document_diff(
        &mut self,
        request: DiffRequest,
        close_flow: bool,
        auto_opened: bool,
        target_item_id: Option<PaneItemId>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(host) = Self::document_diff_host(cx) else {
            return false;
        };
        self.clear_document_diff_state();
        self.modal_aux.next_diff_generation = self.modal_aux.next_diff_generation.wrapping_add(1);
        let generation = self.modal_aux.next_diff_generation;
        let cancel = DiffCancellation::new();
        let dialog = Arc::new(DiffDialogState::loading(
            request.scenario,
            request.document_id,
            request.target_path.clone(),
        ));
        self.modal_aux.document_diff = Some(Arc::new(ActiveDocumentDiff {
            request: request.clone(),
            target_item_id,
            dialog,
            generation,
            cancel: cancel.clone(),
            preview_cancel: DiffCancellation::new(),
            preview_generation: 0,
            close_flow,
            auto_opened,
        }));
        let host_task = Arc::clone(&host);
        let cancel_task = cancel;
        let request_task = request;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let capture = match request_task.scenario {
                        DiffScenario::ExternalConflict => {
                            let Some(document_id) = request_task.document_id else {
                                return Err("missing document id".to_owned());
                            };
                            host_task
                                .capture_external_conflict(document_id, &request_task.target_path)?
                        }
                        DiffScenario::RecoveryComparison => {
                            let Some(document_id) = request_task.document_id else {
                                return Ok(None);
                            };
                            match host_task.capture_recovery_conflict(document_id) {
                                Ok(Some(capture)) => capture,
                                Ok(None) => return Ok(None),
                                Err(error) => return Err(error),
                            }
                        }
                        DiffScenario::FileComparison => {
                            let Some(left) = request_task.left_path.as_ref() else {
                                return Err("missing left comparison path".to_owned());
                            };
                            let Some(right) = request_task.right_path.as_ref() else {
                                return Err("missing right comparison path".to_owned());
                            };
                            host_task.capture_files(left, right)?
                        }
                    };
                    if let Some(outcome) = degraded_oversize_outcome(&capture) {
                        return Ok(Some(ComputedDiff { capture, outcome }));
                    }
                    match compute_diff(
                        &capture.old,
                        &capture.new,
                        &DEFAULT_DIFF_BUDGET,
                        &cancel_task,
                    ) {
                        Ok(outcome) => Ok(Some(ComputedDiff { capture, outcome })),
                        Err(DiffError::Cancelled) => Ok(None),
                        Err(error) => Err(error.to_string()),
                    }
                })
                .await;
            let _ = this.update(cx, |workbench, cx| {
                workbench.finish_document_diff_capture(generation, result, cx);
            });
        })
        .detach();
        true
    }

    /// 后台差异任务完成：只在 generation 仍匹配时安装结果，自动恢复无差异时静默跳过。
    fn finish_document_diff_capture(
        &mut self,
        generation: u64,
        result: Result<Option<ComputedDiff>, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = self.modal_aux.document_diff.as_ref().map(Arc::clone) else {
            return;
        };
        if active.generation != generation {
            return;
        }
        match result {
            Ok(Some(ComputedDiff { capture, outcome })) => {
                let review = DiffReview::new(capture, outcome);
                if active.auto_opened && review.is_identical() {
                    self.clear_document_diff_state();
                    cx.notify();
                    return;
                }
                if active.auto_opened {
                    let document_id = review.capture().document_id.unwrap_or_default();
                    let target_path = review.capture().target_path.clone().unwrap_or_default();
                    let message = current_i18n(cx).recovery_conflict_status.clone();
                    self.open_modal(
                        ModalDialogState::ExternalConflict(ExternalConflictModal {
                            document_id,
                            target_path,
                            message: SharedString::from(message),
                        }),
                        cx,
                    );
                    let mut restored = (*active).clone();
                    let mut dialog = (*restored.dialog).clone();
                    dialog.scenario = review.scenario();
                    dialog.document_id = review.capture().document_id;
                    if let Some(path) = review.capture().target_path.clone() {
                        dialog.target_path = path;
                    }
                    dialog.loading = false;
                    dialog.error = None;
                    dialog.status = None;
                    dialog.review = Some(review);
                    restored.dialog = Arc::new(dialog);
                    self.modal_aux.document_diff = Some(Arc::new(restored));
                    cx.notify();
                } else {
                    self.replace_document_diff_review(generation, review, cx);
                }
            }
            Ok(None) => {
                if active.auto_opened {
                    self.clear_document_diff_state();
                    cx.notify();
                } else {
                    let dialog = DiffDialogState::failed(
                        active.request.scenario,
                        active.request.document_id,
                        active.request.target_path.clone(),
                        notice_text(cx, "差异计算已取消", "Diff calculation cancelled").to_string(),
                    );
                    self.set_diff_dialog(generation, dialog, cx);
                }
            }
            Err(error) => {
                if active.auto_opened {
                    self.clear_document_diff_state();
                    cx.notify();
                    return;
                }
                // 捕获失败必须保留失败态弹窗以提供重试、另存为与身份复核后覆盖，
                // 不能清空 diff 状态后让旧弹窗落回被宿主门禁永久拒绝的不可达分支。
                let dialog = DiffDialogState::failed(
                    active.request.scenario,
                    active.request.document_id,
                    active.request.target_path.clone(),
                    error,
                );
                self.set_diff_dialog(generation, dialog, cx);
            }
        }
    }

    /// 在相同 generation 下安装新的弹窗态，避免取消后旧任务覆盖新目标。
    fn set_diff_dialog(
        &mut self,
        generation: u64,
        dialog: DiffDialogState,
        cx: &mut Context<Self>,
    ) {
        if let Some(active) = self.modal_aux.document_diff.as_mut()
            && active.generation == generation
        {
            let active = Arc::make_mut(active);
            active.dialog = Arc::new(dialog);
            cx.notify();
        }
    }

    /// 安装新的就绪审阅，同时保留当前 generation 与关闭流程关联。
    fn replace_document_diff_review(
        &mut self,
        generation: u64,
        review: DiffReview,
        cx: &mut Context<Self>,
    ) {
        if let Some(active) = self.modal_aux.document_diff.as_mut()
            && active.generation == generation
        {
            let active = Arc::make_mut(active);
            let mut dialog = (*active.dialog).clone();
            dialog.scenario = review.scenario();
            dialog.document_id = review.capture().document_id;
            if let Some(path) = review.capture().target_path.clone() {
                dialog.target_path = path;
            }
            dialog.loading = false;
            dialog.error = None;
            dialog.status = None;
            dialog.review = Some(review);
            active.dialog = Arc::new(dialog);
            cx.notify();
        }
    }

    /// 重新捕获同一场景的最新快照并重新计算差异，使旧确认失效后必须重新确认。
    pub(super) fn refresh_document_diff(&mut self, cx: &mut Context<Self>) {
        let Some(active) = self.modal_aux.document_diff.as_ref().map(Arc::clone) else {
            return;
        };
        let close_flow = active.close_flow;
        let auto_opened = active.auto_opened;
        let target_item_id = active.target_item_id;
        let request = active.request.clone();
        self.clear_document_diff_state();
        if !self.begin_document_diff(request, close_flow, auto_opened, target_item_id, cx) {
            self.push_notice(
                NoticeLevel::Error,
                notice_text(
                    cx,
                    "差异宿主不可用，无法刷新",
                    "Diff host unavailable; cannot refresh",
                ),
                cx,
            );
        } else {
            cx.notify();
        }
    }

    /// 外部冲突入口：在旧冲突弹窗已展示后启动差异捕获，失败时自然保留旧安全回退。
    pub(super) fn begin_external_conflict_diff(
        &mut self,
        document_id: DocumentId,
        target_path: PathBuf,
        close_flow: bool,
        target_item_id: Option<PaneItemId>,
        cx: &mut Context<Self>,
    ) {
        if target_path.as_os_str().is_empty() || Self::document_diff_host(cx).is_none() {
            return;
        }
        let request = DiffRequest {
            scenario: DiffScenario::ExternalConflict,
            document_id: Some(document_id),
            target_path,
            left_path: None,
            right_path: None,
        };
        self.begin_document_diff(request, close_flow, false, target_item_id, cx);
        cx.notify();
    }

    /// 挂载恢复文档后尝试捕获原文件对比；自动打开的差异无变化时不弹窗。
    pub(super) fn maybe_begin_recovery_diff(
        &mut self,
        document_id: DocumentId,
        file_path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if self.modal_aux.document_diff.is_some() || self.overlays.has_modal() {
            return;
        }
        let Some(path) = file_path.filter(|path| !path.as_os_str().is_empty()) else {
            return;
        };
        let Some(host) = Self::document_diff_host(cx) else {
            return;
        };
        if !host.has_recovery_seed(document_id) {
            return;
        }
        let request = DiffRequest {
            scenario: DiffScenario::RecoveryComparison,
            document_id: Some(document_id),
            target_path: path,
            left_path: None,
            right_path: None,
        };
        let target_item_id = self
            .find_diff_target_item(document_id, cx)
            .map(|item| item.item_id());
        self.begin_document_diff(request, false, true, target_item_id, cx);
    }

    /// 弹出文件选择器并启动两个文本/Markdown 文件的差异对比。
    pub fn prompt_file_comparison(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if Self::document_diff_host(cx).is_none() {
            self.push_notice(
                NoticeLevel::Error,
                notice_text(cx, "差异对比宿主尚未就绪", "Diff host is not available"),
                cx,
            );
            return;
        }
        let prompt_title = crate::i18n::document_diff_compare_files_prompt(&current_i18n(cx));
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(SharedString::from(prompt_title)),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = prompt.await
                && paths.len() >= 2
            {
                let left = paths[0].clone();
                let right = paths[1].clone();
                let _ = this.update(cx, |workbench, cx| {
                    workbench.open_file_comparison(left, right, cx);
                });
            }
        })
        .detach();
    }

    /// 直接以两个路径打开文件对比，供命令入口、宿主与行为测试复用。
    pub fn open_file_comparison(&mut self, left: PathBuf, right: PathBuf, cx: &mut Context<Self>) {
        if Self::document_diff_host(cx).is_none() {
            self.push_notice(
                NoticeLevel::Error,
                notice_text(cx, "差异对比宿主尚未就绪", "Diff host is not available"),
                cx,
            );
            return;
        }
        let request = DiffRequest {
            scenario: DiffScenario::FileComparison,
            document_id: None,
            target_path: right.clone(),
            left_path: Some(left.clone()),
            right_path: Some(right.clone()),
        };
        self.open_modal(
            ModalDialogState::DocumentDiff(DocumentDiffModal {
                left_path: left,
                right_path: right,
            }),
            cx,
        );
        if !self.begin_document_diff(request, false, false, None, cx) {
            self.close_modal_and_cleanup_after_diff_failure(cx);
        } else {
            cx.notify();
        }
    }

    /// 文件对比宿主不可用时关闭刚打开的占位弹窗并提示错误。
    fn close_modal_and_cleanup_after_diff_failure(&mut self, cx: &mut Context<Self>) {
        self.clear_document_diff_state();
        self.modal_aux.clear();
        cx.notify();
    }

    /// 打开旧冲突弹窗占位并启动外部冲突差异捕获（保存/关闭/退出一致入口）。
    pub(super) fn open_external_conflict_with_diff(
        &mut self,
        document_id: DocumentId,
        target_path: PathBuf,
        message: SharedString,
        close_flow: bool,
        target_item_id: Option<PaneItemId>,
        cx: &mut Context<Self>,
    ) {
        self.open_modal(
            ModalDialogState::ExternalConflict(ExternalConflictModal {
                document_id,
                target_path: target_path.clone(),
                message,
            }),
            cx,
        );
        self.begin_external_conflict_diff(document_id, target_path, close_flow, target_item_id, cx);
    }

    /// 统一分派差异弹窗动作；旧冲突弹窗无差异状态时仍委托原有三按钮行为。
    pub(super) fn handle_document_diff_action(
        &mut self,
        action: DocumentDiffAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = self.modal_aux.document_diff.as_ref().map(Arc::clone) else {
            match action {
                DocumentDiffAction::Cancel => self.cancel_close_workflow(window, cx),
                DocumentDiffAction::Reload => self.handle_external_conflict_reload(window, cx),
                DocumentDiffAction::SaveAs => self.handle_external_conflict_save_as(window, cx),
                DocumentDiffAction::Overwrite | DocumentDiffAction::WriteDisk => {
                    self.handle_external_conflict_overwrite(window, cx);
                }
                _ => {}
            }
            return;
        };
        match action {
            DocumentDiffAction::PreviousBlock
            | DocumentDiffAction::NextBlock
            | DocumentDiffAction::SetChoice(_) => {
                self.update_document_diff_navigation(&active, action, cx);
            }
            DocumentDiffAction::Cancel => self.cancel_document_diff(window, cx),
            DocumentDiffAction::Refresh => self.refresh_document_diff(cx),
            DocumentDiffAction::ApplyMerge => self.apply_document_diff_merge(active, cx),
            DocumentDiffAction::WriteDisk => self.write_document_diff(active, window, cx),
            DocumentDiffAction::Overwrite => self.overwrite_document_diff(active, window, cx),
            DocumentDiffAction::SaveAs => self.save_as_document_diff(active, window, cx),
            DocumentDiffAction::Reload => self.reload_document_diff(active, window, cx),
        }
    }

    /// 原地更新块导航与逐块选择；选择变化只标记预览待生成，整文构建转入后台。
    fn update_document_diff_navigation(
        &mut self,
        active: &ActiveDocumentDiff,
        action: DocumentDiffAction,
        cx: &mut Context<Self>,
    ) {
        let mut preview_request = None;
        let mut cancel_preview = false;
        if let Some(current) = self.modal_aux.document_diff.as_mut() {
            if current.generation != active.generation {
                return;
            }
            let current = Arc::make_mut(current);
            let dialog = Arc::make_mut(&mut current.dialog);
            if let Some(review) = dialog.review_mut() {
                match action {
                    DocumentDiffAction::PreviousBlock => {
                        let _ = review.previous_block();
                    }
                    DocumentDiffAction::NextBlock => {
                        let _ = review.next_block();
                    }
                    DocumentDiffAction::SetChoice(choice) => {
                        let previous = review.active_index().and_then(|index| review.choice(index));
                        if review.set_active_choice(choice) && previous != Some(choice) {
                            if review.is_preview_pending() {
                                preview_request =
                                    Some((review.outcome().clone(), review.choices().to_vec()));
                            } else {
                                cancel_preview = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some((outcome, choices)) = preview_request {
            self.start_document_diff_preview(active.generation, outcome, choices, cx);
        } else if cancel_preview
            && let Some(current) = self.modal_aux.document_diff.as_mut()
            && current.generation == active.generation
        {
            Arc::make_mut(current).preview_cancel.cancel();
        }
        cx.notify();
    }

    /// 启动可取消的后台合并预览；选择再次变化或弹窗关闭时旧任务立即失效。
    fn start_document_diff_preview(
        &mut self,
        generation: u64,
        outcome: DiffOutcome,
        choices: Vec<BlockChoice>,
        cx: &mut Context<Self>,
    ) {
        let Some(current) = self.modal_aux.document_diff.as_mut() else {
            return;
        };
        if current.generation != generation {
            return;
        }
        let current = Arc::make_mut(current);
        current.preview_cancel.cancel();
        let cancel = DiffCancellation::new();
        current.preview_cancel = cancel.clone();
        current.preview_generation = current.preview_generation.wrapping_add(1);
        let preview_generation = current.preview_generation;
        let task_choices = choices.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    match outcome {
                        DiffOutcome::Complete(result) => {
                            build_merge_draft_cancellable(&result, &task_choices, &cancel)
                        }
                        DiffOutcome::Degraded(_) => Err(MergeError::ReadOnlyDiff),
                    }
                })
                .await;
            let _ = this.update(cx, |workbench, cx| {
                workbench.finish_document_diff_preview(
                    generation,
                    preview_generation,
                    &choices,
                    result,
                    cx,
                );
            });
        })
        .detach();
    }

    /// 安装与当前选择匹配的后台预览；迟到或已取消的结果绝不覆盖新选择。
    fn finish_document_diff_preview(
        &mut self,
        generation: u64,
        preview_generation: u64,
        choices: &[BlockChoice],
        result: Result<crate::document_diff::MergeDraft, MergeError>,
        cx: &mut Context<Self>,
    ) {
        let Some(current) = self.modal_aux.document_diff.as_mut() else {
            return;
        };
        if current.generation != generation || current.preview_generation != preview_generation {
            return;
        }
        let Some(mut review) = current.dialog.review().cloned() else {
            return;
        };
        if !review.install_preview(choices, result) {
            return;
        }
        let current = Arc::make_mut(current);
        let dialog = Arc::make_mut(&mut current.dialog);
        dialog.review = Some(review);
        cx.notify();
    }

    /// 取消差异弹窗：关闭流程同步取消状态机并通知宿主中止退出，普通场景直接恢复焦点。
    fn cancel_document_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_close.is_some() {
            self.cancel_close_workflow(window, cx);
        } else {
            self.close_modal_and_cleanup(window, cx);
        }
    }

    /// 应用当前预览选择：确认前复核目标，单事务应用后仅绑定精确基线+1 修订，不自动写盘。
    fn apply_document_diff_merge(
        &mut self,
        active: Arc<ActiveDocumentDiff>,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = Self::document_diff_host(cx) else {
            self.push_notice(
                NoticeLevel::Error,
                notice_text(
                    cx,
                    "差异宿主不可用，无法应用合并",
                    "Diff host unavailable; cannot apply merge",
                ),
                cx,
            );
            return;
        };
        let Some(mut review) = active.dialog.review().cloned() else {
            return;
        };
        if review.is_readonly() {
            self.push_notice(
                NoticeLevel::Warning,
                crate::i18n::document_diff_readonly_label(&current_i18n(cx)),
                cx,
            );
            return;
        }
        if review.is_applied() {
            return;
        }
        if review.is_invalidated() {
            self.refresh_document_diff(cx);
            self.push_notice(
                NoticeLevel::Warning,
                crate::i18n::document_diff_stale_label(&current_i18n(cx)),
                cx,
            );
            return;
        }
        if review.is_preview_pending() {
            self.push_notice(
                NoticeLevel::Info,
                notice_text(
                    cx,
                    "合并预览正在生成，请稍候",
                    "Merge preview is still being generated",
                ),
                cx,
            );
            return;
        }
        if review.has_changes() && review.draft().is_none() {
            if let Some(error) = review.draft_error() {
                self.push_notice(
                    NoticeLevel::Error,
                    SharedString::from(error.to_string()),
                    cx,
                );
            } else {
                self.push_notice(
                    NoticeLevel::Info,
                    notice_text(
                        cx,
                        "合并预览正在生成，请稍候",
                        "Merge preview is still being generated",
                    ),
                    cx,
                );
            }
            return;
        }
        if !review.has_changes() {
            self.push_notice(
                NoticeLevel::Info,
                notice_text(
                    cx,
                    "当前选择未产生本地修改，未应用事务",
                    "No local changes selected; nothing applied",
                ),
                cx,
            );
            return;
        }
        let Some(target) = review.target().cloned() else {
            self.push_notice(
                NoticeLevel::Error,
                notice_text(
                    cx,
                    "当前对比没有可写回的共享目标",
                    "No shared document target for merge",
                ),
                cx,
            );
            return;
        };
        if self.block_diff_merge_if_needed(target.document_id, active.target_item_id, cx) {
            return;
        }
        let observation = match host.observe_target(target.document_id, &target.target_path) {
            Ok(observation) => observation,
            Err(error) => {
                self.push_notice(NoticeLevel::Warning, SharedString::from(error), cx);
                return;
            }
        };
        let confirmed = match review.confirm_merge(&observation) {
            Ok(confirmed) => confirmed,
            Err(MergeError::TargetChanged(_) | MergeError::ReconfirmationRequired) => {
                self.refresh_document_diff(cx);
                self.push_notice(
                    NoticeLevel::Warning,
                    crate::i18n::document_diff_stale_label(&current_i18n(cx)),
                    cx,
                );
                return;
            }
            Err(error) => {
                self.push_notice(
                    NoticeLevel::Error,
                    SharedString::from(error.to_string()),
                    cx,
                );
                return;
            }
        };
        if confirmed.is_noop() {
            self.push_notice(
                NoticeLevel::Info,
                notice_text(
                    cx,
                    "当前选择未产生本地修改，未应用事务",
                    "No local changes selected; nothing applied",
                ),
                cx,
            );
            return;
        }
        let expected_revision = match confirmed.expected_applied_revision() {
            Ok(Some(revision)) => revision,
            Ok(None) => {
                self.push_notice(
                    NoticeLevel::Info,
                    notice_text(
                        cx,
                        "当前选择未产生本地修改，未应用事务",
                        "No local changes selected; nothing applied",
                    ),
                    cx,
                );
                return;
            }
            Err(error) => {
                self.push_notice(
                    NoticeLevel::Error,
                    SharedString::from(error.to_string()),
                    cx,
                );
                return;
            }
        };
        let transaction = confirmed.transaction().clone();
        match host.apply_merge_transaction(target.document_id, &transaction) {
            Ok(actual_revision) => {
                if actual_revision != expected_revision {
                    self.refresh_document_diff(cx);
                    self.push_notice(
                        NoticeLevel::Error,
                        notice_text(
                            cx,
                            "应用后的修订与预期不一致，请刷新后重试",
                            "Applied revision mismatch; refresh and retry",
                        ),
                        cx,
                    );
                    return;
                }
                match review.mark_applied(confirmed, actual_revision) {
                    Ok(()) => {
                        self.replace_document_diff_review(active.generation, review, cx);
                        self.push_notice(
                            NoticeLevel::Info,
                            crate::i18n::document_diff_applied_pending_label(&current_i18n(cx)),
                            cx,
                        );
                    }
                    Err(error) => {
                        self.refresh_document_diff(cx);
                        self.push_notice(
                            NoticeLevel::Error,
                            SharedString::from(error.to_string()),
                            cx,
                        );
                    }
                }
            }
            Err(error) => {
                let lower = error.to_ascii_lowercase();
                if lower.contains("stale") || lower.contains("revision") {
                    self.refresh_document_diff(cx);
                    self.push_notice(
                        NoticeLevel::Warning,
                        crate::i18n::document_diff_stale_label(&current_i18n(cx)),
                        cx,
                    );
                } else {
                    self.push_notice(NoticeLevel::Error, SharedString::from(error), cx);
                }
            }
        }
    }

    /// 写入磁盘（已应用合并）：落盘前再次观察并校验精确修订/磁盘身份，关闭流程共用状态机。
    fn write_document_diff(
        &mut self,
        active: Arc<ActiveDocumentDiff>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = Self::document_diff_host(cx) else {
            return;
        };
        let Some(mut review) = active.dialog.review().cloned() else {
            return;
        };
        if !review.is_applied() {
            self.overwrite_document_diff(active, window, cx);
            return;
        }
        let Some(target) = review.target().cloned() else {
            return;
        };
        let allow_encoding_lock = active.close_flow && self.active_close.is_some();
        if self.block_diff_write_if_needed(
            target.document_id,
            active.target_item_id,
            allow_encoding_lock,
            cx,
        ) {
            return;
        }
        let observation = match host.observe_target(target.document_id, &target.target_path) {
            Ok(observation) => observation,
            Err(error) => {
                self.push_notice(NoticeLevel::Warning, SharedString::from(error), cx);
                return;
            }
        };
        if let Err(error) = review.validate_before_disk_write(&observation) {
            if matches!(
                error,
                MergeError::TargetChanged(_) | MergeError::ReconfirmationRequired
            ) {
                self.refresh_document_diff(cx);
                self.push_notice(
                    NoticeLevel::Warning,
                    crate::i18n::document_diff_stale_label(&current_i18n(cx)),
                    cx,
                );
            } else {
                self.push_notice(
                    NoticeLevel::Error,
                    SharedString::from(error.to_string()),
                    cx,
                );
            }
            return;
        }
        if active.close_flow && self.active_close.is_some() {
            if let Some(workflow) = self.active_close.as_mut() {
                workflow.pending_diff_write =
                    review.applied().cloned().map(PendingDiffWrite::Applied);
            }
            self.clear_document_diff_state();
            let outcome = self.resolve_close_external_conflict(
                ExternalConflictDecision::OverwriteDisk,
                window,
                cx,
            );
            self.finish_close_diff_step(outcome, cx);
            return;
        }
        self.finish_bound_diff_write(&host, &target, observation.local_revision, window, cx);
    }

    /// 执行与已确认目标身份绑定的原子覆盖；目标迟到变化时刷新审阅并要求重新确认。
    fn finish_bound_diff_write(
        &mut self,
        host: &Arc<dyn DocumentDiffHost>,
        target: &MergeTarget,
        expected_revision: DocumentRevision,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match host.write_bound_overwrite(
            target.document_id,
            &target.target_path,
            expected_revision,
            &target.disk_identity,
        ) {
            Ok(()) => {
                self.acknowledge_bound_save(
                    target.document_id,
                    &target.target_path,
                    expected_revision,
                    cx,
                );
                self.clear_document_diff_state();
                self.close_modal_and_cleanup(window, cx);
            }
            Err(BoundWriteError::SourceChanged) => {
                self.refresh_document_diff(cx);
                self.push_notice(
                    NoticeLevel::Warning,
                    crate::i18n::document_diff_stale_label(&current_i18n(cx)),
                    cx,
                );
            }
            Err(BoundWriteError::Rejected(reason)) => {
                self.push_notice(NoticeLevel::Error, SharedString::from(reason), cx);
            }
        }
    }

    /// 显式覆盖磁盘：没有合并修改时走基线修订门禁，有合并修改时等价于写入磁盘。
    fn overwrite_document_diff(
        &mut self,
        active: Arc<ActiveDocumentDiff>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if active.dialog.review().is_some_and(DiffReview::is_applied) {
            self.write_document_diff(active, window, cx);
            return;
        }
        if active.dialog.review().is_none() {
            if active.dialog.error.is_some()
                && active.request.scenario == DiffScenario::ExternalConflict
            {
                self.overwrite_failed_external_conflict(active, window, cx);
            }
            return;
        }
        let Some(host) = Self::document_diff_host(cx) else {
            return;
        };
        let Some(mut review) = active.dialog.review().cloned() else {
            return;
        };
        let Some(target) = review.target().cloned() else {
            return;
        };
        let allow_encoding_lock = active.close_flow && self.active_close.is_some();
        if self.block_diff_write_if_needed(
            target.document_id,
            active.target_item_id,
            allow_encoding_lock,
            cx,
        ) {
            return;
        }
        let observation = match host.observe_target(target.document_id, &target.target_path) {
            Ok(observation) => observation,
            Err(error) => {
                self.push_notice(NoticeLevel::Warning, SharedString::from(error), cx);
                return;
            }
        };
        if let Err(error) = review.validate_before_disk_write(&observation) {
            if matches!(
                error,
                MergeError::TargetChanged(_) | MergeError::ReconfirmationRequired
            ) {
                self.refresh_document_diff(cx);
                self.push_notice(
                    NoticeLevel::Warning,
                    crate::i18n::document_diff_stale_label(&current_i18n(cx)),
                    cx,
                );
            } else {
                self.push_notice(
                    NoticeLevel::Error,
                    SharedString::from(error.to_string()),
                    cx,
                );
            }
            return;
        }
        if active.close_flow && self.active_close.is_some() {
            if let Some(workflow) = self.active_close.as_mut() {
                workflow.pending_diff_write = Some(PendingDiffWrite::Target(target));
            }
            self.clear_document_diff_state();
            let outcome = self.resolve_close_external_conflict(
                ExternalConflictDecision::OverwriteDisk,
                window,
                cx,
            );
            self.finish_close_diff_step(outcome, cx);
            return;
        }
        self.finish_bound_diff_write(&host, &target, observation.local_revision, window, cx);
    }

    /// 捕获失败后的显式覆盖：重新观察当前修订与磁盘身份，绑定后仍走原子写盘双检。
    ///
    /// 只有磁盘身份仍可读取时才允许回退覆盖；缺文件或身份变化必须拒绝而不是无基线写入。
    fn overwrite_failed_external_conflict(
        &mut self,
        active: Arc<ActiveDocumentDiff>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = Self::document_diff_host(cx) else {
            return;
        };
        let Some(document_id) = active.request.document_id else {
            self.push_notice(
                NoticeLevel::Error,
                notice_text(cx, "缺少冲突文档标识", "Conflict document id is missing"),
                cx,
            );
            return;
        };
        let target_path = active.request.target_path.clone();
        if target_path.as_os_str().is_empty() {
            return;
        }
        let allow_encoding_lock = active.close_flow && self.active_close.is_some();
        if self.block_diff_write_if_needed(
            document_id,
            active.target_item_id,
            allow_encoding_lock,
            cx,
        ) {
            return;
        }
        let observation = match host.observe_target(document_id, &target_path) {
            Ok(observation) => observation,
            Err(error) => {
                self.push_notice(NoticeLevel::Warning, SharedString::from(error), cx);
                return;
            }
        };
        let Some(disk_identity) = observation.disk_identity.clone() else {
            self.push_notice(
                NoticeLevel::Error,
                notice_text(
                    cx,
                    "无法证明磁盘目标身份，已拒绝覆盖；请恢复文件后重试或另存为",
                    "Cannot prove the disk target identity; overwrite refused. Restore the file and retry or Save As.",
                ),
                cx,
            );
            return;
        };
        let target = MergeTarget {
            document_id,
            target_path: observation.target_path.clone(),
            base_revision: observation.local_revision,
            disk_identity,
        };
        if active.close_flow && self.active_close.is_some() {
            if let Some(workflow) = self.active_close.as_mut() {
                workflow.pending_diff_write = Some(PendingDiffWrite::Target(target));
            }
            self.clear_document_diff_state();
            let outcome = self.resolve_close_external_conflict(
                ExternalConflictDecision::OverwriteDisk,
                window,
                cx,
            );
            self.finish_close_diff_step(outcome, cx);
            return;
        }
        self.finish_bound_diff_write(&host, &target, observation.local_revision, window, cx);
    }

    /// 发送关闭流程冲突决策后的结果回报，不吞掉中止原因。
    fn finish_close_diff_step(&mut self, outcome: super::CloseStepOutcome, cx: &mut Context<Self>) {
        if let super::CloseStepOutcome::Aborted(reason) = outcome {
            self.push_notice(NoticeLevel::Error, SharedString::from(reason), cx);
        } else {
            cx.notify();
        }
    }

    /// 另存为：共享关闭流程走 SaveAsCopy 状态机，普通文件对比保存合并预览为新文件。
    fn save_as_document_diff(
        &mut self,
        active: Arc<ActiveDocumentDiff>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if active.request.scenario == DiffScenario::FileComparison {
            self.save_file_comparison_as(active, window, cx);
            return;
        }
        if active.close_flow && self.active_close.is_some() {
            self.clear_document_diff_state();
            let outcome = self.resolve_close_external_conflict(
                ExternalConflictDecision::SaveAsCopy,
                window,
                cx,
            );
            self.finish_close_diff_step(outcome, cx);
            return;
        }
        let document_id = active.request.document_id.or(active.dialog.document_id);
        self.clear_document_diff_state();
        self.close_modal_and_cleanup(window, cx);
        self.request_conflict_save_as(document_id, window, cx);
    }

    /// 两个普通文件合并预览另存为新路径；目标已存在或等于源文件时拒绝覆盖。
    fn save_file_comparison_as(
        &mut self,
        active: Arc<ActiveDocumentDiff>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(review) = active.dialog.review() else {
            return;
        };
        if review.is_preview_pending() {
            self.push_notice(
                NoticeLevel::Info,
                notice_text(
                    cx,
                    "合并预览正在生成，请稍候",
                    "Merge preview is still being generated",
                ),
                cx,
            );
            return;
        }
        let Some(draft) = review.draft() else {
            return;
        };
        if !review.has_changes() {
            self.push_notice(
                NoticeLevel::Info,
                notice_text(
                    cx,
                    "当前选择没有待保存的合并内容",
                    "No merged content to save",
                ),
                cx,
            );
            return;
        }
        let text = draft.merged_text.clone();
        let default_dir = review
            .capture()
            .old
            .identity
            .as_ref()
            .and_then(|identity| identity.canonical_path.parent().map(Path::to_path_buf))
            .or_else(|| self.workspace_slot.workspace_root())
            .unwrap_or_else(std::env::temp_dir);
        let suggested = review
            .capture()
            .old
            .identity
            .as_ref()
            .and_then(|identity| identity.canonical_path.file_name())
            .and_then(|name| name.to_str())
            .map(|name| format!("merged-{name}"))
            .unwrap_or_else(|| "merged.md".to_owned());
        let prompt = cx.prompt_for_new_path(&default_dir, Some(&suggested));
        let generation = active.generation;
        cx.spawn(async move |this, cx| {
            let result = match prompt.await {
                Ok(Ok(Some(path))) => {
                    let path_for_write = path.clone();
                    Some(
                        cx.background_spawn(async move {
                            if path_for_write.exists() {
                                return Err(
                                    "目标文件已存在；请选择新路径，避免覆盖磁盘文件".to_owned()
                                );
                            }
                            atomic_write(&path_for_write, text.as_bytes())
                                .map_err(|error| error.to_string())?;
                            Ok(path_for_write)
                        })
                        .await,
                    )
                }
                _ => None,
            };
            if let Some(result) = result {
                let _ = this.update(cx, |workbench, cx| {
                    workbench.finish_file_comparison_save(generation, result, cx);
                });
            }
        })
        .detach();
    }

    /// 更新文件对比另存为结果；成功与失败只写当前 generation 的状态，不覆盖新会话。
    fn finish_file_comparison_save(
        &mut self,
        generation: u64,
        result: Result<PathBuf, String>,
        cx: &mut Context<Self>,
    ) {
        let mut notice: Option<(NoticeLevel, SharedString)> = None;
        if let Some(active) = self.modal_aux.document_diff.as_mut()
            && active.generation == generation
        {
            let active = Arc::make_mut(active);
            let mut dialog = (*active.dialog).clone();
            match result {
                Ok(path) => {
                    let message = notice_text(
                        cx,
                        &format!("已另存为 {}", path.display()),
                        &format!("Saved merged copy to {}", path.display()),
                    );
                    dialog.status = Some(message.to_string());
                    active.dialog = Arc::new(dialog);
                    notice = Some((NoticeLevel::Info, message));
                }
                Err(error) => {
                    let message = SharedString::from(error.clone());
                    dialog.status = Some(error);
                    active.dialog = Arc::new(dialog);
                    notice = Some((NoticeLevel::Error, message));
                }
            }
        }
        if let Some((level, message)) = notice {
            self.push_notice(level, message, cx);
        }
        cx.notify();
    }

    /// 重新加载：取消当前关闭流程或普通冲突弹窗后，定向派发到原目标文档。
    fn reload_document_diff(
        &mut self,
        active: Arc<ActiveDocumentDiff>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if active.request.scenario == DiffScenario::FileComparison {
            self.refresh_document_diff(cx);
            return;
        }
        if active.close_flow && self.active_close.is_some() {
            self.cancel_close_workflow(window, cx);
        } else {
            self.close_modal_and_cleanup(window, cx);
        }
        let Some(document_id) = active.request.document_id else {
            return;
        };
        let Some(item) = self.find_representative_item(document_id, None, cx) else {
            self.push_notice(
                NoticeLevel::Error,
                notice_text(cx, "找不到目标文档视图", "Target document view is missing"),
                cx,
            );
            return;
        };
        let dispatched = item.dispatch_command(
            DocumentCommand::Custom("document:reload_from_disk".to_owned()),
            window,
            cx,
        );
        if matches!(dispatched, CommandDispatchResult::Unsupported(_))
            && let Err(error) = item.reload_from_disk(cx)
        {
            self.push_notice(
                NoticeLevel::Error,
                SharedString::from(error.to_string()),
                cx,
            );
        }
    }

    /// 关闭流程中已确认覆盖的落盘入口：复核绑定后由宿主按预期修订与磁盘身份原子写盘。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn execute_close_conflict_overwrite(
        &mut self,
        item: &crate::contracts::AnyPaneItem,
        document_id: DocumentId,
        target_path: &std::path::Path,
        convert_to_utf8: bool,
        workflow: &mut super::close::ActiveCloseWorkflow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), CloseConflictOverwriteError> {
        let Some(mut binding) = workflow.pending_diff_write.take() else {
            return Err(CloseConflictOverwriteError::Failed(
                "missing diff write binding".to_owned(),
            ));
        };
        if binding.document_id() != document_id
            || !same_target_path(&binding.target().target_path, target_path)
        {
            return Err(CloseConflictOverwriteError::Stale(
                "合并写入绑定与关闭目标不一致，请刷新后重新确认".to_owned(),
            ));
        }
        let Some(host) = Self::document_diff_host(cx) else {
            return Err(CloseConflictOverwriteError::Failed(
                "diff host unavailable".to_owned(),
            ));
        };
        let encoding_confirmed = workflow
            .state
            .current_document()
            .is_some_and(|task| task.document_id == document_id && task.encoding_confirmed);
        match self.evaluate_diff_gate(
            document_id,
            Some(item.item_id()),
            false,
            encoding_confirmed,
            cx,
        ) {
            Err(()) => {
                return Err(CloseConflictOverwriteError::Failed(
                    notice_text(
                        cx,
                        "找不到目标文档视图，无法写入磁盘",
                        "Target document view is unavailable; cannot write to disk",
                    )
                    .to_string(),
                ));
            }
            Ok(Some(block)) => {
                return Err(CloseConflictOverwriteError::Failed(
                    edit_block_notice(cx, block).to_string(),
                ));
            }
            Ok(None) => {}
        }
        let target = binding.target().clone();
        let observation = host
            .observe_target(target.document_id, &target.target_path)
            .map_err(|error| CloseConflictOverwriteError::Stale(error.to_string()))?;
        binding
            .validate(&observation)
            .map_err(|error| CloseConflictOverwriteError::Stale(error.to_string()))?;
        let mut expected_revision = observation.local_revision;
        if convert_to_utf8 {
            let converted = item.dispatch_command(
                DocumentCommand::Custom("document:convert_encoding_utf8".to_owned()),
                window,
                cx,
            );
            if !matches!(converted, CommandDispatchResult::Handled) {
                return Err(CloseConflictOverwriteError::Failed(format!(
                    "encoding conversion failed: {converted:?}"
                )));
            }
            let after_convert = host
                .observe_target(target.document_id, &target.target_path)
                .map_err(|error| CloseConflictOverwriteError::Stale(error.to_string()))?;
            if after_convert.document_id != observation.document_id
                || after_convert.target_path != observation.target_path
                || after_convert.disk_identity != observation.disk_identity
            {
                return Err(CloseConflictOverwriteError::Stale(
                    "目标或磁盘身份已变化，请刷新后重新确认".to_owned(),
                ));
            }
            expected_revision = after_convert.local_revision;
        }
        match host.write_bound_overwrite(
            document_id,
            &target.target_path,
            expected_revision,
            &target.disk_identity,
        ) {
            Ok(()) => {
                self.acknowledge_bound_save(document_id, target_path, expected_revision, cx);
                workflow.pending_diff_write = None;
                Ok(())
            }
            Err(BoundWriteError::SourceChanged) => Err(CloseConflictOverwriteError::Stale(
                "目标修订或磁盘身份已变化，请刷新后重新确认".to_owned(),
            )),
            Err(BoundWriteError::Rejected(reason)) => {
                Err(CloseConflictOverwriteError::Failed(reason))
            }
        }
    }

    /// 迟到变化后重新捕获冲突上下文并打开新差异弹窗，要求用户重新确认。
    pub(super) fn reopen_conflict_after_stale(
        &mut self,
        document_id: DocumentId,
        target_path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let strings = current_i18n(cx);
        let message = strings
            .shell
            .external_change_disk_modified_template
            .replace("{path}", &target_path.display().to_string());
        let target_item_id = self
            .find_diff_target_item(document_id, cx)
            .map(|item| item.item_id());
        self.open_external_conflict_with_diff(
            document_id,
            target_path,
            SharedString::from(message),
            false,
            target_item_id,
            cx,
        );
    }
}

/// 比较关闭目标与绑定路径：先做字面相等快路径，再用规范化路径吸收长路径前缀、junction、大小写与短名差异。
fn same_target_path(bound: &std::path::Path, requested: &std::path::Path) -> bool {
    bound == requested || comparable_target_path(bound) == comparable_target_path(requested)
}

/// 生成仅用于身份比较的路径；canonicalize 失败时退回绝对路径并剥离 Windows verbatim 前缀。
fn comparable_target_path(path: &std::path::Path) -> std::path::PathBuf {
    let resolved = std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf());
    strip_verbatim_prefix(resolved)
}

#[cfg(windows)]
/// Windows 长路径可能仅在一侧带 `\\?\` 前缀；比较时剥离常规驱动器前缀，UNC 保留原样。
fn strip_verbatim_prefix(path: std::path::PathBuf) -> std::path::PathBuf {
    let Some(raw) = path.to_str() else {
        return path;
    };
    let Some(stripped) = raw.strip_prefix(r"\\?\") else {
        return path;
    };
    if let Some(unc) = stripped.strip_prefix("UNC\\") {
        return std::path::PathBuf::from(format!(r"\\{unc}"));
    }
    let bytes = stripped.as_bytes();
    let is_drive_path =
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    if is_drive_path {
        std::path::PathBuf::from(stripped)
    } else {
        path
    }
}

#[cfg(not(windows))]
/// 非 Windows 路径不需要处理 verbatim 前缀，比较时保留绝对路径。
fn strip_verbatim_prefix(path: std::path::PathBuf) -> std::path::PathBuf {
    path
}

#[cfg(test)]
mod tests {
    use super::same_target_path;
    #[cfg(windows)]
    use std::path::PathBuf;

    /// 关闭绑定与视图路径可能一个已 canonicalize、一个仍含 `.` 或 Windows verbatim 前缀。
    #[test]
    fn same_target_path_absorbs_canonical_and_verbatim_differences() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("target.md");
        std::fs::write(&path, b"x").expect("write fixture");
        let canonical = std::fs::canonicalize(&path).expect("canonical path");
        let dotted = path.join(".");
        assert!(same_target_path(&canonical, &dotted));
        assert!(!same_target_path(&canonical, &dir.path().join("other.md")));

        #[cfg(windows)]
        {
            let plain = super::strip_verbatim_prefix(canonical.clone());
            let verbatim = PathBuf::from(format!(r"\\?\{}", plain.display()));
            assert!(same_target_path(&canonical, &verbatim));
            let long_normal = format!("C:\\{}", "a".repeat(300));
            let long_verbatim = PathBuf::from(format!(r"\\?\{}", long_normal));
            assert!(same_target_path(
                &long_verbatim,
                std::path::Path::new(&long_normal)
            ));
        }
    }
}
