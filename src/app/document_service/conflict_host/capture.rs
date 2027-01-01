// @author kongweiguang

//! Conflict-host-internal external-conflict snapshot capture and recovery seed state (replacing the retired modal `diff_host`).
//!
//! Keeps only the capture, digest, and cleanup primitives that `ConflictDiffTabView` + `ConflictChooser` actually need;
//! no longer maintains the old modal diff's observe/merge/overwrite bridging.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gmark_document_core::{DocumentRevision, DocumentSnapshot};
use gmark_document_runtime::{
    ControllerError, DocumentHandle, DocumentId, DocumentLease, DocumentRegistryKey, FileIdentity,
};
use gmark_workbench::document_diff::{
    DEFAULT_DIFF_BUDGET, DiffCapture, DiffScenario, DiffSnapshot, MergeTarget, OversizeSummary,
    normalize_diff_text,
};

use super::simplify_verbatim_path;

/// Maximum bytes per side of diff input; beyond it only a bounded read-only digest is produced instead of reading the whole text into memory.
pub(super) const MAX_DIFF_BYTES: u64 = DEFAULT_DIFF_BUDGET.max_input_bytes_per_side as u64;
/// Read chunk size for streaming statistics of over-limit digests, keeping memory usage constant.
const SUMMARY_CHUNK_BYTES: u64 = 256 * 1024;
/// Maximum bytes of file-head sample clipped for over-limit digests.
const EXCERPT_SAMPLE_BYTES: usize = 512;
/// Maximum bytes of display text for over-limit digests (truncated at character boundaries).
const EXCERPT_MAX_BYTES: usize = 160;

/// Host conflict state: recovery-comparison seeds and registry routes of captured documents.
#[derive(Default)]
pub(in super::super) struct DiffHostState {
    recovery_seeds: Mutex<HashMap<DocumentId, PathBuf>>,
    routes: Mutex<HashMap<DocumentId, DocumentRegistryKey>>,
}

impl DiffHostState {
    /// Record the original file path corresponding to a recovery document, so it can be read on demand after mounting.
    pub(in super::super) fn record_recovery(
        &self,
        document_id: DocumentId,
        file_path: PathBuf,
    ) -> Result<(), String> {
        if file_path.as_os_str().is_empty() {
            return Ok(());
        }
        self.recovery_seeds
            .lock()
            .map_err(|_| "diff recovery state lock poisoned".to_owned())?
            .insert(document_id, file_path);
        Ok(())
    }

    /// Remember the shared document's current route key for later conflict-capture re-verification.
    fn record_route(
        &self,
        document_id: DocumentId,
        key: DocumentRegistryKey,
    ) -> Result<(), String> {
        self.routes
            .lock()
            .map_err(|_| "diff route state lock poisoned".to_owned())?
            .insert(document_id, key);
        Ok(())
    }

    /// Remove both the recovery seed and the route once a document is saved, discarded, or closed.
    pub(super) fn forget(&self, document_id: DocumentId) -> Result<(), String> {
        self.recovery_seeds
            .lock()
            .map_err(|_| "diff recovery state lock poisoned".to_owned())?
            .remove(&document_id);
        self.routes
            .lock()
            .map_err(|_| "diff route state lock poisoned".to_owned())?
            .remove(&document_id);
        Ok(())
    }
}

struct LeasedDocument {
    handle: DocumentHandle,
    _lease: DocumentLease,
}

#[derive(Clone)]
struct SideSummary {
    bytes: u64,
    lines: u64,
    excerpt: String,
    truncated: bool,
}

struct LocalRead {
    revision: DocumentRevision,
    identity: FileIdentity,
    snapshot: DiffSnapshot,
    oversize: Option<SideSummary>,
}

struct DiskRead {
    identity: FileIdentity,
    snapshot: DiffSnapshot,
    oversize: Option<SideSummary>,
}

/// Capture same-moment snapshots of the shared document and its conflicting disk version for the independent Diff tab.
pub(super) fn capture_external_conflict_snapshot(
    service: &gmark_application::DocumentService,
    state: &DiffHostState,
    document_id: DocumentId,
    path: &Path,
) -> Result<DiffCapture, String> {
    let normalized = normalize_path(path)?;
    let placeholder = FileIdentity {
        canonical_path: normalized.clone(),
        len: 0,
        modified_nanos: None,
        platform_id: None,
    };
    let key = DocumentRegistryKey::for_file(&placeholder);
    let leased = lease_existing(service, key.clone())?;
    state.record_route(document_id, key)?;
    let local = read_local_for_diff(&leased.handle, document_id)?;
    let disk = read_disk_for_diff(&normalized)?;
    build_shared_capture(
        DiffScenario::ExternalConflict,
        document_id,
        normalized,
        local,
        disk,
    )
}

