// @author kongweiguang

//! Conflict write-safety port: re-verifies draft and disk against frozen document identities, reusing existing atomic save/format trees to complete writes and convergence.
//!
//! Design constraints:
//! - All write actions bind `DocumentId + normalized path + revision + local identity + disk FileIdentity + content digest`,
//!   re-checking both ends inside the controller lock before writing; anything stale returns `Stale` without touching draft or disk;
//! - `save_resolved` first prepares original-format content on a cloned session (preserving encoding/BOM/line endings/Paged raw bytes),
//!   and only after a single successful atomic disk write applies the same transaction to the real controller via `complete_save`; failure never contaminates the draft;
//! - External-deletion rebuilds use `hard_link`/`persist_noclobber`/`create_new` semantics, never overwriting a newly appearing same-name file;
//! - Only existing DocumentService / DocumentDiffHost / Controller / save snapshots are reused; no new generic framework is introduced.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gmark_application::DocumentService as AppDocumentService;
use gmark_document_core::{
    DocumentBackendKind, DocumentFormat, DocumentRevision, DocumentSnapshot, LoadingPolicy,
    OpenPolicyResolver, SourceEdit, SourceSelection, TextEncoding, Transaction,
};
use gmark_document_runtime::{
    ControllerError, DocumentCommand, DocumentController, DocumentHandle, DocumentId,
    DocumentLease, DocumentRegistryKey, DocumentSaveSnapshot, DocumentSession, DocumentStore,
    DocumentViewInstanceId, ExternalConflictReason, FileIdentity, ResidentDocument,
    SaveAsReserveOutcome, SaveFailureCode, diff_to_source_edits, normalize_external_text,
};
use gmark_paged_document::{
    FileSource, LineIndex, OpenProbe, OpenStrategy, PagedDocument, PagedDocumentError,
    SearchCancellation, prepare_utf8_source,
};
use gmark_plugin_markdown::MarkdownRecoveryCheckpointState;
use gmark_plugin_source::SharedRecoveryState;
use gmark_workbench::contracts::{
    ConflictExpected, ConflictHost, ConflictKind, ConflictObservation, ConflictWriteError,
};
use gmark_workbench::document_diff::{DiffCapture, DiffScenario};
use sha2::{Digest, Sha256};

mod capture;
mod raw_source_map;

pub(super) use capture::DiffHostState;
use capture::{MAX_DIFF_BYTES, capture_external_conflict_snapshot};
use raw_source_map::PagedRawSourceMap;

/// Digest label for frozen disk identity; borrows FileIdentity.platform_id to carry the raw-byte digest, keeping B/C types unchanged.
const FROZEN_DIGEST_TAG: &str = "gmark-conflict-v1";
/// Streaming digest chunk size for large files, avoiding holding full content resident just to fingerprint raw bytes.
const STREAM_DIGEST_CHUNK_BYTES: u64 = 256 * 1024;

/// Root-crate safe-port error: distinguishes stale bindings (retry forbidden) from retryable failures (edits preserved).
#[derive(Debug)]
enum ConflictFailure {
    Stale(String),
    Failed(String),
}

impl ConflictFailure {
    /// Convert into a branch-B contract error, dropping internal-diagnostic-only Stale text while keeping the readable failure reason.
    fn into_write_error(self) -> ConflictWriteError {
        match self {
            Self::Stale(message) => {
                drop(message);
                ConflictWriteError::Stale
            }
            Self::Failed(message) => ConflictWriteError::Failed(message),
        }
    }
}

/// Cache of the most recently observed/captured disk identity; serves UI read-only state only and never participates in any stale-binding validation.
#[derive(Clone)]
struct DiskBinding {
    path: PathBuf,
    identity: FileIdentity,
}

/// Binding object holding a shared handle and a short lease; the lease releases automatically when the method returns, preventing the document from being recycled mid-operation.
struct BoundDocument {
    handle: DocumentHandle,
    _lease: DocumentLease,
}

