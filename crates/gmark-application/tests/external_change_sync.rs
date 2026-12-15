// @author kongweiguang

//! 外部文件变化重设计第一步的监听层回归：
//! 无本地修改静默刷新、仅时间戳忽略、两端一致解除冲突、可靠基线三方合并与一次撤销、
//! 重叠/重复行/外删/结构化保守处理、监听不弹旧式冲突弹窗。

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
    let encoding = TextEncoding::Utf8 { bom: false };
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

    // 一次撤销回到合并前本地内容；再次观察同盘文件不得立刻重合并。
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

#[test]
fn paged_dirty_identical_text_never_clears_from_mutable_source() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("large-identical.txt");
    let baseline = "alpha\nbeta\ngamma\n";
    write_disk(&path, baseline)?;
    let handle = make_paged_handle(&path, baseline, DocumentFormat::PlainText)?;
    apply_edit(&handle, 0..5, "ALPHA")?;
    write_disk(&path, "ALPHA\nbeta\ngamma\n")?;
    assert!(!process(&handle, &path)?);
    // 外部原位改写后旧 Paged 基础句柄必须拒绝读取，不能用可变源污染旧修订。
    assert!(matches!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .read_range(0..10),
        Err(PagedDocumentError::SourceChanged)
    ));
    assert!(document_dirty(&handle)?);
    assert!(matches!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        Some(
            ExternalConflictReason::UnsupportedBackend
                | ExternalConflictReason::BaselineUnavailable
        )
    ));
    Ok(())
}

#[test]
fn paged_in_place_rewrite_fails_instead_of_mixing_pages() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("large-pages.txt");
    let first = vec![b'a'; 400 * 1024];
    fs::write(&path, &first)?;
    let source = FileSource::open(&path).map_err(|e| test_error(e.to_string()))?;
    assert_eq!(
        source
            .read_range(0, 10)
            .map_err(|e| test_error(e.to_string()))?,
        vec![b'a'; 10]
    );
    let second = vec![b'b'; 400 * 1024];
    fs::write(&path, &second)?;
    assert!(matches!(
        source.read_range(0, 10),
        Err(PagedDocumentError::SourceChanged)
    ));
    assert!(matches!(
        source.read_range(300 * 1024, 300 * 1024 + 10),
        Err(PagedDocumentError::SourceChanged)
    ));

    // 同长度同 mtime 原位改写也必须被页级摘要拒绝，不返回旧页/新页混合内容。
    let path2 = dir.path().join("same-meta-pages.txt");
    fs::write(&path2, &first)?;
    let source2 = FileSource::open(&path2).map_err(|e| test_error(e.to_string()))?;
    assert_eq!(
        source2
            .read_range(0, 10)
            .map_err(|e| test_error(e.to_string()))?,
        vec![b'a'; 10]
    );
    let modified = fs::metadata(&path2)?.modified()?;
    fs::write(&path2, &second)?;
    fs::OpenOptions::new()
        .write(true)
        .open(&path2)?
        .set_modified(modified)?;
    assert!(matches!(
        source2.read_range(0, 10),
        Err(PagedDocumentError::SourceChanged)
    ));
    assert!(matches!(
        source2.read_range(300 * 1024, 300 * 1024 + 10),
        Err(PagedDocumentError::SourceChanged)
    ));
    Ok(())
}

#[test]
fn paged_timestamp_touch_keeps_dirty_without_conflict_and_updates_clean_identity() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("paged-stamp.txt");
    let baseline = "alpha\nbeta\ngamma\n";
    write_disk(&path, baseline)?;
    let clean = make_paged_handle(&path, baseline, DocumentFormat::PlainText)?;
    touch_timestamp(&path)?;
    assert!(!process(&clean, &path)?);
    assert_eq!(document_revision(&clean)?, 0);
    assert!(!document_dirty(&clean)?);

    let path2 = dir.path().join("paged-stamp-dirty.txt");
    write_disk(&path2, baseline)?;
    let dirty = make_paged_handle(&path2, baseline, DocumentFormat::PlainText)?;
    apply_edit(&dirty, 0..5, "ALPHA")?;
    touch_timestamp(&path2)?;
    assert!(!process(&dirty, &path2)?);
    assert_eq!(document_text(&dirty)?, "ALPHA\nbeta\ngamma\n");
    assert!(document_dirty(&dirty)?);
    assert_eq!(
        dirty
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        None
    );
    Ok(())
}

