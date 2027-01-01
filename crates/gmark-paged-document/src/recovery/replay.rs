// @author kongweiguang

use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};

use gmark_document_core::recovery_codec::RecordKind;

use super::frame::{FrameRead, read_frame, verify_base};
use super::housekeeping::{cap_live_paged_journals, sweep_paged_recovery_dir};
use super::records::{BaseRecord, EditRecord, PendingBatchReplace, PendingReplace};
use super::{
    MAX_RECOVERY_BATCH_EDITS, MAX_RECOVERY_CHUNKS_PER_REPLACE, PagedRecoveryBase,
    PagedRecoveryCommand, PagedRecoveryJournal, PagedRecoveryReadStatus, PagedRecoverySelection,
    RecoveredPagedDocument,
};
use crate::{FileSource, LineIndex, PagedDocumentError, PieceDocument, prepare_utf8_source};

pub fn replay_paged_recovery(
    journal_path: impl AsRef<Path>,
) -> Result<RecoveredPagedDocument, PagedDocumentError> {
    let journal_path = journal_path.as_ref();
    let (base, commands, selection, view_mode, read_status, next_transaction) =
        read_journal(journal_path)?;
    let source = FileSource::open(&base.path)?;
    verify_base(&source, &base)?;
    let prepared_source = prepare_utf8_source(source, base.encoding.clone())?;
    let index = LineIndex::build(prepared_source.source())?;
    let mut document = PieceDocument::open(prepared_source.source().clone(), index)?;
    for command in commands {
        match command {
            PagedRecoveryCommand::Replace {
                range,
                chunks,
                typing_group,
            } => match typing_group {
                Some(group_id) => document.replace_text_chunks_in_typing_group(
                    range,
                    chunks.iter().map(String::as_str),
                    group_id,
                )?,
                None => document.replace_text_chunks(range, chunks.iter().map(String::as_str))?,
            },
            PagedRecoveryCommand::ReplaceBatch { edits } => {
                document.replace_text_batch(&edits)?;
            }
            PagedRecoveryCommand::Undo => {
                if !document.undo() {
                    return Err(PagedDocumentError::Recovery(
                        "recovery undo has no matching edit".to_owned(),
                    ));
                }
            }
            PagedRecoveryCommand::Redo => {
                if !document.redo() {
                    return Err(PagedDocumentError::Recovery(
                        "recovery redo has no matching undo".to_owned(),
                    ));
                }
            }
        }
    }
    Ok(RecoveredPagedDocument {
        base,
        journal: PagedRecoveryJournal {
            path: journal_path.to_path_buf(),
            next_transaction,
        },
        prepared_source,
        document,
        selection,
        view_mode,
        read_status,
    })
}

pub fn list_paged_recovery_journals(
    recovery_dir: impl AsRef<Path>,
) -> Result<Vec<PathBuf>, PagedDocumentError> {
    let recovery_dir = recovery_dir.as_ref();
    sweep_paged_recovery_dir(recovery_dir);
    let entries = match fs::read_dir(recovery_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(PagedDocumentError::Io {
                path: recovery_dir.to_path_buf(),
                source,
            });
        }
    };
    let paths = cap_live_paged_journals(
        entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "large-journal")
                    && !recovery_journal_is_suppressed(path)
            })
            .collect::<Vec<_>>(),
    );
    Ok(paths)
}

/// A sidecar is written only after a saved journal could neither be deleted nor renamed.
/// Treat metadata failures as suppression too: replaying a possibly stale journal is unsafe.
fn recovery_journal_is_suppressed(journal_path: &Path) -> bool {
    let mut marker_path = journal_path.to_path_buf();
    marker_path.set_extension("large-journal.suppressed");
    match fs::metadata(&marker_path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
        Ok(_) => {
            // Startup cleanup must never reveal stale recovery: only delete the marker after the
            // original journal has been removed (or is already absent).
            match fs::remove_file(journal_path) {
                Ok(()) => {
                    let _ = fs::remove_file(marker_path);
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    let _ = fs::remove_file(marker_path);
                }
                Err(_) => {}
            }
            true
        }
    }
}

