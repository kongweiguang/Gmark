// @author kongweiguang

//! Watcher event loop and external file-change classification logic.
//!
//! Resident and paged controllers share the same classification path, and external
//! conflict-free reload probing is performed through the injected `DocumentProbePort`,
//! eliminating any reverse dependency on concrete infrastructure implementations.
//! All watcher-triggered changes only maintain document-level state and events; they no
//! longer directly request the legacy conflict modal dialog.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use futures::StreamExt as _;
use gmark_document_core::{
    DocumentBackendKind, DocumentFormat, DocumentProfile, DocumentRevision, DocumentSnapshot,
    LoadingLimits, LoadingPolicy, TextEncoding,
};
use gmark_document_runtime::{
    ControllerError, DocumentBaselineSnapshot, DocumentCommand, DocumentHandle,
    DocumentRegistryKey, ExternalConflictReason, FileIdentity, MAX_AUTO_MERGE_BYTES,
    MAX_BASELINE_DIGEST_BYTES, SaveStateNotification, ThreeWayMergeOutcome, merge_three_way,
    normalize_external_text,
};
use gmark_paged_document::{
    FileDigest, FileSource, LineIndex, OpenProbe, PagedDocumentError, prepare_utf8_source,
};

use crate::ports::{DocumentProbePort, FileWatchSignal};

use super::runtime::build_host_session;
use super::watcher::{ProbeKey, ProbeSlot, WatcherControl, WatcherEntry, WatcherRegistration};

const PROCESS_ATTEMPTS: usize = 3;

/// Background watcher thread context, avoiding passing too many scattered parameters into the event loop entry.
pub(super) struct WatcherTaskContext {
    pub(super) control: Arc<WatcherControl>,
    pub(super) path: PathBuf,
    pub(super) key: DocumentRegistryKey,
    pub(super) handle: DocumentHandle,
    pub(super) probe: Option<OpenProbe>,
    pub(super) prober: Arc<dyn DocumentProbePort>,
    pub(super) token: Arc<()>,
    pub(super) watchers: Weak<Mutex<BTreeMap<DocumentRegistryKey, WatcherEntry>>>,
    pub(super) probes: Weak<Mutex<BTreeMap<ProbeKey, Arc<ProbeSlot>>>>,
}

/// Background watcher main loop; consumes file-change signals and save-state notifications, and cleans up state after the last lease is released.
pub(super) async fn run_watcher(
    ctx: WatcherTaskContext,
    receiver: futures::channel::mpsc::UnboundedReceiver<FileWatchSignal>,
    save_receiver: futures::channel::mpsc::UnboundedReceiver<SaveStateNotification>,
) {
    let WatcherTaskContext {
        control,
        path,
        key,
        handle,
        probe,
        prober,
        token,
        watchers,
        probes,
    } = ctx;
    let mut receiver = receiver.fuse();
    let mut save_receiver = save_receiver.fuse();
    let mut save_closed = false;
    let mut pending_changed = false;
    loop {
        if watchers.upgrade().is_none() {
            clear_probe_entries(&probes, &key);
            return;
        }
        if save_closed {
            match receiver.next().await {
                Some(FileWatchSignal::Changed) => {
                    pending_changed = handle_changed_signal(
                        &control,
                        &handle,
                        &path,
                        probe.as_ref(),
                        prober.as_ref(),
                    );
                }
                Some(FileWatchSignal::Error(detail)) => {
                    pending_changed = false;
                    control
                        .pending_changed
                        .store(false, std::sync::atomic::Ordering::Release);
                    eprintln!("file watcher error for '{}': {detail}", path.display());
                    let _ =
                        handle.report_external_conflict(ExternalConflictReason::DiskUnavailable);
                }
                None => {
                    let removed = remove_watcher(&watchers, &key, &token);
                    if removed {
                        clear_probe_entries(&probes, &key);
                    }
                    return;
                }
            }
            continue;
        }

        futures::select! {
            signal = receiver.next() => match signal {
                Some(FileWatchSignal::Changed) => {
                    pending_changed = handle_changed_signal(
                        &control,
                        &handle,
                        &path,
                        probe.as_ref(),
                        prober.as_ref(),
                    );
                }
                Some(FileWatchSignal::Error(detail)) => {
                    pending_changed = false;
                    control
                        .pending_changed
                        .store(false, std::sync::atomic::Ordering::Release);
                    eprintln!("file watcher error for '{}': {detail}", path.display());
                    let _ = handle.report_external_conflict(ExternalConflictReason::DiskUnavailable);
                }
                None => {
                    let removed = remove_watcher(&watchers, &key, &token);
                    if removed {
                        clear_probe_entries(&probes, &key);
                    }
                    return;
                }
            },
            notification = save_receiver.next() => match notification {
                Some(_) if pending_changed => {
                    pending_changed = handle_changed_signal(
                        &control,
                        &handle,
                        &path,
                        probe.as_ref(),
                        prober.as_ref(),
                    );
                }
                Some(_) => {}
                None => {
                    save_closed = true;
                }
            },
        }
    }
}