#[test]
fn paged_clean_append_stays_incremental_and_marks_clean() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("paged-append.txt");
    write_disk(&path, "alpha\n")?;
    let handle = make_paged_handle(&path, "alpha\n", DocumentFormat::PlainText)?;
    write_disk(&path, "alpha\nbeta\n")?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, "alpha\nbeta\n");
    assert!(!document_dirty(&handle)?);
    assert_eq!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        None
    );
    Ok(())
}

#[test]
fn paged_save_precheck_refuses_same_identity_rewrite() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("paged-save-check.txt");
    write_disk(&path, "abc\n")?;
    let handle = make_paged_handle(&path, "abc\n", DocumentFormat::PlainText)?;
    apply_edit(&handle, 0..3, "ABC")?;
    let modified = fs::metadata(&path)?.modified()?;
    write_disk(&path, "xyz\n")?;
    fs::OpenOptions::new()
        .write(true)
        .open(&path)?
        .set_modified(modified)?;
    let snapshot = handle
        .lock()
        .map_err(|e| test_error(e.to_string()))?
        .request_save_snapshot()
        .map_err(|e| test_error(e.to_string()))?
        .ok_or_else(|| test_error("missing paged save snapshot"))?;
    assert!(matches!(
        snapshot
            .save_atomic_cancellable(&path, &gmark_paged_document::SearchCancellation::default()),
        Err(PagedDocumentError::SourceChanged)
    ));
    assert_eq!(fs::read(&path)?, b"xyz\n");
    Ok(())
}

#[test]
fn dirty_same_identity_rewrite_still_merges_non_overlapping_change() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("dirty-same-id.md");
    let baseline = "alpha\n\nbeta\n";
    write_disk(&path, baseline)?;
    let handle = make_handle(&path, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle, 0..5, "ALPHA")?;
    let modified = fs::metadata(&path)?.modified()?;
    write_disk(&path, "alpha\n\nBETA\n")?;
    fs::OpenOptions::new()
        .write(true)
        .open(&path)?
        .set_modified(modified)?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, "ALPHA\n\nBETA\n");
    assert!(document_dirty(&handle)?);
    Ok(())
}

#[test]
fn local_edit_adding_lines_is_not_misclassified_as_metadata_dirty() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("insert-line-merge.md");
    let baseline = "alpha\nbeta\n";
    write_disk(&path, baseline)?;
    let handle = make_handle(&path, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle, 0..5, "ALPHA\nnew")?;
    write_disk(&path, "alpha\nbeta\nBETA\n")?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, "ALPHA\nnew\nbeta\nBETA\n");
    assert!(document_dirty(&handle)?);
    Ok(())
}

