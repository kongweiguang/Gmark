// @author kongweiguang

//! `MarkdownView` save, save-as, non-UTF-8 encoding read-only gating, external change reload, discard changes, and recovery checkpoints.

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

/// Persistence mode distinguishing plain save, save-as, and external-conflict forced overwrite of the disk.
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
                    PaneItemEvent::PathChanged { item_id, file_path },
                    window,
                    cx,
                );
            });
        });
    }

    /// Start debounced background writes after content goes dirty; immediately clean up residual `.journal` when undo/delete-all returns to clean state.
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

    /// The debounced background task only non-blockingly enqueues into the shared worker, never waiting for disk ACK on the UI thread.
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

    /// Explicitly retry failed write commands retained in the shared worker, keeping failure notifications visible.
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

    /// Immediately write the current dirty document content into the `recovery_dir` on-disk recovery journal, returning whether a new record was written.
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

    /// Explicitly convert a non-UTF-8 document to UTF-8 and lift the read-only protection gate, refreshing all mounted blocks and the unified source surface.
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

    /// Lift the non-UTF-8 encoding read-only gate while preserving the original encoding.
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

    /// Evaluate pre-save gates (untitled save-as, non-UTF-8 encoding confirmation, external disk conflicts, and clean skipping).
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

    /// Atomically persist to the target path, setting `saving` during the write to block illegal unloading and updating the recovery checkpoint.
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

    /// Atomically persist by explicit [`MarkdownSaveMode`]; `ForceOverwrite` skips stale-baseline comparison and refreshes `FileIdentity`.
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
                    // Disk identity changes are taken over by the external conflict flow: the raw English error bar is removed,
                    // keeping the localized conflict notice and recoverable modal entry without squeezing the body layout.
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

    /// Apply a shared save completion to this view: sync the path, clear external conflicts, and clean up recovery checkpoints.
    ///
    /// Host-bound disk writes and regular saves share this post-completion flow; the passed `saved_revision` must stay
    /// unchanged along the synchronous chain of `complete_save`, and late polling events may only clean recovery journals
    /// exactly matching the save revision, avoiding deletion of new journal entries written by continued input after saving.
    pub(crate) fn apply_save_completion(
        &mut self,
        target_path: &Path,
        saved_revision: DocumentRevision,
        cx: &mut Context<Self>,
    ) {
        self.finish_saved_state(target_path, saved_revision, cx);
    }

    /// Execute post-save state migration; only when the current revision still equals the save revision and no pending-recovery input exists,
    /// clean the recovery journal through the shared controller immutable snapshot, avoiding legacy whole-document materialization and late-event mis-cleaning.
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
            // New edits or pending-recovery input appeared after save completion: keep the original recovery journal and reschedule debounce;
            // the pre-save stale revision must not clean the current body, and dirty text must not masquerade as a clean baseline.
            self.schedule_recovery_persist(cx);
        }
        self.last_completed_save = Some(completed_key);
        self.bump_accessibility_revision();
        cx.emit(MarkdownViewEvent::Saved(target_path.to_path_buf()));
        cx.notify();
    }

    /// Handle `DocumentCommand::Save` routed from `Workbench`.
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

    /// Safely discard unsaved changes by expected lease count; refuse discarding on lease mismatch, preventing mistakenly clearing sibling-pane modifications.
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

    /// Block subsequent recovery writes by entering the `Discarded` terminal state, cancel debounce tasks, and synchronously delete the on-disk recovery journal.
    pub fn checkpoint_discarded_recovery(&mut self) -> Result<()> {
        self.document.ensure_no_pending_live_recovery()?;
        self.recovery_debounce_task = None;
        self.clear_merge_backup_journal();
        self.document
            .recovery_state()
            .discard_current_and_clear(self.file_path.as_deref())
    }

    /// Watcher reports an unresolved conflict: only keep editing, stop auto-save for this document, and record the category, without popping legacy modals.
    pub fn apply_external_sync_conflict(
        &mut self,
        reason: ExternalConflictReason,
        cx: &mut Context<Self>,
    ) {
        self.has_external_conflict = true;
        self.external_conflict_reason = Some(reason);
        cx.notify();
    }

    /// After the watcher completes silent refresh/merge/conflict resolution, clear conflict flags and clean stale copies when the disk accepted the body, preserving positions and recovery copies per type.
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

    /// Actively detect whether the disk file was externally modified relative to the baseline, updating the `has_external_conflict` flag.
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

    /// Reload the Markdown file from disk, rebuilding the projection tree and encoding read-only gates.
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
            // End the reloading read-only gate before installing the new tree, otherwise reused/rebuilt blocks would be marked read-only,
            // and input would be rejected even after focus is restored once the modal closes.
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

impl MarkdownView {
    /// Write the pre-auto-merge local snapshot as an independent replayable recovery journal, so the pre-merge
    /// version can still be recovered after crashes or reopening; the main recovery journal then keeps recording merged dirty content.
    pub(super) fn write_merge_backup_journal(&mut self) {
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

    /// Clean up pre-merge recovery copies no longer needed, avoiding stale recovery sessions after save/discard.
    pub(super) fn clear_merge_backup_journal(&mut self) {
        if let Some(path) = self.merge_backup_journal.take()
            && let Err(error) = std::fs::remove_file(&path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("markdown merge recovery backup cleanup failed: {error}");
        }
    }
}