fn handle_changed_signal(
    control: &WatcherControl,
    handle: &DocumentHandle,
    path: &Path,
    probe: Option<&OpenProbe>,
    prober: &dyn DocumentProbePort,
) -> bool {
    match process_external_change(handle, path, probe, prober) {
        Ok(deferred) => {
            control
                .pending_changed
                .store(deferred, std::sync::atomic::Ordering::Release);
            deferred
        }
        Err(error) => {
            control
                .pending_changed
                .store(false, std::sync::atomic::Ordering::Release);
            eprintln!(
                "failed to process external change for '{}': {error}",
                path.display()
            );
            let _ = handle.report_external_conflict(ExternalConflictReason::Error);
            false
        }
    }
}

#[derive(Clone)]
struct WatchSnapshot {
    revision: DocumentRevision,
    save_in_flight_revision: Option<DocumentRevision>,
    identity: FileIdentity,
    dirty: bool,
    backend: DocumentBackendKind,
    profile: DocumentProfile,
    loading_limits: LoadingLimits,
    baseline_trusted: bool,
    baseline: Option<DocumentBaselineSnapshot>,
    baseline_digest: Option<FileDigest>,
    metadata_dirty: bool,
    snapshot: Arc<dyn DocumentSnapshot>,
}

fn capture_watch_snapshot(handle: &DocumentHandle) -> Result<WatchSnapshot, String> {
    let controller = handle.lock().map_err(|error| error.to_string())?;
    let session = controller.session();
    Ok(WatchSnapshot {
        revision: DocumentRevision(session.revision()),
        save_in_flight_revision: controller.save_in_flight_revision(),
        identity: session.file_identity.clone(),
        dirty: session.dirty,
        backend: session.store.kind(),
        profile: session.profile.clone(),
        loading_limits: session.loading_limits,
        baseline_trusted: session.baseline_trusted(),
        baseline: session.baseline_content(),
        baseline_digest: session.baseline_digest(),
        metadata_dirty: session.metadata_dirty(),
        snapshot: session.snapshot(),
    })
}

/// Uniformly classifies external file changes: defer re-evaluation while saving, silently refresh when there are no local changes,
/// ignore timestamp-only/same-content events, resolve conflicts when both sides agree, safely three-way merge with a trusted baseline, and conservatively conflict otherwise.
pub fn process_external_change(
    handle: &DocumentHandle,
    path: &Path,
    _probe: Option<&OpenProbe>,
    prober: &dyn DocumentProbePort,
) -> Result<bool, String> {
    for _ in 0..PROCESS_ATTEMPTS {
        match process_external_change_once(handle, path, prober) {
            Ok(ProcessStep::Done(deferred)) => return Ok(deferred),
            Ok(ProcessStep::Retry) => continue,
            Err(error) => return Err(error),
        }
    }
    let _ = handle.report_external_conflict(ExternalConflictReason::Error);
    Ok(false)
}