#[test]
fn normal_newline_edits_merge_identically_resolve_and_keep_metadata_clean() -> TestResult {
    let dir = tempfile::tempdir()?;
    let baseline = "alpha\nbeta\ngamma\n";

    // 本地真实新增换行 + 磁盘另一处修改：不能误判为元数据脏，应安全合并。
    let path = dir.path().join("newline-insert.md");
    write_disk(&path, baseline)?;
    let handle = make_handle(&path, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle, 0..0, "NEW\n")?;
    assert!(
        !handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .metadata_dirty()
    );
    write_disk(&path, "alpha\nbeta\nGAMMA\n")?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, "NEW\nalpha\nbeta\nGAMMA\n");
    assert!(document_dirty(&handle)?);
    assert!(
        !handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .metadata_dirty()
    );

    // 本地删除整行 + 磁盘另一处修改：同样安全合并。
    let path2 = dir.path().join("newline-delete.md");
    let delete_baseline = "alpha\nbeta\ngamma\ndelta\n";
    write_disk(&path2, delete_baseline)?;
    let handle2 = make_handle(&path2, delete_baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle2, 17..23, "")?;
    assert!(
        !handle2
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .metadata_dirty()
    );
    write_disk(&path2, "ALPHA\nbeta\ngamma\ndelta\n")?;
    assert!(!process(&handle2, &path2)?);
    assert_eq!(document_text(&handle2)?, "ALPHA\nbeta\ngamma\n");
    assert!(document_dirty(&handle2)?);

    // 两端内容一致（含本地新增换行）：自动解除冲突并回到 clean。
    let path3 = dir.path().join("newline-identical.md");
    write_disk(&path3, baseline)?;
    let handle3 = make_handle(&path3, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle3, 0..0, "NEW\n")?;
    let (_, mut subscription) = handle3
        .subscribe_with_snapshot()
        .map_err(|error| test_error(error.to_string()))?;
    write_disk(&path3, "NEW\nalpha\nbeta\ngamma\n")?;
    assert!(!process(&handle3, &path3)?);
    assert_eq!(document_text(&handle3)?, "NEW\nalpha\nbeta\ngamma\n");
    assert!(!document_dirty(&handle3)?);
    let events = poll_events(&handle3, &mut subscription)?;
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
fn crlf_newline_edit_merges_and_identical_keeps_exact_original_bytes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let baseline = "\u{feff}alpha\r\nbeta\r\ngamma\r\ndelta\r\n";
    let path = dir.path().join("crlf-newline-merge.md");
    fs::write(&path, baseline.as_bytes())?;
    let handle = make_handle(&path, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle, 0..0, "NEW\n")?;
    assert!(
        !handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .metadata_dirty()
    );
    let disk = "\u{feff}alpha\r\nbeta\r\ngamma\r\nDELTA\r\n";
    fs::write(&path, disk.as_bytes())?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, "NEW\nalpha\nbeta\ngamma\nDELTA\n");
    assert_eq!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .serialized_bytes()
            .map_err(|e| test_error(e.to_string()))?,
        "\u{feff}NEW\r\nalpha\r\nbeta\r\ngamma\r\nDELTA\r\n".as_bytes()
    );

    // 两端逻辑相同且 CRLF/BOM 完全一致时自动解除，保留精确原字节。
    let path2 = dir.path().join("crlf-newline-identical.md");
    fs::write(&path2, baseline.as_bytes())?;
    let handle2 = make_handle(&path2, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle2, 0..0, "NEW\n")?;
    let disk2 = "\u{feff}NEW\r\nalpha\r\nbeta\r\ngamma\r\ndelta\r\n";
    fs::write(&path2, disk2.as_bytes())?;
    assert!(!process(&handle2, &path2)?);
    assert!(!document_dirty(&handle2)?);
    assert_eq!(document_text(&handle2)?, "NEW\nalpha\nbeta\ngamma\ndelta\n");
    assert_eq!(
        handle2
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .serialized_bytes()
            .map_err(|e| test_error(e.to_string()))?,
        disk2.as_bytes()
    );
    Ok(())
}