/// Disk read classification: missing drives external-deletion/rebuild; read failure and identity change decide failure or staleness respectively.
enum DiskFailure {
    Missing,
    Unavailable(String),
    Changed(String),
}

/// Result of one disk read; raw-byte digest and decode facts enable strict BOM/line-ending/encoding comparison instead of comparing only normalized text.
struct DiskSnapshot {
    identity: FileIdentity,
    decoded_text: Option<String>,
    detected_encoding: Option<TextEncoding>,
    raw_digest: [u8; 32],
}

/// External-deletion rebuild / save-as commit failure: when the target already exists it must be Stale, never downgraded to an overwrite write.
enum CommitCreateNewError {
    Exists,
    Failed(String),
}

/// File fully written into the private staging directory awaiting commit; published to the target only through an atomic no-clobber commit.
struct StagedCreateFile {
    _stage_dir: tempfile::TempDir,
    payload: PathBuf,
    payload_identity: gmark_paged_document::FileIdentity,
}

/// Atomic no-clobber commit methods; both publish only complete staged files and never write the visible target directly.
enum CommittedCreate {
    HardLinked,
    CopiedThroughTemp,
}

/// Conflict host implementation: shares the process-wide registry/controllers with the root service and caches recent disk digests.
pub(super) struct RootConflictHost {
    service: AppDocumentService,
    diff_state: Arc<DiffHostState>,
    bindings: Mutex<HashMap<DocumentId, DiskBinding>>,
    routes: Mutex<HashMap<DocumentId, DocumentRegistryKey>>,
}

impl RootConflictHost {
    /// Construct the safe port from the shared document service and diff state; does not copy the registry or hold GPUI state.
    pub(super) fn new(service: AppDocumentService, diff_state: Arc<DiffHostState>) -> Self {
        Self {
            service,
            diff_state,
            bindings: Mutex::new(HashMap::new()),
            routes: Mutex::new(HashMap::new()),
        }
    }

    /// Clear the recovery seed and diff route associated with a document.
    pub(super) fn forget_document(&self, document_id: DocumentId) {
        if let Err(error) = self.diff_state.forget(document_id) {
            eprintln!("failed to clear diff recovery state: {error}");
        }
    }

    /// Capture one external-conflict diff per the frozen request; writes the actual disk raw digest into the frozen disk identity.
    pub(super) fn capture_for_request(
        &self,
        document_id: DocumentId,
        path: &Path,
    ) -> Result<DiffCapture, String> {
        let normalized = normalize_operation_path(path)?;
        let mut capture = capture_external_conflict_snapshot(
            &self.service,
            &self.diff_state,
            document_id,
            &normalized,
        )?;
        let stored_path = self.validate_capture(document_id, &normalized, &capture)?;
        let disk = match inspect_disk(&normalized) {
            Ok(disk) => disk,
            Err(DiskFailure::Missing) => return Err("磁盘文件在捕获后消失".to_owned()),
            Err(DiskFailure::Unavailable(message)) => {
                return Err(format!("无法读取捕获快照：{message}"));
            }
            Err(DiskFailure::Changed(message)) => return Err(message),
        };
        let target = capture
            .target
            .as_ref()
            .ok_or_else(|| "捕获缺少目标绑定".to_owned())?;
        if disk.identity != target.disk_identity {
            return Err("磁盘文件在捕获期间发生变化".to_owned());
        }
        if !lexical_paths_match(&disk.identity.canonical_path, &stored_path) {
            return Err("磁盘目标路径解析到其他文件".to_owned());
        }
        if capture.oversize.is_none() {
            let decoded = disk
                .decoded_text
                .as_deref()
                .ok_or_else(|| "磁盘内容超出捕获校验预算".to_owned())?;
            let capture_text: &str = capture.new.text.as_ref();
            if normalize_external_text(decoded) != capture_text {
                return Err("磁盘快照内容与捕获结果不一致".to_owned());
            }
        }
        let enriched = enrich_disk_identity(&disk.identity, disk.raw_digest);
        if let Some(target) = capture.target.as_mut() {
            target.disk_identity = enriched.clone();
            target.target_path = stored_path.clone();
        }
        capture.target_path = Some(stored_path.clone());
        capture.new.identity = Some(enriched.clone());
        self.store_binding(document_id, &stored_path, enriched);
        Ok(capture)
    }

