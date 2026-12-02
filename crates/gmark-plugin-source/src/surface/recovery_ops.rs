// @author kongweiguang

//! 源码表面崩溃恢复检查点与编辑日志入队辅助。

use std::ops::Range;
use std::time::Duration;

use anyhow::Result;
use gmark_document_core::{
    DocumentRevision, DocumentViewId, RecoveryAction, RecoveryRecord, SourceEdit, SourceSelection,
    Transaction,
};
use gmark_plugin_sdk::{NoticeLevel, PaneItemEvent};
use gpui::{Context, SharedString};

use crate::i18n;
use crate::recovery::RecoveryJob;

use super::SourceSurfaceView;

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

    pub(super) fn report_recovery_warning(&mut self, message: SharedString) {
        self.status_message = Some(message.clone());
        self.queue_pane_event(PaneItemEvent::Notice {
            item_id: self.item_id,
            level: NoticeLevel::Warning,
            message,
        });
    }
}
