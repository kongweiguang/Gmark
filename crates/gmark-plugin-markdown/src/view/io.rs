// @author kongweiguang

//! `MarkdownView` 保存、另存为、非 UTF-8 编码只读门禁、外部变更重载、丢弃修改与恢复检查点。

use std::path::Path;
use std::time::Duration;

use anyhow::{Result, bail};
use gmark_application::workflows::EncodingConversionGate;
use gmark_document_core::{DocumentRevision, LoadingPolicy, TextEncoding};
use gmark_document_runtime::{
    ControllerError, ExternalConflictReason, ExternalSyncResolution, SaveFailureCode,
    same_saved_target_path,
};
use gmark_paged_document::{
    ExternalChange, PagedDocumentError, ProbeOptions, SearchCancellation, probe_file,
};
use gmark_plugin_sdk::{DiscardOutcome, NoticeLevel, PaneItemEvent, PreparedSave, SaveMode};
use gpui::{Context, Window};

use crate::i18n::markdown_strings;
use crate::view_state::{MarkdownTabIdentity, SharedMarkdownViewState};

use super::overlays::{
    build_encoding_conversion_overlay_request, build_external_conflict_overlay_request,
};
use super::shared_doc::build_markdown_session_for_path;
use super::shared_doc_ops::markdown_encoding_label;
use super::{MarkdownView, MarkdownViewEvent};

const RECOVERY_DEBOUNCE_MS: u64 = 250;

/// 区分普通保存、另存为与外部冲突强制覆盖磁盘的持久化模式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkdownSaveMode {
    Normal,
    SaveAs,
    ForceOverwrite,
}

impl MarkdownView {
    /// Emits `PaneItemEvent::PathChanged` through the pane event sink, deferring past the
    /// current effect cycle so the window is available (save completion can be reached
    /// from contexts that only hold `&mut Context<Self>`).
    ///
    /// The workbench handles `PathChanged` with `cx.notify()`, which triggers the
    /// composition-root `window.observe(workbench, ...)` subscription that re-syncs
    /// `focused_file_path` to the sidebar and enables Locate Active File.
    pub(super) fn emit_path_changed_deferred(&mut self, cx: &mut Context<Self>) {
        let Some(sink) = self.event_sink.clone() else {
            return;
        };
        let item_id = self.item_id;
        let file_path = self.file_path.clone();
        let entity_id = cx.entity_id();
        cx.defer(move |cx: &mut gpui::App| {
            let _ = cx.with_window(entity_id, |window, cx| {
                sink(
                    PaneItemEvent::PathChanged {
                        item_id,
                        file_path,
                    },
                    window,
                    cx,
                );
            });
        });
    }

