// @author kongweiguang

//! placeholder

use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gmark_application::{
    BoundedFileProbePort, DocumentProbePort, DocumentService, DocumentServiceError,
    FileWatchHandle, FileWatchSignal, FileWatcherPort, ResidentMarkdownSource,
    SaveAsTargetReservation, SharedExistingOpen, process_external_change,
};
use gmark_document_core::{
    DocumentRevision, DocumentViewInstanceId, LoadingPolicy, SourceEdit, SourceSelection,
    TextEncoding, Transaction,
};
use gmark_document_runtime::{DocumentCommand, DocumentEvent, RegistryOpen};
use gmark_paged_document::OpenStrategy;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

fn test_error(message: impl Into<String>) -> Box<dyn Error + Send + Sync> {
    Box::new(io::Error::other(message.into()))
}

struct MockWatchHandle {
    _sender: UnboundedSender<FileWatchSignal>,
    drops: Arc<AtomicUsize>,
}

impl Drop for MockWatchHandle {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}

impl FileWatchHandle for MockWatchHandle {}

struct MockWatcherPort {
    started_paths: Arc<Mutex<Vec<PathBuf>>>,
    dropped_handles: Arc<AtomicUsize>,
}

impl MockWatcherPort {
    fn new() -> Self {
        Self {
            started_paths: Arc::new(Mutex::new(Vec::new())),
            dropped_handles: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl FileWatcherPort for MockWatcherPort {
    fn start_watch(
        &self,
        path: PathBuf,
    ) -> anyhow::Result<(Box<dyn FileWatchHandle>, UnboundedReceiver<FileWatchSignal>)> {
        if let Ok(mut paths) = self.started_paths.lock() {
            paths.push(path);
        }
        let (sender, receiver) = unbounded();
        Ok((
            Box::new(MockWatchHandle {
                _sender: sender,
                drops: Arc::clone(&self.dropped_handles),
            }),
            receiver,
        ))
    }
}

fn source(path: &Path, text: &str) -> ResidentMarkdownSource {
    ResidentMarkdownSource::from_text(
        text,
        path.to_path_buf(),
        TextEncoding::Utf8 { bom: false },
        LoadingPolicy::default().effective_limits(),
    )
}

#[test]
fn concurrent_open_runs_loader_once_shares_leases_and_reclaims_watcher() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("shared.md");
    std::fs::write(&path, b"# shared\n")?;

    let mock_watcher = Arc::new(MockWatcherPort::new());
    let service = Arc::new(DocumentService::with_ports(
        mock_watcher.clone(),
        Arc::new(BoundedFileProbePort),
    ));
    let loader_count = Arc::new(AtomicUsize::new(0));
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();

    let s1 = Arc::clone(&service);
    let p1 = path.clone();
    let c1 = Arc::clone(&loader_count);
    let first = thread::spawn(move || {
        s1.open_resident_file(&p1, LoadingPolicy::default(), move |normalized, _| {
            c1.fetch_add(1, Ordering::SeqCst);
            started_tx
                .send(())
                .map_err(|error| test_error(error.to_string()))?;
            release_rx
                .recv()
                .map_err(|error| test_error(error.to_string()))?;
            Ok::<_, Box<dyn Error + Send + Sync>>(source(normalized, "# shared\n"))
        })
    });

    started_rx
        .recv()
        .map_err(|error| test_error(error.to_string()))?;
    let s2 = Arc::clone(&service);
    let p2 = path.clone();
    let c2 = Arc::clone(&loader_count);
    let second = thread::spawn(move || {
        s2.open_resident_file(&p2, LoadingPolicy::default(), move |normalized, _| {
            c2.fetch_add(1, Ordering::SeqCst);
            Ok::<_, Box<dyn Error + Send + Sync>>(source(normalized, "unexpected"))
        })
    });

    release_tx
        .send(())
        .map_err(|error| test_error(error.to_string()))?;
    let first = first
        .join()
        .map_err(|_| test_error("first thread panicked"))??;
    let second = second
        .join()
        .map_err(|_| test_error("second thread panicked"))??;

    assert_eq!(loader_count.load(Ordering::SeqCst), 1);
    assert_eq!(first.open, RegistryOpen::Inserted);
    assert_eq!(second.open, RegistryOpen::Existing);
    assert_eq!(first.document_id, second.document_id);
    assert_eq!(first.lease_count(), 2);
    assert_eq!(service.watcher_count(), 1);

    drop(first);
    assert_eq!(second.lease_count(), 1);
    assert_eq!(service.watcher_count(), 1);
    drop(second);

    for _ in 0..40 {
        if service.watcher_count() == 0 && mock_watcher.dropped_handles.load(Ordering::SeqCst) == 1
        {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(20));
    }
    Err(test_error(
        "watcher handle was not reclaimed after last lease",
    ))
}

#[test]
fn save_as_reservation_blocks_occupied_target_and_rekeys_reserved_target() -> TestResult {
    let root = tempfile::tempdir()?;
    let source_path = root.path().join("source.md");
    let occupied_path = root.path().join("occupied.md");
    let fresh_path = root.path().join("fresh.md");
    std::fs::write(&source_path, b"# source\n")?;
    std::fs::write(&occupied_path, b"# occupied\n")?;
    std::fs::write(&fresh_path, b"# fresh\n")?;

    let mock_watcher = Arc::new(MockWatcherPort::new());
    let service = DocumentService::with_ports(mock_watcher.clone(), Arc::new(BoundedFileProbePort));
    let src = service.open_resident_file(&source_path, LoadingPolicy::default(), |norm, _| {
        Ok::<_, io::Error>(source(norm, "# source\n"))
    })?;
    let occ = service.open_resident_file(&occupied_path, LoadingPolicy::default(), |norm, _| {
        Ok::<_, io::Error>(source(norm, "# occupied\n"))
    })?;
    assert_eq!(service.watcher_count(), 2);

    // 1) When the target is already open, it must return "Occupied" along with a valid lease agreement to prevent overwriting conflicts.
    let SaveAsTargetReservation::Occupied(target) =
        service.reserve_save_as_target(&src.handle(), &occupied_path)?
    else {
        return Err(test_error(
            "occupied Save As target was incorrectly reserved",
        ));
    };
    assert_eq!(target.document_id, occ.document_id);
    assert_eq!(target.lease_count(), 2);
    let existing = target.into_existing_open()?;
    let SharedExistingOpen::Resident(existing) = existing else {
        return Err(test_error("expected Resident existing open"));
    };
    assert_eq!(existing.open, RegistryOpen::Existing);
    drop(existing);
    assert_eq!(occ.lease_count(), 1);

    // 2) The unoccupied target can be set as a placeholder and the migration monitor can be submitted.
    let SaveAsTargetReservation::Reserved(reservation) =
        service.reserve_save_as_target(&src.handle(), &fresh_path)?
    else {
        return Err(test_error("fresh Save As target was unexpectedly occupied"));
    };
    reservation.commit()?;
    assert_eq!(service.watcher_count(), 2);
    assert!(mock_watcher.dropped_handles.load(Ordering::SeqCst) >= 1);

    drop(src);
    drop(occ);
    Ok(())
}

#[test]
fn discard_changes_guards_shared_leases_via_lease_gate() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("shared-discard.md");
    std::fs::write(&path, b"# original\n")?;

    let service = DocumentService::new();
    let first = service.open_resident_file(&path, LoadingPolicy::default(), |norm, _| {
        Ok::<_, io::Error>(source(norm, "# original\n"))
    })?;
    let second = service.open_resident_file(&path, LoadingPolicy::default(), |norm, _| {
        Ok::<_, io::Error>(source(norm, "ignored"))
    })?;
    let handle = first.handle();

    handle
        .lock()
        .map_err(|error| test_error(error.to_string()))?
        .dispatch(DocumentCommand::ApplyTransaction {
            view_id: DocumentViewInstanceId::new(),
            transaction_id: gmark_document_runtime::TransactionId(1),
            transaction: Transaction::new(
                DocumentRevision(0),
                vec![SourceEdit::new(0..0, "edited ")],
            ),
            selection_before: SourceSelection::default(),
            selection_after: SourceSelection::default(),
        })?;

    // It is prohibited to discard only one copy of a lease contract when the total number of leases is 2. This prevents accidental deletion and modification of the brother pane.
    let blocked = service.discard_current_changes_for_owned_leases(&handle, 1);
    assert_eq!(
        blocked,
        Err(DocumentServiceError::SharedDocumentStillLeased)
    );

    // After releasing the brother lease, it is possible to atomically discard the modifications by holding all of the leases (1 == 1).
    drop(second);
    let discarded = service.discard_current_changes_for_owned_leases(&handle, 1)?;
    assert!(discarded);
    let controller = handle
        .lock()
        .map_err(|error| test_error(error.to_string()))?;
    assert!(!controller.session().dirty);
    Ok(())
}

#[test]
fn probe_waiter_timeout_abandons_stale_generation_and_allows_retry() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("slow.md");
    std::fs::write(&path, b"# slow\n")?;

