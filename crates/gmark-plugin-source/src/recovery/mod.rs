// @author kongweiguang

//! Crash-recovery journal abstraction with `.retired`/`.suppressed` ghost-replay prevention.

mod worker;
mod worker_loop;

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use gmark_document_core::{RecoveryBackend as _, RecoveryRecord};
use gmark_document_runtime::{DocumentId, DocumentSaveSnapshot, ResidentRecoveryJournal};
use gmark_paged_document::{FileSource, PagedDocumentError, PagedRecoveryJournal};

pub use worker::{RecoveryJob, SharedRecoveryState};

const RECOVERY_SUPPRESSION_MARKER: &[u8] = b"gmark-recovery-suppressed-v1\n";

static RECOVERED_SESSION_GUARDS: OnceLock<Mutex<HashMap<DocumentId, Weak<AtomicBool>>>> =
    OnceLock::new();
static LIVE_RECOVERY_STATES: OnceLock<Mutex<Vec<Weak<SharedRecoveryState>>>> = OnceLock::new();

/// Registers a started recovery worker for the application exit barrier. Weak storage
/// prevents this process-wide registry from extending any document's lifetime.
pub(super) fn register_recovery_state(state: &Arc<SharedRecoveryState>) {
    let states = LIVE_RECOVERY_STATES.get_or_init(|| Mutex::new(Vec::new()));
    let Ok(mut states) = states.lock() else {
        return;
    };
    states.retain(|candidate| candidate.strong_count() > 0);
    let weak = Arc::downgrade(state);
    if !states
        .iter()
        .any(|candidate| Weak::ptr_eq(candidate, &weak))
    {
        states.push(weak);
    }
}

/// Copies live workers while holding the registry lock only for Weak validation.
fn live_recovery_states() -> Vec<Arc<SharedRecoveryState>> {
    let Some(states) = LIVE_RECOVERY_STATES.get() else {
        return Vec::new();
    };
    let Ok(mut states) = states.lock() else {
        return Vec::new();
    };
    states.retain(|candidate| candidate.strong_count() > 0);
    states.iter().filter_map(Weak::upgrade).collect()
}

/// Confirms every active recovery worker has processed its ordered queue before exit.
/// Failure leaves all workers and journals intact so the caller can abort quit and retry.
pub fn flush_recovery_workers(timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    worker::wait_for_detached_recovery_shutdowns(
        deadline.saturating_duration_since(Instant::now()),
    )?;
    worker::retry_detached_recovery_shutdowns(deadline.saturating_duration_since(Instant::now()))?;
    for state in live_recovery_states() {
        if !state.has_active_worker() {
            continue;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("timed out before recovery exit barrier".to_owned());
        }
        state.flush_and_confirm(remaining)?;
    }
    Ok(())
}

/// Flushes and then joins every active worker. Only successful queues are closed so a
/// failed command remains visible/retryable instead of being silently discarded at exit.
pub fn shutdown_recovery_workers(timeout: Duration) -> Result<(), String> {
    flush_recovery_workers(timeout)?;
    for state in live_recovery_states() {
        if state.has_active_worker() {
            state.shutdown_and_join()?;
        }
    }
    Ok(())
}

/// Registers the live crash-recovery flag for `document_id` so shell auto-save queries it
/// solely via `PaneItemHandle::shared_document_id` without downcasting concrete plugin views.
pub fn register_recovered_session_guard(document_id: DocumentId, flag: &Arc<AtomicBool>) {
    let map = RECOVERED_SESSION_GUARDS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut guard) = map.lock() {
        guard.retain(|_, weak| weak.strong_count() > 0);
        guard.insert(document_id, Arc::downgrade(flag));
    }
}

/// Returns `true` while `document_id` is an active crash-recovered session that has not yet
/// been explicitly saved, reloaded, discarded, or closed.
#[must_use]
pub fn is_recovered_session_active(document_id: DocumentId) -> bool {
    let Some(map) = RECOVERED_SESSION_GUARDS.get() else {
        return false;
    };
    let Ok(mut guard) = map.lock() else {
        return false;
    };
    match guard.get(&document_id).and_then(Weak::upgrade) {
        Some(flag) if flag.load(Ordering::Acquire) => true,
        Some(_) | None => {
            guard.remove(&document_id);
            false
        }
    }
}