    /// 内容变脏后启动防抖后台写入；撤销/删空回干净态时立即清理残留 `.journal`。
    pub(super) fn schedule_recovery_persist(&mut self, cx: &mut Context<Self>) {
        if self.has_pending_recovery_input() {
            self.recovery_debounce_task = None;
            return;
        }
        if self.recovery_dir.is_none() || self.document.recovery_state().is_discarded() {
            self.recovery_debounce_task = None;
            return;
        }
        if !self.document.is_dirty() {
            self.recovery_debounce_task = None;
            if self.document.recovery_state().has_active_journal()
                && let Err(error) = self.checkpoint_clean_recovery()
            {
                eprintln!("markdown clean recovery checkpoint cleanup failed: {error}");
                let ui = markdown_strings(cx);
                self.queue_notice(
                    NoticeLevel::Warning,
                    format!("{}{error}", ui.recovery_write_failed_prefix),
                    cx,
                );
            }
            return;
        }
        let task = cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(RECOVERY_DEBOUNCE_MS))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if let Err(error) = this.enqueue_recovery_checkpoint_now() {
                    eprintln!("markdown crash recovery enqueue failed: {error}");
                    let ui = markdown_strings(cx);
                    this.queue_notice(
                        NoticeLevel::Warning,
                        format!("{}{error}", ui.recovery_write_failed_prefix),
                        cx,
                    );
                }
            });
        });
        self.recovery_debounce_task = Some(task);
    }

    /// 防抖后台任务只非阻塞排入共享 worker，不在 UI 线程等待磁盘 ACK。
    fn enqueue_recovery_checkpoint_now(&mut self) -> Result<bool> {
        if self.has_pending_recovery_input() {
            return Ok(false);
        }
        let Some(recovery_dir) = self.recovery_dir.clone() else {
            return Ok(false);
        };
        if self.document.recovery_state().is_discarded() {
            return Ok(false);
        }
        if !self.document.is_dirty() {
            if self.document.recovery_state().has_active_journal() {
                self.checkpoint_clean_recovery()?;
            }
            return Ok(false);
        }
        let selection = self.document.selection();
        let view_mode = self.view_mode.as_session_str();
        self.document
            .recovery_state()
            .enqueue_dirty_current_snapshot(
                &recovery_dir,
                self.file_path.clone(),
                selection,
                view_mode,
            )?;
        Ok(true)
    }

    /// 显式重试共享 worker 中保留的失败写命令，并保持失败提示可见。
    pub fn retry_recovery_failed(&mut self, cx: &mut Context<Self>) -> Result<()> {
        if let Err(error) = self
            .document
            .recovery_state()
            .retry_failed(Duration::from_secs(2))
        {
            let ui = markdown_strings(cx);
            self.queue_notice(
                NoticeLevel::Warning,
                format!("{}{error}", ui.recovery_write_failed_prefix),
                cx,
            );
            return Err(error);
        }
        Ok(())
    }

    /// 立即将当前脏文档内容写入 `recovery_dir` 磁盘恢复日志，返回是否写入了新记录。
    pub fn flush_recovery_checkpoint_now(&mut self, cx: &mut Context<Self>) -> Result<bool> {
        if self.has_pending_recovery_input() {
            return Ok(false);
        }
        let Some(recovery_dir) = self.recovery_dir.clone() else {
            return Ok(false);
        };
        if self.document.recovery_state().is_discarded() {
            return Ok(false);
        }
        if !self.document.is_dirty() {
            if self.document.recovery_state().has_active_journal() {
                self.checkpoint_clean_recovery()?;
            }
            return Ok(false);
        }
        let selection = self.document.selection();
        let view_mode = self.view_mode.as_session_str();
        let written = self
            .document
            .recovery_state()
            .record_dirty_current_snapshot(
                &recovery_dir,
                self.file_path.clone(),
                selection,
                view_mode,
            )?;
        let _ = cx;
        Ok(written)
    }

    fn checkpoint_clean_recovery(&mut self) -> Result<()> {
        self.document.ensure_no_pending_live_recovery()?;
        self.document
            .recovery_state()
            .checkpoint_current_and_clear(self.file_path.as_deref())
    }

    /// 显式将非 UTF-8 文档转为 UTF-8 并解除只读保护门禁，同时刷新所有已挂载块与统一源码表面。
    pub fn unlock_encoding_convert_to_utf8(&mut self, cx: &mut Context<Self>) -> Result<()> {
        self.document.ensure_no_pending_live_recovery()?;
        let target = TextEncoding::Utf8 { bom: false };
        self.source_surface
            .update(cx, |source, cx| source.unlock_encoding_convert_to_utf8(cx))?;
        let revision = self.document.revision();
        self.last_observed_revision = revision;
        self.encoding_read_only_locked = false;
        self.error = None;
        self.status_message = Some(markdown_strings(cx).encoding_converted_status.into());

        let block_read_only = self.is_rendered_read_only();
        self.set_all_blocks_read_only(block_read_only, cx);

        self.schedule_recovery_persist(cx);
        self.bump_accessibility_revision();
        cx.emit(MarkdownViewEvent::EncodingChanged(target));
        cx.emit(MarkdownViewEvent::ContentChanged {
            revision,
            dirty: self.document.is_dirty(),
        });
        cx.notify();
        Ok(())
    }

    /// 解除非 UTF-8 编码只读门禁同时保留原始编码。
    pub fn unlock_encoding_keep_original(&mut self, cx: &mut Context<Self>) {
        if self.has_pending_recovery_input() {
            return;
        }
        self.source_surface
            .update(cx, |source, cx| source.unlock_encoding_keep_original(cx));
        self.encoding_read_only_locked = false;
        self.error = None;
        let block_read_only = self.is_rendered_read_only();
        self.set_all_blocks_read_only(block_read_only, cx);
        self.bump_accessibility_revision();
        cx.notify();
    }

    /// 评估保存前置门禁（未命名另存为、非 UTF-8 编码确认、磁盘外部冲突与干净跳过）。
    pub fn prepare_save(&self, mode: SaveMode) -> Result<PreparedSave> {
        if self.has_pending_recovery_input() || self.document.has_pending_recovery_input() {
            let reason = self
                .pending_recovery_error()
                .unwrap_or_else(|| "pending live recovery input".to_owned());
            return Ok(PreparedSave::Unsupported(format!(
                "Live recovery input must be retried or backed up before saving: {reason}"
            )));
        }
        let encoding = self.document.encoding();
        let dirty = self.document.is_dirty();
        let (target_path, explicit_utf8, is_save_as) = match mode {
            SaveMode::Save => {
                if !dirty {
                    return Ok(PreparedSave::NotDirty);
                }
                let Some(path) = self.file_path.clone() else {
                    return Ok(PreparedSave::NeedsSaveAs);
                };
                (path, false, false)
            }
            SaveMode::SaveAs(path) => (path, false, true),
            SaveMode::SaveAsUtf8(path) => (path, true, true),
        };
        if !is_save_as && self.has_external_conflict {
            return Ok(PreparedSave::NeedsExternalConflictResolution { target_path });
        }
        if !explicit_utf8
            && self.encoding_read_only_locked
            && EncodingConversionGate::requires_confirmation(&encoding)
        {
            return Ok(PreparedSave::NeedsEncodingConfirmation {
                target_path,
                encoding,
            });
        }
        Ok(PreparedSave::Ready {
            target_path,
            encoding: if explicit_utf8 {
                TextEncoding::Utf8 { bom: false }
            } else {
                encoding
            },
            convert_to_utf8: explicit_utf8,
        })
    }

    /// 按目标路径原子落盘保存，期间置位 `saving` 拦截非法卸载并更新恢复检查点。
    pub fn execute_save(
        &mut self,
        target_path: &Path,
        convert_to_utf8: bool,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let mode = if self
            .file_path
            .as_deref()
            .is_none_or(|existing| existing != target_path)
            || !target_path.exists()
        {
            MarkdownSaveMode::SaveAs
        } else {
            MarkdownSaveMode::Normal
        };
        self.execute_save_with_mode(target_path, convert_to_utf8, mode, cx)
    }

    /// 按显式 [`MarkdownSaveMode`] 原子落盘；`ForceOverwrite` 跳过过期基线比对并刷新 `FileIdentity`。
    pub fn execute_save_with_mode(
        &mut self,
        target_path: &Path,
        convert_to_utf8: bool,
        save_mode: MarkdownSaveMode,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.document.ensure_no_pending_live_recovery()?;
        if self.has_active_ime_composition(cx) {
            bail!("cannot save while IME composition is active");
        }
        if self.reloading {
            bail!("cannot save while reloading from disk");
        }
        if convert_to_utf8
            && EncodingConversionGate::requires_confirmation(&self.document.encoding())
        {
            self.unlock_encoding_convert_to_utf8(cx)?;
        }
        let skip_identity_check = matches!(
            save_mode,
            MarkdownSaveMode::SaveAs | MarkdownSaveMode::ForceOverwrite
        ) || self
            .file_path
            .as_deref()
            .is_none_or(|existing| existing != target_path)
            || !target_path.exists();
        if let Some(parent) = target_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }

        self.saving = true;
        let snapshot = match self.document.request_save_snapshot()? {
            Some(snap) => snap,
            None => {
                self.saving = false;
                bail!("a save operation is already in flight");
            }
        };
        let cancel = SearchCancellation::default();
        let write_result = if skip_identity_check {
            snapshot.save_as_atomic_cancellable(target_path, &cancel)
        } else {
            snapshot.save_atomic_cancellable(target_path, &cancel)
        };

        let saved_identity = match write_result {
            Ok(identity) => identity,
            Err(error) => {
                let _ = self
                    .document
                    .fail_save(snapshot.revision, SaveFailureCode::Other);
                self.saving = false;
                if matches!(error, PagedDocumentError::SourceChanged) {
                    // 磁盘身份变化由外部冲突流程接管：清除原始英文错误条，
                    // 保留本地化冲突提示与可恢复模态入口，不挤占正文。
                    self.error = None;
                    self.notify_external_conflict(cx);
                    cx.notify();
                    return Err(anyhow::anyhow!(markdown_strings(cx).save_external_conflict));
                }
                self.error = Some(error.to_string().into());
                cx.notify();
                return Err(anyhow::anyhow!(error.to_string()));
            }
        };

        if let Err(error) = self
            .document
            .complete_save(snapshot.revision, saved_identity)
        {
            let _ = self
                .document
                .fail_save(snapshot.revision, SaveFailureCode::Other);
            self.saving = false;
            self.error = Some(error.to_string().into());
            cx.notify();
            return Err(error);
        }

        self.finish_saved_state(target_path, snapshot.revision, cx);
        Ok(())
    }

    /// 应用共享保存完成到本视图：同步路径、清除外部冲突并清理恢复检查点。
    ///
    /// 宿主绑定写盘与常规保存共用该后置流程；传入的 `saved_revision` 必须在
    /// `complete_save` 的同步链路上保持不变，轮询迟到事件也只能清理与保存修订
    /// 完全一致时的恢复日志，避免保存后继续输入的新日志被误删。
    pub(crate) fn apply_save_completion(
        &mut self,
        target_path: &Path,
        saved_revision: DocumentRevision,
        cx: &mut Context<Self>,
    ) {
        self.finish_saved_state(target_path, saved_revision, cx);
    }

    /// 执行保存后置状态迁移；只有当前 revision 仍等于保存 revision 且无待恢复输入时，
    /// 才通过共享控制器不可变快照清理恢复日志，避免旧版全文物化与迟到事件误清。
    fn finish_saved_state(
        &mut self,
        target_path: &Path,
        saved_revision: DocumentRevision,
        cx: &mut Context<Self>,
    ) {
        let revision = self.document.revision();
        let completed_key = (saved_revision.0, target_path.to_path_buf());
        let save_already_completed =
            self.last_completed_save
                .as_ref()
                .is_some_and(|(revision, path)| {
                    *revision == saved_revision.0 && same_saved_target_path(path, target_path)
                });
        if save_already_completed
            && !self.has_external_conflict
            && !self.saving
            && self
                .file_path
                .as_deref()
                .is_some_and(|path| same_saved_target_path(path, target_path))
        {
            return;
        }
        let path_changed = self
            .file_path
            .as_deref()
            .is_none_or(|path| !same_saved_target_path(path, target_path));
        self.saving = false;
        self.has_external_conflict = false;
        self.external_conflict_reason = None;
        self.error = None;
        self.clear_merge_backup_journal();
        self.file_path = Some(target_path.to_path_buf());
        if path_changed {
            if let Some(shared) = cx.try_global::<SharedMarkdownViewState>() {
                let _ = shared.rekey_tab(
                    self.tab_state_id,
                    MarkdownTabIdentity::saved(target_path, self.tab_state_id),
                );
            }
            // Save As / first-save of an Untitled document changed the path identity.
            // Notify the workbench so sidebar `focused_file_path` / Locate Active File
            // refresh immediately instead of waiting for the next polar poll.
            self.emit_path_changed_deferred(cx);
        }
        self.source_surface.update(cx, |source, cx| {
            source.apply_save_completion_silent(target_path, saved_revision, cx);
            source.set_external_conflict(false, cx);
            source.sync_from_shared_document(cx);
        });
        if self.last_observed_revision != revision {
            let _ = self.sync_from_shared_document(cx);
        } else {
            self.last_observed_revision = revision;
        }
        let current_revision = self.document.revision();
        let pending_recovery =
            self.has_pending_recovery_input() || self.document.has_pending_recovery_input();
        if current_revision == saved_revision.0 && !pending_recovery {
            self.recovery_debounce_task = None;
            if let Err(error) = self
                .document
                .recovery_state()
                .checkpoint_current_and_clear(Some(target_path))
            {
                eprintln!("markdown crash recovery checkpoint cleanup failed: {error}");
                let ui = markdown_strings(cx);
                self.queue_notice(
                    NoticeLevel::Warning,
                    format!("{}{error}", ui.recovery_write_failed_prefix),
                    cx,
                );
            }
        } else {
            // 保存完成后又有新编辑或待恢复输入：保留原恢复日志并重新安排防抖，
            // 不能用保存前的旧修订清理当前正文，也不能把脏文本伪装成干净基线。
            self.schedule_recovery_persist(cx);
        }
        self.last_completed_save = Some(completed_key);
        self.bump_accessibility_revision();
        cx.emit(MarkdownViewEvent::Saved(target_path.to_path_buf()));
        cx.notify();
    }

    /// 处理由 `Workbench` 路由而来的 `DocumentCommand::Save`。
    pub(super) fn handle_save_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ui = markdown_strings(cx);
        match self.prepare_save(SaveMode::Save) {
            Ok(PreparedSave::Ready {
                target_path,
                convert_to_utf8,
                ..
            }) => {
                if let Err(error) = self.execute_save(&target_path, convert_to_utf8, cx) {
                    self.emit_notice_deferred(NoticeLevel::Error, error.to_string(), window, cx);
                } else {
                    self.emit_pane_event(
                        PaneItemEvent::DirtyChanged {
                            item_id: self.item_id,
                            dirty: self.is_dirty(),
                        },
                        window,
                        cx,
                    );
                }
            }
            Ok(PreparedSave::NeedsEncodingConfirmation {
                target_path,
                encoding,
            }) => {
                self.emit_notice_deferred(
                    NoticeLevel::Warning,
                    ui.save_confirm_encoding,
                    window,
                    cx,
                );
                let label = markdown_encoding_label(&encoding);
                let request =
                    build_encoding_conversion_overlay_request(Some(&target_path), &label, cx);
                self.emit_pane_event(
                    PaneItemEvent::RequestOverlay {
                        item_id: self.item_id,
                        request,
                    },
                    window,
                    cx,
                );
            }
            Ok(PreparedSave::NeedsExternalConflictResolution { target_path }) => {
                self.emit_notice_deferred(
                    NoticeLevel::Warning,
                    ui.save_external_conflict,
                    window,
                    cx,
                );
                let request = build_external_conflict_overlay_request(Some(&target_path), cx);
                self.emit_pane_event(
                    PaneItemEvent::RequestOverlay {
                        item_id: self.item_id,
                        request,
                    },
                    window,
                    cx,
                );
            }
            Ok(PreparedSave::NeedsSaveAs) => {
                self.emit_notice_deferred(
                    NoticeLevel::Info,
                    ui.save_untitled_needs_path,
                    window,
                    cx,
                );
            }
            Ok(PreparedSave::NotDirty) => {}
            Ok(PreparedSave::Unsupported(reason)) => {
                self.emit_notice_deferred(NoticeLevel::Warning, reason, window, cx);
            }
            Err(error) => {
                self.emit_notice_deferred(NoticeLevel::Error, error.to_string(), window, cx);
            }
        }
    }

    /// 按预期租约数安全丢弃未保存修改；租约数不匹配时拒绝丢弃，防止误清兄弟窗格修改。
    pub fn discard_unsaved(&mut self, expected_owned_leases: usize) -> Result<DiscardOutcome> {
        if self.has_pending_recovery_input() {
            bail!("pending live recovery input blocks discarding changes");
        }
        if !self.document.is_dirty() {
            return Ok(DiscardOutcome::NotDirty);
        }
        let actual_total = self.document.lease_count();
        match self
            .document
            .discard_for_owned_leases(expected_owned_leases)
        {
            Ok(discarded_dirty) => Ok(DiscardOutcome::Discarded {
                document_id: self.document.document_id(),
                discarded_dirty,
            }),
            Err(err) if matches!(*err, ControllerError::SharedDocumentStillLeased) => {
                Ok(DiscardOutcome::LeaseMismatch {
                    expected_owned_leases,
                    actual_total_leases: actual_total,
                })
            }
            Err(err) => Err(anyhow::anyhow!(err.to_string())),
        }
    }

    /// 封锁后续恢复写入进入 `Discarded` 终态，取消防抖任务并同步删除磁盘恢复日志。
    pub fn checkpoint_discarded_recovery(&mut self) -> Result<()> {
        self.document.ensure_no_pending_live_recovery()?;
        self.recovery_debounce_task = None;
        self.clear_merge_backup_journal();
        self.document
            .recovery_state()
            .discard_current_and_clear(self.file_path.as_deref())
    }

    /// 监听层上报未解冲突：只保留编辑、停该文档自动保存并记录分类，不弹旧式模态。
    pub fn apply_external_sync_conflict(
        &mut self,
        reason: ExternalConflictReason,
        cx: &mut Context<Self>,
    ) {
        self.has_external_conflict = true;
        self.external_conflict_reason = Some(reason);
        cx.notify();
    }

    /// 监听层完成静默刷新/合并/冲突解除后清理冲突标志并在磁盘已接纳正文时清理旧副本，按类型保留位置与恢复副本。
    pub fn apply_external_sync_resolution(
        &mut self,
        _revision: DocumentRevision,
        _dirty: bool,
        resolution: ExternalSyncResolution,
        cx: &mut Context<Self>,
    ) {
        self.has_external_conflict = false;
        self.external_conflict_reason = None;
        match resolution {
            ExternalSyncResolution::Reloaded => {
                self.clear_merge_backup_journal();
                let _ = self.sync_from_shared_document(cx);
                self.schedule_reading_restore_after_reload(cx);
            }
            ExternalSyncResolution::AutoMerged => {
                self.write_merge_backup_journal();
                let _ = self.sync_from_shared_document(cx);
                self.schedule_recovery_persist(cx);
            }
            ExternalSyncResolution::IdenticalContent => {
                self.clear_merge_backup_journal();
                self.schedule_recovery_persist(cx);
                let revision = self.document.revision();
                cx.emit(MarkdownViewEvent::ContentChanged {
                    revision,
                    dirty: self.document.is_dirty(),
                });
            }
            ExternalSyncResolution::ContentUnchanged => {
                self.schedule_recovery_persist(cx);
            }
        }
        cx.notify();
    }

    /// 将自动合并前本地快照写成独立可重放的恢复日志，使崩溃或重开后仍能找回
    /// 合并前版本；正文恢复主日志随后继续记录合并后的脏内容。
    fn write_merge_backup_journal(&mut self) {
        self.clear_merge_backup_journal();
        let Some(recovery_dir) = self.recovery_dir.clone() else {
            return;
        };
        let backup = self
            .document
            .handle()
            .lock()
            .ok()
            .and_then(|mut controller| controller.take_external_merge_backup());
        let Some(backup) = backup else {
            return;
        };
        let Some(format) = backup.source_format.clone() else {
            return;
        };
        let Ok(bytes) = backup.read_all() else {
            return;
        };
        let Ok(source) = String::from_utf8(bytes) else {
            return;
        };
        let file_path = self.file_path.clone().or_else(|| {
            let path = backup.identity.canonical_path.clone();
            (!path.as_os_str().is_empty()).then_some(path)
        });
        match gmark_document_runtime::ResidentRecoveryJournal::create_formatted(
            &recovery_dir,
            file_path,
            source,
            format,
        ) {
            Ok(journal) => {
                let mut journal = journal.with_format_id("markdown");
                match journal.persist_initial_base() {
                    Ok(()) => self.merge_backup_journal = Some(journal.path().to_path_buf()),
                    Err(error) => {
                        eprintln!("markdown merge recovery backup write failed: {error}")
                    }
                }
            }
            Err(error) => {
                eprintln!("markdown merge recovery backup create failed: {error}")
            }
        }
    }

    /// 清理已不再需要的合并前恢复副本，避免保存/丢弃后留下陈旧恢复会话。
    fn clear_merge_backup_journal(&mut self) {
        if let Some(path) = self.merge_backup_journal.take()
            && let Err(error) = std::fs::remove_file(&path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("markdown merge recovery backup cleanup failed: {error}");
        }
    }

    /// 主动检测磁盘文件是否相对基线发生外部修改，并更新 `has_external_conflict` 标志。
    pub fn poll_external_change(&mut self, cx: &mut Context<Self>) -> ExternalChange {
        let change = self
            .document
            .external_change()
            .unwrap_or(ExternalChange::Unchanged);
        let conflicted = !matches!(change, ExternalChange::Unchanged);
        if conflicted && !self.has_external_conflict {
            self.has_external_conflict = true;
            self.external_conflict_reason = Some(ExternalConflictReason::DiskChanged);
            cx.notify();
        } else if self.has_external_conflict != conflicted {
            self.has_external_conflict = conflicted;
            if !conflicted {
                self.external_conflict_reason = None;
            }
            cx.notify();
        }
        change
    }

    /// 从磁盘重新加载 Markdown 文件，重建投影树与编码只读门禁。
    pub fn reload_from_disk(&mut self, cx: &mut Context<Self>) -> Result<()> {
        self.document.ensure_no_pending_live_recovery()?;
        let Some(path) = self.file_path.clone() else {
            bail!("cannot reload untitled markdown document");
        };
        if self.has_active_ime_composition(cx) {
            bail!("cannot reload while IME composition is active");
        }
        self.reloading = true;
        let reload_result = (|| -> Result<()> {
            let expected_revision = DocumentRevision(self.document.revision());
            let expected_identity = self.document.identity()?;
            let policy = LoadingPolicy::default();
            let limits = policy.effective_limits();
            let mut probe = probe_file(
                &path,
                ProbeOptions {
                    max_resident_bytes: limits.max_resident_bytes,
                    ..ProbeOptions::default()
                },
            )?;
            probe.format = gmark_document_core::DocumentFormat::Markdown;
            let prepared = build_markdown_session_for_path(&path, &probe, policy)?;
            self.document.reload_prepared_after_confirmation(
                expected_revision,
                expected_identity,
                prepared,
            )?;
            self.probe = probe;
            self.has_external_conflict = false;
            self.external_conflict_reason = None;
            self.error = None;
            self.clear_merge_backup_journal();
            self.encoding_read_only_locked =
                EncodingConversionGate::requires_confirmation(&self.document.encoding());
            self.last_observed_revision = self.document.revision();
            self.recovery_debounce_task = None;
            if let Err(error) = self
                .document
                .recovery_state()
                .checkpoint_current_and_clear(Some(&path))
            {
                eprintln!("markdown crash recovery cleanup after reload failed: {error}");
            }
            let reload_focus = (self.view_mode == super::MarkdownViewMode::Live).then(|| {
                let previous_focus = self
                    .active_block_id
                    .and_then(|entity_id| self.editable_block_by_id(entity_id, cx))
                    .map(|block| block.read(cx).focus_handle.clone());
                super::PendingReloadFocusRestore {
                    document_id: self.document.document_id(),
                    previous_focus,
                }
            });
            // 新树安装前结束 reloading 只读门禁，否则复用/重建的块会被标记只读，
            // 模态关闭后即使焦点恢复也无法接受输入。
            self.reloading = false;
            self.sync_source_surface_from_shared(cx);
            self.rebuild_projection_from_document(cx);
            self.pending_reload_focus = reload_focus;
            self.schedule_reading_restore_after_reload(cx);
            self.refresh_footnote_registry(cx);
            self.sync_derived_after_tree_ready(cx);
            self.bump_accessibility_revision();
            Ok(())
        })();
        self.reloading = false;
        cx.notify();
        reload_result
    }
}