#[test]
fn large_paged_open_and_timestamp_event_stay_bounded_without_false_clean() -> TestResult {
    let dir = tempfile::tempdir()?;
    let baseline = format!("alpha\n{}", "x".repeat(4 * 1024 * 1024));
    let path = dir.path().join("large-open.txt");
    write_disk(&path, &baseline)?;
    let clean = make_paged_handle(&path, &baseline, DocumentFormat::PlainText)?;
    assert!(
        clean
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .baseline_digest()
            .is_none(),
        "large open must not compute an unbounded baseline digest"
    );
    let (_, mut subscription) = clean
        .subscribe_with_snapshot()
        .map_err(|error| test_error(error.to_string()))?;
    touch_timestamp(&path)?;
    assert!(!process(&clean, &path)?);
    assert_eq!(document_revision(&clean)?, 0);
    assert!(!document_dirty(&clean)?);
    assert!(matches!(
        clean
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        Some(ExternalConflictReason::TooLarge)
    ));
    assert!(
        poll_events(&clean, &mut subscription)?
            .iter()
            .all(|event| !matches!(
                event,
                DocumentEvent::ExternalSyncResolved {
                    resolution: ExternalSyncResolution::Reloaded
                        | ExternalSyncResolution::IdenticalContent,
                    ..
                }
            ))
    );

    let path2 = dir.path().join("large-dirty.txt");
    write_disk(&path2, &baseline)?;
    let dirty = make_paged_handle(&path2, &baseline, DocumentFormat::PlainText)?;
    assert!(
        dirty
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .baseline_digest()
            .is_none()
    );
    apply_edit(&dirty, 0..5, "ALPHA")?;
    touch_timestamp(&path2)?;
    assert!(!process(&dirty, &path2)?);
    assert!(
        document_dirty(&dirty)?,
        "large dirty doc must not be falsely cleaned"
    );
    assert_eq!(document_revision(&dirty)?, 1);
    assert!(matches!(
        dirty
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        Some(ExternalConflictReason::UnsupportedBackend | ExternalConflictReason::TooLarge)
    ));
    Ok(())
}

/// 改写固定抽样以外的字节并恢复 mtime，模拟保留常规身份信息的外部原位修改。
fn rewrite_unsampled_byte(path: &Path, offset: u64) -> TestResult {
    use std::io::{Seek, SeekFrom, Write};

    let modified = fs::metadata(path)?.modified()?;
    let mut file = fs::OpenOptions::new().write(true).open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(b"Z")?;
    file.flush()?;
    file.set_modified(modified)?;
    Ok(())
}

/// 缓存页与未缓存页都必须属于同一文件代次，不能用固定抽样证明其余字节未变。
#[test]
fn paged_unsampled_rewrite_rejects_cached_and_uncached_reads() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("unsampled-read.txt");
    fs::write(&path, vec![b'a'; 5 * 1024 * 1024])?;
    let source = FileSource::open(&path)?;
    assert_eq!(source.read_range(0, 8)?, b"aaaaaaaa");
    rewrite_unsampled_byte(&path, 1024 * 1024)?;
    assert!(matches!(
        source.read_range(0, 8),
        Err(PagedDocumentError::SourceChanged)
    ));
    assert!(matches!(
        source.read_range(1024 * 1024, 1024 * 1024 + 8),
        Err(PagedDocumentError::SourceChanged)
    ));
    Ok(())
}

/// 外部写句柄仍打开时也不能返回混合代次，写入是否关闭不应决定读取安全。
#[cfg(windows)]
#[test]
fn paged_unsampled_write_with_open_writer_rejects_reads() -> TestResult {
    use std::io::{Seek, SeekFrom, Write};

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("unsampled-open-writer.txt");
    fs::write(&path, vec![b'a'; 5 * 1024 * 1024])?;
    let source = FileSource::open(&path)?;
    assert_eq!(source.read_range(0, 8)?, b"aaaaaaaa");
    let mut writer = fs::OpenOptions::new().write(true).open(&path)?;
    writer.seek(SeekFrom::Start(1024 * 1024))?;
    writer.write_all(b"Z")?;
    writer.flush()?;
    assert!(matches!(
        source.read_range(1024 * 1024, 1024 * 1024 + 8),
        Err(PagedDocumentError::SourceChanged)
    ));
    drop(writer);
    Ok(())
}