/// Durable journal backend matching the installed `DocumentStore`.
pub enum SourceRecoveryJournal {
    Resident(Box<ResidentRecoveryJournal>),
    Paged(PagedRecoveryJournal),
}

impl SourceRecoveryJournal {
    /// Creates a new recovery journal from an immutable controller snapshot.
    pub fn create_from_snapshot(
        recovery_dir: &Path,
        source_path: Option<&Path>,
        snapshot: &DocumentSaveSnapshot,
    ) -> Result<Self, PagedDocumentError> {
        Self::create_from_snapshot_with_format(recovery_dir, source_path, snapshot, None)
    }

    /// Creates a new recovery journal from an immutable controller snapshot, optionally recording
    /// the canonical `format_id` so multi-format untitled/saved documents reopen in their original plugin.
    pub fn create_from_snapshot_with_format(
        recovery_dir: &Path,
        source_path: Option<&Path>,
        snapshot: &DocumentSaveSnapshot,
        format_id: Option<&str>,
    ) -> Result<Self, PagedDocumentError> {
        Self::create_from_snapshot_with_metadata(
            recovery_dir,
            source_path,
            snapshot,
            format_id,
            None,
        )
    }

    /// Create a recovery log based on a immutable snapshot, and simultaneously write the optional
    /// specifications `format_id` and `source_language` metadata. This ensures that plain text
    /// documents in multiple formats or those with manually specified syntax remain in their
    /// original format and highlighted language after recovery from a crash.
    pub fn create_from_snapshot_with_metadata(
        recovery_dir: &Path,
        source_path: Option<&Path>,
        snapshot: &DocumentSaveSnapshot,
        format_id: Option<&str>,
        source_language: Option<&str>,
    ) -> Result<Self, PagedDocumentError> {
        fs::create_dir_all(recovery_dir).map_err(|source| PagedDocumentError::Io {
            path: recovery_dir.to_path_buf(),
            source,
        })?;
        let _ = retry_retired_recovery_artifacts(recovery_dir);
        if let Some(format) = snapshot.source_format.clone() {
            let bytes = snapshot
                .read_all()
                .map_err(|error| PagedDocumentError::Recovery(error.to_string()))?;
            let text = String::from_utf8(bytes)
                .map_err(|error| PagedDocumentError::Recovery(error.to_string()))?;
            let path = source_path
                .map(Path::to_path_buf)
                .filter(|p| !p.as_os_str().is_empty());
            return ResidentRecoveryJournal::create_formatted(recovery_dir, path, text, format)
                .map(|journal| {
                    let journal = match format_id {
                        Some(id) => journal.with_format_id(id),
                        None => journal,
                    };
                    let journal = journal.with_source_language(source_language.map(str::to_owned));
                    Self::Resident(Box::new(journal))
                })
                .map_err(|error| PagedDocumentError::Recovery(error.to_string()));
        }
        let path = source_path.ok_or_else(|| {
            PagedDocumentError::Recovery("paged recovery requires a backing file path".to_owned())
        })?;
        let source = FileSource::open(path)?;
        PagedRecoveryJournal::create(recovery_dir, &source, snapshot.encoding.clone())
            .map(Self::Paged)
    }

    /// Return the format identifier of the resident recovery log record (Paginated logs or old logs return `None`).
    #[must_use]
    pub fn format_id(&self) -> Option<&str> {
        match self {
            Self::Resident(journal) => journal.format_id(),
            Self::Paged(_) => None,
        }
    }

    /// Returns the syntax language identifier of the resident recovery log record (Paginated logs or old logs return `None`).
    #[must_use]
    pub fn source_language(&self) -> Option<&str> {
        match self {
            Self::Resident(journal) => journal.source_language(),
            Self::Paged(_) => None,
        }
    }

    /// Returns `true` when backed by a Paged command journal.
    #[must_use]
    pub fn is_paged(&self) -> bool {
        matches!(self, Self::Paged(_))
    }

