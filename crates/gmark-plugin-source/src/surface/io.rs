// @author kongweiguang

//! Save, SaveAs, ForceOverwrite, non-UTF-8 encoding gate, external reload, and discard.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, bail};
use gmark_application::workflows::EncodingConversionGate;
use gmark_document::LineEnding;
use gmark_document_core::{
    DocumentBackendKind, DocumentRevision, LoadingPolicy, OpenPolicyResolver, RecoveryAction,
    TextEncoding,
};
use gmark_document_runtime::{
    ControllerError, DocumentSaveSnapshot, FileIdentity, SaveFailureCode, same_saved_target_path,
};
use gmark_paged_document::{
    OpenStrategy, PagedDocumentError, ProbeOptions, SearchCancellation, probe_file,
};
use gmark_plugin_sdk::{
    DiscardOutcome, NoticeLevel, OverlayRequest, PaneItemEvent, PreparedSave, SaveMode,
};
use gpui::{AppContext as _, Context, Window};

use crate::highlight::resolve_source_language;
use crate::i18n;
use crate::shared_doc::build_session_for_path;

use super::{SourceSurfaceEvent, SourceSurfaceView};

/// There are different persistence modes: normal saving, saving as, and overwrite, which can handle conflicts with external operations and force disk overwriting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceSaveMode {
    Normal,
    SaveAs,
    ForceOverwrite,
}

/// Synchronize and async save the shared pre-check snapshot payload.
struct PreparedSaveFlight {
    snapshot: DocumentSaveSnapshot,
    skip_identity_check: bool,
    formatted_before_save: bool,
}

/// The post-processing UI feedback switch after async saving is completed.
pub(super) struct SaveNoticeOptions {
    pub emit_title_changed: bool,
    pub emit_saved_notice: bool,
}

enum SaveBgFailure {
    Disk(PagedDocumentError),
    Controller(String),
}

/// Execute directory creation and atomic writing to the disk on the calling thread; async saving is performed by calling through `background_spawn` outside of the UI thread.
fn persist_save_snapshot_blocking(
    snapshot: &DocumentSaveSnapshot,
    target_path: &Path,
    skip_identity_check: bool,
) -> Result<FileIdentity, PagedDocumentError> {
    if let Some(parent) = target_path.parent()
        && !parent.as_os_str().is_empty()
        && let Err(source) = std::fs::create_dir_all(parent)
    {
        return Err(PagedDocumentError::Io {
            path: parent.to_path_buf(),
            source,
        });
    }
    let cancel = SearchCancellation::default();
    if skip_identity_check {
        snapshot.save_as_atomic_cancellable(target_path, &cancel)
    } else {
        snapshot.save_atomic_cancellable(target_path, &cancel)
    }
}

/// A strong-type error is returned when saving data, due to changes in the disk's status, which triggers an external conflict process.
///
/// Conflict warnings and recovery notifications are only displayed through external conflict
/// processes. This type of notification, along with the original cause of the `SourceChanged`, is
/// retained for easy identification by regular save commands. This allows users to identify issues
/// by type, rather than comparing error messages or ignoring them altogether.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub(super) struct SourceSaveConflictError {
    message: String,
    #[source]
    source: PagedDocumentError,
}