enum ProcessStep {
    Done(bool),
    Retry,
}

/// Performs one full classification; re-verifies the disk identity before committing, and returns Retry on mismatch so the outer loop re-evaluates with fresh state,
/// preventing a stale asynchronous probe from overwriting new edits made during IO.
fn process_external_change_once(
    handle: &DocumentHandle,
    path: &Path,
    prober: &dyn DocumentProbePort,
) -> Result<ProcessStep, String> {
    let snapshot = capture_watch_snapshot(handle)?;
    if snapshot.save_in_flight_revision.is_some() {
        // Defer classification while a save is still in flight, avoiding misclassifying our own atomic rename as an external conflict.
        return Ok(ProcessStep::Done(true));
    }
    let source = match FileSource::open(path) {
        Ok(source) => source,
        Err(error) => {
            report_conflict(handle, disk_error_reason(&error))?;
            return Ok(ProcessStep::Done(false));
        }
    };
    let identity_paged = match source.identity() {
        Ok(identity) => identity,
        Err(error) => {
            report_conflict(handle, disk_error_reason(&error))?;
            return Ok(ProcessStep::Done(false));
        }
    };
    let identity = FileIdentity::from(&identity_paged);
    // When the save has produced a complete baseline digest, verify the current handle stream-wise to recognize our own save notification and protect same-identity rewrites.
    let disk_digest =
        if identity_paged.len <= MAX_BASELINE_DIGEST_BYTES || snapshot.baseline_digest.is_some() {
            match source.verified_digest() {
                Ok(digest) => Some(digest),
                Err(error) => {
                    report_conflict(handle, disk_error_reason(&error))?;
                    return Ok(ProcessStep::Done(false));
                }
            }
        } else {
            None
        };
    let baseline_matches_disk = matches!(
        (snapshot.baseline_digest, disk_digest),
        (Some(expected), Some(actual)) if expected == actual
    );

    if snapshot.backend == DocumentBackendKind::Paged {
        if snapshot.dirty {
            if baseline_matches_disk {
                // The raw disk bytes still equal the baseline: timestamp/same-bytes events only sync identity and keep dirty.
                return adopt_identity_or_retry(handle, &snapshot, path, &identity_paged, None);
            }
            let reason = if snapshot.metadata_dirty {
                ExternalConflictReason::LocalMetadataChange
            } else {
                ExternalConflictReason::UnsupportedBackend
            };
            report_conflict(handle, reason)?;
            return Ok(ProcessStep::Done(false));
        }
        if baseline_matches_disk {
            return adopt_identity_or_retry(handle, &snapshot, path, &identity_paged, None);
        }
        if matches!(snapshot.profile.encoding, TextEncoding::Utf8 { .. })
            && identity.platform_id == snapshot.identity.platform_id
            && identity_paged.len > snapshot.identity.len
        {
            return accept_clean_paged_append(
                handle,
                path,
                prober,
                source,
                &snapshot,
                &identity_paged,
                disk_digest,
            );
        }
        if identity_paged.len > MAX_BASELINE_DIGEST_BYTES
            && identity_paged.len == snapshot.identity.len
            && identity.platform_id == snapshot.identity.platform_id
        {
            // Large paged files cannot be fully digested for every timestamp event; any same-length event conservatively conflicts,
            // without silent reload, without clearing dirty, and without treating a changed backing file as unchanged.
            report_conflict(handle, ExternalConflictReason::TooLarge)?;
            return Ok(ProcessStep::Done(false));
        }
        return reload_clean_document(handle, path, &snapshot, &identity_paged, prober);
    }

    if baseline_matches_disk {
        // Raw bytes are unchanged (including timestamp-only or same-content rewrites with identical identity metadata); do not refresh the text,
        // keep local content dirty/metadata dirty, only sync the disk identity baseline and clear any old conflict state.
        return adopt_identity_or_retry(handle, &snapshot, path, &identity_paged, None);
    }

    if !snapshot.dirty && identity_paged.len <= MAX_AUTO_MERGE_BYTES as u64 {
        // A new disk generation may have changed encoding; re-probe before decoding instead of pre-reading with the old encoding.
        return reload_clean_document(handle, path, &snapshot, &identity_paged, prober);
    }

    let local_len = snapshot.snapshot.len();
    if local_len > MAX_AUTO_MERGE_BYTES as u64 || identity_paged.len > MAX_AUTO_MERGE_BYTES as u64 {
        // Large documents never undergo unbounded normalization/transcoding/full-text comparison on the watcher path; clean documents only
        // conservatively conflict on same-length events, while dirty ones keep local content with an explicit conservative reason.
        if !snapshot.dirty {
            if identity_paged.len == snapshot.identity.len
                && identity.platform_id == snapshot.identity.platform_id
            {
                report_conflict(handle, ExternalConflictReason::TooLarge)?;
                return Ok(ProcessStep::Done(false));
            }
            return reload_clean_document(handle, path, &snapshot, &identity_paged, prober);
        }
        if snapshot.metadata_dirty {
            report_conflict(handle, ExternalConflictReason::LocalMetadataChange)?;
            return Ok(ProcessStep::Done(false));
        }
        let reason = if !matches!(
            snapshot.profile.format,
            DocumentFormat::Markdown | DocumentFormat::PlainText
        ) {
            ExternalConflictReason::UnsupportedFormat
        } else if !matches!(snapshot.profile.encoding, TextEncoding::Utf8 { .. }) {
            ExternalConflictReason::UnsupportedEncoding
        } else if !snapshot.baseline_trusted || snapshot.baseline.is_none() {
            ExternalConflictReason::BaselineUnavailable
        } else {
            ExternalConflictReason::TooLarge
        };
        report_conflict(handle, reason)?;
        return Ok(ProcessStep::Done(false));
    }
    let Some(disk_digest) = disk_digest else {
        report_conflict(handle, ExternalConflictReason::TooLarge)?;
        return Ok(ProcessStep::Done(false));
    };

    // Keep the original unsliced source handle so `external_format_compatible` can detect disk BOM changes.
    let raw_source = source.clone();
    let disk_prepared = match prepare_utf8_source(source, snapshot.profile.encoding.clone()) {
        Ok(prepared) => prepared,
        Err(_) => {
            report_conflict(handle, ExternalConflictReason::DiskUnavailable)?;
            return Ok(ProcessStep::Done(false));
        }
    };
    let disk_source = disk_prepared.source().clone();
    let disk_len = disk_source.logical_len();
    let small_compare = local_len <= MAX_AUTO_MERGE_BYTES as u64
        && disk_len <= MAX_AUTO_MERGE_BYTES as u64
        && identity_paged.len <= MAX_AUTO_MERGE_BYTES as u64;
    let disk_norm = if small_compare {
        Some(read_normalized_source(&disk_source)?)
    } else {
        None
    };
    let local_norm = if small_compare {
        Some(read_normalized_snapshot(snapshot.snapshot.as_ref())?)
    } else {
        None
    };
    let content_equal = match (&disk_norm, &local_norm) {
        (Some(disk), Some(local)) => disk == local,
        _ => false,
    };
    if !disk_identity_matches(path, &identity_paged)? {
        return Ok(ProcessStep::Retry);
    }

    if !snapshot.dirty {
        // The raw disk bytes of a clean document have changed: silently reload to sync content and format/BOM.
        return reload_clean_document(handle, path, &snapshot, &identity_paged, prober);
    }

    if snapshot.metadata_dirty {
        // There are unsaved local encoding/line-ending changes; any non-equivalent raw external change keeps local dirty and conflicts,
        // and must not clear metadata modifications just because normalized text matches.
        report_conflict(handle, ExternalConflictReason::LocalMetadataChange)?;
        return Ok(ProcessStep::Done(false));
    }

    if !small_compare {
        let reason = if !matches!(
            snapshot.profile.format,
            DocumentFormat::Markdown | DocumentFormat::PlainText
        ) {
            ExternalConflictReason::UnsupportedFormat
        } else if !matches!(snapshot.profile.encoding, TextEncoding::Utf8 { .. }) {
            ExternalConflictReason::UnsupportedEncoding
        } else if !snapshot.baseline_trusted || snapshot.baseline.is_none() {
            ExternalConflictReason::BaselineUnavailable
        } else {
            ExternalConflictReason::TooLarge
        };
        report_conflict(handle, reason)?;
        return Ok(ProcessStep::Done(false));
    }

    let disk_norm = disk_norm.unwrap_or_default();
    let local_norm = local_norm.unwrap_or_default();
    if content_equal {
        let local_digest = handle
            .serialized_content_digest()
            .map_err(|error| error.to_string())?;
        if local_digest == Some(disk_digest) {
            match handle.resolve_external_identical_content(
                snapshot.revision,
                snapshot.identity.clone(),
                identity_paged.clone(),
                disk_digest,
            ) {
                Ok(()) => return Ok(ProcessStep::Done(false)),
                Err(error) if is_stale_controller_error(&error) => {
                    return Ok(ProcessStep::Retry);
                }
                Err(_) => {
                    report_conflict(handle, ExternalConflictReason::LocalMetadataChange)?;
                    return Ok(ProcessStep::Done(false));
                }
            }
        }
        // Normalized text is identical but actual encoding/BOM/line-ending bytes differ; conservatively conflict rather than fake a saved state.
        report_conflict(handle, ExternalConflictReason::LocalMetadataChange)?;
        return Ok(ProcessStep::Done(false));
    }

    let Some(baseline) = snapshot
        .baseline
        .as_ref()
        .filter(|_| snapshot.baseline_trusted)
    else {
        report_conflict(handle, ExternalConflictReason::BaselineUnavailable)?;
        return Ok(ProcessStep::Done(false));
    };
    // Format is a protected disk modification; BOM/line-ending changes must not be erased by normalized text or BOM-stripped slices.
    let raw_len = raw_source.logical_len();
    let disk_bytes = raw_source
        .read_range(0, raw_len)
        .map_err(|error| error.to_string())?;
    let disk_text = std::str::from_utf8(&disk_bytes).map_err(|error| error.to_string())?;
    {
        let controller = handle.lock().map_err(|error| error.to_string())?;
        if DocumentRevision(controller.session().revision()) != snapshot.revision {
            return Ok(ProcessStep::Retry);
        }
        if !controller.session().external_format_compatible(disk_text) {
            drop(controller);
            report_conflict(handle, ExternalConflictReason::LocalMetadataChange)?;
            return Ok(ProcessStep::Done(false));
        }
    }
    let baseline_norm = normalize_external_text(&baseline.to_text());
    if baseline_norm == disk_norm {
        // Only disk format/line-ending bytes changed while logical content is unchanged: keep local dirty and refresh the disk content digest.
        return adopt_identity_or_retry(
            handle,
            &snapshot,
            path,
            &identity_paged,
            Some(disk_digest),
        );
    }
    if !matches!(
        snapshot.profile.format,
        DocumentFormat::Markdown | DocumentFormat::PlainText
    ) {
        report_conflict(handle, ExternalConflictReason::UnsupportedFormat)?;
        return Ok(ProcessStep::Done(false));
    }
    if !matches!(snapshot.profile.encoding, TextEncoding::Utf8 { .. }) {
        report_conflict(handle, ExternalConflictReason::UnsupportedEncoding)?;
        return Ok(ProcessStep::Done(false));
    }
    if local_norm == baseline_norm {
        // Local text equals the baseline yet is dirty (e.g. recovery/metadata-only paths); do not overwrite automatically.
        report_conflict(handle, ExternalConflictReason::LocalMetadataChange)?;
        return Ok(ProcessStep::Done(false));
    }
    match merge_three_way(&baseline_norm, &local_norm, &disk_norm) {
        ThreeWayMergeOutcome::Conflict(reason) => {
            report_conflict(handle, reason)?;
            Ok(ProcessStep::Done(false))
        }
        ThreeWayMergeOutcome::Merged(merged) => {
            if !disk_identity_matches(path, &identity_paged)? {
                return Ok(ProcessStep::Retry);
            }
            match handle.apply_external_auto_merge(
                snapshot.revision,
                snapshot.identity.clone(),
                identity_paged,
                disk_norm,
                disk_digest,
                merged,
            ) {
                Ok(()) => Ok(ProcessStep::Done(false)),
                Err(error) if is_stale_controller_error(&error) => Ok(ProcessStep::Retry),
                Err(_) => {
                    report_conflict(handle, ExternalConflictReason::Error)?;
                    Ok(ProcessStep::Done(false))
                }
            }
        }
    }
}