    let service = Arc::new(DocumentService::new());
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();

    let s1 = Arc::clone(&service);
    let p1 = path.clone();
    let owner = thread::spawn(move || {
        s1.probe_file_with_deadline(
            &p1,
            LoadingPolicy::default(),
            Duration::from_secs(5),
            |normalized, policy| {
                started_tx
                    .send(())
                    .map_err(|error| test_error(error.to_string()))?;
                release_rx
                    .recv()
                    .map_err(|error| test_error(error.to_string()))?;
                BoundedFileProbePort
                    .probe_with_policy(normalized, policy)
                    .map_err(|error| test_error(error.to_string()))
            },
        )
    });
    started_rx
        .recv()
        .map_err(|error| test_error(error.to_string()))?;

    let started = Instant::now();
    let timed_out = service.probe_file_with_deadline(
        &path,
        LoadingPolicy::default(),
        Duration::from_millis(20),
        |_, _| Err::<gmark_paged_document::OpenProbe, _>(test_error("waiter must not load")),
    );
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(matches!(
        timed_out,
        Err(DocumentServiceError::OpenFailed(message)) if message.contains("timed out")
    ));

    let retry = service.probe_file_with_port(&path, LoadingPolicy::default())?;
    assert_eq!(retry.strategy, OpenStrategy::Resident);

