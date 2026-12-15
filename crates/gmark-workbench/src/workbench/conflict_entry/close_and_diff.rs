// @author kongweiguang

use super::*;

impl Workbench {
    /// 关闭流程的副本已写盘：跳过重复保存，让关闭队列按 SaveAsCopy 语义继续收尾。
    pub(super) fn resume_close_after_save_copy(
        &mut self,
        target: &ConflictChooserTarget,
        destination: PathBuf,
        notice: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut workflow) = self.active_close.take() else {
            self.push_notice(NoticeLevel::Info, notice, cx);
            return;
        };
        if workflow
            .state
            .resolve_external_conflict(ExternalConflictDecision::SaveAsCopy)
            .is_err()
        {
            self.active_close = Some(workflow);
            self.push_notice(NoticeLevel::Info, notice, cx);
            return;
        }
        match workflow.state.provide_save_as_path(destination) {
            Ok(CloseWorkflowStep::ExecuteSave { document_id, .. })
                if document_id == target.document_id =>
            {
                match workflow.state.mark_current_saved() {
                    Ok(next) => {
                        self.push_notice(NoticeLevel::Info, notice, cx);
                        let _ = self.drive_close_step(workflow, next, window, cx);
                    }
                    Err(error) => {
                        self.active_close = Some(workflow);
                        self.push_notice(
                            NoticeLevel::Error,
                            SharedString::from(error.to_string()),
                            cx,
                        );
                    }
                }
            }
            Ok(next) => {
                self.push_notice(NoticeLevel::Info, notice, cx);
                let _ = self.drive_close_step(workflow, next, window, cx);
            }
            Err(error) => {
                self.active_close = Some(workflow);
                self.push_notice(
                    NoticeLevel::Error,
                    SharedString::from(error.to_string()),
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// 外删时的安全关闭：不写盘，只对原目标走既有标签关闭与未保存确认。
    pub(super) fn safe_close_conflicted_document(
        &mut self,
        target: &ConflictChooserTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let location = if let (Some(pane_id), Some(tab_id)) = (target.pane_id, target.tab_id) {
            Some((pane_id, tab_id))
        } else {
            target
                .item_id
                .and_then(|item_id| self.pane_tree.find_item(item_id))
        };
        self.finish_conflict_chooser(window, cx);
        let Some((pane_id, tab_id)) = location else {
            self.push_notice(
                NoticeLevel::Warning,
                SharedString::from(
                    current_i18n(cx)
                        .shell
                        .conflict_chooser_target_missing
                        .clone(),
                ),
                cx,
            );
            return;
        };
        let matches_target = self.pane_tree.tab(pane_id, tab_id).is_some_and(|entry| {
            entry.item.shared_document_id(cx) == Some(target.document_id)
                && entry
                    .item
                    .file_path(cx)
                    .is_some_and(|path| same_conflict_path(&path, &target.path))
        });
        if !matches_target {
            self.push_notice(
                NoticeLevel::Warning,
                SharedString::from(
                    current_i18n(cx)
                        .shell
                        .conflict_chooser_target_missing
                        .clone(),
                ),
                cx,
            );
            return;
        }
        let _ = self.request_close_tab(pane_id, tab_id, window, cx);
    }

    /// 入口打开比较：调用 C 的独立 Diff 标签并传入冻结原文档身份；重复打开只聚焦。
    pub(super) fn open_conflict_diff_for_target(
        &mut self,
        target: &ConflictChooserTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut request = ConflictDiffRequest::new(target.document_id, target.path.clone());
        if let Some(item_id) = target.item_id {
            request = request.with_source_item(item_id);
        }
        match open_or_focus_conflict_diff(self, request, window, cx) {
            Ok(_) => true,
            Err(error) => {
                let strings = current_i18n(cx);
                let message = SharedString::from(
                    strings
                        .shell
                        .conflict_diff_unavailable
                        .replace("{error}", &error),
                );
                self.push_notice(NoticeLevel::Error, message, cx);
                false
            }
        }
    }

    /// Tab 琥珀点点击：按点击的 `(pane, tab)` 用内存冲突快照定位原文档，不在 UI 线程读盘。
    pub(crate) fn open_conflict_diff_for_tab(
        &mut self,
        pane_id: PaneId,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(entry) = self.pane_tree.tab(pane_id, tab_id) else {
            return false;
        };
        let item = entry.item.clone();
        let Some(document_id) = item.shared_document_id(cx) else {
            return false;
        };
        let Some(path) = item
            .file_path(cx)
            .filter(|path| !path.as_os_str().is_empty())
        else {
            return false;
        };
        let Some(host) = conflict_host(cx) else {
            return false;
        };
        let Some(observation) = host.conflict_state(document_id, &path) else {
            cx.notify();
            return false;
        };
        let snapshot = ConflictEntrySnapshot::from_observation(&observation);
        let target = frozen_target(
            &item,
            document_id,
            &snapshot,
            Some((pane_id, tab_id)),
            false,
            cx,
        );
        self.open_conflict_entry_for_target(target, window, cx)
    }

    /// 状态栏入口点击：使用渲染时携带的原文档标识与内存冲突状态，不取当前焦点、不读盘。
    // 原因：调用边界需分别传递状态与上下文；参数收敛为稳定上下文对象后移除。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_conflict_diff_for_indicator(
        &mut self,
        document_id: DocumentId,
        item_id: Option<PaneItemId>,
        pane_id: Option<PaneId>,
        tab_id: Option<TabId>,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let item = item_id
            .and_then(|item_id| {
                self.pane_tree
                    .find_item(item_id)
                    .and_then(|(pane, tab)| self.pane_tree.tab(pane, tab))
                    .map(|entry| entry.item.clone())
            })
            .or_else(|| {
                self.pane_tree
                    .items_for_document(document_id, cx)
                    .into_iter()
                    .find_map(|(_, _, item)| {
                        item.file_path(cx)
                            .is_some_and(|candidate| same_conflict_path(&candidate, path))
                            .then_some(item)
                    })
            });
        let Some(item) = item else {
            return false;
        };
        let Some(host) = conflict_host(cx) else {
            return false;
        };
        let Some(observation) = host.conflict_state(document_id, path) else {
            cx.notify();
            return false;
        };
        let snapshot = ConflictEntrySnapshot::from_observation(&observation);
        let pane_tab = pane_id
            .zip(tab_id)
            .or_else(|| self.pane_tree.find_item(item.item_id()));
        let target = frozen_target(&item, document_id, &snapshot, pane_tab, false, cx);
        self.open_conflict_entry_for_target(target, window, cx)
    }

    /// 草稿关闭确认后继续原关闭范围：不重复草稿守卫，仍走正常脏文档与附着门禁。
    pub(super) fn resume_close_after_conflict_draft(
        &mut self,
        modal: ConflictDraftCloseModal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match modal.scope {
            CloseTargetScope::SingleTab { .. } => {
                if let Some((pane_id, tab_id)) = modal.pane_tab {
                    let _ = self.request_close_tab_inner(pane_id, tab_id, window, cx);
                }
            }
            CloseTargetScope::Pane { .. } => {
                if let Some(pane_id) = modal.pane_id {
                    let _ = self.request_close_pane_inner(pane_id, window, cx);
                }
            }
            CloseTargetScope::Window => {
                let _ = self.request_close_window_inner(window, cx);
            }
        }
    }

    /// 同步打开中的比较标签与原文档状态；原文档修订或冲突观测变化时通知 C 标陈旧。
    ///
    /// 只读内存快照，不做磁盘 IO；首次见到某原文档只登记基线，不误报旧操作。
    pub(in super::super) fn sync_conflict_diff_staleness(&mut self, cx: &mut Context<Self>) {
        let mut origins: Vec<DocumentId> = self
            .pane_tree
            .all_tabs()
            .into_iter()
            .filter_map(|(_, entry)| {
                crate::document_diff::is_conflict_diff_item(&entry.item, cx)
                    .then(|| {
                        crate::document_diff::conflict_diff_origin_document_id(&entry.item, cx)
                    })
                    .flatten()
            })
            .collect();
        origins.sort_by_key(|id| id.uuid());
        origins.dedup();
        let mut next_watch = std::collections::HashMap::new();
        for origin in origins {
            let Some(item) = self
                .pane_tree
                .items_for_document(origin, cx)
                .into_iter()
                .next()
                .map(|(_, _, item)| item)
            else {
                continue;
            };
            let watch = ConflictDiffWatch {
                content_revision: item.content_revision(cx),
                conflict: observe_item_conflict(&item, cx),
            };
            if let Some(previous) = self.modal_aux.conflict_diff_watch.get(&origin)
                && previous != &watch
            {
                crate::document_diff::mark_conflict_diff_stale(&*self, origin, cx);
            }
            next_watch.insert(origin, watch);
        }
        self.modal_aux.conflict_diff_watch = next_watch;
    }
}