impl SourceSaveConflictError {
    /// A conflict error is created, carrying localization messages. The value `SourceChanged` is used to represent the root cause of the issue.
    fn source_changed(message: String) -> Self {
        Self {
            message,
            source: PagedDocumentError::SourceChanged,
        }
    }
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
        if let Some(reason) = self.document.save_blocked_reason() {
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

    /// Before saving, perform a gate check, optionally perform UTF-8 conversion and formatting, and request the controller to create an immutable save snapshot.
    fn prepare_save_flight(
        &mut self,
        target_path: &Path,
        convert_to_utf8: bool,
        save_mode: SourceSaveMode,
        cx: &mut Context<Self>,
    ) -> Result<PreparedSaveFlight> {
        if let Some(reason) = self.document.save_blocked_reason() {
            bail!("cannot save while pending live recovery input exists: {reason}");
        }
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
        self.saving = true;
        let snapshot = match self.document.request_save_snapshot() {
            Ok(Some(snap)) => snap,
            Ok(None) => {
                self.saving = false;
                self.rollback_format_before_save(formatted_before_save, cx);
                bail!("a save operation is already in flight");
            }
            Err(error) => {
                self.saving = false;
                self.rollback_format_before_save(formatted_before_save, cx);
                self.error = Some(error.to_string().into());
                cx.notify();
                return Err(error);
            }
        };
        Ok(PreparedSaveFlight {
            snapshot,
            skip_identity_check,
            formatted_before_save,
        })
    }

    /// Unify the processing of reclaiming, formatting, rolling back, and dealing with external conflicts in cases where write operations fail.
    fn apply_save_write_failure(
        &mut self,
        revision: DocumentRevision,
        formatted_before_save: bool,
        error: PagedDocumentError,
        cx: &mut Context<Self>,
    ) -> anyhow::Error {
        let _ = self.document.fail_save(revision, SaveFailureCode::Other);
        self.saving = false;
        self.rollback_format_before_save(formatted_before_save, cx);
        if matches!(&error, PagedDocumentError::SourceChanged) {
            // Changes in disk identity are uniformly processed as "Warning" or "Recovery"
            // notifications due to external conflicts. Any original English errors at the top of
            // the notification list have been removed. Failed operations are reported as "Strong
            // Type Errors" to prevent duplicate error messages from being displayed at the command
            // level.
            self.error = None;
            self.handle_external_conflict_detected(cx);
            let warning = i18n::external_conflict_save_warning(cx).to_string();
            cx.notify();
            return SourceSaveConflictError::source_changed(warning).into();
        }
        self.error = Some(error.to_string().into());
        cx.notify();
        anyhow::anyhow!(error.to_string())
    }

    /// Atomically persists the shared document using an explicit [`SourceSaveMode`].
    /// `ForceOverwrite` skips stale-baseline identity comparison and refreshes `FileIdentity`.
    ///
    /// Retain the synchronized signature to be compatible with `gmark-plugin-sdk::PaneItemHandle`
    /// and synchronous test calls. The UI commands (save/save as/overwrite disk) are all processed
    /// through [`Self::execute_save_with_mode_async`], thereby avoiding writing to disk in the UI
    /// thread.
    pub fn execute_save_with_mode(
        &mut self,
        target_path: &Path,
        convert_to_utf8: bool,
        save_mode: SourceSaveMode,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let flight = self.prepare_save_flight(target_path, convert_to_utf8, save_mode, cx)?;
        let write_result = persist_save_snapshot_blocking(
            &flight.snapshot,
            target_path,
            flight.skip_identity_check,
        );
        let saved_identity = match write_result {
            Ok(identity) => identity,
            Err(error) => {
                return Err(self.apply_save_write_failure(
                    flight.snapshot.revision,
                    flight.formatted_before_save,
                    error,
                    cx,
                ));
            }
        };
        if let Err(error) = self
            .document
            .complete_save(flight.snapshot.revision, saved_identity)
        {
            let _ = self
                .document
                .fail_save(flight.snapshot.revision, SaveFailureCode::Other);
            self.saving = false;
            self.error = Some(error.to_string().into());
            cx.notify();
            return Err(error);
        }
        let saved_revision = flight.snapshot.revision;
        self.finish_save_completion(target_path, Some(flight.snapshot), true, saved_revision, cx);
        Ok(())
    }

    /// The creation of directories and atomic writing to disk are performed on the GPUI backend executor to avoid blocking the UI thread due to large file saves.
    ///
    /// The task is executed using `detach()`: Even if the view is closed during the writing
    /// process, the controller will still receive cleanup notifications with `complete_save` or
    /// `fail_save`, preventing the slot from being permanently blocked. The UI update is safely
    /// skipped through `WeakEntity`.
    pub(super) fn execute_save_with_mode_async(
        &mut self,
        target_path: PathBuf,
        convert_to_utf8: bool,
        save_mode: SourceSaveMode,
        notices: SaveNoticeOptions,
        cx: &mut Context<Self>,
    ) {
        let flight = match self.prepare_save_flight(&target_path, convert_to_utf8, save_mode, cx) {
            Ok(flight) => flight,
            Err(error) => {
                self.queue_pane_event(PaneItemEvent::Notice {
                    item_id: self.item_id,
                    level: NoticeLevel::Error,
                    message: error.to_string().into(),
                });
                cx.notify();
                return;
            }
        };
        let generation = self.save_generation.wrapping_add(1);
        self.save_generation = generation;
        let doc_for_bg = self.document.clone();
        let snapshot_for_bg = flight.snapshot.clone();
        let saved_revision = flight.snapshot.revision;
        let formatted_before_save = flight.formatted_before_save;
        let skip_identity_check = flight.skip_identity_check;
        let path_for_bg = target_path.clone();

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_spawn(async move {
                    let write_result = persist_save_snapshot_blocking(
                        &snapshot_for_bg,
                        &path_for_bg,
                        skip_identity_check,
                    );
                    match write_result {
                        Ok(identity) => match doc_for_bg.complete_save(saved_revision, identity) {
                            Ok(()) => Ok(()),
                            Err(error) => {
                                let _ =
                                    doc_for_bg.fail_save(saved_revision, SaveFailureCode::Other);
                                Err(SaveBgFailure::Controller(error.to_string()))
                            }
                        },
                        Err(error) => {
                            let _ = doc_for_bg.fail_save(saved_revision, SaveFailureCode::Other);
                            Err(SaveBgFailure::Disk(error))
                        }
                    }
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                if view.save_generation != generation {
                    return;
                }
                match outcome {
                    Ok(()) => {
                        view.finish_save_completion(
                            &target_path,
                            Some(flight.snapshot),
                            true,
                            saved_revision,
                            cx,
                        );
                        view.queue_pane_event(PaneItemEvent::DirtyChanged {
                            item_id: view.item_id,
                            dirty: view.is_dirty(),
                        });
                        if notices.emit_title_changed {
                            view.queue_pane_event(PaneItemEvent::TitleChanged {
                                item_id: view.item_id,
                                title: view.title(),
                            });
                        }
                        if notices.emit_saved_notice {
                            let msg = i18n::saved_document_notice(cx, &target_path);
                            view.queue_pane_event(PaneItemEvent::Notice {
                                item_id: view.item_id,
                                level: NoticeLevel::Info,
                                message: msg,
                            });
                        }
                        cx.notify();
                    }
                    Err(SaveBgFailure::Disk(error)) => {
                        let mapped = view.apply_save_write_failure(
                            saved_revision,
                            formatted_before_save,
                            error,
                            cx,
                        );
                        if mapped.downcast_ref::<SourceSaveConflictError>().is_none() {
                            view.queue_pane_event(PaneItemEvent::Notice {
                                item_id: view.item_id,
                                level: NoticeLevel::Error,
                                message: mapped.to_string().into(),
                            });
                        }
                        cx.notify();
                    }
                    Err(SaveBgFailure::Controller(message)) => {
                        view.saving = false;
                        view.error = Some(message.clone().into());
                        view.queue_pane_event(PaneItemEvent::Notice {
                            item_id: view.item_id,
                            level: NoticeLevel::Error,
                            message: message.into(),
                        });
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Application sharing has been completed and saved in this view. Now, the synchronization process is in progress; any external conflicts will be resolved, and the recovery checkpoint will be finalized.
    ///
    /// The entry for host-bound writing to disk, conventional saving, and event polling is reused
    /// uniformly. It is necessary to use the revision carried by the save completion event. Only
    /// when the current revision matches the previous one, the log will be cleared and restored,
    /// preventing late events from accidentally deleting newly edited content.
    pub fn apply_save_completion(
        &mut self,
        target_path: &Path,
        saved_revision: DocumentRevision,
        cx: &mut Context<Self>,
    ) {
        self.finish_save_completion(target_path, None, true, saved_revision, cx);
    }

    /// Saves the post-state synchronously for embedded Markdown views, but avoids reentrancy by not broadcasting it repeatedly `Saved`. This prevents reentrancy during updates of parent views.
    pub fn apply_save_completion_silent(
        &mut self,
        target_path: &Path,
        saved_revision: DocumentRevision,
        cx: &mut Context<Self>,
    ) {
        self.finish_save_completion(target_path, None, false, saved_revision, cx);
    }

    /// Perform the post-save migration; `fallback_snapshot` retains the existing baseline when regular saving fails and snapshots cannot be recreated.
    fn finish_save_completion(
        &mut self,
        target_path: &Path,
        fallback_snapshot: Option<DocumentSaveSnapshot>,
        emit_saved_event: bool,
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
        if self.last_observed_revision != revision {
            self.sync_from_shared_document(cx);
        }
        self.saving = false;
        self.has_external_conflict = false;
        self.external_conflict_reason = None;
        self.error = None;
        self.clear_merge_backup_journal_async(cx);
        let previous_path = self.file_path.clone();
        self.file_path = Some(target_path.to_path_buf());
        // Emit PathChanged only when the path identity actually changed (Save As),
        // so workbench observers like sidebar active-file sync refresh immediately.
        if previous_path.as_deref() != Some(target_path) {
            self.queue_pane_event(PaneItemEvent::PathChanged {
                item_id: self.item_id,
                file_path: Some(target_path.to_path_buf()),
            });
        }
        let next_language = resolve_source_language(Some(target_path), self.format_id.as_str());
        let language_changed = next_language != self.source_language;
        if language_changed {
            self.source_language = next_language;
            self.scope_headers.clear();
            self.sticky_highlights.clear();
            self.sticky_overlay_height_px = 0.0;
            self.fold_snapshot_revision = None;
            self.fold_window = None;
            self.fold_generation = self.fold_generation.wrapping_add(1);
            if let Some(cancellation) = self.fold_cancellation.take() {
                cancellation.cancel();
            }
            let line_count = self.line_count();
            self.fold_projection.set_regions(line_count, Vec::new());
            self.highlight.invalidate();
        }
        self.last_observed_revision = revision;
        self.document_epoch = self.document_epoch.wrapping_add(1);
        if language_changed {
            self.invalidate_row_cache();
        } else {
            self.invalidate_row_cache_keep_checkpoints();
        }
        let current_revision = self.document.revision();
        let save_blocked = self.document.save_blocked_reason().is_some();
        if current_revision == saved_revision.0 && !save_blocked {
            self.document.recovery_state().clear_recovered_from_crash();
            if self.recovery_dir.is_some() && self.document.recovery_state().has_active_journal() {
                let post_save_snapshot = self.document.save_snapshot().ok().or(fallback_snapshot);
                if let Some(mut post_save_snapshot) = post_save_snapshot {
                    if post_save_snapshot
                        .identity
                        .canonical_path
                        .as_os_str()
                        .is_empty()
                    {
                        post_save_snapshot.identity.canonical_path = target_path.to_path_buf();
                    }
                    if let Err(error) = self.document.recovery_state().checkpoint_and_flush(
                        post_save_snapshot.revision,
                        post_save_snapshot,
                        None,
                        Some(Duration::from_millis(2_000)),
                    ) {
                        eprintln!(
                            "gmark-plugin-source: failed to checkpoint recovery after save: {error}"
                        );
                        self.report_recovery_warning(i18n::recovery_checkpoint_failed_message(
                            cx, &error,
                        ));
                    }
                }
            }
        } else {
            // When saving and then continuing to edit, the recovery worker must retain the old logs
            // and continue to record the current revisions. It is not possible to clear the
            // "recovered" flag, nor can the current dirty snapshot be used to advance the saved
            // baseline forward.
            self.document_epoch = self.document_epoch.wrapping_add(1);
        }
        self.last_completed_save = Some(completed_key);
        if emit_saved_event {
            cx.emit(SourceSurfaceEvent::Saved(target_path.to_path_buf()));
        }
        cx.notify();
    }

    /// Reverts the temporary pre-save format edit when snapshot acquisition or disk I/O fails.
    /// The rollback is itself an ordered recovery action so the journal never keeps the
    /// formatted-but-not-saved body after a failed save.
    fn rollback_format_before_save(&mut self, formatted_before_save: bool, cx: &mut Context<Self>) {
        if formatted_before_save && let Ok(true) = self.document.undo() {
            let selection = self.document.selection();
            self.last_observed_revision = self.document.revision();
            self.invalidate_row_cache();
            self.enqueue_recovery_action(RecoveryAction::Undo, Some(selection), cx);
        }
    }

    /// For the "Source" general save command: Disk writes are distributed to background threads. Any external conflicts or errors are reported through the event queue.
    pub(super) fn handle_save_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.prepare_save(SaveMode::Save) {
            Ok(PreparedSave::Ready {
                target_path,
                convert_to_utf8,
                ..
            }) => {
                let save_mode = if self.file_path.as_deref() != Some(target_path.as_path())
                    || !target_path.exists()
                {
                    SourceSaveMode::SaveAs
                } else {
                    SourceSaveMode::Normal
                };
                self.execute_save_with_mode_async(
                    target_path,
                    convert_to_utf8,
                    save_mode,
                    SaveNoticeOptions {
                        emit_title_changed: false,
                        emit_saved_notice: false,
                    },
                    cx,
                );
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
        self.external_conflict_reason = None;
        self.error = None;
        self.clear_merge_backup_journal_async(cx);
        self.last_observed_revision = self.document.revision();
        self.document_epoch = self.document_epoch.wrapping_add(1);
        self.fold_projection.set_real_line_count(self.line_count());
        self.fold_snapshot_revision = None;
        self.fold_window = None;
        self.fold_generation = self.fold_generation.wrapping_add(1);
        if let Some(cancellation) = self.fold_cancellation.take() {
            cancellation.cancel();
        }
        self.scope_headers.clear();
        self.sticky_highlights.clear();
        self.sticky_overlay_height_px = 0.0;
        self.scrollbars.wrapped_dirty.mark_full_remeasure();
        self.highlight.invalidate();
        self.invalidate_row_cache();
        self.prune_row_lines_except_ime(cx);
        let _ = self.ensure_row_line(0, cx);

        self.document.recovery_state().clear_recovered_from_crash();
        if self.recovery_dir.is_some()
            && self.document.recovery_state().has_active_journal()
            && let Ok(snapshot) = self.document.save_snapshot()
            && let Err(error) = self.document.recovery_state().checkpoint_and_flush(
                snapshot.revision,
                snapshot,
                None,
                Some(Duration::from_millis(2_000)),
            )
        {
            eprintln!("gmark-plugin-source: failed to checkpoint recovery on reload: {error}");
            self.report_recovery_warning(i18n::recovery_checkpoint_failed_message(cx, &error));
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
            let selection = self.document.selection();
            self.last_observed_revision = revision;
            self.scrollbars.wrapped_dirty.mark_full_remeasure();
            self.invalidate_row_cache();
            self.prune_row_lines_except_ime(cx);
            self.enqueue_recovery_snapshot(Some(selection), cx);
            self.queue_pane_event(PaneItemEvent::DirtyChanged {
                item_id: self.item_id,
                dirty,
            });
            cx.emit(SourceSurfaceEvent::ContentChanged { revision, dirty });
            cx.notify();
        }
    }
}
