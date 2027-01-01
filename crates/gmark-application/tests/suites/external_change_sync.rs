// @author kongweiguang

//! For the first step of redesigning changes in external files, the watch layer needs to be
//! reverted: no local modifications, silent refresh, timestamp-based ignoring, consistency across
//! both ends to resolve conflicts, reliable baseline for third-party merges and one-time undo
//! operations. Overlapping/duplicate rows, deleted data, and structured conservative handling are
//! also considered. The watch mechanism should not trigger old-style conflict pop-ups.

use std::error::Error;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use gmark_application::{BoundedFileProbePort, DocumentProbePort, process_external_change};
use gmark_document_core::{
    DocumentFormat, DocumentProfile, DocumentRevision, DocumentViewInstanceId, LoadingPolicy,
    SourceAffinity, SourceEdit, SourceSelection, TextEncoding, Transaction,
};
use gmark_document_runtime::{
    DocumentCommand, DocumentController, DocumentEvent, DocumentHandle, DocumentId,
    DocumentSession, DocumentStore, ExternalConflictReason, ExternalSyncResolution, FileIdentity,
    ResidentDocument,
};
use gmark_paged_document::{
    FileSource, LineIndex, OpenProbe, PagedDocument, PagedDocumentError, prepare_utf8_source,
};

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

fn test_error(message: impl Into<String>) -> Box<dyn Error + Send + Sync> {
    Box::new(io::Error::other(message.into()))
}

fn line_count(text: &str) -> u64 {
    text.bytes().filter(|byte| *byte == b'\n').count() as u64 + 1
}

fn make_handle(path: &Path, text: &str, format: DocumentFormat) -> TestResult<DocumentHandle> {
    let source_identity = FileSource::open(path)
        .and_then(|source| source.identity())
        .map_err(|error| test_error(error.to_string()))?;
    let identity = FileIdentity::from(&source_identity);
    let encoding = TextEncoding::Utf8 {
        bom: text.starts_with('\u{feff}'),
    };
    let profile = DocumentProfile {
        len: text.len() as u64,
        format,
        encoding: encoding.clone(),
        estimated_lines: line_count(text),
        estimated_structural_units: 0,
    };
    let plan = LoadingPolicy::default().resolve(&profile);
    let store = DocumentStore::Resident(Box::new(ResidentDocument::new(
        text,
        encoding,
        source_identity,
    )));
    let session = DocumentSession::new(profile, store, plan, identity)
        .map_err(|error| test_error(error.to_string()))?;
    Ok(DocumentHandle::new(DocumentController::new(
        DocumentId::new(),
        session,
    )))
}

fn apply_edit(
    handle: &DocumentHandle,
    range: std::ops::Range<u64>,
    replacement: &str,
) -> TestResult {
    let mut controller = handle
        .lock()
        .map_err(|error| test_error(error.to_string()))?;
    let revision = DocumentRevision(controller.session().revision());
    let transaction_id = controller.next_transaction_id();
    drop(controller);
    let after_offset = range.start + replacement.len() as u64;
    handle
        .lock()
        .map_err(|error| test_error(error.to_string()))?
        .dispatch(DocumentCommand::ApplyTransaction {
            view_id: DocumentViewInstanceId::new(),
            transaction_id,
            transaction: Transaction::new(revision, vec![SourceEdit::new(range, replacement)]),
            selection_before: SourceSelection::default(),
            selection_after: SourceSelection::collapsed(after_offset, SourceAffinity::After),
        })
        .map_err(|error| test_error(error.to_string()))
}

