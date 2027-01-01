// @author kongweiguang

//! Support for restoring checkpoint and enqueueing edit logs after the source code crashes.

use std::ops::Range;
use std::time::Duration;

use anyhow::Result;
use gmark_document_core::{
    DocumentRevision, DocumentViewId, FormatId, RecoveryAction, RecoveryRecord, SourceEdit,
    SourceSelection, Transaction,
};
use gmark_plugin_sdk::{NoticeLevel, PaneItemEvent};
use gpui::{Context, SharedString};

use crate::i18n;
use crate::recovery::RecoveryJob;

use super::SourceSurfaceView;

const RECOVERY_FLUSH_TIMEOUT: Duration = Duration::from_millis(2_000);

impl SourceSurfaceView {
    /// Returns `true` if this surface was opened from crash recovery and has not yet been saved.
    #[must_use]
    pub fn is_recovered_from_crash(&self) -> bool {
        self.document.recovery_state().is_recovered_from_crash()
    }

    /// Rebind the recovery log format, optional source language, and view mode associated with the
    /// current source code surface, so that `SourcePaneItemHandle` and Structured/Typst/SVG can
    /// reuse the same entry point.
    pub fn rebind_source_recovery_format(
        &self,
        format_id: &FormatId,
        source_language: Option<&str>,
        view_mode: &str,
    ) -> Result<()> {
        let recovery = self.document.recovery_state();
        if self.recovery_dir.is_none() && !recovery.has_active_worker() {
            return Ok(());
        }
        if recovery.is_discarded() {
            anyhow::bail!("source recovery session is discarded");
        }
        let snapshot = self.document.save_snapshot()?;
        if snapshot.source_format.is_none() {
            anyhow::bail!("format rebind requires a resident document backend");
        }
        let selection = self.document.selection();
        let dirty = self.document.is_dirty();
        recovery
            .rebind_format(
                self.recovery_dir.as_deref(),
                self.file_path.as_deref(),
                format_id.as_str(),
                source_language,
                snapshot,
                selection,
                Some(selection.anchor.affinity),
                Some(selection.head.affinity),
                view_mode,
                dirty,
            )
            .map_err(|error| anyhow::anyhow!(error))
    }

    /// Starts the dedicated background recovery worker thread once if `recovery_dir` is set.
    pub(super) fn ensure_recovery_started(&mut self) {
        let Some(recovery_dir) = self.recovery_dir.as_deref() else {
            return;
        };
        if self.document.recovery_state().is_discarded() {
            return;
        }
        let Ok(snapshot) = self.document.save_snapshot() else {
            return;
        };
        if let Err(error) = self.document.recovery_state().ensure_started_with_format(
            recovery_dir,
            self.file_path.as_deref(),
            &snapshot,
            Some(self.format_id.as_str()),
        ) {
            eprintln!("gmark-plugin-source: failed to start recovery worker: {error}");
        }
    }

    /// It seals the recovery worker into `Discarded` and synchronously deletes the journal on disk.
    /// The multi-view closure will be executed per view according to the document; once the final
    /// state is reached, all other views must be idempotently successful.
    pub fn checkpoint_discarded_recovery(&mut self) -> Result<()> {
        let recovery = self.document.recovery_state();
        if recovery.is_discarded()
            || (self.recovery_dir.is_none() && !recovery.has_active_journal())
        {
            self.clear_merge_backup_journal();
            return Ok(());
        }
        self.clear_merge_backup_journal();
        recovery
            .discard_and_flush(RECOVERY_FLUSH_TIMEOUT)
            .map_err(|error| anyhow::anyhow!(error))
    }

    /// The last holder closes the dirty source and completes the immutable final snapshot
    /// (Resident), then enqueues it into Flush ACK. The paged data has been enqueued in transaction
    /// order, and snapshots cannot be disguised as commands.
    pub(super) fn enqueue_close_snapshot_and_flush(&mut self) -> Result<()> {
        let recovery = self.document.recovery_state();
        if !recovery.has_active_journal() {
            return Ok(());
        }
        let snapshot = self.document.save_snapshot()?;
        if snapshot.source_format.is_some() {
            let revision = snapshot.revision;
            let record = RecoveryRecord {
                action: RecoveryAction::Transaction(Transaction::new(revision, Vec::new())),
                selection: Some(self.document.selection()),
                view_id: DocumentViewId::source(),
            };
            recovery
                .enqueue(RecoveryJob::Record {
                    revision,
                    snapshot,
                    record,
                })
                .map_err(|error| anyhow::anyhow!(error))?;
        }
        recovery
            .request_flush_async()
            .map_err(|error| anyhow::anyhow!(error))
    }

    /// Treat non-transactional changes such as format/line end adjustments as the latest immutable
    /// snapshot and queue them together in the same recovery queue. If the undo operation returns
    /// to the "clean" state, then it will be converted from the `enqueue_recovery_action` state to
    /// a clean checkpoint.
    pub(super) fn enqueue_recovery_snapshot(
        &mut self,
        selection: Option<SourceSelection>,
        cx: &mut Context<Self>,
    ) {
        let revision = DocumentRevision(self.document.revision());
        self.enqueue_recovery_action(
            RecoveryAction::Transaction(Transaction::new(revision, Vec::new())),
            selection,
            cx,
        );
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
        let action = match self.typing_group {
            Some((group_id, _, _)) => RecoveryAction::TypingTransaction {
                transaction: tx,
                group_id,
            },
            None => RecoveryAction::Transaction(tx),
        };
        self.enqueue_recovery_action(action, selection, cx);
    }

    pub(super) fn enqueue_recovery_action(
        &mut self,
        action: RecoveryAction,
        selection: Option<SourceSelection>,
        cx: &mut Context<Self>,
    ) {
        if self.recovery_dir.is_none() || self.document.recovery_state().is_discarded() {
            return;
        }
        let Ok(snapshot) = self.document.save_snapshot() else {
            return;
        };
        // When the undo operation is performed, or when the document is emptied to return it to a clean state, the disk cleanup and log restoration will be carried out immediately. No zombie drafts will be left behind.
        if !self.document.is_dirty() {
            self.document.recovery_state().clear_recovered_from_crash();
            if self.document.recovery_state().has_active_journal() {
                let is_clean_undo = matches!(action, RecoveryAction::Undo);
                let result = if is_clean_undo {
                    self.document
                        .recovery_state()
                        .checkpoint_clean_undo_and_flush(
                            snapshot.revision,
                            snapshot,
                            Some(RECOVERY_FLUSH_TIMEOUT),
                        )
                } else {
                    self.document.recovery_state().checkpoint_and_flush(
                        snapshot.revision,
                        snapshot,
                        None,
                        Some(RECOVERY_FLUSH_TIMEOUT),
                    )
                };
                if let Err(error) = result {
                    eprintln!(
                        "gmark-plugin-source: failed to clear clean recovery journal: {error}"
                    );
                    self.report_recovery_warning(i18n::recovery_checkpoint_failed_message(
                        cx, &error,
                    ));
                }
            }
            return;
        }
        // Paged documents are initialized only after the first dirty edit occurs `.large-journal`, to avoid creating unnecessary large files due to read-only operations.
        self.ensure_recovery_started();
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

    pub(super) fn report_recovery_warning(&mut self, message: SharedString) {
        self.status_message = Some(message.clone());
        self.queue_pane_event(PaneItemEvent::Notice {
            item_id: self.item_id,
            level: NoticeLevel::Warning,
            message,
        });
    }
}