    /// Returns the filesystem path of the active journal file.
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::Resident(journal) => journal.path(),
            Self::Paged(journal) => journal.path(),
        }
    }

    /// Appends one detached snapshot / command record without locking the controller.
    pub fn record_snapshot(
        &mut self,
        snapshot: &DocumentSaveSnapshot,
        record: &RecoveryRecord,
    ) -> Result<(), PagedDocumentError> {
        match self {
            Self::Resident(journal) => {
                let format = snapshot.source_format.clone().ok_or_else(|| {
                    PagedDocumentError::Recovery(
                        "resident recovery snapshot missing source format".to_owned(),
                    )
                })?;
                let bytes = snapshot
                    .read_all()
                    .map_err(|error| PagedDocumentError::Recovery(error.to_string()))?;
                let source = String::from_utf8(bytes)
                    .map_err(|error| PagedDocumentError::Recovery(error.to_string()))?;
                journal
                    .record_formatted(
                        &source,
                        format,
                        record.selection.unwrap_or_default(),
                        record.view_id.as_str(),
                    )
                    .map(|_| ())
                    .map_err(|error| PagedDocumentError::Recovery(error.to_string()))
            }
            Self::Paged(journal) => journal
                .record(record)
                .map_err(|error| PagedDocumentError::Recovery(error.to_string())),
        }
    }

    /// Checkpoints and removes the active recovery journal after save or discard.
    pub fn checkpoint_snapshot(
        &mut self,
        snapshot: &DocumentSaveSnapshot,
    ) -> Result<(), PagedDocumentError> {
        match self {
            Self::Resident(journal) => {
                let format = snapshot.source_format.clone().ok_or_else(|| {
                    PagedDocumentError::Recovery(
                        "resident checkpoint snapshot missing source format".to_owned(),
                    )
                })?;
                let bytes = snapshot
                    .read_all()
                    .map_err(|error| PagedDocumentError::Recovery(error.to_string()))?;
                let source = String::from_utf8(bytes)
                    .map_err(|error| PagedDocumentError::Recovery(error.to_string()))?;
                let file_path = (!snapshot.identity.canonical_path.as_os_str().is_empty())
                    .then(|| snapshot.identity.canonical_path.clone());
                journal
                    .checkpoint_formatted(file_path, source, format)
                    .map_err(|error| PagedDocumentError::Recovery(error.to_string()))
            }
            Self::Paged(journal) => journal.checkpoint(),
        }
    }

    /// Retires an active journal out of scanner scope when direct checkpoint deletion fails.
    ///
    /// First attempts atomic rename to `*.retired`; if rename fails, writes a `*.suppressed`
    /// sidecar marker so startup recovery scanners never ghost-replay discarded or saved edits.
    #[must_use]
    pub fn retire_for_cleanup(&self) -> (RetiredRecoveryJournal, Option<PagedDocumentError>) {
        retire_journal_path(self.path())
    }
}

/// Retires any recovery journal path out of startup scanner scope when direct deletion fails.
///
/// First attempts atomic rename to `*.retired`; if rename fails (for example under a transient
/// Windows file lock), writes a `*.suppressed` sidecar so startup scanners skip and sweep it.
#[must_use]
pub fn retire_journal_path(path: &Path) -> (RetiredRecoveryJournal, Option<PagedDocumentError>) {
    let path = path.to_path_buf();
    let retired_path = retired_recovery_journal_path(&path);
    match fs::rename(&path, &retired_path) {
        Ok(()) => (
            RetiredRecoveryJournal {
                journal_path: retired_path,
                suppression_marker: None,
            },
            None,
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (
            RetiredRecoveryJournal {
                journal_path: path,
                suppression_marker: None,
            },
            None,
        ),
        Err(_) => {
            let marker = suppression_marker_path(&path);
            let cleanup = RetiredRecoveryJournal {
                journal_path: path,
                suppression_marker: Some(marker),
            };
            let marker_error = cleanup.ensure_suppression_marker().err();
            (cleanup, marker_error)
        }
    }
}

/// Cleanup-only journal artifact protected by `.retired` rename or `.suppressed` sidecar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetiredRecoveryJournal {
    pub journal_path: PathBuf,
    pub suppression_marker: Option<PathBuf>,
}

impl RetiredRecoveryJournal {
    /// Retries cleanup strictly removing the journal before its `.suppressed` marker.
    pub fn retry_cleanup(&self) -> Result<(), PagedDocumentError> {
        if self.suppression_marker.is_some() {
            self.ensure_suppression_marker()?;
        }
        remove_file_if_present(&self.journal_path)?;
        if let Some(marker) = &self.suppression_marker {
            remove_file_if_present(marker)?;
        }
        Ok(())
    }