/// Syncs the baseline identity only after the disk identity re-verification matches; if the disk logical content is equivalent but raw format bytes changed,
/// also records the new digest so the next timestamp event is not misclassified as a content change again.
fn adopt_identity_or_retry(
    handle: &DocumentHandle,
    snapshot: &WatchSnapshot,
    path: &Path,
    identity_paged: &gmark_paged_document::FileIdentity,
    new_digest: Option<FileDigest>,
) -> Result<ProcessStep, String> {
    if !disk_identity_matches(path, identity_paged)? {
        return Ok(ProcessStep::Retry);
    }
    match handle.adopt_external_baseline_identity_and_digest(
        snapshot.revision,
        snapshot.identity.clone(),
        identity_paged.clone(),
        new_digest,
    ) {
        Ok(()) => Ok(ProcessStep::Done(false)),
        Err(error) if is_stale_controller_error(&error) => Ok(ProcessStep::Retry),
        Err(_) => {
            report_conflict(handle, ExternalConflictReason::Error)?;
            Ok(ProcessStep::Done(false))
        }
    }
}

// === Clean reload & conflict helpers ===

/// Legacy large-file pure append keeps the existing incremental acceptance path; attempted only for clean UTF-8 Paged documents,
/// falling back to a fresh-session silent reload when append indexing or prefix verification fails, never overwriting any local content.
fn accept_clean_paged_append(
    handle: &DocumentHandle,
    path: &Path,
    prober: &dyn DocumentProbePort,
    source: FileSource,
    snapshot: &WatchSnapshot,
    identity_paged: &gmark_paged_document::FileIdentity,
    disk_digest: Option<FileDigest>,
) -> Result<ProcessStep, String> {
    let identity = FileIdentity::from(identity_paged);
    let index = match LineIndex::build(&source) {
        Ok(index) => index,
        Err(_) => return reload_clean_document(handle, path, snapshot, identity_paged, prober),
    };
    match handle.accept_external_append(
        snapshot.revision,
        snapshot.identity.clone(),
        source,
        index,
        identity.clone(),
    ) {
        Ok(()) => {
            let Some(new_revision) = snapshot.revision.0.checked_add(1) else {
                return Ok(ProcessStep::Done(false));
            };
            let Some(disk_digest) = disk_digest else {
                // Large-file appends do not compute a full-text digest; the baseline stays None and later same-length events conservatively conflict.
                return Ok(ProcessStep::Done(false));
            };
            match handle.record_external_baseline_digest(
                DocumentRevision(new_revision),
                identity,
                disk_digest,
            ) {
                Ok(()) => Ok(ProcessStep::Done(false)),
                Err(error) if is_stale_controller_error(&error) => Ok(ProcessStep::Retry),
                Err(_) => {
                    report_conflict(handle, ExternalConflictReason::Error)?;
                    Ok(ProcessStep::Done(false))
                }
            }
        }
        Err(error) if is_stale_controller_error(&error) => Ok(ProcessStep::Retry),
        Err(_) => reload_clean_document(handle, path, snapshot, identity_paged, prober),
    }
}

