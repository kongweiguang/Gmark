// @author kongweiguang

//! 单标签、窗格与整窗关闭工作流入口与用户决策推进（根治 BUG-01 与 BUG-02）。
//!
//! - 单标签关闭严格锁定目标 `(PaneId, TabId)`，丢弃未保存修改时绝不误伤同窗格的活动脏标签；
//! - 整窗关闭遍历整棵 `PaneTree`，通过 `gmark_application::workflows::CloseWorkflowState`
//!   按 `DocumentId` 去重保存每一份脏文档；
//! - 任一标签处于 `Saving` / `Reloading` / `ActiveIme` 时由 `can_detach(cx)` 明确拦截。

use std::collections::HashMap;
use std::path::PathBuf;

use gmark_application::workflows::{
    CloseTargetScope, CloseWorkflowState, CloseWorkflowStep, DirtyDocumentCandidate,
    EncodingConversionDecision, ExternalConflictDecision,
};
use gmark_document_runtime::DocumentId;
use gpui::{Context, SharedString, Window};

use crate::contracts::{DetachGuard, NoticeLevel};
use crate::i18n::current_i18n;
use crate::overlay::{ConflictDraftCloseModal, ModalDialogState, UnsavedChangesModal};
use crate::pane_tree::{PaneId, TabId};

use super::document_diff_actions::PendingDiffWrite;
use super::modal_actions::EncodingConfirmationCheck;
use super::{Workbench, WorkbenchEvent};

/// 发起关闭请求时的即时结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseRequestOutcome {
    /// 无未保存冲突或共享文档仍有其他视图持有租约，已直接完成关闭。
    ClosedImmediately,
    /// 存在需确认的脏文档，已打开窗口级唯一模态弹窗等待用户决策。
    PromptingUser { dirty_count: usize },
    /// 被目标项的 `can_detach` 门禁阻止，原状态保持不变。
    Blocked(DetachGuard),
    /// 目标窗格或标签不存在。
    NotFound,
}

/// 关闭流程单步推进后的结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloseStepOutcome {
    /// 所有保存/丢弃已完成，目标标签/窗格/窗口已收尾。
    Completed,
    /// 当前卡在另存为路径、编码确认或外部冲突决策，等待用户输入。
    AwaitingUserInput,
    /// 保存失败或用户取消，关闭流程中止，保留全部未关闭文档。
    Aborted(String),
}

/// 工作台当前正在进行的唯一关闭工作流上下文。
#[derive(Clone, Debug)]
pub(super) struct ActiveCloseWorkflow {
    pub(super) id: uuid::Uuid,
    pub(super) state: CloseWorkflowState,
    pub(super) single_target: Option<(PaneId, TabId)>,
    pub(super) pane_target: Option<PaneId>,
    /// 手动合并/显式覆盖后保留的写入绑定，跨编码确认等中间弹窗仍可复核目标修订。
    pub(super) pending_diff_write: Option<PendingDiffWrite>,
}