fn make_paged_handle(
    path: &Path,
    text: &str,
    format: DocumentFormat,
) -> TestResult<DocumentHandle> {
    let source = FileSource::open(path).map_err(|error| test_error(error.to_string()))?;
    let paged_identity = source
        .identity()
        .map_err(|error| test_error(error.to_string()))?;
    let prepared = prepare_utf8_source(source, TextEncoding::Utf8 { bom: false })
        .map_err(|error| test_error(error.to_string()))?;
    let index =
        LineIndex::build(prepared.source()).map_err(|error| test_error(error.to_string()))?;
    let document = PagedDocument::from_prepared(prepared, index)
        .map_err(|error| test_error(error.to_string()))?;
    let encoding = TextEncoding::Utf8 { bom: false };
    let profile = DocumentProfile {
        len: text.len() as u64,
        format,
        encoding: encoding.clone(),
        estimated_lines: line_count(text),
        estimated_structural_units: 0,
    };
    let plan = LoadingPolicy {
        force_safe_source: true,
        ..LoadingPolicy::default()
    }
    .resolve(&profile);
    let session = DocumentSession::new(
        profile,
        DocumentStore::Paged(Box::new(document)),
        plan,
        FileIdentity::from(&paged_identity),
    )
    .map_err(|error| test_error(error.to_string()))?;
    Ok(DocumentHandle::new(DocumentController::new(
        DocumentId::new(),
        session,
    )))
}

fn document_text(handle: &DocumentHandle) -> TestResult<String> {
    let controller = handle
        .lock()
        .map_err(|error| test_error(error.to_string()))?;
    let snapshot = controller.session().snapshot();
    let bytes = snapshot
        .read_range(0..snapshot.len())
        .map_err(|error| test_error(error.to_string()))?;
    String::from_utf8(bytes).map_err(|error| test_error(error.to_string()))
}

fn document_revision(handle: &DocumentHandle) -> TestResult<u64> {
    Ok(handle
        .lock()
        .map_err(|error| test_error(error.to_string()))?
        .session()
        .revision())
}

fn document_dirty(handle: &DocumentHandle) -> TestResult<bool> {
    Ok(handle
        .lock()
        .map_err(|error| test_error(error.to_string()))?
        .session()
        .dirty)
}

fn poll_events(
    handle: &DocumentHandle,
    subscription: &mut gmark_document_runtime::DocumentEventSubscription,
) -> TestResult<Vec<DocumentEvent>> {
    let _ = handle;
    subscription
        .poll()
        .map_err(|error| test_error(error.to_string()))
}

fn has_legacy_conflict(events: &[DocumentEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event, DocumentEvent::ExternalConflict { .. }))
}

fn write_disk(path: &Path, text: &str) -> TestResult {
    fs::write(path, text).map_err(|error| test_error(error.to_string()))
}

fn touch_timestamp(path: &Path) -> TestResult {
    let file = fs::OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|error| test_error(error.to_string()))?;
    let future = SystemTime::now() + Duration::from_secs(5);
    file.set_modified(future)
        .map_err(|error| test_error(error.to_string()))
}

fn process(handle: &DocumentHandle, path: &Path) -> TestResult<bool> {
    process_external_change(handle, path, None, &BoundedFileProbePort).map_err(test_error)
}

#[test]
fn clean_external_change_reloads_silently_without_conflict_event() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("clean.md");
    write_disk(&path, "# base\n\nbody\n")?;
    let handle = make_handle(&path, "# base\n\nbody\n", DocumentFormat::Markdown)?;
    let (_, mut subscription) = handle
        .subscribe_with_snapshot()
        .map_err(|error| test_error(error.to_string()))?;

    write_disk(&path, "# base\n\nexternal body\n")?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, "# base\n\nexternal body\n");
    assert!(!document_dirty(&handle)?);
    assert_eq!(document_revision(&handle)?, 1);
    let events = poll_events(&handle, &mut subscription)?;
    assert!(
        !has_legacy_conflict(&events),
        "watcher must not pop legacy modal"
    );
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
fn timestamp_only_change_is_ignored_and_updates_baseline_identity() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("stamp.md");
    write_disk(&path, "# same\n\nbody\n")?;
    let handle = make_handle(&path, "# same\n\nbody\n", DocumentFormat::Markdown)?;
    let (before, mut subscription) = handle
        .subscribe_with_snapshot()
        .map_err(|error| test_error(error.to_string()))?;

    touch_timestamp(&path)?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_revision(&handle)?, 0);
    assert_eq!(document_text(&handle)?, "# same\n\nbody\n");
    assert!(poll_events(&handle, &mut subscription)?.is_empty());
    let after = handle
        .lock()
        .map_err(|error| test_error(error.to_string()))?
        .session()
        .file_identity
        .clone();
    assert_ne!(
        before.identity, after,
        "new timestamp identity is adopted as baseline"
    );
    let disk = FileSource::open(&path)?.identity()?;
    assert_eq!(after, FileIdentity::from(&disk));
    Ok(())
}

