// @author kongweiguang

//! `MarkdownView` 保存、另存为、非 UTF-8 编码只读门禁、外部变更重载、丢弃修改与恢复检查点。

use std::path::Path;
use std::time::Duration;

use anyhow::{Result, bail};
use gmark_application::workflows::EncodingConversionGate;
use gmark_document_core::{DocumentRevision, LoadingPolicy, TextEncoding};
use gmark_document_runtime::{ControllerError, SaveFailureCode};
use gmark_paged_document::{ExternalChange, ProbeOptions, SearchCancellation, probe_file};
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

        self.saving = false;
        self.has_external_conflict = false;
        self.error = None;
        self.file_path = Some(target_path.to_path_buf());
        self.last_observed_revision = self.document.revision();
        self.source_surface.update(cx, |source, cx| {
            source.set_external_conflict(false, cx);
            source.sync_from_shared_document(cx);
        });
        self.recovery_debounce_task = None;
        if let Some(shared) = cx.try_global::<SharedMarkdownViewState>() {
            let _ = shared.rekey_tab(
                self.tab_state_id,
                MarkdownTabIdentity::saved(target_path, self.tab_state_id),
            );
        }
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
        self.bump_accessibility_revision();
        cx.emit(MarkdownViewEvent::Saved(target_path.to_path_buf()));
        cx.notify();
        Ok(())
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
        self.document
            .recovery_state()
            .discard_current_and_clear(self.file_path.as_deref())
    }

    /// 主动检测磁盘文件是否相对基线发生外部修改，并更新 `has_external_conflict` 标志。
    pub fn poll_external_change(&mut self, cx: &mut Context<Self>) -> ExternalChange {
        let change = self
            .document
            .external_change()
            .unwrap_or(ExternalChange::Unchanged);
        let conflicted = !matches!(change, ExternalChange::Unchanged);
        if conflicted && !self.has_external_conflict {
            self.notify_external_conflict(cx);
        } else if self.has_external_conflict != conflicted {
            self.has_external_conflict = conflicted;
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
            self.error = None;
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
            self.sync_source_surface_from_shared(cx);
            self.rebuild_projection_from_document(cx);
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