impl Workbench {
    /// 未解决的冲突/差异弹窗存在时阻止关闭入口，避免新关闭流程覆盖当前审阅。
    fn block_close_during_open_diff(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<CloseRequestOutcome> {
        let open_diff = self.modal_aux.document_diff.is_some()
            || matches!(
                self.overlays.modal(),
                Some(ModalDialogState::ExternalConflict(_) | ModalDialogState::DocumentDiff(_))
            );
        if !open_diff {
            return None;
        }
        let strings = current_i18n(cx);
        let message = if crate::i18n::is_chinese_strings(&strings) {
            "请先处理当前差异冲突，再执行关闭或退出"
        } else {
            "Resolve the open diff conflict before closing or quitting"
        };
        self.push_notice(NoticeLevel::Warning, SharedString::from(message), cx);
        Some(CloseRequestOutcome::Blocked(DetachGuard::Saving))
    }

    /// 统计关闭范围内未保存的独立 Diff 草稿数量；只读内存模型状态不触发磁盘查询。
    fn conflict_draft_count_in_scope(
        &self,
        scope: CloseTargetScope,
        target: Option<(PaneId, TabId)>,
        pane_target: Option<PaneId>,
        cx: &Context<Self>,
    ) -> usize {
        let mut count = 0usize;
        let mut check = |item: &crate::contracts::AnyPaneItem| {
            if crate::document_diff::has_unsaved_draft(item, cx) {
                count += 1;
            }
        };
        match scope {
            CloseTargetScope::SingleTab { .. } => {
                if let Some((pane, tab)) = target
                    && let Some(entry) = self.pane_tree.tab(pane, tab)
                {
                    check(&entry.item);
                }
            }
            CloseTargetScope::Pane { .. } => {
                if let Some(pane) = pane_target
                    && let Some(leaf) = self.pane_tree.pane(pane)
                {
                    for entry in leaf.tabs() {
                        check(&entry.item);
                    }
                }
            }
            CloseTargetScope::Window => {
                for (_, entry) in self.pane_tree.all_tabs() {
                    check(&entry.item);
                }
            }
        }
        count
    }

    /// 关闭范围含手改 Diff 草稿时先弹轻确认；取消中止关闭，确认后继续原关闭门禁。
    fn prompt_conflict_draft_close_if_needed(
        &mut self,
        scope: CloseTargetScope,
        target: Option<(PaneId, TabId)>,
        pane_target: Option<PaneId>,
        cx: &mut Context<Self>,
    ) -> Option<CloseRequestOutcome> {
        let draft_count = self.conflict_draft_count_in_scope(scope, target, pane_target, cx);
        if draft_count == 0 {
            return None;
        }
        self.open_modal(
            ModalDialogState::ConflictDraftClose(ConflictDraftCloseModal {
                scope,
                pane_id: pane_target,
                pane_tab: target,
                draft_count,
            }),
            cx,
        );
        Some(CloseRequestOutcome::PromptingUser {
            dirty_count: draft_count,
        })
    }

    /// 过滤独立 Diff 标签的脏候选：其关闭防丢由上方草稿确认单一负责，避免二次未保存弹窗。
    fn filter_conflict_diff_candidates(
        &self,
        candidates: Vec<DirtyDocumentCandidate>,
        cx: &Context<Self>,
    ) -> Vec<DirtyDocumentCandidate> {
        candidates
            .into_iter()
            .filter(|candidate| {
                !self.pane_tree.all_tabs().into_iter().any(|(pane, entry)| {
                    pane.short_u64() == candidate.pane_id
                        && entry.tab_id.short_u64() == candidate.tab_id
                        && crate::document_diff::is_conflict_diff_item(&entry.item, cx)
                })
            })
            .collect()
    }

    /// 独立冲突小框或草稿确认已打开时保留当前交互，避免新关闭请求覆盖模态状态。
    fn close_blocked_by_conflict_modal(&self) -> bool {
        matches!(
            self.overlays.modal(),
            Some(ModalDialogState::ConflictChooser(_) | ModalDialogState::ConflictDraftClose(_))
        )
    }

    /// 请求关闭指定 `(pane_id, tab_id)`；严格锁定目标标签，绝不引用活动标签（根治 BUG-01）。
    pub fn request_close_tab(
        &mut self,
        pane_id: PaneId,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        if self.pane_tree.tab(pane_id, tab_id).is_none() {
            return CloseRequestOutcome::NotFound;
        }
        if self.close_blocked_by_conflict_modal() {
            return CloseRequestOutcome::PromptingUser { dirty_count: 0 };
        }
        // 附着门禁先于草稿确认：保存中/IME 组合中的 Diff 标签直接明确阻止，不先弹丢弃框。
        if let Some(entry) = self.pane_tree.tab(pane_id, tab_id) {
            let guard = entry.item.can_detach(cx);
            if !guard.is_allowed() {
                self.push_notice(NoticeLevel::Warning, SharedString::from(guard.reason()), cx);
                return CloseRequestOutcome::Blocked(guard);
            }
        }
        let scope = CloseTargetScope::SingleTab {
            pane_id: pane_id.short_u64(),
            tab_id: tab_id.short_u64(),
        };
        if let Some(outcome) =
            self.prompt_conflict_draft_close_if_needed(scope, Some((pane_id, tab_id)), None, cx)
        {
            return outcome;
        }
        self.request_close_tab_inner(pane_id, tab_id, window, cx)
    }

    /// 草稿确认后继续单标签关闭；仍走旧差异模态与附着门禁，不再重复草稿确认。
    pub(super) fn request_close_tab_inner(
        &mut self,
        pane_id: PaneId,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        if self.pane_tree.tab(pane_id, tab_id).is_none() {
            return CloseRequestOutcome::NotFound;
        }
        if let Some(outcome) = self.block_close_during_open_diff(cx) {
            return outcome;
        }
        let Some(entry) = self.pane_tree.tab(pane_id, tab_id) else {
            return CloseRequestOutcome::NotFound;
        };
        let guard = entry.item.can_detach(cx);
        if !guard.is_allowed() {
            self.push_notice(NoticeLevel::Warning, SharedString::from(guard.reason()), cx);
            return CloseRequestOutcome::Blocked(guard);
        }

        let scope = CloseTargetScope::SingleTab {
            pane_id: pane_id.short_u64(),
            tab_id: tab_id.short_u64(),
        };
        let candidates = self.filter_conflict_diff_candidates(
            self.pane_tree
                .collect_dirty_candidates(scope, Some((pane_id, tab_id)), cx),
            cx,
        );
        let needs_prompt = candidates
            .iter()
            .any(|candidate| candidate.owned_leases >= candidate.total_leases);
        if !needs_prompt {
            self.finish_close_single_tab(pane_id, tab_id, window, cx);
            return CloseRequestOutcome::ClosedImmediately;
        }

        let workflow = CloseWorkflowState::begin(scope, candidates);
        self.begin_close_workflow(workflow, Some((pane_id, tab_id)), None, window, cx)
    }

    /// 请求关闭指定非根窗格及其全部标签。
    pub fn request_close_pane(
        &mut self,
        pane_id: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        if self.pane_tree.pane(pane_id).is_none() {
            return CloseRequestOutcome::NotFound;
        }
        if self.close_blocked_by_conflict_modal() {
            return CloseRequestOutcome::PromptingUser { dirty_count: 0 };
        }
        if let Some(leaf) = self.pane_tree.pane(pane_id) {
            for entry in leaf.tabs() {
                let guard = entry.item.can_detach(cx);
                if !guard.is_allowed() {
                    self.push_notice(NoticeLevel::Warning, SharedString::from(guard.reason()), cx);
                    return CloseRequestOutcome::Blocked(guard);
                }
            }
        }
        let scope = CloseTargetScope::Pane {
            pane_id: pane_id.short_u64(),
        };
        if let Some(outcome) =
            self.prompt_conflict_draft_close_if_needed(scope, None, Some(pane_id), cx)
        {
            return outcome;
        }
        self.request_close_pane_inner(pane_id, window, cx)
    }

    /// 草稿确认后继续窗格关闭；原有附着门禁与脏文档保存流程保持不变。
    pub(super) fn request_close_pane_inner(
        &mut self,
        pane_id: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        if self.pane_tree.pane(pane_id).is_none() {
            return CloseRequestOutcome::NotFound;
        }
        if let Some(outcome) = self.block_close_during_open_diff(cx) {
            return outcome;
        }
        let Some(leaf) = self.pane_tree.pane(pane_id) else {
            return CloseRequestOutcome::NotFound;
        };
        for entry in leaf.tabs() {
            let guard = entry.item.can_detach(cx);
            if !guard.is_allowed() {
                self.push_notice(NoticeLevel::Warning, SharedString::from(guard.reason()), cx);
                return CloseRequestOutcome::Blocked(guard);
            }
        }
        let scope = CloseTargetScope::Pane {
            pane_id: pane_id.short_u64(),
        };
        let candidates = self.filter_conflict_diff_candidates(
            self.pane_tree.collect_dirty_candidates(scope, None, cx),
            cx,
        );
        // 先按 DocumentId 聚合本窗格内持有的全部租约，再与整棵树的 total_leases 比较；
        // 避免同窗格内含同一脏文档的 2+ 视图时，在聚合前因单条 1 < 2 被误过滤而静默丢数据。
        let mut pane_owned_by_doc: HashMap<DocumentId, usize> = HashMap::new();
        for candidate in &candidates {
            *pane_owned_by_doc.entry(candidate.document_id).or_insert(0) += candidate.owned_leases;
        }
        let filtered: Vec<_> = candidates
            .into_iter()
            .filter(|candidate| {
                pane_owned_by_doc
                    .get(&candidate.document_id)
                    .copied()
                    .unwrap_or(0)
                    >= candidate.total_leases
            })
            .collect();
        if filtered.is_empty() {
            self.finish_close_pane_tabs(pane_id, window, cx);
            return CloseRequestOutcome::ClosedImmediately;
        }
        let workflow = CloseWorkflowState::begin(scope, filtered);
        self.begin_close_workflow(workflow, None, Some(pane_id), window, cx)
    }

    /// 请求关闭整个窗口：遍历整棵 `PaneTree` 并按 `DocumentId` 去重收集全部脏文档（根治 BUG-02）。
    pub fn request_close_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        self.request_close_window_with_mode(false, window, cx)
    }