#[test]
fn identical_dirty_and_disk_content_resolves_conflict_without_text_change() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("same.md");
    write_disk(&path, "line one\nline two\nline three\n")?;
    let handle = make_handle(
        &path,
        "line one\nline two\nline three\n",
        DocumentFormat::Markdown,
    )?;
    apply_edit(&handle, 0..8, "LINE one")?;
    assert!(document_dirty(&handle)?);
    let (_, mut subscription) = handle
        .subscribe_with_snapshot()
        .map_err(|error| test_error(error.to_string()))?;

    write_disk(&path, "LINE one\nline two\nline three\n")?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, "LINE one\nline two\nline three\n");
    assert!(!document_dirty(&handle)?);
    let events = poll_events(&handle, &mut subscription)?;
    assert!(!has_legacy_conflict(&events));
    assert!(events.iter().any(|event| matches!(
        event,
        DocumentEvent::ExternalSyncResolved {
            resolution: ExternalSyncResolution::IdenticalContent,
            dirty: false,
            ..
        }
    )));
    Ok(())
}

#[test]
fn non_overlapping_changes_auto_merge_and_undo_does_not_remerge() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("merge.md");
    let baseline = "alpha\n\nbeta\n\ngamma\n\ndelta\n\nepsilon\n";
    write_disk(&path, baseline)?;
    let handle = make_handle(&path, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle, 0..5, "ALPHA")?;
    let local_before_merge = document_text(&handle)?;
    let (_, mut subscription) = handle
        .subscribe_with_snapshot()
        .map_err(|error| test_error(error.to_string()))?;

    write_disk(&path, "alpha\n\nbeta\n\ngamma\n\ndelta\n\nEPSILON\n")?;
    assert!(!process(&handle, &path)?);
    assert_eq!(
        document_text(&handle)?,
        "ALPHA\n\nbeta\n\ngamma\n\ndelta\n\nEPSILON\n"
    );
    assert!(document_dirty(&handle)?);
    let revision_after_merge = document_revision(&handle)?;
    let events = poll_events(&handle, &mut subscription)?;
    assert!(!has_legacy_conflict(&events));
    assert!(events.iter().any(|event| matches!(
        event,
        DocumentEvent::ExternalSyncResolved {
            resolution: ExternalSyncResolution::AutoMerged,
            dirty: true,
            ..
        }
    )));

    // Undoing can return the local content to its original state before merging. However, when observing files in the same directory again, they should not be merged immediately.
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
    assert_eq!(document_text(&handle)?, local_before_merge);
    assert!(document_dirty(&handle)?);
    assert_ne!(document_revision(&handle)?, revision_after_merge);
    touch_timestamp(&path)?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, local_before_merge);
    assert!(document_dirty(&handle)?);
    Ok(())
}