    /// For the C adapter / branch-B merge save: maps frozen expectations into the internal single-confirmation write/convergence flow.
    pub(super) fn save_resolved_expected(
        &self,
        expected: &ConflictExpected,
        local_identity: &FileIdentity,
        draft: &str,
    ) -> Result<DocumentRevision, ConflictWriteError> {
        self.save_resolved_inner(expected, Some(local_identity), draft)
            .map_err(ConflictFailure::into_write_error)
    }

    /// Validate that a diff capture is fully bound to the frozen document and the same-moment disk identity, preventing half-baked captures from flowing into Diff tabs.
    fn validate_capture(
        &self,
        document_id: DocumentId,
        normalized_path: &Path,
        capture: &DiffCapture,
    ) -> Result<PathBuf, String> {
        if capture.scenario != DiffScenario::ExternalConflict {
            return Err("捕获不是外部冲突场景".to_owned());
        }
        let target = capture
            .target
            .as_ref()
            .ok_or_else(|| "捕获缺少目标绑定".to_owned())?;
        if capture.document_id != Some(document_id) || target.document_id != document_id {
            return Err("捕获文档身份与冻结目标不一致".to_owned());
        }
        if !lexical_paths_match(&target.target_path, normalized_path) {
            return Err("捕获目标路径与冻结路径不一致".to_owned());
        }
        if capture.old.document_id != Some(document_id)
            || capture.old.revision != Some(target.base_revision)
        {
            return Err("本地快照未绑定到目标修订".to_owned());
        }
        let local_identity = capture
            .old
            .identity
            .as_ref()
            .ok_or_else(|| "本地快照缺少文件身份".to_owned())?;
        if capture.new.identity.as_ref() != Some(&target.disk_identity) {
            return Err("磁盘快照身份与目标绑定不一致".to_owned());
        }
        // After capture, take the shared lock once more to confirm local revision/identity did not change while reading the disk.
        let bound = self.lease_for_path(document_id, normalized_path)?;
        let controller = bound.handle.lock().map_err(|error| error.to_string())?;
        if controller.document_id() != document_id
            || DocumentRevision(controller.session().revision()) != target.base_revision
            || controller.session().file_identity != *local_identity
        {
            return Err("文档在捕获期间发生变化，请重试".to_owned());
        }
        let stored_path =
            simplify_verbatim_path(controller.session().file_identity.canonical_path.clone());
        if stored_path.as_os_str().is_empty() || !lexical_paths_match(&stored_path, normalized_path)
        {
            return Err("共享文档路径与冻结目标不一致".to_owned());
        }
        Ok(stored_path)
    }

    /// Cache the most recently observed/captured enriched disk identity, only for rendering-layer read-only state, never participating in any pre-write validation.
    fn store_binding(&self, document_id: DocumentId, path: &Path, identity: FileIdentity) {
        let mut bindings = self
            .bindings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        bindings.insert(
            document_id,
            DiskBinding {
                path: path.to_path_buf(),
                identity,
            },
        );
    }