    fn ensure_suppression_marker(&self) -> Result<(), PagedDocumentError> {
        let Some(marker) = &self.suppression_marker else {
            return Ok(());
        };
        create_suppression_marker(marker)
    }
}

/// Sweeps any leftover `.retired` journals and `.suppressed` sidecar pairs in `recovery_dir`.
pub fn retry_retired_recovery_artifacts(recovery_dir: &Path) -> Result<(), PagedDocumentError> {
    let entries = match fs::read_dir(recovery_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(PagedDocumentError::Io {
                path: recovery_dir.to_path_buf(),
                source,
            });
        }
    };
    for entry in entries {
        let entry = entry.map_err(|source| PagedDocumentError::Io {
            path: recovery_dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if name.ends_with(".journal.retired") || name.ends_with(".large-journal.retired") {
            let _ = remove_file_if_present(&path);
            continue;
        }
        if let Some(journal_path) = journal_path_for_suppression_marker(&path)
            && remove_file_if_present(&journal_path).is_ok()
        {
            let _ = remove_file_if_present(&path);
        }
    }
    Ok(())
}

/// Computes the `.retired` path for a journal file.
#[must_use]
pub fn retired_recovery_journal_path(path: &Path) -> PathBuf {
    let mut retired = path.to_path_buf();
    match path.extension() {
        Some(ext) => {
            retired.set_extension(format!("{}.retired", ext.to_string_lossy()));
        }
        None => {
            retired.set_extension("retired");
        }
    }
    retired
}

/// Computes the `.suppressed` sidecar path paired with a journal file.
#[must_use]
pub fn suppression_marker_path(journal_path: &Path) -> PathBuf {
    let mut marker = journal_path.to_path_buf();
    match journal_path.extension() {
        Some(ext) => {
            marker.set_extension(format!("{}.suppressed", ext.to_string_lossy()));
        }
        None => {
            marker.set_extension("suppressed");
        }
    }
    marker
}

fn journal_path_for_suppression_marker(marker_path: &Path) -> Option<PathBuf> {
    let file_name = marker_path.file_name()?.to_string_lossy();
    if !(file_name.ends_with(".journal.suppressed")
        || file_name.ends_with(".large-journal.suppressed"))
    {
        return None;
    }
    let journal_name = file_name.strip_suffix(".suppressed")?;
    Some(marker_path.with_file_name(journal_name))
}

fn create_suppression_marker(marker_path: &Path) -> Result<(), PagedDocumentError> {
    let mut marker = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(marker_path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return validate_suppression_marker(marker_path);
        }
        Err(source) => {
            return Err(PagedDocumentError::Io {
                path: marker_path.to_path_buf(),
                source,
            });
        }
    };
    if let Err(source) = marker
        .write_all(RECOVERY_SUPPRESSION_MARKER)
        .and_then(|()| marker.sync_all())
    {
        drop(marker);
        let _ = fs::remove_file(marker_path);
        return Err(PagedDocumentError::Io {
            path: marker_path.to_path_buf(),
            source,
        });
    }
    Ok(())
}

fn validate_suppression_marker(marker_path: &Path) -> Result<(), PagedDocumentError> {
    let mut marker = OpenOptions::new()
        .read(true)
        .open(marker_path)
        .map_err(|source| PagedDocumentError::Io {
            path: marker_path.to_path_buf(),
            source,
        })?;
    let mut contents = [0_u8; RECOVERY_SUPPRESSION_MARKER.len()];
    marker
        .read_exact(&mut contents)
        .map_err(|source| PagedDocumentError::Io {
            path: marker_path.to_path_buf(),
            source,
        })?;
    let mut trailing = [0_u8; 1];
    if marker
        .read(&mut trailing)
        .map_err(|source| PagedDocumentError::Io {
            path: marker_path.to_path_buf(),
            source,
        })?
        != 0
        || contents != RECOVERY_SUPPRESSION_MARKER
    {
        return Err(PagedDocumentError::Recovery(
            "recovery suppression marker has unexpected contents".to_owned(),
        ));
    }
    Ok(())
}

pub(super) fn remove_file_if_present(path: &Path) -> Result<(), PagedDocumentError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(PagedDocumentError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}