#[test]
fn overlapping_changes_stay_conflicted_without_legacy_modal_or_data_loss() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("conflict.md");
    let baseline = "one\n\ntwo\n\nthree\n";
    write_disk(&path, baseline)?;
    let handle = make_handle(&path, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle, 0..3, "LOCAL")?;
    let local = document_text(&handle)?;
    let (_, mut subscription) = handle
        .subscribe_with_snapshot()
        .map_err(|error| test_error(error.to_string()))?;

    write_disk(&path, "DISK\n\ntwo\n\nthree\n")?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, local);
    assert!(document_dirty(&handle)?);
    let events = poll_events(&handle, &mut subscription)?;
    assert!(
        !has_legacy_conflict(&events),
        "watcher conflict must be silent for later UI wiring"
    );
    assert_eq!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        Some(ExternalConflictReason::OverlappingChanges)
    );
    assert!(events.iter().any(|event| matches!(
        event,
        DocumentEvent::ExternalSyncConflict {
            reason: ExternalConflictReason::OverlappingChanges,
            ..
        }
    )));
    Ok(())
}

#[test]
fn duplicate_line_ambiguity_is_conservative() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("dup.md");
    let baseline = "same\nsame\nsame\n";
    write_disk(&path, baseline)?;
    let handle = make_handle(&path, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle, 0..4, "LOCAL")?;
    let local = document_text(&handle)?;
    write_disk(&path, "same\nsame\nDISK\n")?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, local);
    assert!(document_dirty(&handle)?);
    assert_eq!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        Some(ExternalConflictReason::AmbiguousChanges)
    );
    Ok(())
}

#[test]
fn external_delete_preserves_clean_and_dirty_content() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("deleted.md");
    write_disk(&path, "keep me\nsecond\n")?;
    let clean = make_handle(&path, "keep me\nsecond\n", DocumentFormat::Markdown)?;
    fs::remove_file(&path)?;
    assert!(!process(&clean, &path)?);
    assert_eq!(document_text(&clean)?, "keep me\nsecond\n");
    assert_eq!(
        clean
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        Some(ExternalConflictReason::DiskDeleted)
    );

    write_disk(&path, "keep me\nsecond\n")?;
    let dirty = make_handle(&path, "keep me\nsecond\n", DocumentFormat::Markdown)?;
    apply_edit(&dirty, 0..7, "EDIT me")?;
    let local = document_text(&dirty)?;
    fs::remove_file(&path)?;
    assert!(!process(&dirty, &path)?);
    assert_eq!(document_text(&dirty)?, local);
    assert!(document_dirty(&dirty)?);
    assert_eq!(
        dirty
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        Some(ExternalConflictReason::DiskDeleted)
    );
    Ok(())
}

#[test]
fn structured_file_dirty_change_is_not_auto_merged() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("data.json");
    let baseline = "{\n  \"a\": 1,\n  \"b\": 2\n}\n";
    write_disk(&path, baseline)?;
    let handle = make_handle(&path, baseline, DocumentFormat::Json)?;
    apply_edit(&handle, 7..8, "10")?;
    let local = document_text(&handle)?;
    write_disk(&path, "{\n  \"a\": 1,\n  \"b\": 3\n}\n")?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, local);
    assert!(document_dirty(&handle)?);
    assert_eq!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        Some(ExternalConflictReason::UnsupportedFormat)
    );
    Ok(())
}

#[test]
fn oversized_dirty_change_stays_conservative() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("big.txt");
    let mut baseline = String::with_capacity(4 * 1024 * 1024 + 64);
    for index in 0..90_000 {
        baseline.push_str(&format!("line {index}\n"));
    }
    while baseline.len() <= 4 * 1024 * 1024 {
        baseline.push_str("pad\n");
    }
    write_disk(&path, &baseline)?;
    let handle = make_handle(&path, &baseline, DocumentFormat::PlainText)?;
    apply_edit(&handle, 0..4, "LINE")?;
    let local = document_text(&handle)?;
    let mut disk = baseline.clone();
    disk.push_str("external tail\n");
    assert!(disk.len() > 4 * 1024 * 1024);
    write_disk(&path, &disk)?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, local);
    assert!(document_dirty(&handle)?);
    assert_eq!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        Some(ExternalConflictReason::TooLarge)
    );
    Ok(())
}

