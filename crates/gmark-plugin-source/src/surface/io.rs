// @author kongweiguang

//! Save, SaveAs, ForceOverwrite, non-UTF-8 encoding gate, external reload, and discard.

use std::path::Path;
use std::time::Duration;

use anyhow::{Result, bail};
use gmark_application::workflows::EncodingConversionGate;
use gmark_document::LineEnding;
use gmark_document_core::{
    DocumentBackendKind, DocumentRevision, LoadingPolicy, OpenPolicyResolver, TextEncoding,
};
use gmark_document_runtime::{ControllerError, FileIdentity, SaveFailureCode};
use gmark_paged_document::{OpenStrategy, ProbeOptions, SearchCancellation, probe_file};
use gmark_plugin_sdk::{
    DiscardOutcome, NoticeLevel, OverlayRequest, PaneItemEvent, PreparedSave, SaveMode,
};
use gpui::{Context, Window};

use crate::highlight::resolve_source_language;
use crate::i18n;
use crate::recovery::SourceRecoveryJournal;
use crate::shared_doc::build_session_for_path;

use super::{SourceSurfaceEvent, SourceSurfaceView};

/// 区分普通保存、另存为与外部冲突强制覆盖磁盘的持久化模式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceSaveMode {
    Normal,
    SaveAs,
    ForceOverwrite,
}

impl SourceSurfaceView {
    /// Explicitly converts a non-UTF-8 document to UTF-8 and lifts the encoding read-only gate.
    pub fn unlock_encoding_convert_to_utf8(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let target = TextEncoding::Utf8 { bom: false };
        let revision = self.document.set_encoding(target.clone())?;
        self.last_observed_revision = revision.0;
        self.encoding_read_only_locked = false;
        self.error = None;
        self.status_message = Some(i18n::converted_utf8_status(cx));
        let read_only = self.is_read_only();
        for entity in self.row_lines.values() {
            entity.update(cx, |source_line, _| {
                source_line.set_read_only(read_only);
            });
        }
        cx.emit(SourceSurfaceEvent::EncodingChanged(target));
        cx.emit(SourceSurfaceEvent::ContentChanged {
            revision: revision.0,
            dirty: self.document.is_dirty(),
        });
        cx.notify();
        Ok(())
    }

    /// Lifts the non-UTF-8 encoding confirmation gate while preserving the original encoding.
    pub fn unlock_encoding_keep_original(&mut self, cx: &mut Context<Self>) {
        self.encoding_read_only_locked = false;
        self.error = None;
        let read_only = self.is_read_only();
        for entity in self.row_lines.values() {
            entity.update(cx, |source_line, _| {
                source_line.set_read_only(read_only);
            });
        }
        cx.notify();
    }

