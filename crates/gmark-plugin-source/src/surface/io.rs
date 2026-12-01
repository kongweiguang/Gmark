// @author kongweiguang

//! Save, SaveAs, non-UTF-8 encoding gate, external reload, discard, and recovery checkpoints.

use std::ops::Range;
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, bail};
use gmark_application::workflows::EncodingConversionGate;
use gmark_document::LineEnding;
use gmark_document_core::{
    DocumentBackendKind, DocumentRevision, DocumentViewId, LoadingPolicy, OpenPolicyResolver,
    RecoveryAction, RecoveryRecord, SourceEdit, SourceSelection, TextEncoding, Transaction,
};
use gmark_document_runtime::{ControllerError, FileIdentity, SaveFailureCode};
use gmark_paged_document::{OpenStrategy, ProbeOptions, SearchCancellation, probe_file};
use gmark_workbench::{
    DiscardOutcome, NoticeLevel, OverlayRequest, PaneItemEvent, PreparedSave, SaveMode,
};
use gpui::{Context, SharedString, Window};

use crate::highlight::resolve_source_language;
use crate::i18n;
use crate::recovery::{RecoveryJob, SourceRecoveryJournal};
use crate::shared_doc::build_session_for_path;

use super::{SourceSurfaceEvent, SourceSurfaceView};

impl SourceSurfaceView {
    /// Starts the dedicated background recovery worker thread once if `recovery_dir` is set.
    pub(super) fn ensure_recovery_started(&mut self) {
        let Some(recovery_dir) = self.recovery_dir.as_deref() else {
            return;
        };
        let Ok(snapshot) = self.document.save_snapshot() else {
            return;
        };
        if let Err(error) = self.document.recovery_state().ensure_started(
            recovery_dir,
            self.file_path.as_deref(),
            &snapshot,
        ) {
            eprintln!("gmark-plugin-source: failed to start recovery worker: {error}");
        }
    }

    /// Explicitly converts a non-UTF-8 document to UTF-8 and lifts the read-only protection gate.
    pub fn unlock_encoding_convert_to_utf8(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let target = TextEncoding::Utf8 { bom: false };
        let revision = self.document.set_encoding(target.clone())?;
        self.last_observed_revision = revision.0;
        self.encoding_read_only_locked = false;
        self.error = None;
        self.status_message = Some(i18n::converted_utf8_status(cx));
        for entity in self.row_lines.values() {
            entity.update(cx, |source_line, _| {
                source_line.set_read_only(false);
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
        if !explicit_utf8 && EncodingConversionGate::requires_confirmation(&encoding) {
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
        let is_save_as = self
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
        let write_result = if is_save_as {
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
        self.source_language = resolve_source_language(Some(target_path), self.format_id.as_str());
        self.last_observed_revision = self.document.revision();
        self.document_epoch = self.document_epoch.wrapping_add(1);
        self.invalidate_row_cache();

        if self.recovery_dir.is_some()
            && let Err(error) = self.document.recovery_state().checkpoint_and_flush(
                snapshot.revision,
                snapshot,
                None,
                Some(Duration::from_millis(250)),
            )
        {
            eprintln!("gmark-plugin-source: failed to checkpoint recovery after save: {error}");
            self.report_recovery_warning(i18n::recovery_checkpoint_failed_message(cx, &error));
        }
        cx.emit(SourceSurfaceEvent::Saved(target_path.to_path_buf()));
        cx.notify();
        Ok(())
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

    /// Checkpoints and flushes the background recovery journal after discarding unsaved edits.
    pub fn checkpoint_discarded_recovery(&mut self) -> Result<()> {
        if self.recovery_dir.is_none() {
            return Ok(());
        }
        let snapshot = self.document.save_snapshot()?;
        self.document
            .recovery_state()
            .checkpoint_and_flush(
                snapshot.revision,
                snapshot,
                None,
                Some(Duration::from_millis(500)),
            )
            .map_err(|error| anyhow::anyhow!(error))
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
        self.invalidate_row_cache();
        self.prune_row_lines_except_ime(cx);
        let _ = self.ensure_row_line(0, cx);

        if let Some(recovery_dir) = self.recovery_dir.as_deref()
            && let Ok(snapshot) = self.document.save_snapshot()
        {
            let replacement = match SourceRecoveryJournal::create_from_snapshot(
                recovery_dir,
                Some(&path),
                &snapshot,
            ) {
                Ok(journal) => Some(journal),
                Err(error) => {
                    eprintln!(
                        "gmark-plugin-source: failed to create replacement recovery journal on reload: {error}"
                    );
                    self.report_recovery_warning(i18n::recovery_checkpoint_failed_message(
                        cx,
                        &error.to_string(),
                    ));
                    None
                }
            };
            if let Err(error) =
                self.document
                    .recovery_state()
                    .enqueue(RecoveryJob::Checkpoint {
                        revision: snapshot.revision,
                        snapshot,
                        replacement,
                    })
            {
                eprintln!(
                    "gmark-plugin-source: failed to enqueue recovery checkpoint on reload: {error}"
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
            self.last_observed_revision = self.document.revision();
            self.invalidate_row_cache();
            cx.notify();
        }
    }

    pub(super) fn enqueue_recovery_edit(
        &mut self,
        base_revision: u64,
        range: Range<u64>,
        replacement: &str,
        selection: Option<SourceSelection>,
        cx: &mut Context<Self>,
    ) {
        let tx = Transaction::new(
            DocumentRevision(base_revision),
            vec![SourceEdit::new(range, replacement.to_owned())],
        );
        self.enqueue_recovery_action(RecoveryAction::Transaction(tx), selection, cx);
    }

    pub(super) fn enqueue_recovery_action(
        &mut self,
        action: RecoveryAction,
        selection: Option<SourceSelection>,
        cx: &mut Context<Self>,
    ) {
        if self.recovery_dir.is_none() {
            return;
        }
        let Ok(snapshot) = self.document.save_snapshot() else {
            return;
        };
        let record = RecoveryRecord {
            action,
            selection,
            view_id: DocumentViewId::source(),
        };
        if let Err(error) = self.document.recovery_state().enqueue(RecoveryJob::Record {
            revision: snapshot.revision,
            snapshot,
            record,
        }) {
            eprintln!("gmark-plugin-source: failed to enqueue recovery record: {error}");
            self.report_recovery_warning(i18n::recovery_record_failed_message(cx, &error));
        }
    }

    fn report_recovery_warning(&mut self, message: SharedString) {
        self.status_message = Some(message.clone());
        self.queue_pane_event(PaneItemEvent::Notice {
            item_id: self.item_id,
            level: NoticeLevel::Warning,
            message,
        });
    }
}
