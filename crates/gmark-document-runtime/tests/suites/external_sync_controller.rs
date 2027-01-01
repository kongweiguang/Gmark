// @author kongweiguang

//! Controller-layer contracts for external sync: silent reload selection mapping, single undo of the shared-baseline auto-merge, and baseline preservation.

use std::error::Error;
use std::fs;
use std::io;
use std::path::Path;

use gmark_document_core::{
    DocumentFormat, DocumentProfile, DocumentRevision, DocumentViewInstanceId, LoadingPolicy,
    SourceEdit, SourceSelection, TextEncoding, Transaction,
};
use gmark_document_runtime::{
    DocumentCommand, DocumentController, DocumentEvent, DocumentHandle, DocumentId,
    DocumentSession, DocumentStore, ExternalConflictReason, ExternalSyncResolution, FileIdentity,
    ResidentDocument, ThreeWayMergeOutcome, merge_three_way,
};
use gmark_paged_document::FileSource;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

fn test_error(message: impl Into<String>) -> Box<dyn Error + Send + Sync> {
    Box::new(io::Error::other(message.into()))
}

fn make_session(path: &Path, text: &str) -> TestResult<DocumentSession> {
    let source_identity = FileSource::open(path)
        .and_then(|source| source.identity())
        .map_err(|error| test_error(error.to_string()))?;
    let identity = FileIdentity::from(&source_identity);
    let encoding = TextEncoding::Utf8 { bom: false };
    let profile = DocumentProfile {
        len: text.len() as u64,
        format: DocumentFormat::Markdown,
        encoding: encoding.clone(),
        estimated_lines: text.bytes().filter(|byte| *byte == b'\n').count() as u64 + 1,
        estimated_structural_units: 0,
    };
    let plan = LoadingPolicy::default().resolve(&profile);
    let store = DocumentStore::Resident(Box::new(ResidentDocument::new(
        text,
        encoding,
        source_identity,
    )));
    DocumentSession::new(profile, store, plan, identity)
        .map_err(|error| test_error(error.to_string()))
}

fn session_text(controller: &DocumentController) -> TestResult<String> {
    let snapshot = controller.session().snapshot();
    let bytes = snapshot
        .read_range(0..snapshot.len())
        .map_err(|error| test_error(error.to_string()))?;
    String::from_utf8(bytes).map_err(|error| test_error(error.to_string()))
}

#[test]
fn external_reload_maps_view_selection_and_clears_conflict() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("reload.md");
    fs::write(&path, "a\nb\nc\n")?;
    let session = make_session(&path, "a\nb\nc\n")?;
    let old_identity = session.file_identity.clone();
    let handle = DocumentHandle::new(DocumentController::new(DocumentId::new(), session));
    let (_, mut subscription) = handle
        .subscribe_with_snapshot()
        .map_err(|error| test_error(error.to_string()))?;
    let view = DocumentViewInstanceId::new();
    handle
        .lock()
        .map_err(|error| test_error(error.to_string()))?
        .register_view(view);
    handle
        .lock()
        .map_err(|error| test_error(error.to_string()))?
        .set_view_selection(view, SourceSelection::from_range(4..6, false));
    handle
        .report_external_conflict(ExternalConflictReason::DiskChanged)
        .map_err(|error| test_error(error.to_string()))?;

    fs::write(&path, "NEW\na\nb\nc\n")?;
    let prepared = make_session(&path, "NEW\na\nb\nc\n")?;
    let prepared_identity = prepared.file_identity.clone();
    handle
        .install_external_reload(DocumentRevision(0), old_identity, prepared)
        .map_err(|error| test_error(error.to_string()))?;
    let controller = handle
        .lock()
        .map_err(|error| test_error(error.to_string()))?;
    assert_eq!(session_text(&controller)?, "NEW\na\nb\nc\n");
    assert_eq!(controller.session().file_identity, prepared_identity);
    assert_eq!(controller.external_conflict_reason(), None);
    let selection = controller
        .view_selection(view)
        .ok_or_else(|| test_error("view selection missing"))?;
    assert_eq!(selection.range(), 8..10);
    drop(controller);
    let events = subscription
        .poll()
        .map_err(|error| test_error(error.to_string()))?;
    assert!(events.iter().any(|event| matches!(
        event,
        DocumentEvent::ExternalSyncResolved {
            resolution: ExternalSyncResolution::Reloaded,
            ..
        }
    )));
    Ok(())
}

