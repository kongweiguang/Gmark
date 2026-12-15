// @author kongweiguang

use super::*;

impl Workbench {
    /// 应用当前预览选择：确认前复核目标，单事务应用后仅绑定精确基线+1 修订，不自动写盘。
    pub(super) fn apply_document_diff_merge(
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
    pub(super) fn write_document_diff(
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
    pub(super) fn finish_bound_diff_write(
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
    pub(super) fn overwrite_document_diff(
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
    pub(super) fn overwrite_failed_external_conflict(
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
    pub(super) fn finish_close_diff_step(
        &mut self,
        outcome: super::super::CloseStepOutcome,
        cx: &mut Context<Self>,
    ) {
        if let super::super::CloseStepOutcome::Aborted(reason) = outcome {
            self.push_notice(NoticeLevel::Error, SharedString::from(reason), cx);
        } else {
            cx.notify();
        }
    }

    /// 另存为：共享关闭流程走 SaveAsCopy 状态机，普通文件对比保存合并预览为新文件。
    pub(super) fn save_as_document_diff(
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
}