pub fn inspect_paged_recovery_base(
    journal_path: impl AsRef<Path>,
) -> Result<PagedRecoveryBase, PagedDocumentError> {
    let journal_path = journal_path.as_ref();
    let file = File::open(journal_path).map_err(|source| PagedDocumentError::Io {
        path: journal_path.to_path_buf(),
        source,
    })?;
    let mut reader = BufReader::new(file);
    let FrameRead::Frame(RecordKind::Base, payload) = read_frame(&mut reader)? else {
        return Err(PagedDocumentError::Recovery(
            "large recovery journal has no valid base frame".to_owned(),
        ));
    };
    let record: BaseRecord = serde_json::from_slice(&payload)
        .map_err(|error| PagedDocumentError::Recovery(error.to_string()))?;
    let source = FileSource::open(&record.path)?;
    Ok(PagedRecoveryBase {
        path: record.path,
        len: record.len,
        modified_nanos: record.modified_nanos,
        sampled_hash: record.sampled_hash,
        encoding: record.encoding.resolve(&source)?,
    })
}

pub fn paged_recovery_has_edits(
    journal_path: impl AsRef<Path>,
) -> Result<bool, PagedDocumentError> {
    let journal_path = journal_path.as_ref();
    let file = File::open(journal_path).map_err(|source| PagedDocumentError::Io {
        path: journal_path.to_path_buf(),
        source,
    })?;
    let mut reader = BufReader::new(file);
    if !matches!(
        read_frame(&mut reader)?,
        FrameRead::Frame(RecordKind::Base, _)
    ) {
        return Err(PagedDocumentError::Recovery(
            "large recovery journal has no valid base frame".to_owned(),
        ));
    }
    Ok(matches!(
        read_frame(&mut reader)?,
        FrameRead::Frame(RecordKind::Edit, _)
    ))
}

type JournalRead = (
    PagedRecoveryBase,
    Vec<PagedRecoveryCommand>,
    Option<PagedRecoverySelection>,
    String,
    PagedRecoveryReadStatus,
    u64,
);