#[test]
fn external_auto_merge_is_single_undo_and_keeps_disk_baseline() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("merge.md");
    let baseline = "alpha\n\nbeta\n\ngamma\n\ndelta\n\nepsilon\n";
    fs::write(&path, baseline)?;
    let session = make_session(&path, baseline)?;
    let old_identity = session.file_identity.clone();
    let handle = DocumentHandle::new(DocumentController::new(DocumentId::new(), session));
    handle
        .lock()
        .map_err(|error| test_error(error.to_string()))?
        .dispatch(DocumentCommand::ApplyTransaction {
            view_id: DocumentViewInstanceId::new(),
            transaction_id: gmark_document_runtime::TransactionId(1),
            transaction: Transaction::new(
                DocumentRevision(0),
                vec![SourceEdit::new(0..5, "ALPHA")],
            ),
            selection_before: SourceSelection::default(),
            selection_after: SourceSelection::default(),
        })
        .map_err(|error| test_error(error.to_string()))?;
    let local = {
        let controller = handle
            .lock()
            .map_err(|error| test_error(error.to_string()))?;
        session_text(&controller)?
    };
    let disk_text = "alpha\n\nbeta\n\ngamma\n\ndelta\n\nEPSILON\n";
    fs::write(&path, disk_text)?;
    let disk_paged = FileSource::open(&path)
        .and_then(|source| source.identity())
        .map_err(|error| test_error(error.to_string()))?;
    let ThreeWayMergeOutcome::Merged(merged) = merge_three_way(baseline, &local, disk_text) else {
        return Err(test_error("expected safe merge"));
    };
    let disk_digest = gmark_paged_document::file_content_digest(&path)
        .map_err(|error| test_error(error.to_string()))?;
    handle
        .apply_external_auto_merge(
            DocumentRevision(1),
            old_identity,
            disk_paged.clone(),
            disk_text.to_owned(),
            disk_digest,
            merged,
        )
        .map_err(|error| test_error(error.to_string()))?;
    {
        let controller = handle
            .lock()
            .map_err(|error| test_error(error.to_string()))?;
        assert_eq!(
            session_text(&controller)?,
            "ALPHA\n\nbeta\n\ngamma\n\ndelta\n\nEPSILON\n"
        );
        assert!(controller.session().dirty);
        assert_eq!(controller.session().revision(), 2);
        assert_eq!(
            controller
                .session()
                .baseline_content()
                .map(|base| base.to_text()),
            Some(disk_text.to_owned())
        );
        assert_eq!(
            controller.session().file_identity,
            FileIdentity::from(&disk_paged)
        );
        assert_eq!(controller.external_conflict_reason(), None);
    }
    let undo_tx = handle
        .lock()
        .map_err(|error| test_error(error.to_string()))?
        .next_transaction_id();
    handle
        .lock()
        .map_err(|error| test_error(error.to_string()))?
        .dispatch(DocumentCommand::Undo {
            view_id: DocumentViewInstanceId::new(),
            transaction_id: undo_tx,
        })
        .map_err(|error| test_error(error.to_string()))?;
    let controller = handle
        .lock()
        .map_err(|error| test_error(error.to_string()))?;
    assert_eq!(session_text(&controller)?, local);
    assert!(controller.session().dirty);
    assert_eq!(
        controller
            .session()
            .baseline_content()
            .map(|base| base.to_text()),
        Some(disk_text.to_owned())
    );
    let revision = DocumentRevision(controller.session().revision());
    let identity = controller.session().file_identity.clone();
    drop(controller);
    // After undo the on-disk file identity still matches the baseline, so a watcher re-observation only syncs the identity without re-merging.
    handle
        .adopt_external_baseline_identity(revision, identity, disk_paged)
        .map_err(|error| test_error(error.to_string()))?;
    let controller = handle
        .lock()
        .map_err(|error| test_error(error.to_string()))?;
    assert_eq!(session_text(&controller)?, local);
    assert_eq!(controller.external_conflict_reason(), None);
    Ok(())
}

#[test]
fn adopt_external_baseline_identity_and_digest_updates_atomically() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("atomic_adopt.md");
    fs::write(&path, "alpha\n")?;
    let session = make_session(&path, "alpha\n")?;
    let old_identity = session.file_identity.clone();
    let old_digest = session.baseline_digest();
    let handle = DocumentHandle::new(DocumentController::new(DocumentId::new(), session));

    fs::write(&path, "alpha\r\n")?;
    let new_paged = FileSource::open(&path)
        .and_then(|source| source.identity())
        .map_err(|error| test_error(error.to_string()))?;
    let new_digest = gmark_paged_document::file_content_digest(&path)
        .map_err(|error| test_error(error.to_string()))?;

    // Stale revision must update neither identity nor digest.
    let stale_result = handle.adopt_external_baseline_identity_and_digest(
        DocumentRevision(99),
        old_identity.clone(),
        new_paged.clone(),
        Some(new_digest),
    );
    assert!(stale_result.is_err());
    {
        let controller = handle
            .lock()
            .map_err(|error| test_error(error.to_string()))?;
        assert_eq!(controller.session().file_identity, old_identity);
        assert_eq!(controller.session().baseline_digest(), old_digest);
    }

    // Matching baseline updates both identity and digest under a single lock acquisition.
    handle
        .adopt_external_baseline_identity_and_digest(
            DocumentRevision(0),
            old_identity,
            new_paged.clone(),
            Some(new_digest),
        )
        .map_err(|error| test_error(error.to_string()))?;
    let controller = handle
        .lock()
        .map_err(|error| test_error(error.to_string()))?;
    assert_eq!(
        controller.session().file_identity,
        FileIdentity::from(&new_paged)
    );
    assert_eq!(controller.session().baseline_digest(), Some(new_digest));
    Ok(())
}
