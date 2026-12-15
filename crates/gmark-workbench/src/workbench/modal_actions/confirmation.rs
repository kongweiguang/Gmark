// @author kongweiguang

use super::*;

impl Workbench {
    /// 在每次编码确认前复核稳定条目、文档 ID、路径、编码与内容修订。
    ///
    /// 修订变化时仅刷新同一目标的确认快照并要求再次确认；身份、路径或关闭流程
    /// 失效则关闭弹窗（必要时中止关闭），避免将旧确认应用到已变化的目标。
    pub(in super::super) fn check_encoding_confirmation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> EncodingConfirmationCheck {
        let Some(ModalDialogState::EncodingConversion(data)) = self.overlays.modal().cloned()
        else {
            return EncodingConfirmationCheck::Invalid;
        };
        let Some(binding) = self.modal_aux.encoding_confirmation.clone() else {
            return self.reject_encoding_confirmation(
                window,
                cx,
                "编码确认目标缺少有效绑定，请重新保存",
                "The encoding confirmation target is not bound; please save again",
            );
        };
        let Some(item) = self
            .pane_tree
            .find_item(binding.item_id)
            .and_then(|(pane_id, tab_id)| self.pane_tree.tab(pane_id, tab_id))
            .map(|entry| entry.item.clone())
        else {
            return self.reject_encoding_confirmation(
                window,
                cx,
                "编码确认目标已关闭或替换，请重新保存",
                "The encoding confirmation target was closed or replaced; please save again",
            );
        };
        let actual_document_id = item.shared_document_id(cx);
        let actual_path = item.file_path(cx);
        let actual_encoding = item.encoding(cx);
        let actual_revision = item.content_revision(cx);
        let binding_matches_modal =
            binding.target_path == data.target_path && binding.encoding == data.encoding;
        let identity_matches = actual_document_id == Some(binding.document_id)
            && binding.source_path == actual_path
            && binding_matches_modal
            && actual_encoding == binding.encoding;
        let close_workflow_matches = match (
            self.active_close.as_ref().map(|workflow| workflow.id),
            binding.close_workflow_id,
        ) {
            (None, None) => true,
            (Some(active_id), Some(expected_id)) if active_id == expected_id => {
                self.active_close.as_ref().is_some_and(|workflow| {
                    matches!(
                        workflow.state.phase(),
                        CloseWorkflowPhase::AwaitingEncodingConfirmation { .. }
                    ) && workflow.state.current_document().is_some_and(|task| {
                        task.document_id == binding.document_id
                            && task.file_path.as_deref() == Some(binding.target_path.as_path())
                            && task.encoding == binding.encoding
                    })
                })
            }
            _ => false,
        };
        if !identity_matches || !close_workflow_matches {
            return self.reject_encoding_confirmation(
                window,
                cx,
                "编码确认目标或路径已变化，请重新保存",
                "The encoding confirmation target or path changed; please save again",
            );
        }
        if let Some(expected_revision) = binding.revision {
            match actual_revision {
                Some(current) if current == expected_revision => {}
                Some(_) => {
                    let refreshed = ModalDialogState::EncodingConversion(EncodingConversionModal {
                        document_id: binding.document_id,
                        target_path: binding.target_path.clone(),
                        encoding: binding.encoding.clone(),
                    });
                    self.open_modal_bound(refreshed, Some(binding.item_id), cx);
                    self.push_notice(
                        NoticeLevel::Warning,
                        encoding_confirmation_notice(
                            cx,
                            "目标内容已变化，旧编码确认已失效，请重新确认",
                            "The target content changed; the previous encoding confirmation is stale. Please confirm again.",
                        ),
                        cx,
                    );
                    cx.notify();
                    return EncodingConfirmationCheck::StaleRefreshed;
                }
                None => {
                    return self.reject_encoding_confirmation(
                        window,
                        cx,
                        "无法复核编码确认目标的内容修订，请重新保存",
                        "Could not verify the target content revision; please save again",
                    );
                }
            }
        }
        EncodingConfirmationCheck::Ready { item, binding }
    }