fn lease_existing(
    service: &gmark_application::DocumentService,
    key: DocumentRegistryKey,
) -> Result<LeasedDocument, String> {
    let registry = service.registry_arc();
    // Reason: open_or_insert_leased's fixed signature requires returning Result<_, ControllerError>; remove this when ControllerError is boxed or the registry offers a borrow entry without insertion.
    #[allow(clippy::result_large_err)]
    let (handle, lease, _) = registry
        .open_or_insert_leased(key, || {
            Err(ControllerError::OpenFailed(
                "document is not open in shared registry".to_owned(),
            ))
        })
        .map_err(|error| error.to_string())?;
    Ok(LeasedDocument {
        handle,
        _lease: lease,
    })
}

fn read_local_for_diff(
    handle: &DocumentHandle,
    document_id: DocumentId,
) -> Result<LocalRead, String> {
    let controller = handle.lock().map_err(|error| error.to_string())?;
    if controller.document_id() != document_id {
        return Err("shared document identity changed".to_owned());
    }
    let session = controller.session();
    let revision = DocumentRevision(session.revision());
    let identity = session.file_identity.clone();
    let snapshot = session.snapshot();
    drop(controller);
    let len = snapshot.len();
    if len > MAX_DIFF_BYTES {
        let side = summarize_snapshot(&snapshot, len)?;
        let empty = DiffSnapshot::shared(document_id, revision, identity.clone(), "");
        return Ok(LocalRead {
            revision,
            identity,
            snapshot: empty,
            oversize: Some(side),
        });
    }
    let bytes = if len == 0 {
        Vec::new()
    } else {
        snapshot
            .read_range(0..len)
            .map_err(|error| error.to_string())?
    };
    let text =
        String::from_utf8(bytes).map_err(|_| "document snapshot is not valid UTF-8".to_owned())?;
    let normalized = normalize_diff_text(&text).into_owned();
    let full = DiffSnapshot::shared(document_id, revision, identity.clone(), normalized.as_str());
    Ok(LocalRead {
        revision,
        identity,
        snapshot: full,
        oversize: None,
    })
}

fn read_disk_for_diff(path: &Path) -> Result<DiskRead, String> {
    let source = gmark_paged_document::FileSource::open(path).map_err(|error| error.to_string())?;
    let before = source.identity().map_err(|error| error.to_string())?;
    let identity = FileIdentity::from(&before);
    if before.len > MAX_DIFF_BYTES {
        let side = summarize_source(&source, before.len)?;
        let after = source.identity().map_err(|error| error.to_string())?;
        if before != after {
            return Err("disk file changed while reading diff summary".to_owned());
        }
        let snapshot = DiffSnapshot::plain("").with_identity(identity.clone());
        return Ok(DiskRead {
            identity,
            snapshot,
            oversize: Some(side),
        });
    }
    let bytes = if before.len == 0 {
        Vec::new()
    } else {
        source
            .read_range(0, before.len)
            .map_err(|error| error.to_string())?
    };
    let after = source.identity().map_err(|error| error.to_string())?;
    if before != after {
        return Err("disk file changed while reading diff snapshot".to_owned());
    }
    let text = decode_disk_text(&bytes)?;
    let normalized = normalize_diff_text(&text).into_owned();
    let snapshot = DiffSnapshot::plain(normalized.as_str()).with_identity(identity.clone());
    Ok(DiskRead {
        identity,
        snapshot,
        oversize: None,
    })
}

fn summarize_snapshot(
    snapshot: &Arc<dyn DocumentSnapshot>,
    len: u64,
) -> Result<SideSummary, String> {
    let mut state = LineStreamState::default();
    let mut sample = Vec::new();
    let mut offset = 0u64;
    while offset < len {
        let end = offset.saturating_add(SUMMARY_CHUNK_BYTES).min(len);
        let chunk = snapshot
            .read_range(offset..end)
            .map_err(|error| error.to_string())?;
        if sample.len() < EXCERPT_SAMPLE_BYTES {
            let remaining = EXCERPT_SAMPLE_BYTES - sample.len();
            sample.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
        }
        state.push(&chunk);
        offset = end;
    }
    let lines = state.finish();
    let (excerpt, truncated) = bounded_excerpt(&sample, len);
    Ok(SideSummary {
        bytes: len,
        lines,
        excerpt,
        truncated,
    })
}

fn summarize_source(
    source: &gmark_paged_document::FileSource,
    len: u64,
) -> Result<SideSummary, String> {
    let mut state = LineStreamState::default();
    let mut sample = Vec::new();
    let mut offset = 0u64;
    while offset < len {
        let end = offset.saturating_add(SUMMARY_CHUNK_BYTES).min(len);
        let chunk = source
            .read_range(offset, end)
            .map_err(|error| error.to_string())?;
        if sample.len() < EXCERPT_SAMPLE_BYTES {
            let remaining = EXCERPT_SAMPLE_BYTES - sample.len();
            sample.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
        }
        state.push(&chunk);
        offset = end;
    }
    let lines = state.finish();
    let (excerpt, truncated) = bounded_excerpt(&sample, len);
    Ok(SideSummary {
        bytes: len,
        lines,
        excerpt,
        truncated,
    })
}