/// 整文都变为追加缓冲后，普通保存仍必须保护打开时的磁盘基线。
#[test]
fn paged_unsampled_rewrite_after_full_replacement_rejects_save() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("unsampled-full-replace.txt");
    let baseline = "a".repeat(5 * 1024 * 1024);
    fs::write(&path, &baseline)?;
    let handle = make_paged_handle(&path, &baseline, DocumentFormat::PlainText)?;
    apply_edit(&handle, 0..baseline.len() as u64, "local replacement\n")?;
    let snapshot = handle
        .lock()
        .map_err(|e| test_error(e.to_string()))?
        .request_save_snapshot()
        .map_err(|e| test_error(e.to_string()))?
        .ok_or_else(|| test_error("missing paged save snapshot"))?;
    rewrite_unsampled_byte(&path, 1024 * 1024)?;
    let disk_before = fs::read(&path)?;
    assert!(matches!(
        snapshot
            .save_atomic_cancellable(&path, &gmark_paged_document::SearchCancellation::default()),
        Err(PagedDocumentError::SourceChanged)
    ));
    assert_eq!(fs::read(&path)?, disk_before);
    Ok(())
}

/// 未变化的大文件整文替换可以正常保存，门禁不能仅按大小一律拒绝。
#[test]
fn paged_full_replacement_of_unchanged_large_file_saves() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("large-replace-clean.txt");
    let baseline = "a".repeat(5 * 1024 * 1024);
    fs::write(&path, &baseline)?;
    let handle = make_paged_handle(&path, &baseline, DocumentFormat::PlainText)?;
    apply_edit(&handle, 0..baseline.len() as u64, "local\n")?;
    let snapshot = handle
        .lock()
        .map_err(|e| test_error(e.to_string()))?
        .request_save_snapshot()
        .map_err(|e| test_error(e.to_string()))?
        .ok_or_else(|| test_error("missing save snapshot"))?;
    snapshot
        .save_atomic_cancellable(&path, &gmark_paged_document::SearchCancellation::default())?;
    assert_eq!(fs::read(&path)?, b"local\n");
    Ok(())
}

/// 已确认的同身份冲突使用冻结的磁盘摘要，允许写入所选正文并保留原始换行字节。
#[test]
fn paged_confirmed_same_identity_rewrite_can_save() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("large-confirmed.txt");
    let baseline = "a".repeat(5 * 1024 * 1024);
    fs::write(&path, &baseline)?;
    let handle = make_paged_handle(&path, &baseline, DocumentFormat::PlainText)?;
    apply_edit(&handle, 0..baseline.len() as u64, "local\n")?;
    let mut snapshot = handle
        .lock()
        .map_err(|e| test_error(e.to_string()))?
        .request_save_snapshot()
        .map_err(|e| test_error(e.to_string()))?
        .ok_or_else(|| test_error("missing save snapshot"))?;
    rewrite_unsampled_byte(&path, 1024 * 1024)?;
    snapshot.baseline_digest = Some(gmark_paged_document::file_content_digest(&path)?);
    snapshot
        .save_atomic_cancellable(&path, &gmark_paged_document::SearchCancellation::default())?;
    assert_eq!(fs::read(&path)?, b"local\n");
    Ok(())
}

/// 改写未抽样旧前缀后再追加，不能只凭增长和固定抽样把它认作纯追加。
#[test]
fn paged_append_with_unsampled_prefix_rewrite_is_rejected() -> TestResult {
    use std::io::Write;

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("large-append-rewrite.txt");
    fs::write(&path, vec![b'a'; 5 * 1024 * 1024])?;
    let source = FileSource::open(&path)?;
    let index = LineIndex::build(&source)?;
    let prepared = prepare_utf8_source(source, TextEncoding::Utf8 { bom: false })?;
    let mut document = PagedDocument::from_prepared(prepared, index)?;
    rewrite_unsampled_byte(&path, 1024 * 1024)?;
    fs::OpenOptions::new()
        .append(true)
        .open(&path)?
        .write_all(b"tail")?;
    let new_source = FileSource::open(&path)?;
    let new_index = LineIndex::build(&new_source)?;
    assert!(matches!(
        document.accept_external_append(new_source, new_index),
        Err(PagedDocumentError::SourceChanged)
    ));
    Ok(())
}