    /// 拒绝失效的编码确认：普通弹窗关闭清理，关闭流程取消并通知宿主中止退出。
    pub(super) fn reject_encoding_confirmation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        chinese: &str,
        english: &str,
    ) -> EncodingConfirmationCheck {
        self.push_notice(
            NoticeLevel::Warning,
            encoding_confirmation_notice(cx, chinese, english),
            cx,
        );
        if self.active_close.is_some() {
            self.cancel_close_workflow(window, cx);
        } else {
            self.close_modal_and_cleanup(window, cx);
        }
        EncodingConfirmationCheck::Invalid
    }

    /// 编码确认通过后只对绑定条目执行原地落盘；未命名目标才定向发起另存为。
    pub(super) fn save_item_in_place_for_item(
        &mut self,
        item: &AnyPaneItem,
        target_path: Option<PathBuf>,
        convert_to_utf8: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target_path = target_path.filter(|path| !path.as_os_str().is_empty());
        let Some(path) = target_path.or_else(|| item.file_path(cx)) else {
            self.request_save_as_for_item(item, window, cx);
            return;
        };
        match item.execute_save(&path, convert_to_utf8, window, cx) {
            Ok(()) => {
                let template = current_i18n(cx).shell.save_as_completed_template.clone();
                let notice = template.replace("{path}", &path.display().to_string());
                self.push_notice(NoticeLevel::Info, SharedString::from(notice), cx);
                cx.notify();
            }
            Err(error) => {
                self.push_notice(
                    NoticeLevel::Error,
                    SharedString::from(error.to_string()),
                    cx,
                );
                cx.notify();
            }
        }
    }

    /// 为目标条目定向发起宿主另存为，无宿主对话框时回退到该条目自身命令。
    pub(super) fn request_save_as_for_item(
        &mut self,
        item: &AnyPaneItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.trigger_host_save_as_for_item(item, false, item.shared_document_id(cx), window, cx)
        {
            cx.notify();
            return;
        }
        let _ = item.dispatch_command(DocumentCommand::SaveAs, window, cx);
        cx.notify();
    }

    /// 关闭确认弹窗后再异步交付原始目标，允许宿主安全回写工作台。
    pub fn handle_drop_replace_choice(
        &mut self,
        replace_current: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let payload = match self.overlays.modal() {
            Some(ModalDialogState::DropReplace(data)) => Some((
                data.target_pane,
                data.target_tab,
                data.incoming_paths.clone(),
            )),
            _ => None,
        };
        self.close_modal_and_cleanup(window, cx);
        if let Some((pane_id, tab_id, paths)) = payload
            && let Some(handler) = self.host_hooks.on_external_drop.clone()
        {
            if replace_current
                && self
                    .pane_tree
                    .pane(pane_id)
                    .and_then(|pane| pane.active_tab_id())
                    != Some(tab_id)
            {
                self.show_notice(NoticeLevel::Warning, "拖放目标已变化，请重新操作", cx);
                return;
            }
            window.defer(cx, move |window, cx| {
                handler(paths, replace_current, pane_id, Some(tab_id), window, cx)
            });
        }
    }

    /// 调整表格插入弹窗的行列数（钳制在 `1..=20`）。
    pub fn adjust_table_insert_dimensions(
        &mut self,
        row_delta: isize,
        col_delta: isize,
        cx: &mut Context<Self>,
    ) {
        if let Some(ModalDialogState::TableInsert(data)) = self.overlays.modal_mut() {
            data.rows = data
                .rows
                .saturating_add_signed(row_delta)
                .clamp(MIN_TABLE_DIM, MAX_TABLE_DIM);
            data.columns = data
                .columns
                .saturating_add_signed(col_delta)
                .clamp(MIN_TABLE_DIM, MAX_TABLE_DIM);
            cx.notify();
        }
    }

    /// 确认插入表格并派发 `markdown:insert_table:{rows}x{cols}`。
    pub fn confirm_table_insert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dims = match self.overlays.modal() {
            Some(ModalDialogState::TableInsert(data)) => Some((
                data.rows.clamp(MIN_TABLE_DIM, MAX_TABLE_DIM),
                data.columns.clamp(MIN_TABLE_DIM, MAX_TABLE_DIM),
            )),
            _ => None,
        };
        self.close_modal_and_cleanup(window, cx);
        if let Some((rows, cols)) = dims {
            let _ = self.dispatch_document_command(
                DocumentCommand::Custom(format!("markdown:insert_table:{rows}x{cols}")),
                window,
                cx,
            );
        }
    }

    /// 确认合并表格碎片并派发 `markdown:merge_table_fragments`。
    pub fn confirm_table_fragment_merge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_modal_and_cleanup(window, cx);
        let _ = self.dispatch_document_command(
            DocumentCommand::Custom("markdown:merge_table_fragments".to_owned()),
            window,
            cx,
        );
    }

    /// 确认资源标题并派发 `markdown:insert_resource_with_title:{title}`。
    pub fn confirm_resource_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entered = self
            .modal_aux
            .resource_title_input
            .as_ref()
            .map(|input| input.read(cx).text().trim().to_owned())
            .filter(|text| !text.is_empty())
            .or_else(|| match self.overlays.modal() {
                Some(ModalDialogState::ResourceTitle(data)) => Some(data.default_title.to_string()),
                _ => None,
            })
            .unwrap_or_default();
        self.close_modal_and_cleanup(window, cx);
        let _ = self.dispatch_document_command(
            DocumentCommand::Custom(format!("markdown:insert_resource_with_title:{entered}")),
            window,
            cx,
        );
    }

    /// 按无障碍动作槽位分发当前活动模态弹窗的按钮语义（`0` 固定取消/关闭，`1`/`2` 按视觉顺序对应）。
    pub fn dispatch_modal_accessibility_action(
        &mut self,
        action_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use ModalDialogState as M;
        let Some(modal) = self.overlays.modal() else {
            return false;
        };
        let cancellable = matches!(modal, M::ExportProgress(p) if p.cancellable);
        match (modal, action_index) {
            (M::UnsavedChanges(_) | M::ExternalConflict(_) | M::EncodingConversion(_), 0) => {
                self.cancel_close_workflow(window, cx);
            }
            (M::ConflictChooser(_), 0) => {
                self.handle_conflict_chooser_action(
                    crate::overlay::ConflictChooserAction::Cancel,
                    window,
                    cx,
                );
            }
            (M::ConflictChooser(chooser), 1) => {
                let action = if chooser.is_deleted() {
                    crate::overlay::ConflictChooserAction::SaveCopy
                } else {
                    crate::overlay::ConflictChooserAction::ViewDiff
                };
                self.handle_conflict_chooser_action(action, window, cx);
            }
            (M::ConflictChooser(_), 2) => {
                self.handle_conflict_chooser_action(
                    crate::overlay::ConflictChooserAction::ToggleMore,
                    window,
                    cx,
                );
            }
            (M::ConflictDraftClose(_), 0) => {
                self.handle_conflict_chooser_action(
                    crate::overlay::ConflictChooserAction::Cancel,
                    window,
                    cx,
                );
            }
            (M::ConflictDraftClose(_), 1) => {
                self.handle_conflict_chooser_action(
                    crate::overlay::ConflictChooserAction::Confirm,
                    window,
                    cx,
                );
            }
            (M::UnsavedChanges(_), 1) => {
                let _ = self.confirm_close_discard(window, cx);
            }
            (M::UnsavedChanges(_), 2) => {
                let _ = self.confirm_close_save(window, cx);
            }
            (M::DropReplace(_), 1) => self.handle_drop_replace_choice(false, window, cx),
            (M::DropReplace(_), 2) => self.handle_drop_replace_choice(true, window, cx),
            (M::ExternalConflict(_), 1) => self.handle_external_conflict_reload(window, cx),
            (M::ExternalConflict(_), 2) => self.handle_external_conflict_overwrite(window, cx),
            (M::DocumentDiff(_), 1) => {
                self.handle_document_diff_action(DocumentDiffAction::SaveAs, window, cx)
            }
            (M::EncodingConversion(_), 1) => self.handle_encoding_keep_original(window, cx),
            (M::EncodingConversion(_), 2) => self.handle_encoding_convert_utf8(window, cx),
            (M::ExportProgress(_), 0) if cancellable => self.cancel_active_export(window, cx),
            (M::TableInsert(_), 1) => self.confirm_table_insert(window, cx),
            (M::TableFragmentMerge(_), 1) => self.confirm_table_fragment_merge(window, cx),
            (M::ResourceTitle(_), 1) => self.confirm_resource_title(window, cx),
            (
                M::DropReplace(_)
                | M::DocumentDiff(_)
                | M::TableInsert(_)
                | M::TableFragmentMerge(_)
                | M::ResourceTitle(_)
                | M::Info(_)
                | M::DiagramOverlay(_)
                | M::Custom(_)
                | M::WorkspaceOp(_),
                0,
            ) => self.close_modal_and_cleanup(window, cx),
            _ => return false,
        }
        true
    }

    pub(in super::super) fn close_modal_and_cleanup(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.modal_aux.clear();
        let _ = self.overlays.close_modal(window, cx);
        cx.notify();
    }
}

pub(super) fn parse_table_dimensions(raw: &str) -> Option<(usize, usize)> {
    let lower = raw.to_ascii_lowercase();
    if let Some((left, right)) = lower.split_once('x') {
        let rows = left
            .split_whitespace()
            .find_map(|tok| tok.parse::<usize>().ok())?;
        let cols = right
            .split_whitespace()
            .find_map(|tok| tok.parse::<usize>().ok())?;
        return Some((rows, cols));
    }
    None
}

pub(super) fn parse_resource_title_detail(detail: &str) -> (String, PathBuf) {
    let trimmed = detail.trim();
    if let Some(open) = trimmed.rfind(" (")
        && trimmed.ends_with(')')
    {
        let title = trimmed[..open].trim().to_owned();
        let path = trimmed[open + 2..trimmed.len() - 1].trim();
        return (title, PathBuf::from(path));
    }
    (trimmed.to_owned(), PathBuf::new())
}