    /// 跨窗口退出协调专用：将本窗口内跨多窗共享的脏文档同样视为需审批项（BUG-026），
    /// 防止窗口 A 与 B 共享脏文档时 A 因 `owned_leases < total_leases` 被提前静默关闭。
    pub fn request_close_window_for_quit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        self.request_close_window_with_mode(true, window, cx)
    }

    fn request_close_window_with_mode(
        &mut self,
        include_cross_window_shared: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        if self.close_blocked_by_conflict_modal() {
            return CloseRequestOutcome::PromptingUser { dirty_count: 0 };
        }
        for (_, entry) in self.pane_tree.all_tabs() {
            let guard = entry.item.can_detach(cx);
            if !guard.is_allowed() {
                self.push_notice(NoticeLevel::Warning, SharedString::from(guard.reason()), cx);
                return CloseRequestOutcome::Blocked(guard);
            }
        }
        if let Some(outcome) =
            self.prompt_conflict_draft_close_if_needed(CloseTargetScope::Window, None, None, cx)
        {
            return outcome;
        }
        self.request_close_window_inner_with_mode(include_cross_window_shared, window, cx)
    }

    /// 草稿确认后继续整窗关闭；独立 Diff 脏候选由草稿确认负责，其余脏文档照常提示。
    pub(super) fn request_close_window_inner(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        self.request_close_window_inner_with_mode(false, window, cx)
    }

    fn request_close_window_inner_with_mode(
        &mut self,
        include_cross_window_shared: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        if let Some(outcome) = self.block_close_during_open_diff(cx) {
            return outcome;
        }
        for (_, entry) in self.pane_tree.all_tabs() {
            let guard = entry.item.can_detach(cx);
            if !guard.is_allowed() {
                self.push_notice(NoticeLevel::Warning, SharedString::from(guard.reason()), cx);
                return CloseRequestOutcome::Blocked(guard);
            }
        }
        let scope = CloseTargetScope::Window;
        let mut candidates = self.filter_conflict_diff_candidates(
            self.pane_tree.collect_dirty_candidates(scope, None, cx),
            cx,
        );
        if include_cross_window_shared {
            for candidate in &mut candidates {
                // Force the quit prompt on shared dirty documents so no window closes early.
                if candidate.owned_leases < candidate.total_leases {
                    candidate.owned_leases = candidate.total_leases;
                }
            }
        }
        let workflow = CloseWorkflowState::begin(scope, candidates);
        self.begin_close_workflow(workflow, None, None, window, cx)
    }

    /// 用户在未保存确认弹窗选择“保存并关闭”，按 `DocumentId` 去重逐个落盘并完成关闭。
    pub fn confirm_close_save(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseStepOutcome {
        self.advance_active_close(window, cx, CloseWorkflowState::choose_save_all)
    }

    /// 用户在未保存确认弹窗选择“不保存直接丢弃”，严格只丢弃目标范围文档并通知关联视图恢复检查点。
    pub fn confirm_close_discard(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseStepOutcome {
        self.advance_active_close(window, cx, CloseWorkflowState::choose_discard_all)
    }

    /// 用户为当前未命名文档提供另存为目标路径并继续保存队列。
    pub fn provide_close_save_as_path(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseStepOutcome {
        self.advance_active_close(window, cx, |state| state.provide_save_as_path(path))
    }

    /// 用户确认当前文档的非 UTF-8 编码转换策略并继续保存队列。
    ///
    /// 无论从按钮、无障碍动作还是公开 API 进入，都先按弹窗绑定复核关闭流程身份、
    /// 目标路径、文档与本地修订；修订过期时刷新弹窗并要求重新确认，绝不推进队列落盘。
    pub fn confirm_close_encoding_conversion(
        &mut self,
        decision: EncodingConversionDecision,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseStepOutcome {
        if !matches!(decision, EncodingConversionDecision::Cancel) {
            match self.check_encoding_confirmation(window, cx) {
                EncodingConfirmationCheck::Ready { .. } => {}
                EncodingConfirmationCheck::StaleRefreshed => {
                    return CloseStepOutcome::AwaitingUserInput;
                }
                EncodingConfirmationCheck::Invalid => {
                    if self.active_close.is_some() {
                        self.cancel_close_workflow(window, cx);
                    }
                    return CloseStepOutcome::Aborted(
                        "encoding confirmation target changed or is stale".to_owned(),
                    );
                }
            }
        }
        self.advance_active_close(window, cx, |state| {
            state.confirm_encoding_conversion(decision)
        })
    }

    /// 用户决定当前文档的外部磁盘冲突处理方式并继续保存队列。
    pub fn resolve_close_external_conflict(
        &mut self,
        decision: ExternalConflictDecision,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseStepOutcome {
        self.advance_active_close(window, cx, |state| {
            state.resolve_external_conflict(decision)
        })
    }

    /// 取消当前关闭流程、关闭模态弹窗并恢复原焦点；若为整窗关闭则通知宿主中止退出队列。
    pub fn cancel_close_workflow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_window_close = self.active_close.take().is_some_and(|mut workflow| {
            let is_window = workflow.state.scope() == CloseTargetScope::Window;
            let _ = workflow.state.choose_cancel();
            is_window
        });
        self.modal_aux.clear();
        let _ = self.overlays.close_modal(window, cx);
        if was_window_close {
            cx.emit(WorkbenchEvent::WindowCloseAborted);
        }
        cx.notify();
    }

    /// 返回当前等待中关闭工作流所记录的去重脏文档数量。
    #[must_use]
    pub fn pending_close_dirty_count(&self) -> usize {
        self.active_close
            .as_ref()
            .map(|workflow| workflow.state.dirty_documents().len())
            .unwrap_or(0)
    }

    fn advance_active_close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        transition: impl FnOnce(
            &mut CloseWorkflowState,
        )
            -> Result<CloseWorkflowStep, gmark_application::WorkflowTransitionError>,
    ) -> CloseStepOutcome {
        let Some(mut workflow) = self.active_close.take() else {
            return CloseStepOutcome::Aborted("no active close workflow".to_owned());
        };
        match transition(&mut workflow.state) {
            Ok(step) => self.drive_close_step(workflow, step, window, cx),
            Err(error) => {
                self.active_close = Some(workflow);
                CloseStepOutcome::Aborted(error.to_string())
            }
        }
    }

    fn begin_close_workflow(
        &mut self,
        workflow: CloseWorkflowState,
        single_target: Option<(PaneId, TabId)>,
        pane_target: Option<PaneId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CloseRequestOutcome {
        match workflow.initial_step() {
            CloseWorkflowStep::CloseReady => {
                self.complete_close_target(
                    workflow.scope(),
                    single_target,
                    pane_target,
                    window,
                    cx,
                );
                CloseRequestOutcome::ClosedImmediately
            }
            CloseWorkflowStep::PromptUser { dirty_count } => {
                let strings = current_i18n(cx);
                let summary = if dirty_count == 1 {
                    let name = workflow
                        .dirty_documents()
                        .first()
                        .map(|task| task.display_name.as_str())
                        .unwrap_or("document");
                    SharedString::from(
                        strings
                            .shell
                            .unsaved_changes_single_template
                            .replace("{name}", name),
                    )
                } else {
                    SharedString::from(
                        strings
                            .shell
                            .unsaved_changes_multi_template
                            .replace("{count}", &dirty_count.to_string()),
                    )
                };
                let modal = ModalDialogState::UnsavedChanges(UnsavedChangesModal {
                    scope: workflow.scope(),
                    target_pane_tab: single_target,
                    dirty_count,
                    summary,
                });
                self.active_close = Some(ActiveCloseWorkflow {
                    id: uuid::Uuid::new_v4(),
                    state: workflow,
                    single_target,
                    pane_target,
                    pending_diff_write: None,
                });
                self.open_modal(modal, cx);
                CloseRequestOutcome::PromptingUser { dirty_count }
            }
            CloseWorkflowStep::Aborted { reason } => {
                self.push_notice(NoticeLevel::Warning, SharedString::from(reason), cx);
                CloseRequestOutcome::NotFound
            }
            _ => CloseRequestOutcome::NotFound,
        }
    }
}