fn read_journal(path: &Path) -> Result<JournalRead, PagedDocumentError> {
    let file = File::open(path).map_err(|source| PagedDocumentError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut reader = BufReader::new(file);
    let mut base = None;
    let mut commands = Vec::new();
    let mut pending: Option<PendingReplace> = None;
    let mut pending_batch: Option<PendingBatchReplace> = None;
    let mut selection = None;
    let mut view_mode = "source".to_owned();
    let mut status = PagedRecoveryReadStatus::Complete;
    let mut max_transaction = 0u64;
    loop {
        let (kind, payload) = match read_frame(&mut reader)? {
            FrameRead::End => break,
            FrameRead::Truncated => {
                status = PagedRecoveryReadStatus::TruncatedTail;
                break;
            }
            FrameRead::Frame(kind, payload) => (kind, payload),
        };
        match kind {
            RecordKind::Base => {
                if base.is_some()
                    || !commands.is_empty()
                    || pending.is_some()
                    || pending_batch.is_some()
                {
                    return Err(PagedDocumentError::Recovery(
                        "recovery journal contains an out-of-order base".to_owned(),
                    ));
                }
                let record: BaseRecord = serde_json::from_slice(&payload)
                    .map_err(|error| PagedDocumentError::Recovery(error.to_string()))?;
                let source = FileSource::open(&record.path)?;
                base = Some(PagedRecoveryBase {
                    path: record.path,
                    len: record.len,
                    modified_nanos: record.modified_nanos,
                    sampled_hash: record.sampled_hash,
                    encoding: record.encoding.resolve(&source)?,
                });
            }
            RecordKind::Edit => {
                if base.is_none() {
                    return Err(PagedDocumentError::Recovery(
                        "recovery edit appears before its base".to_owned(),
                    ));
                }
                let record: EditRecord = match serde_json::from_slice(&payload) {
                    Ok(record) => record,
                    Err(_) => {
                        status = PagedRecoveryReadStatus::TruncatedTail;
                        break;
                    }
                };
                if !consume_edit(
                    record,
                    &mut pending,
                    &mut pending_batch,
                    &mut commands,
                    &mut selection,
                    &mut view_mode,
                    &mut max_transaction,
                )? {
                    status = PagedRecoveryReadStatus::TruncatedTail;
                    break;
                }
            }
        }
    }
    if pending.is_some() || pending_batch.is_some() {
        status = PagedRecoveryReadStatus::TruncatedTail;
    }
    let base = base.ok_or_else(|| {
        PagedDocumentError::Recovery("recovery journal has no valid base".to_owned())
    })?;
    Ok((
        base,
        commands,
        selection,
        view_mode,
        status,
        max_transaction.wrapping_add(1).max(1),
    ))
}

fn consume_edit(
    record: EditRecord,
    pending: &mut Option<PendingReplace>,
    pending_batch: &mut Option<PendingBatchReplace>,
    commands: &mut Vec<PagedRecoveryCommand>,
    selection: &mut Option<PagedRecoverySelection>,
    view_mode: &mut String,
    max_transaction: &mut u64,
) -> Result<bool, PagedDocumentError> {
    match record {
        EditRecord::ReplaceChunk {
            transaction,
            start,
            end,
            chunk_index,
            chunk_count,
            text,
            typing_group,
            selection: next_selection,
            view_mode: next_view_mode,
        } => {
            *max_transaction = (*max_transaction).max(transaction);
            if pending_batch.is_some() {
                return Ok(false);
            }
            if chunk_count > MAX_RECOVERY_CHUNKS_PER_REPLACE {
                return Err(PagedDocumentError::Recovery(
                    "recovery replacement exceeds the chunk limit".to_owned(),
                ));
            }
            if start > end || chunk_count == 0 || chunk_index >= chunk_count {
                return Ok(false);
            }
            if chunk_index == 0 {
                if pending.is_some() {
                    return Ok(false);
                }
                let mut chunks = Vec::new();
                chunks
                    .try_reserve_exact(chunk_count as usize)
                    .map_err(|_| {
                        PagedDocumentError::Recovery(
                            "recovery replacement chunk allocation failed".to_owned(),
                        )
                    })?;
                *pending = Some(PendingReplace {
                    transaction,
                    range: start..end,
                    chunk_count,
                    chunks,
                    typing_group,
                    selection: next_selection.map(Into::into),
                    view_mode: next_view_mode,
                });
            }
            let Some(current) = pending.as_mut() else {
                return Ok(false);
            };
            if current.transaction != transaction
                || current.range != (start..end)
                || current.chunk_count != chunk_count
                || current.typing_group != typing_group
                || chunk_index as usize != current.chunks.len()
            {
                return Ok(false);
            }
            current.chunks.push(text);
            if current.chunks.len() == current.chunk_count as usize
                && let Some(completed) = pending.take()
            {
                *selection = completed.selection;
                *view_mode = completed.view_mode;
                commands.push(PagedRecoveryCommand::Replace {
                    range: completed.range,
                    chunks: completed.chunks,
                    typing_group: completed.typing_group,
                });
            }
            Ok(true)
        }
        EditRecord::BatchReplaceItem {
            transaction,
            edit_index,
            edit_count,
            chunk_index,
            chunk_count,
            start,
            end,
            text,
            selection: next_selection,
            view_mode: next_view_mode,
        } => {
            *max_transaction = (*max_transaction).max(transaction);
            if pending.is_some() {
                return Ok(false);
            }
            if edit_count > MAX_RECOVERY_BATCH_EDITS {
                return Err(PagedDocumentError::Recovery(
                    "recovery batch exceeds the edit limit".to_owned(),
                ));
            }
            if chunk_count > MAX_RECOVERY_CHUNKS_PER_REPLACE {
                return Err(PagedDocumentError::Recovery(
                    "recovery batch edit replacement exceeds the chunk limit".to_owned(),
                ));
            }
            if start > end
                || edit_count == 0
                || edit_index >= edit_count
                || chunk_count == 0
                || chunk_index >= chunk_count
            {
                return Ok(false);
            }
            if edit_index == 0 && chunk_index == 0 {
                if pending_batch.is_some() {
                    return Ok(false);
                }
                let mut edits = Vec::new();
                edits.try_reserve_exact(edit_count as usize).map_err(|_| {
                    PagedDocumentError::Recovery("recovery batch edit allocation failed".to_owned())
                })?;
                *pending_batch = Some(PendingBatchReplace {
                    transaction,
                    edit_count,
                    edits,
                    in_progress_edit: None,
                    selection: next_selection.map(Into::into),
                    view_mode: next_view_mode,
                });
            }
            let Some(current) = pending_batch.as_mut() else {
                return Ok(false);
            };
            if current.transaction != transaction
                || current.edit_count != edit_count
                || edit_index as usize != current.edits.len()
            {
                return Ok(false);
            }
            if chunk_count == 1 {
                if current.in_progress_edit.is_some() {
                    return Ok(false);
                }
                current.edits.push((start..end, std::sync::Arc::from(text)));
            } else {
                if chunk_index == 0 {
                    if current.in_progress_edit.is_some() {
                        return Ok(false);
                    }
                    let mut chunks = Vec::new();
                    chunks
                        .try_reserve_exact(chunk_count as usize)
                        .map_err(|_| {
                            PagedDocumentError::Recovery(
                                "recovery batch chunk allocation failed".to_owned(),
                            )
                        })?;
                    current.in_progress_edit = Some(super::records::PendingBatchEditChunks {
                        edit_index,
                        range: start..end,
                        chunk_count,
                        chunks,
                    });
                }
                let Some(in_progress) = current.in_progress_edit.as_mut() else {
                    return Ok(false);
                };
                if in_progress.edit_index != edit_index
                    || in_progress.range != (start..end)
                    || in_progress.chunk_count != chunk_count
                    || chunk_index as usize != in_progress.chunks.len()
                {
                    return Ok(false);
                }
                in_progress.chunks.push(text);
                if in_progress.chunks.len() == in_progress.chunk_count as usize
                    && let Some(completed_edit) = current.in_progress_edit.take()
                {
                    let total_len = completed_edit.chunks.iter().map(String::len).sum();
                    let mut combined = String::with_capacity(total_len);
                    for chunk in completed_edit.chunks {
                        combined.push_str(&chunk);
                    }
                    current
                        .edits
                        .push((completed_edit.range, std::sync::Arc::from(combined)));
                }
            }
            if current.in_progress_edit.is_none()
                && current.edits.len() == current.edit_count as usize
                && let Some(completed) = pending_batch.take()
            {
                *selection = completed.selection;
                *view_mode = completed.view_mode;
                commands.push(PagedRecoveryCommand::ReplaceBatch {
                    edits: completed.edits,
                });
            }
            Ok(true)
        }
        EditRecord::Undo {
            selection: next_selection,
            view_mode: next_view_mode,
        } => {
            if pending.is_some() || pending_batch.is_some() {
                return Ok(false);
            }
            *selection = next_selection.map(Into::into);
            *view_mode = next_view_mode;
            commands.push(PagedRecoveryCommand::Undo);
            Ok(true)
        }
        EditRecord::Redo {
            selection: next_selection,
            view_mode: next_view_mode,
        } => {
            if pending.is_some() || pending_batch.is_some() {
                return Ok(false);
            }
            *selection = next_selection.map(Into::into);
            *view_mode = next_view_mode;
            commands.push(PagedRecoveryCommand::Redo);
            Ok(true)
        }
    }
}