/// Silent refresh of a clean document: reuses the existing probe/build_host_session path, and double-checks disk and local versions before installation.
fn reload_clean_document(
    handle: &DocumentHandle,
    path: &Path,
    snapshot: &WatchSnapshot,
    identity_paged: &gmark_paged_document::FileIdentity,
    prober: &dyn DocumentProbePort,
) -> Result<ProcessStep, String> {
    let policy = LoadingPolicy {
        max_resident_bytes: Some(snapshot.loading_limits.max_resident_bytes),
        force_safe_source: snapshot.backend == DocumentBackendKind::Paged,
    };
    let probe = match prober.probe_with_policy(path, policy) {
        Ok(probe) => probe,
        Err(_) => {
            report_conflict(handle, ExternalConflictReason::DiskUnavailable)?;
            return Ok(ProcessStep::Done(false));
        }
    };
    let prepared_source = match FileSource::open(path) {
        Ok(source) => source,
        Err(error) => {
            report_conflict(handle, disk_error_reason(&error))?;
            return Ok(ProcessStep::Done(false));
        }
    };
    let prepared = match prepare_utf8_source(prepared_source, probe.encoding.clone()) {
        Ok(prepared) => prepared,
        Err(_) => {
            report_conflict(handle, ExternalConflictReason::DiskUnavailable)?;
            return Ok(ProcessStep::Done(false));
        }
    };
    let session = match build_host_session(probe, prepared) {
        Ok(session) => session,
        Err(_) => {
            report_conflict(handle, ExternalConflictReason::DiskUnavailable)?;
            return Ok(ProcessStep::Done(false));
        }
    };
    if session.file_identity != FileIdentity::from(identity_paged) {
        return Ok(ProcessStep::Retry);
    }
    if !disk_identity_matches(path, identity_paged)? {
        return Ok(ProcessStep::Retry);
    }
    match handle.install_external_reload(snapshot.revision, snapshot.identity.clone(), session) {
        Ok(()) => Ok(ProcessStep::Done(false)),
        Err(error) if is_stale_controller_error(&error) => Ok(ProcessStep::Retry),
        Err(_) => {
            report_conflict(handle, ExternalConflictReason::Error)?;
            Ok(ProcessStep::Done(false))
        }
    }
}

