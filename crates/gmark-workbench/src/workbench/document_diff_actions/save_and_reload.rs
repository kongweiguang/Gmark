// @author kongweiguang

use super::*;

impl Workbench {
    /// 两个普通文件合并预览另存为新路径；目标已存在或等于源文件时拒绝覆盖。
    pub(super) fn save_file_comparison_as(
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
    pub(super) fn finish_file_comparison_save(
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
    pub(super) fn reload_document_diff(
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
    // 原因：调用边界需分别传递状态与上下文；参数收敛为稳定上下文对象后移除。
    #[allow(clippy::too_many_arguments)]
    pub(in super::super) fn execute_close_conflict_overwrite(
        &mut self,
        item: &crate::contracts::AnyPaneItem,
        document_id: DocumentId,
        target_path: &std::path::Path,
        convert_to_utf8: bool,
        workflow: &mut super::super::close::ActiveCloseWorkflow,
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
    pub(in super::super) fn reopen_conflict_after_stale(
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
pub(super) fn same_target_path(bound: &std::path::Path, requested: &std::path::Path) -> bool {
    bound == requested || comparable_target_path(bound) == comparable_target_path(requested)
}

/// 生成仅用于身份比较的路径；canonicalize 失败时退回绝对路径并剥离 Windows verbatim 前缀。
pub(super) fn comparable_target_path(path: &std::path::Path) -> std::path::PathBuf {
    let resolved = std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf());
    strip_verbatim_prefix(resolved)
}

#[cfg(windows)]
/// Windows 长路径可能仅在一侧带 `\\?\` 前缀；比较时剥离常规驱动器前缀，UNC 保留原样。
pub(super) fn strip_verbatim_prefix(path: std::path::PathBuf) -> std::path::PathBuf {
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
pub(super) fn strip_verbatim_prefix(path: std::path::PathBuf) -> std::path::PathBuf {
    path
}
