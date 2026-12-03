// @author kongweiguang

//! Background worker loop for ordered crash-recovery writes, checkpoints, and discards.

use std::path::PathBuf;
use std::sync::Weak;
use std::sync::mpsc;

use gmark_document_core::{DocumentRevision, RecoveryAction};

use super::worker::{RecoveryJob, SharedRecoveryState};
use super::{RetiredRecoveryJournal, SourceRecoveryJournal, remove_file_if_present};

pub(super) fn run_recovery_thread(
    mut journal: Option<SourceRecoveryJournal>,
    recovery_dir: Option<PathBuf>,
    source_path: Option<PathBuf>,
    receiver: mpsc::Receiver<RecoveryJob>,
    shared: Weak<SharedRecoveryState>,
) {
    let mut last_record_revision: Option<DocumentRevision> = None;
    let mut retired_queue: Vec<RetiredRecoveryJournal> = Vec::new();
    let mut last_checkpoint_error: Option<String> = None;

    while let Ok(job) = receiver.recv() {
        retired_queue.retain(|item| item.retry_cleanup().is_err());
        match job {
            RecoveryJob::Record {
                revision,
                snapshot,
                record,
            } => {
                if shared.upgrade().is_some_and(|state| state.is_discarded()) {
                    continue;
                }
                if journal.is_none()
                    && matches!(
                        record.action,
                        RecoveryAction::Transaction(_) | RecoveryAction::TypingTransaction { .. }
                    )
                    && let Some(dir) = recovery_dir.as_deref()
                {
                    match SourceRecoveryJournal::create_from_snapshot(
                        dir,
                        source_path.as_deref(),
                        &snapshot,
                    ) {
                        Ok(created) => {
                            if let Some(state) = shared.upgrade() {
                                state.set_journal_path(Some(created.path().to_path_buf()));
                            }
                            journal = Some(created);
                        }
                        Err(error) => {
                            if let Some(state) = shared.upgrade() {
                                state.set_error(format!(
                                    "failed to reinitialize recovery journal at revision {}: {error}",
                                    revision.0
                                ));
                            }
                            continue;
                        }
                    }
                }
                if let Some(active) = journal.as_mut()
                    && (active.is_paged() || last_record_revision.is_none_or(|prev| revision > prev))
                {
                    if let Err(error) = active.record_snapshot(&snapshot, &record) {
                        if let Some(state) = shared.upgrade() {
                            state.set_error(format!(
                                "recovery revision {} failed: {error}",
                                revision.0
                            ));
                        }
                    } else {
                        last_record_revision = Some(revision);
                    }
                }
            }
            RecoveryJob::Checkpoint {
                revision,
                snapshot,
                replacement,
            } => {
                last_checkpoint_error = None;
                let current_ok = last_record_revision.is_none_or(|prev| revision >= prev);
                if current_ok
                    && let Some(active) = journal.as_mut()
                {
                    let is_paged = active.is_paged();
                    if let Err(error) = active.checkpoint_snapshot(&snapshot) {
                        let (retired, marker_err) = active.retire_for_cleanup();
                        retired_queue.push(retired.clone());
                        if let Some(state) = shared.upgrade() {
                            state.push_retired(retired);
                            let detail = marker_err
                                .as_ref()
                                .map(|err| format!("{error}; suppression failed: {err}"))
                                .unwrap_or_else(|| error.to_string());
                            state.set_error(detail.clone());
                            if marker_err.is_some() {
                                last_checkpoint_error = Some(detail);
                            }
                        } else if let Some(err) = marker_err {
                            last_checkpoint_error =
                                Some(format!("{error}; suppression failed: {err}"));
                        }
                    } else if let Some(state) = shared.upgrade() {
                        state.record_checkpoint_completed();
                    }
                    if replacement.is_none() && is_paged {
                        journal = None;
                        if let Some(state) = shared.upgrade() {
                            state.set_journal_path(None);
                        }
                    }
                }
                if let Some(next_journal) = replacement {
                    if let Some(state) = shared.upgrade() {
                        state.set_journal_path(Some(next_journal.path().to_path_buf()));
                    }
                    journal = Some(next_journal);
                }
                last_record_revision = Some(revision);
            }
            RecoveryJob::Discard { ack } => {
                let mut discard_error: Option<String> = None;
                if let Some(active) = journal.take()
                    && let Err(error) = remove_file_if_present(active.path())
                {
                    let (retired, marker_err) = active.retire_for_cleanup();
                    retired_queue.push(retired.clone());
                    if let Some(state) = shared.upgrade() {
                        state.push_retired(retired);
                    }
                    if let Some(err) = marker_err {
                        discard_error = Some(format!("{error}; suppression failed: {err}"));
                    }
                }
                retired_queue.retain(|item| item.retry_cleanup().is_err());
                if let Some(state) = shared.upgrade() {
                    state.set_journal_path(None);
                    state.record_checkpoint_completed();
                    if let Some(err) = &discard_error {
                        state.set_error(err.clone());
                    }
                }
                let _ = ack.send(match discard_error {
                    None => Ok(()),
                    Some(err) => Err(err),
                });
                break;
            }
            RecoveryJob::Flush { ack } => {
                let _ = ack.send(match last_checkpoint_error.take() {
                    None => Ok(()),
                    Some(err) => Err(err),
                });
            }
        }
    }
    for retired in retired_queue {
        let _ = retired.retry_cleanup();
    }
}