/// Only an underlying IO error clearly being NotFound is judged as external deletion; permission denials, sharing violations, etc. are all treated as temporarily unavailable.
pub(super) fn disk_error_reason(error: &PagedDocumentError) -> ExternalConflictReason {
    match error {
        PagedDocumentError::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound => {
            ExternalConflictReason::DiskDeleted
        }
        _ => ExternalConflictReason::DiskUnavailable,
    }
}

/// Uniformly reports watcher conflicts; duplicate same-class reports are deduplicated by the Controller and produce no legacy modal events.
fn report_conflict(handle: &DocumentHandle, reason: ExternalConflictReason) -> Result<(), String> {
    handle
        .report_external_conflict(reason)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Determines whether a failure is merely a stale observed baseline that can be safely retried rather than directly degraded to a conflict.
fn is_stale_controller_error(error: &ControllerError) -> bool {
    matches!(
        error,
        ControllerError::ExternalRevisionMismatch { .. }
            | ControllerError::ExternalIdentityMismatch { .. }
            | ControllerError::DocumentDirty
    )
}

/// Re-verifies the disk identity outside the lock; any read failure is treated as no longer matching and triggers a retry.
fn disk_identity_matches(
    path: &Path,
    expected: &gmark_paged_document::FileIdentity,
) -> Result<bool, String> {
    match FileSource::open(path).and_then(|source| source.identity()) {
        Ok(current) => Ok(current == *expected),
        Err(_) => Ok(false),
    }
}

/// Materializes normalized disk text only within the merge/compare budget; the caller has already enforced the small-file limit.
fn read_normalized_source(source: &FileSource) -> Result<String, String> {
    let len = source.logical_len();
    let bytes = source
        .read_range(0, len)
        .map_err(|error| error.to_string())?;
    let text =
        String::from_utf8(bytes).map_err(|_| "external file is not valid UTF-8".to_owned())?;
    Ok(normalize_external_text(&text))
}

/// Materializes the current document's normalized text only within budget; Paged or digest-less large files never go through this path.
fn read_normalized_snapshot(snapshot: &dyn DocumentSnapshot) -> Result<String, String> {
    let len = snapshot.len();
    let bytes = snapshot
        .read_range(0..len)
        .map_err(|error| error.to_string())?;
    let text = String::from_utf8(bytes).map_err(|_| "document is not valid UTF-8".to_owned())?;
    Ok(normalize_external_text(&text))
}

/// Samples the current on-disk file identity and broadcasts `ExternalConflict` to the shared controller when it drifts.
/// The legacy explicit entry keeps the original event semantics; the watcher background uniformly uses `DocumentCommand::ReportExternalConflict`.
pub fn dispatch_external_conflict(handle: &DocumentHandle, path: &Path) {
    let expected = match handle.lock() {
        Ok(controller) => controller.session().file_identity.clone(),
        Err(error) => {
            eprintln!("failed to inspect external file identity: {error}");
            return;
        }
    };
    let current = gmark_paged_document::FileSource::open(path)
        .and_then(|source| source.identity())
        .map(|identity| FileIdentity::from(&identity));
    let identity = match current {
        Ok(identity) if identity == expected => return,
        Ok(identity) => identity,
        Err(_) => expected,
    };
    let Ok(mut controller) = handle.lock() else {
        return;
    };
    let _ = controller.dispatch(DocumentCommand::ExternalConflict { identity });
}

/// Removes the entry only when the token registered in the slot matches the current watcher thread, preventing an old watcher from deleting a newer one.
pub(in super::super) fn remove_watcher(
    watchers: &Weak<Mutex<BTreeMap<DocumentRegistryKey, WatcherEntry>>>,
    key: &DocumentRegistryKey,
    token: &Arc<()>,
) -> bool {
    let Some(watchers) = watchers.upgrade() else {
        return false;
    };
    let mut entries = match watchers.lock() {
        Ok(entries) => entries,
        Err(poisoned) => poisoned.into_inner(),
    };
    if entries.get(key).is_some_and(|entry| {
        let current_token = watcher_registration_parts(&entry.registration).1;
        Arc::ptr_eq(&current_token, token)
    }) {
        entries.remove(key);
        true
    } else {
        false
    }
}

/// Extracts the watcher registration triple, keeping the internal lock encapsulation from leaking to callers.
pub(in super::super) fn watcher_registration_parts(
    registration: &WatcherRegistration,
) -> (DocumentRegistryKey, Arc<()>, Weak<WatcherControl>) {
    let state = match registration.lock() {
        Ok(state) => state,
        Err(poisoned) => poisoned.into_inner(),
    };
    (state.0.clone(), Arc::clone(&state.1), state.2.clone())
}

/// Clears all single-flight probe caches for the corresponding path key when the watcher ends or open fails.
pub(in super::super) fn clear_probe_entries(
    probes: &Weak<Mutex<BTreeMap<ProbeKey, Arc<ProbeSlot>>>>,
    key: &DocumentRegistryKey,
) {
    let Some(probes) = probes.upgrade() else {
        return;
    };
    let mut entries = match probes.lock() {
        Ok(entries) => entries,
        Err(poisoned) => poisoned.into_inner(),
    };
    entries.retain(|probe_key, _| &probe_key.key != key);
}