    /// Evaluates save readiness with explicit non-UTF-8 encoding and external conflict gates.
    pub fn prepare_save(&self, mode: SaveMode) -> Result<PreparedSave> {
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

    /// Atomically persists the shared document to `target_path`, updating baseline and recovery.
    pub fn execute_save(
        &mut self,
        target_path: &Path,
        convert_to_utf8: bool,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let mode = if self.file_path.as_deref() != Some(target_path) || !target_path.exists() {
            SourceSaveMode::SaveAs
        } else {
            SourceSaveMode::Normal
        };
        self.execute_save_with_mode(target_path, convert_to_utf8, mode, cx)
    }

    /// Atomically persists the shared document using an explicit [`SourceSaveMode`].
    /// `ForceOverwrite` skips stale-baseline identity comparison and refreshes `FileIdentity`.
    pub fn execute_save_with_mode(
        &mut self,
        target_path: &Path,
        convert_to_utf8: bool,
        save_mode: SourceSaveMode,
        cx: &mut Context<Self>,
    ) -> Result<()> {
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
        let formatted_before_save = self.format_before_save_if_enabled(cx);
        let skip_identity_check = matches!(
            save_mode,
            SourceSaveMode::SaveAs | SourceSaveMode::ForceOverwrite
        ) || self.file_path.as_deref() != Some(target_path)
            || !target_path.exists();
        if let Some(parent) = target_path.parent()
            && !parent.as_os_str().is_empty()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            self.rollback_format_before_save(formatted_before_save);
            return Err(error.into());
        }

        self.saving = true;
        let snapshot = match self.document.request_save_snapshot() {
            Ok(Some(snap)) => snap,
            Ok(None) => {
                self.saving = false;
                self.rollback_format_before_save(formatted_before_save);
                bail!("a save operation is already in flight");
            }
            Err(error) => {
                self.saving = false;
                self.rollback_format_before_save(formatted_before_save);
                self.error = Some(error.to_string().into());
                cx.notify();
                return Err(error);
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
                self.rollback_format_before_save(formatted_before_save);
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
        let next_language = resolve_source_language(Some(target_path), self.format_id.as_str());
        if next_language != self.source_language {
            self.source_language = next_language;
            self.fold_snapshot_revision = None;
            self.highlight.invalidate();
        }
        self.last_observed_revision = self.document.revision();
        self.document_epoch = self.document_epoch.wrapping_add(1);
        self.invalidate_row_cache();

        self.document.recovery_state().clear_recovered_from_crash();
        if let Some(recovery_dir) = self.recovery_dir.clone() {
            // Paged `checkpoint` 会删除旧 `.large-journal`，首次保存后必须按新落盘基线重建替换日志。
            let replacement = (self.is_paged()
                && self.document.recovery_state().journal_path().is_some())
            .then(|| self.create_replacement_recovery_journal(&recovery_dir, target_path, &snapshot, "save", cx))
            .flatten();
            if let Err(error) = self.document.recovery_state().checkpoint_and_flush(
                snapshot.revision,
                snapshot,
                replacement,
                Some(Duration::from_millis(2_000)),
            ) {
                eprintln!("gmark-plugin-source: failed to checkpoint recovery after save: {error}");
                self.report_recovery_warning(i18n::recovery_checkpoint_failed_message(cx, &error));
            }
        }
        cx.emit(SourceSurfaceEvent::Saved(target_path.to_path_buf()));
        cx.notify();
        Ok(())
    }

    /// 创建基于最新磁盘基线的替换恢复日志，供保存/重载 checkpoint 后无缝衔接后续崩溃恢复。
    fn create_replacement_recovery_journal(
        &mut self,
        recovery_dir: &Path,
        target_path: &Path,
        snapshot: &gmark_document_runtime::DocumentSaveSnapshot,
        reason: &str,
        cx: &mut Context<Self>,
    ) -> Option<SourceRecoveryJournal> {
        SourceRecoveryJournal::create_from_snapshot(recovery_dir, Some(target_path), snapshot)
            .map_err(|error| {
                eprintln!("gmark-plugin-source: failed to recreate recovery journal on {reason}: {error}");
                self.report_recovery_warning(i18n::recovery_checkpoint_failed_message(cx, &error.to_string()));
            })
            .ok()
    }

    /// Reverts the temporary pre-save format edit when snapshot acquisition or disk I/O fails.
    fn rollback_format_before_save(&mut self, formatted_before_save: bool) {
        if formatted_before_save {
            let _ = self.document.undo();
            self.last_observed_revision = self.document.revision();
            self.invalidate_row_cache();
        }
    }

    pub(super) fn handle_save_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                let warning = i18n::confirm_encoding_before_save(cx, &encoding);
                let title = i18n::encoding_conversion_modal_title(cx);
                let detail = i18n::encoding_conversion_modal_detail(
                    cx,
                    Some(target_path.as_path()),
                    &encoding,
                );
                self.emit_notice_deferred(NoticeLevel::Warning, warning, window, cx);
                self.emit_pane_event(
                    PaneItemEvent::RequestOverlay {
                        item_id: self.item_id,
                        request: OverlayRequest::OpenCustomModal {
                            kind: "encoding_conversion".into(),
                            title,
                            detail,
                        },
                    },
                    window,
                    cx,
                );
            }
            Ok(PreparedSave::NeedsExternalConflictResolution { target_path }) => {
                let warning = i18n::external_conflict_save_warning(cx);
                let title = i18n::external_conflict_modal_title(cx);
                let detail = i18n::external_conflict_modal_detail(cx, Some(target_path.as_path()));
                self.emit_notice_deferred(NoticeLevel::Warning, warning, window, cx);
                self.emit_pane_event(
                    PaneItemEvent::RequestOverlay {
                        item_id: self.item_id,
                        request: OverlayRequest::OpenCustomModal {
                            kind: "external_conflict".into(),
                            title,
                            detail,
                        },
                    },
                    window,
                    cx,
                );
            }
            Ok(PreparedSave::NeedsSaveAs) => {
                self.emit_notice_deferred(
                    NoticeLevel::Info,
                    i18n::untitled_requires_save_as(cx),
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

    /// Discards unsaved changes after verifying the caller owns all active leases.
    pub fn discard_unsaved(&mut self, expected_owned_leases: usize) -> Result<DiscardOutcome> {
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
            Err(error) if matches!(*error, ControllerError::SharedDocumentStillLeased) => {
                Ok(DiscardOutcome::LeaseMismatch {
                    expected_owned_leases,
                    actual_total_leases: actual_total,
                })
            }
            Err(error) => Err(anyhow::anyhow!(error.to_string())),
        }
    }

    /// Reloads the bound file from disk, refreshing backend strategy, caches, and recovery.
    pub fn reload_from_disk(&mut self, cx: &mut Context<Self>) -> Result<()> {
        if self.saving || self.reloading {
            bail!("cannot reload while save or reload is already in progress");
        }
        let Some(path) = self.file_path.clone() else {
            bail!("cannot reload untitled document");
        };
        let expected_revision = DocumentRevision(self.document.revision());
        let expected_identity: FileIdentity = self.document.identity()?;
        self.reloading = true;
        let policy = LoadingPolicy {
            max_resident_bytes: Some(self.probe.options.max_resident_bytes),
            force_safe_source: self.probe.force_safe_source,
        };
        let limits = policy.effective_limits();
        let reload_result = (|| -> Result<_> {
            let mut probe = probe_file(
                &path,
                ProbeOptions {
                    max_resident_bytes: limits.max_resident_bytes,
                    ..ProbeOptions::default()
                },
            )?;
            probe.force_safe_source = policy.force_safe_source;
            let plan = OpenPolicyResolver.resolve(policy, &probe.profile());
            probe.strategy = match plan.backend {
                DocumentBackendKind::Resident => OpenStrategy::Resident,
                DocumentBackendKind::Paged => OpenStrategy::Paged,
            };
            let prepared_session = build_session_for_path(&path, &probe, policy)?;
            Ok((probe, prepared_session))
        })();

        let (probe, prepared_session) = match reload_result {
            Ok(pair) => pair,
            Err(error) => {
                self.reloading = false;
                self.error = Some(error.to_string().into());
                cx.notify();
                return Err(error);
            }
        };

        let install_res = self.document.reload_prepared_after_confirmation(
            expected_revision,
            expected_identity,
            prepared_session,
        );
        self.reloading = false;
        if let Err(error) = install_res {
            self.error = Some(error.to_string().into());
            cx.notify();
            return Err(error);
        }

        self.probe = probe;
        self.encoding_read_only_locked =
            EncodingConversionGate::requires_confirmation(&self.document.encoding());
        self.has_external_conflict = false;
        self.error = None;
        self.last_observed_revision = self.document.revision();
        self.document_epoch = self.document_epoch.wrapping_add(1);
        self.fold_projection.set_real_line_count(self.line_count());
        self.fold_snapshot_revision = None;
        self.invalidate_row_cache();
        self.prune_row_lines_except_ime(cx);
        let _ = self.ensure_row_line(0, cx);

        self.document.recovery_state().clear_recovered_from_crash();
        if let Some(recovery_dir) = self.recovery_dir.clone()
            && self.document.recovery_state().has_active_journal()
            && let Ok(snapshot) = self.document.save_snapshot()
        {
            let replacement = (!self.is_paged())
                .then(|| self.create_replacement_recovery_journal(&recovery_dir, &path, &snapshot, "reload", cx))
                .flatten();
            if let Err(error) = self.document.recovery_state().checkpoint_and_flush(
                snapshot.revision,
                snapshot,
                replacement,
                Some(Duration::from_millis(2_000)),
            ) {
                eprintln!(
                    "gmark-plugin-source: failed to checkpoint recovery on reload: {error}"
                );
                self.report_recovery_warning(i18n::recovery_checkpoint_failed_message(cx, &error));
            }
        }
        cx.emit(SourceSurfaceEvent::Reloaded);
        cx.notify();
        Ok(())
    }

    /// Normalizes line endings (`"lf"`, `"crlf"`, `"cr"`) on Resident documents.
    pub fn normalize_line_endings_by_name(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.is_read_only() || self.is_paged() {
            return;
        }
        let ending = match name.to_ascii_lowercase().as_str() {
            "lf" => LineEnding::Lf,
            "crlf" => LineEnding::CrLf,
            "cr" => LineEnding::Cr,
            _ => return,
        };
        if let Ok(true) = self.document.normalize_line_endings(ending) {
            let revision = self.document.revision();
            let dirty = self.document.is_dirty();
            self.last_observed_revision = revision;
            self.invalidate_row_cache();
            self.prune_row_lines_except_ime(cx);
            self.queue_pane_event(PaneItemEvent::DirtyChanged {
                item_id: self.item_id,
                dirty,
            });
            cx.emit(SourceSurfaceEvent::ContentChanged { revision, dirty });
            cx.notify();
        }
    }
}