    release_tx
        .send(())
        .map_err(|error| test_error(error.to_string()))?;
    owner
        .join()
        .map_err(|_| test_error("owner thread panicked"))??;
    Ok(())
}

#[test]
fn process_external_change_broadcasts_conflict_for_dirty_document() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("conflict.md");
    std::fs::write(&path, b"# v1\n")?;

    let service = DocumentService::new();
    let open = service.open_resident_file(&path, LoadingPolicy::default(), |norm, _| {
        Ok::<_, io::Error>(source(norm, "# v1\n"))
    })?;
    let handle = open.handle();
    let (_, mut events) = handle.subscribe_with_snapshot()?;

    handle
        .lock()
        .map_err(|error| test_error(error.to_string()))?
        .dispatch(DocumentCommand::ApplyTransaction {
            view_id: DocumentViewInstanceId::new(),
            transaction_id: gmark_document_runtime::TransactionId(1),
            transaction: Transaction::new(
                DocumentRevision(0),
                vec![SourceEdit::new(0..0, "dirty ")],
            ),
            selection_before: SourceSelection::default(),
            selection_after: SourceSelection::default(),
        })?;

    std::fs::write(&path, b"# external v2\n")?;
    let deferred =
        process_external_change(&handle, &path, None, &BoundedFileProbePort).map_err(test_error)?;
    assert!(!deferred);
    let events = events.poll()?;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, DocumentEvent::ExternalSyncConflict { .. }))
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, DocumentEvent::ExternalConflict { .. }))
    );
    Ok(())
}

#[test]
fn probe_file_failure_does_not_double_wrap_open_failed_prefix() -> TestResult {
    let root = tempfile::tempdir()?;
    let missing = root.path().join("missing.md");
    let service = DocumentService::new();

    let direct_err = service
        .probe_file_with_port(&missing, LoadingPolicy::default())
        .expect_err("missing file must fail probe");
    let direct_msg = direct_err.to_string();
    assert_eq!(
        direct_msg.matches("document open failed:").count(),
        1,
        "probe_file_with_port must not repeat open-failed prefix: {direct_msg}"
    );
    assert!(
        direct_msg.matches("os error").count() <= 1,
        "probe_file_with_port must not repeat os error: {direct_msg}"
    );

    let prewrapped_err = service
        .probe_file(&missing, LoadingPolicy::default(), |_, _| {
            Err::<gmark_paged_document::OpenProbe, _>(DocumentServiceError::OpenFailed(
                "custom probe failure".to_owned(),
            ))
        })
        .expect_err("prewrapped error must fail probe");
    assert_eq!(
        prewrapped_err.to_string(),
        "document open failed: custom probe failure"
    );
    Ok(())
}