    /// Read the cached binding copy of the current document; the lock covers only cloning, never holding it during disk/controller IO.
    fn binding_for(&self, document_id: DocumentId) -> Option<DiskBinding> {
        self.bindings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&document_id)
            .cloned()
    }

    /// Clear a document's cached disk identity; only prevents rendering-cache residue, without affecting frozen-request validation.
    fn clear_binding(&self, document_id: DocumentId) {
        self.bindings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&document_id);
    }

    /// After save/reload/rebuild succeeds, synchronously clean up the document's recovery log only while the exact saved revision is still clean.
    ///
    /// Snapshot and revision must freeze within the same controller lock: a new draft appearing after lock release must not be covered by the old save's
    /// checkpoint barrier, otherwise subsequent recovery records of the same revision would be discarded by the worker as stale.
    fn clear_recovery_after_commit(
        &self,
        handle: &DocumentHandle,
        path: &Path,
        revision: DocumentRevision,
    ) {
        let markdown_state = handle
            .shared_extension::<MarkdownRecoveryCheckpointState>()
            .ok()
            .flatten();
        let source_state = if markdown_state.is_none() {
            handle
                .shared_extension::<SharedRecoveryState>()
                .ok()
                .flatten()
        } else {
            None
        };
        if markdown_state.is_none() && source_state.is_none() {
            return;
        }
        let snapshot = match Self::capture_exact_clean_snapshot(handle, revision) {
            Some(snapshot) => snapshot,
            None => return,
        };
        if let Some(state) = markdown_state {
            if let Err(error) = state.checkpoint_locked_snapshot_and_clear(snapshot, Some(path)) {
                eprintln!("conflict resolution markdown recovery cleanup failed: {error}");
            }
            return;
        }
        if let Some(state) = source_state {
            let snapshot_revision = snapshot.revision;
            state.clear_recovered_from_crash();
            if !state.has_active_journal() {
                return;
            }
            if let Err(error) = state.checkpoint_and_flush(
                snapshot_revision,
                snapshot,
                None,
                Some(Duration::from_secs(2)),
            ) {
                eprintln!("conflict resolution source recovery cleanup failed: {error}");
            }
        }
    }

    /// Within the same controller lock, confirm we are still at the exact saved revision with clean state/no save queue, then return an immutable snapshot of that revision.
    fn capture_exact_clean_snapshot(
        handle: &DocumentHandle,
        expected_revision: DocumentRevision,
    ) -> Option<DocumentSaveSnapshot> {
        let controller = handle.lock().ok()?;
        if DocumentRevision(controller.session().revision()) != expected_revision
            || controller.session().dirty
            || controller.save_in_flight_revision().is_some()
            || controller.save_pending_revision().is_some()
        {
            return None;
        }
        let snapshot = controller.session().save_snapshot();
        (snapshot.revision == expected_revision).then_some(snapshot)
    }

    /// Record the document's current registry route, letting pure in-memory state queries avoid filesystem canonicalization.
    fn record_route(&self, document_id: DocumentId, key: DocumentRegistryKey) {
        self.routes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(document_id, key);
    }

    /// Read the recorded route; returns only a clone, and the caller acquires the registry lease itself afterwards.
    fn route_for(&self, document_id: DocumentId) -> Option<DocumentRegistryKey> {
        self.routes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&document_id)
            .cloned()
    }

    /// Acquire a short lease for an existing document; missing documents fail explicitly and no new document is created.
    // Reason: runtime's ControllerError is fixed-size large and reused here for read-only queries; remove the allow once runtime boxes it.
    #[allow(clippy::result_large_err)]
    fn try_lease(&self, key: DocumentRegistryKey) -> Result<BoundDocument, String> {
        let registry = self.service.registry_arc();
        let (handle, lease, _) = registry
            .open_or_insert_leased(key, || {
                Err(ControllerError::OpenFailed(
                    "document is not open in shared registry".to_owned(),
                ))
            })
            .map_err(|error| error.to_string())?;
        Ok(BoundDocument {
            handle,
            _lease: lease,
        })
    }

    /// Get an opened document by frozen document and normalized path; prefers the recorded route, then falls back to path-key lookup.
    fn lease_for_path(
        &self,
        document_id: DocumentId,
        normalized_path: &Path,
    ) -> Result<BoundDocument, String> {
        if let Some(key) = self.route_for(document_id)
            && let Ok(bound) = self.try_lease(key)
        {
            let matches = match bound.handle.lock() {
                Ok(controller) => {
                    let local = controller.session().file_identity.canonical_path.clone();
                    controller.document_id() == document_id
                        && !local.as_os_str().is_empty()
                        && lexical_paths_match(&local, normalized_path)
                }
                Err(_) => false,
            };
            if matches {
                return Ok(bound);
            }
        }
        let key = key_for_path(normalized_path);
        let bound = self.try_lease(key.clone())?;
        {
            let controller = bound.handle.lock().map_err(|error| error.to_string())?;
            if controller.document_id() != document_id {
                return Err("共享文档身份与冻结目标不一致".to_owned());
            }
            let local = controller.session().file_identity.canonical_path.clone();
            if local.as_os_str().is_empty() || !lexical_paths_match(&local, normalized_path) {
                return Err("共享文档路径与冻结目标不一致".to_owned());
            }
        }
        self.record_route(document_id, key);
        Ok(bound)
    }

    /// Pure in-memory state query only: performs only lexical path-key lookup, no canonicalize/stat or other disk IO.
    fn lookup_handle_memory(&self, document_id: DocumentId, path: &Path) -> Option<BoundDocument> {
        if let Some(key) = self.route_for(document_id)
            && let Ok(bound) = self.try_lease(key)
        {
            let matches = match bound.handle.lock() {
                Ok(controller) => {
                    let local = controller.session().file_identity.canonical_path.clone();
                    controller.document_id() == document_id
                        && !local.as_os_str().is_empty()
                        && lexical_paths_match(&local, path)
                }
                Err(_) => false,
            };
            if matches {
                return Some(bound);
            }
        }
        let key = key_for_path(&lexical_normalize_path(path));
        let bound = self.try_lease(key.clone()).ok()?;
        let matches = match bound.handle.lock() {
            Ok(controller) => {
                let local = controller.session().file_identity.canonical_path.clone();
                controller.document_id() == document_id
                    && !local.as_os_str().is_empty()
                    && lexical_paths_match(&local, path)
            }
            Err(_) => false,
        };
        if matches {
            self.record_route(document_id, key);
            Some(bound)
        } else {
            None
        }
    }

    /// Validate the save gate and idle queue inside the controller lock, preventing protected disk writes from bypassing pending recovery input or concurrent saves.
    fn ensure_save_ready(controller: &DocumentController) -> Result<(), ConflictFailure> {
        if let Some(reason) = controller.save_blocked_reason() {
            return Err(ConflictFailure::Failed(format!(
                "文档当前不可保存：{reason}"
            )));
        }
        if controller.save_in_flight_revision().is_some()
            || controller.save_pending_revision().is_some()
        {
            return Err(ConflictFailure::Failed(
                "文档正在保存，请稍后重试".to_owned(),
            ));
        }
        Ok(())
    }

    /// Check identity/path/revision/conflict state inside the controller lock; returns the in-lock local file identity for later binding comparison.
    fn verify_document_binding(
        controller: &DocumentController,
        document_id: DocumentId,
        normalized_target: &Path,
        expected_revision: DocumentRevision,
        require_conflict: bool,
    ) -> Result<FileIdentity, ConflictFailure> {
        if controller.document_id() != document_id {
            return Err(ConflictFailure::Stale("文档身份已变化".to_owned()));
        }
        let session = controller.session();
        let local_path = session.file_identity.canonical_path.clone();
        if local_path.as_os_str().is_empty() || !lexical_paths_match(&local_path, normalized_target)
        {
            return Err(ConflictFailure::Stale("文档路径已变化".to_owned()));
        }
        if DocumentRevision(session.revision()) != expected_revision {
            return Err(ConflictFailure::Stale(
                "文档修订已变化，需要重新比较".to_owned(),
            ));
        }
        if require_conflict && controller.external_conflict_reason().is_none() {
            return Err(ConflictFailure::Stale(
                "冲突已解除，需要重新比较".to_owned(),
            ));
        }
        Ok(session.file_identity.clone())
    }

    /// Re-verify the disk still matches the raw digest and real identity frozen in the request identity; never reads any mutable cache.
    fn verify_disk_expected(
        normalized_target: &Path,
        expected_identity: &FileIdentity,
    ) -> Result<DiskSnapshot, ConflictFailure> {
        let (frozen_actual, frozen_digest) = decode_frozen_disk_identity(expected_identity)?;
        let disk = inspect_disk(normalized_target).map_err(|failure| match failure {
            DiskFailure::Missing => {
                ConflictFailure::Stale("磁盘文件已不存在，需要重新比较".to_owned())
            }
            DiskFailure::Unavailable(message) => {
                ConflictFailure::Failed(format!("无法读取磁盘文件：{message}"))
            }
            DiskFailure::Changed(message) => ConflictFailure::Stale(message),
        })?;
        if !lexical_paths_match(&disk.identity.canonical_path, &frozen_actual.canonical_path) {
            return Err(ConflictFailure::Stale(
                "磁盘目标路径已解析到其他文件".to_owned(),
            ));
        }
        if disk.identity.len != frozen_actual.len
            || disk.identity.modified_nanos != frozen_actual.modified_nanos
            || disk.identity.platform_id != frozen_actual.platform_id
        {
            return Err(ConflictFailure::Stale(
                "磁盘文件已变化，需要重新比较".to_owned(),
            ));
        }
        if disk.raw_digest != frozen_digest {
            return Err(ConflictFailure::Stale(
                "磁盘内容已变化，需要重新比较".to_owned(),
            ));
        }
        Ok(disk)
    }

    /// Validate local document identity/revision/conflict state and kind binding within a short lock; disk reads or full-text digests inside the lock are forbidden.
    fn verify_local_expected(
        controller: &DocumentController,
        expected: &ConflictExpected,
        normalized_target: &Path,
    ) -> Result<FileIdentity, ConflictFailure> {
        let local_identity = Self::verify_document_binding(
            controller,
            expected.document_id,
            normalized_target,
            expected.document_revision,
            true,
        )?;
        match expected.kind {
            ConflictKind::Deleted => {
                if expected.disk_identity.is_some() {
                    return Err(ConflictFailure::Stale(
                        "外部删除绑定与磁盘身份不一致".to_owned(),
                    ));
                }
            }
            ConflictKind::Modified => {
                if expected.disk_identity.is_none() {
                    return Err(ConflictFailure::Stale("缺少磁盘快照绑定".to_owned()));
                }
            }
        }
        Ok(local_identity)
    }

    /// Verify the disk side outside the lock: Modified re-checks frozen identity/raw digest; Deleted requires the file still missing.
    fn validate_disk_expected(
        &self,
        expected: &ConflictExpected,
        normalized_target: &Path,
    ) -> Result<Option<DiskSnapshot>, ConflictFailure> {
        match expected.kind {
            ConflictKind::Deleted => match std::fs::symlink_metadata(normalized_target) {
                Ok(_) => Err(ConflictFailure::Stale(
                    "同名文件已重新出现，需要重新比较".to_owned(),
                )),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(ConflictFailure::Failed(format!(
                    "无法检查磁盘目标：{error}"
                ))),
            },
            ConflictKind::Modified => {
                let expected_disk = expected
                    .disk_identity
                    .as_ref()
                    .ok_or_else(|| ConflictFailure::Stale("缺少磁盘快照绑定".to_owned()))?;
                Self::verify_disk_expected(normalized_target, expected_disk).map(Some)
            }
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/conflict_host.rs"]
mod tests;
mod write;

mod port;
use port::*;