/// 纯追加有完整旧前缀凭据时仍能继续接收，不把严格代次校验变成无条件拒绝。
#[test]
fn paged_large_clean_append_is_accepted() -> TestResult {
    use std::io::Write;

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("large-clean-append.txt");
    let baseline = "a".repeat(5 * 1024 * 1024);
    fs::write(&path, &baseline)?;
    let handle = make_paged_handle(&path, &baseline, DocumentFormat::PlainText)?;
    fs::OpenOptions::new()
        .append(true)
        .open(&path)?
        .write_all(b"tail")?;
    assert!(!process(&handle, &path)?);
    assert!(!document_dirty(&handle)?);
    let controller = handle.lock().map_err(|e| test_error(e.to_string()))?;
    assert_eq!(
        controller
            .session()
            .read_range(baseline.len() as u64..baseline.len() as u64 + 4)?,
        b"tail"
    );
    Ok(())
}

#[test]
fn paged_large_same_metadata_rewrite_rejects_reads_and_save() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("large-same-meta.txt");
    let baseline = format!("HEAD\n{}", "a".repeat(4 * 1024 * 1024));
    let rewritten = format!("EVIL\n{}", "b".repeat(4 * 1024 * 1024));
    fs::write(&path, &baseline)?;
    let handle = make_paged_handle(&path, &baseline, DocumentFormat::PlainText)?;
    assert!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .baseline_digest()
            .is_none()
    );
    apply_edit(&handle, 0..4, "LOCAL")?;
    let modified = fs::metadata(&path)?.modified()?;
    fs::write(&path, &rewritten)?;
    fs::OpenOptions::new()
        .write(true)
        .open(&path)?
        .set_modified(modified)?;
    assert!(matches!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .read_range(0..10),
        Err(PagedDocumentError::SourceChanged)
    ));
    let snapshot = handle
        .lock()
        .map_err(|e| test_error(e.to_string()))?
        .request_save_snapshot()
        .map_err(|e| test_error(e.to_string()))?
        .ok_or_else(|| test_error("missing large paged save snapshot"))?;
    assert!(matches!(
        snapshot
            .save_atomic_cancellable(&path, &gmark_paged_document::SearchCancellation::default()),
        Err(PagedDocumentError::SourceChanged)
    ));
    assert_eq!(fs::read(&path)?, rewritten.as_bytes());
    Ok(())
}

#[test]
fn non_notfound_open_failure_is_unavailable_not_deleted() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("unreadable-target.md");
    write_disk(&path, "keep\n")?;
    let handle = make_handle(&path, "keep\n", DocumentFormat::Markdown)?;
    fs::remove_file(&path)?;
    fs::create_dir(&path)?;
    assert!(!process(&handle, &path)?);
    assert_eq!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        Some(ExternalConflictReason::DiskUnavailable)
    );
    Ok(())
}

#[test]
fn external_conflict_clears_on_identical_disk_and_on_reverted_baseline() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("resolve-conflict.md");
    let baseline = "alpha\nbeta\n";
    write_disk(&path, baseline)?;
    let handle = make_handle(&path, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle, 0..5, "ALPHA")?;
    write_disk(&path, "DISK\nbeta\n")?;
    assert!(!process(&handle, &path)?);
    assert!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason()
            .is_some()
    );
    write_disk(&path, "ALPHA\nbeta\n")?;
    assert!(!process(&handle, &path)?);
    assert!(!document_dirty(&handle)?);
    assert_eq!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        None
    );

    let path2 = dir.path().join("revert-conflict.md");
    write_disk(&path2, baseline)?;
    let handle2 = make_handle(&path2, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle2, 0..5, "ALPHA")?;
    write_disk(&path2, "DISK\nbeta\n")?;
    assert!(!process(&handle2, &path2)?);
    write_disk(&path2, baseline)?;
    assert!(!process(&handle2, &path2)?);
    assert!(document_dirty(&handle2)?);
    assert_eq!(
        handle2
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        None
    );
    Ok(())
}