#[test]
fn untrusted_recovered_baseline_never_auto_merges() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("recovered.md");
    let baseline = "alpha\n\nbeta\n\ngamma\n\ndelta\n\nepsilon\n";
    write_disk(&path, baseline)?;
    let handle = make_handle(&path, baseline, DocumentFormat::Markdown)?;
    {
        let mut controller = handle.lock().map_err(|e| test_error(e.to_string()))?;
        controller.session_mut().mark_baseline_untrusted();
    }
    apply_edit(&handle, 0..5, "ALPHA")?;
    let local = document_text(&handle)?;
    write_disk(&path, "alpha\n\nbeta\n\ngamma\n\ndelta\n\nEPSILON\n")?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, local);
    assert!(document_dirty(&handle)?);
    assert_eq!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        Some(ExternalConflictReason::BaselineUnavailable)
    );
    Ok(())
}

struct MutatingProbe {
    handle: DocumentHandle,
    armed: AtomicBool,
}

impl DocumentProbePort for MutatingProbe {
    fn probe_with_policy(&self, path: &Path, policy: LoadingPolicy) -> anyhow::Result<OpenProbe> {
        if self.armed.swap(false, Ordering::SeqCst) {
            let mut controller = self
                .handle
                .lock()
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            let revision = DocumentRevision(controller.session().revision());
            let transaction_id = controller.next_transaction_id();
            controller
                .dispatch(DocumentCommand::ApplyTransaction {
                    view_id: DocumentViewInstanceId::new(),
                    transaction_id,
                    transaction: Transaction::new(revision, vec![SourceEdit::new(0..5, "LOCAL")]),
                    selection_before: SourceSelection::default(),
                    selection_after: SourceSelection::default(),
                })
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        }
        BoundedFileProbePort.probe_with_policy(path, policy)
    }
}

#[test]
fn stale_reload_probe_does_not_overwrite_edit_made_during_io() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("stale.md");
    let baseline = "alpha\n\nbeta\n\ngamma\n";
    write_disk(&path, baseline)?;
    let handle = make_handle(&path, baseline, DocumentFormat::Markdown)?;
    write_disk(&path, "DISK\n\nbeta\n\ngamma\n")?;
    let probe = MutatingProbe {
        handle: handle.clone(),
        armed: AtomicBool::new(true),
    };
    assert!(!process_external_change(&handle, &path, None, &probe)?);
    assert!(!probe.armed.load(Ordering::SeqCst));
    let text = document_text(&handle)?;
    assert!(
        text.starts_with("LOCAL"),
        "local edit must survive stale IO: {text}"
    );
    assert!(!text.contains("DISK"));
    assert!(document_dirty(&handle)?);
    assert_eq!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        Some(ExternalConflictReason::OverlappingChanges)
    );
    Ok(())
}

#[test]
fn crlf_bom_auto_merge_keeps_exact_original_bytes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("crlf-bom.md");
    let baseline = "\u{feff}alpha\r\nbeta\r\ngamma\r\ndelta\r\nepsilon\r\n";
    fs::write(&path, baseline.as_bytes())?;
    let handle = make_handle(&path, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle, 0..5, "ALPHA")?;
    let disk = "\u{feff}alpha\r\nbeta\r\ngamma\r\ndelta\r\nEPSILON\r\n";
    fs::write(&path, disk.as_bytes())?;
    assert!(!process(&handle, &path)?);
    assert_eq!(
        document_text(&handle)?,
        "ALPHA\nbeta\ngamma\ndelta\nEPSILON\n"
    );
    let controller = handle.lock().map_err(|e| test_error(e.to_string()))?;
    assert_eq!(
        controller
            .session()
            .serialized_bytes()
            .map_err(|e| test_error(e.to_string()))?,
        "\u{feff}ALPHA\r\nbeta\r\ngamma\r\ndelta\r\nEPSILON\r\n".as_bytes()
    );
    Ok(())
}