fn build_shared_capture(
    scenario: DiffScenario,
    document_id: DocumentId,
    normalized_path: PathBuf,
    local: LocalRead,
    disk: DiskRead,
) -> Result<DiffCapture, String> {
    let oversize = combine_oversize(&local, &disk);
    let target = MergeTarget {
        document_id,
        target_path: normalized_path.clone(),
        base_revision: local.revision,
        disk_identity: disk.identity.clone(),
    };
    let old_snapshot = if oversize.is_some() {
        DiffSnapshot::shared(document_id, local.revision, local.identity, "")
    } else {
        local.snapshot
    };
    let new_snapshot = if oversize.is_some() {
        DiffSnapshot::plain("").with_identity(disk.identity)
    } else {
        disk.snapshot
    };
    Ok(DiffCapture {
        scenario,
        document_id: Some(document_id),
        target_path: Some(normalized_path),
        old: old_snapshot,
        new: new_snapshot,
        target: Some(target),
        oversize,
    })
}

fn combine_oversize(local: &LocalRead, disk: &DiskRead) -> Option<OversizeSummary> {
    if local.oversize.is_none() && disk.oversize.is_none() {
        return None;
    }
    let old = local
        .oversize
        .clone()
        .unwrap_or_else(|| summary_from_text(local.snapshot.text.as_ref()));
    let new = disk
        .oversize
        .clone()
        .unwrap_or_else(|| summary_from_text(disk.snapshot.text.as_ref()));
    Some(OversizeSummary {
        old_bytes: old.bytes,
        new_bytes: new.bytes,
        old_lines: old.lines,
        new_lines: new.lines,
        old_excerpt: old.excerpt,
        new_excerpt: new.excerpt,
        old_truncated: old.truncated,
        new_truncated: new.truncated,
    })
}

#[derive(Default)]
struct LineStreamState {
    lines: u64,
    any: bool,
    last_was_cr: bool,
    last_was_newline: bool,
}

impl LineStreamState {
    fn push(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.any = true;
            match byte {
                b'\r' => {
                    self.lines = self.lines.saturating_add(1);
                    self.last_was_cr = true;
                    self.last_was_newline = true;
                }
                b'\n' => {
                    if self.last_was_cr {
                        self.last_was_cr = false;
                    } else {
                        self.lines = self.lines.saturating_add(1);
                    }
                    self.last_was_newline = true;
                }
                _ => {
                    self.last_was_cr = false;
                    self.last_was_newline = false;
                }
            }
        }
    }

    fn finish(self) -> u64 {
        if self.any && !self.last_was_newline {
            self.lines.saturating_add(1)
        } else {
            self.lines
        }
    }
}

fn summary_from_text(text: &str) -> SideSummary {
    let (excerpt, truncated) = bounded_excerpt(text.as_bytes(), text.len() as u64);
    SideSummary {
        bytes: text.len() as u64,
        lines: count_text_lines(text),
        excerpt,
        truncated,
    }
}

fn count_text_lines(text: &str) -> u64 {
    let bytes = text.as_bytes();
    let mut lines = 0u64;
    let mut start = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'\r' => {
                index += usize::from(bytes.get(index + 1) == Some(&b'\n'));
                index += 1;
                lines = lines.saturating_add(1);
                start = index;
            }
            b'\n' => {
                index += 1;
                lines = lines.saturating_add(1);
                start = index;
            }
            _ => index += 1,
        }
    }
    if start < bytes.len() {
        lines = lines.saturating_add(1);
    }
    lines
}

fn decode_disk_text(bytes: &[u8]) -> Result<String, String> {
    gmark_infrastructure::document_io::decode_markdown_bytes(bytes)
        .map(|opened| opened.text)
        .map_err(|error| error.to_string())
}

fn bounded_excerpt(sample: &[u8], total_bytes: u64) -> (String, bool) {
    let mut sample = sample;
    if sample.starts_with(&[0xff, 0xfe]) || sample.starts_with(&[0xfe, 0xff]) {
        sample = &sample[..sample.len() - (sample.len() % 2)];
    }
    let text = match std::str::from_utf8(sample) {
        Ok(text) => text.to_owned(),
        Err(error) if error.error_len().is_none() => {
            String::from_utf8_lossy(&sample[..error.valid_up_to()]).into_owned()
        }
        Err(_) => match decode_disk_text(sample) {
            Ok(text) => text,
            Err(_) => String::from_utf8_lossy(sample).into_owned(),
        },
    };
    let excerpt = truncate_utf8(&text, EXCERPT_MAX_BYTES);
    let truncated = total_bytes > excerpt.len() as u64;
    (excerpt, truncated)
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut output = String::new();
    for character in text.chars() {
        if output.len().saturating_add(character.len_utf8()) > max_bytes {
            break;
        }
        output.push(character);
    }
    output
}

fn normalize_path(path: &Path) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("document path is empty".to_owned());
    }
    let resolved = std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .map_err(|error| error.to_string())?;
    Ok(simplify_verbatim_path(resolved))
}
