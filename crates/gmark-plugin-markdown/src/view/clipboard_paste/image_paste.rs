// @author kongweiguang

use super::*;

impl MarkdownView {
    /// 保存剪贴板/本地图片到后台并校验目标块快照、焦点、IME 与视图同步状态。
    pub(crate) fn paste_image_into_block_async(
        &mut self,
        entity_id: EntityId,
        leading: InlineTextTree,
        source: &PastedImageSource,
        trailing: InlineTextTree,
        cx: &mut Context<Self>,
    ) {
        if self.is_rendered_read_only() {
            return;
        }
        let Some(target_block) = self.editable_block_by_id(entity_id, cx) else {
            return;
        };
        let target_snapshot = {
            let block = target_block.read(cx);
            ImagePasteTargetSnapshot {
                selected_range: block.selected_range.clone(),
                title: block.record.title.clone(),
            }
        };
        let behavior = MarkdownEditorSettings::image_paste_behavior(cx);
        let doc_path = self.file_path.clone();
        let request = match source {
            PastedImageSource::ClipboardImage(image) => {
                let Some(doc_path) = doc_path.clone() else {
                    let ui = crate::i18n::markdown_strings(cx);
                    self.queue_notice(
                        NoticeLevel::Error,
                        format!(
                            "{}{}",
                            ui.image_paste_failed_prefix, ui.image_paste_needs_save
                        ),
                        cx,
                    );
                    return;
                };
                PastedImageRequest::Clipboard {
                    bytes: image.bytes().to_vec(),
                    extension: image.format().extension(),
                    doc_path,
                    behavior,
                }
            }
            PastedImageSource::LocalPath(path) | PastedImageSource::LocalResource(path) => {
                PastedImageRequest::Local {
                    source: path.clone(),
                    doc_path: doc_path.clone(),
                    behavior,
                }
            }
        };
        let document_id = self.document.document_id();
        let generation = self.image_paste_generations.next(entity_id);
        let expected_path = doc_path;
        let task = cx.spawn(async move |weak: WeakEntity<MarkdownView>, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { materialize_pasted_image(request) })
                .await;
            let _ = weak.update(cx, |view, cx| {
                view.finish_pasted_image(
                    entity_id,
                    generation,
                    target_snapshot,
                    document_id,
                    expected_path,
                    leading,
                    trailing,
                    result,
                    cx,
                );
                view.image_paste_generations.clear(entity_id, generation);
            });
        });
        task.detach();
    }

    /// Saves a clipboard image for a cross-block replacement and only applies
    /// the image reference while the exact selection/document generation still
    /// matches; stale files are removed by the payload guard.
    pub(super) fn paste_image_into_cross_block_async(
        &mut self,
        selection: CrossBlockPasteSelection,
        image: Image,
        cx: &mut Context<Self>,
    ) {
        if self.is_rendered_read_only()
            || !self
                .cross_block_selection
                .as_ref()
                .is_some_and(|current| selection.matches(current))
        {
            return;
        }
        let Some(doc_path) = self.file_path.clone() else {
            let ui = crate::i18n::markdown_strings(cx);
            self.queue_notice(
                NoticeLevel::Error,
                format!(
                    "{}{}",
                    ui.image_paste_failed_prefix, ui.image_paste_needs_save
                ),
                cx,
            );
            return;
        };
        let behavior = MarkdownEditorSettings::image_paste_behavior(cx);
        let request = PastedImageRequest::Clipboard {
            bytes: image.bytes().to_vec(),
            extension: image.format().extension(),
            doc_path: doc_path.clone(),
            behavior,
        };
        let document_id = self.document.document_id();
        let target_key = cx.entity_id();
        let generation = self.image_paste_generations.next(target_key);
        let expected_path = Some(doc_path);
        let task = cx.spawn(async move |weak: WeakEntity<MarkdownView>, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { materialize_pasted_image(request) })
                .await;
            let _ = weak.update(cx, |view, cx| {
                view.finish_pasted_cross_block_image(
                    selection,
                    target_key,
                    generation,
                    document_id,
                    expected_path,
                    result,
                    cx,
                );
                view.image_paste_generations.clear(target_key, generation);
            });
        });
        task.detach();
    }

    /// Applies the saved cross-block image only if the exact selection, target
    /// focus contract, IME state, and synced view revision still match; stale
    /// tasks report the cancellation and never steal focus.
    // 原因：渲染或编辑回调分别借用输入和上下文，参数归入共享请求类型后移除。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish_pasted_cross_block_image(
        &mut self,
        selection: CrossBlockPasteSelection,
        target_key: EntityId,
        generation: u64,
        document_id: Option<gmark_document_runtime::DocumentId>,
        expected_path: Option<PathBuf>,
        result: anyhow::Result<PastedImagePayload>,
        cx: &mut Context<Self>,
    ) {
        let still_current = self
            .image_paste_generations
            .is_current(target_key, generation)
            && self.document.document_id() == document_id
            && self.file_path == expected_path
            && !self.is_rendered_read_only()
            && !self.has_active_ime_composition(cx)
            && self.document.revision() == self.last_observed_revision
            && self
                .cross_block_selection
                .as_ref()
                .is_some_and(|current| selection.matches(current))
            && self.active_block_id.is_none_or(|id| selection.contains(id))
            && self
                .pending_focus_block
                .is_none_or(|id| selection.contains(id));
        if !still_current {
            match result {
                Ok(_) => self.report_image_paste_cancelled_target_changed(cx),
                Err(error) => self.report_image_paste_error(&error, cx),
            }
            return;
        }
        match result {
            Ok(mut payload) => {
                match self.replace_cross_block_selection_without_focus_outcome(&payload.snippet, cx)
                {
                    CrossBlockReplaceOutcome::Applied => {
                        self.sync_live_cursor_and_selection(cx);
                        if let Some(file) = payload.file.as_mut() {
                            file.disarm();
                        }
                    }
                    CrossBlockReplaceOutcome::CommitFailed => {
                        // 主目录已保留可见粘贴树和待恢复载荷；把新建图片交给待恢复状态，
                        // 重试成功保留引用，取消或复制恢复再按实际引用安全清理。
                        if let Some(file) = payload.file.take() {
                            self.retain_pending_recovery_image(file);
                        }
                        self.sync_live_cursor_and_selection(cx);
                    }
                    CrossBlockReplaceOutcome::NotApplicable => {
                        self.report_image_paste_cancelled_target_changed(cx);
                    }
                }
            }
            Err(error) => self.report_image_paste_error(&error, cx),
        }
    }

    /// Applies a completed background image save only when the target block
    /// still matches the captured title/selection, remains the active target,
    /// is not composing, and the view tree is synced with the shared revision.
    /// It never forces focus back to the old block when the target became stale.
    // 原因：渲染或编辑回调分别借用输入和上下文，参数归入共享请求类型后移除。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish_pasted_image(
        &mut self,
        entity_id: EntityId,
        generation: u64,
        target_snapshot: ImagePasteTargetSnapshot,
        document_id: Option<gmark_document_runtime::DocumentId>,
        expected_path: Option<PathBuf>,
        leading: InlineTextTree,
        trailing: InlineTextTree,
        result: anyhow::Result<PastedImagePayload>,
        cx: &mut Context<Self>,
    ) {
        let target_matches = self
            .editable_block_by_id(entity_id, cx)
            .is_some_and(|block| {
                let block = block.read(cx);
                !block.has_ime_composition()
                    && block.selected_range == target_snapshot.selected_range
                    && block.record.title == target_snapshot.title
            });
        let still_current = self
            .image_paste_generations
            .is_current(entity_id, generation)
            && self.document.document_id() == document_id
            && self.file_path.as_deref() == expected_path.as_deref()
            && !self.is_rendered_read_only()
            && !self.has_active_ime_composition(cx)
            && self.document.revision() == self.last_observed_revision
            && self.active_block_id.is_none_or(|id| id == entity_id)
            && self.pending_focus_block.is_none_or(|id| id == entity_id)
            && target_matches;
        if !still_current {
            match result {
                Ok(_) => self.report_image_paste_cancelled_target_changed(cx),
                Err(error) => self.report_image_paste_error(&error, cx),
            }
            return;
        }
        match result {
            Ok(mut payload) => {
                let Some(block) = self.editable_block_by_id(entity_id, cx) else {
                    self.report_image_paste_cancelled_target_changed(cx);
                    return;
                };
                let mut next_title = leading;
                next_title.append_tree(InlineTextTree::from_markdown(&payload.snippet));
                let caret = next_title.visible_text().len();
                next_title.append_tree(trailing);
                block.update(cx, |blk, cx| {
                    blk.record.set_title(next_title);
                    blk.sync_render_cache();
                    cx.notify();
                });
                self.active_block_id = Some(entity_id);
                self.document
                    .record_undo_capture_kind(UndoCaptureKind::NonCoalescible);
                if !self.commit_paste_tree(cx) {
                    // 提交失败后保留可见输入与待恢复载荷，并把新建图片交给待恢复状态；
                    // 重试成功保留引用，取消或复制恢复再按实际引用安全清理。
                    if let Some(file) = payload.file.take() {
                        self.retain_pending_recovery_image(file);
                    }
                    block.update(cx, |blk, cx| {
                        blk.move_to_with_preferred_x(caret, None, cx);
                        cx.notify();
                    });
                    self.tree.rebuild_metadata_and_snapshot(cx);
                    cx.notify();
                    return;
                }
                block.update(cx, |blk, cx| {
                    blk.move_to_with_preferred_x(caret, None, cx);
                });
                // 共享文档接受图片引用后释放文件所有权，文件保留供正文引用。
                if let Some(file) = payload.file.as_mut() {
                    file.disarm();
                }
            }
            Err(error) => self.report_image_paste_error(&error, cx),
        }
    }
}