#[test]
fn same_length_same_mtime_rewrite_is_not_ignored_and_save_refuses() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("same-identity.md");
    write_disk(&path, "abc\n")?;
    let before = FileSource::open(&path)?.identity()?;
    let handle = make_handle(&path, "abc\n", DocumentFormat::Markdown)?;
    let modified = fs::metadata(&path)?.modified()?;
    write_disk(&path, "xyz\n")?;
    fs::OpenOptions::new()
        .write(true)
        .open(&path)?
        .set_modified(modified)?;
    let after = FileSource::open(&path)?.identity()?;
    assert_eq!(before, after, "test must keep identical file identity");
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, "xyz\n");

    let path2 = dir.path().join("save-check.md");
    write_disk(&path2, "abc\n")?;
    let handle2 = make_handle(&path2, "abc\n", DocumentFormat::Markdown)?;
    apply_edit(&handle2, 0..3, "ABC")?;
    let modified2 = fs::metadata(&path2)?.modified()?;
    write_disk(&path2, "xyz\n")?;
    fs::OpenOptions::new()
        .write(true)
        .open(&path2)?
        .set_modified(modified2)?;
    let snapshot = handle2
        .lock()
        .map_err(|e| test_error(e.to_string()))?
        .request_save_snapshot()
        .map_err(|e| test_error(e.to_string()))?
        .ok_or_else(|| test_error("missing save snapshot"))?;
    assert!(matches!(
        snapshot
            .save_atomic_cancellable(&path2, &gmark_paged_document::SearchCancellation::default()),
        Err(PagedDocumentError::SourceChanged)
    ));
    assert_eq!(fs::read(&path2)?, b"xyz\n");
    Ok(())
}

#[test]
fn metadata_only_dirty_survives_timestamp_touch() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("encoding-meta.md");
    write_disk(&path, "one\ntwo\n")?;
    let handle = make_handle(&path, "one\ntwo\n", DocumentFormat::Markdown)?;
    let tx = handle
        .lock()
        .map_err(|e| test_error(e.to_string()))?
        .next_transaction_id();
    handle
        .lock()
        .map_err(|e| test_error(e.to_string()))?
        .dispatch(DocumentCommand::SetEncoding {
            view_id: DocumentViewInstanceId::new(),
            transaction_id: tx,
            encoding: TextEncoding::Utf8 { bom: true },
        })
        .map_err(|e| test_error(e.to_string()))?;
    assert!(document_dirty(&handle)?);
    assert!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .metadata_dirty()
    );
    touch_timestamp(&path)?;
    assert!(!process(&handle, &path)?);
    assert!(document_dirty(&handle)?, "encoding change must stay dirty");

    let path2 = dir.path().join("ending-meta.md");
    write_disk(&path2, "one\ntwo\n")?;
    let handle2 = make_handle(&path2, "one\ntwo\n", DocumentFormat::Markdown)?;
    let tx = handle2
        .lock()
        .map_err(|e| test_error(e.to_string()))?
        .next_transaction_id();
    handle2
        .lock()
        .map_err(|e| test_error(e.to_string()))?
        .dispatch(DocumentCommand::NormalizeLineEndings {
            view_id: DocumentViewInstanceId::new(),
            transaction_id: tx,
            ending: gmark_document::LineEnding::CrLf,
            selection_before: SourceSelection::default(),
            selection_after: SourceSelection::default(),
        })
        .map_err(|e| test_error(e.to_string()))?;
    assert!(document_dirty(&handle2)?);
    assert!(
        handle2
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .metadata_dirty()
    );
    touch_timestamp(&path2)?;
    assert!(!process(&handle2, &path2)?);
    assert!(
        document_dirty(&handle2)?,
        "line-ending change must stay dirty"
    );
    Ok(())
}

#[path = "external_change_sync/external_formats.rs"]
mod external_formats;
#[path = "external_change_sync/paged.rs"]
mod paged;
