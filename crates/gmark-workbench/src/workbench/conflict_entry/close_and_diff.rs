// @author kongweiguang

use super::*;

impl Workbench {
    /// The copies of the process have been written to disk: Skip duplicate saves, allowing the cleanup queue to continue with the semantics of SaveAsCopy.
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

    /// Safe shutdown during external deletion: No disk writing is performed. Only the existing tags on the target object are removed, and no data is saved.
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

    /// Comparison of opening times: Call the independent Diff tag for C and pass in the frozen original document identity; reopen only focusing on the same items.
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

    /// Click on the snapshot: Use the `(pane, tab)` clicked to locate the original document through the memory conflict snapshot. This operation does not involve reading from the disk during the UI thread.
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

    /// Clicking the status bar entry: When rendering, it will conflict with the original document identifier stored in memory. The current focus is not taken, and no disk reading is performed.
    // Reason: The boundary needs to pass the state and context separately when calling it. The parameters are removed once a stable context object is obtained.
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

    /// After confirming the closure of the draft, continue within the originally closed range: Do not duplicate the draft guards; proceed with normal dirty documents and attachments.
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

    /// Synchronize the status of the comparison label with that of the original document. Notify the target when there are any changes to the original document, such as revisions or conflicts.
    ///
    /// It is a read-only memory snapshot, without any disk I/O operations. When encountering an original document for the first time, only the baseline is recorded, and old operations are not reported as false positives.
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
