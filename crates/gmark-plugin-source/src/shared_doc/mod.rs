// @author kongweiguang

//! Shared controller-backed document lease wrapper reusable across source and structured plugins.
//!
//! Enforces single-authority ownership on `DocumentHandle`: cloning for background workers never
//! creates an extra lease, while `fork_view_instance` acquires an explicit `DocumentLease` and
//! fresh `DocumentViewInstanceId` for split views.

mod mutations;

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, MutexGuard};

use anyhow::{Context as _, Result};
use gmark_application::DocumentService;
use gmark_document::LineEnding;
use gmark_document_core::{
    DocumentBackendKind, DocumentFormat, DocumentProfile, FormatId, LoadingPolicy,
    OpenPolicyResolver, TextEncoding,
};
use gmark_document_runtime::{
    DocumentController, DocumentEventSubscription, DocumentHandle, DocumentId, DocumentLease,
    DocumentSession, DocumentStore, DocumentViewInstanceId, ExternalConflictReason, FileIdentity,
    ResidentDocument,
};
use gmark_paged_document::{
    ExternalChange, FileSource, LineIndex, OpenProbe, OpenStrategy, PagedDocumentError,
    ProbeOptions, SearchCancellation, SearchMatch, SearchOptions, prepare_utf8_source, probe_file,
};

use crate::recovery::SharedRecoveryState;
use crate::window::BoundedSourceReader;

pub use mutations::{
    build_session_for_path, events_include_body_change, events_include_external_conflict,
    events_latest_external_conflict_sequence, events_latest_external_sync_conflict,
    events_latest_external_sync_resolution, events_saved_identity,
};

/// Shared document handle paired with one view instance ID and optional ownership `DocumentLease`.
pub struct SharedSourceDocument {
    pub(super) handle: DocumentHandle,
    pub(super) lease: Option<DocumentLease>,
    pub(super) view_id: DocumentViewInstanceId,
    pub(super) registered: Arc<AtomicBool>,
    pub(super) recovery: Arc<SharedRecoveryState>,
    pub(super) format_id: FormatId,
}

impl Clone for SharedSourceDocument {
    /// Clones read/write capability for background tasks without duplicating the registry lease.
    fn clone(&self) -> Self {
        Self {
            handle: self.handle.clone(),
            lease: None,
            view_id: self.view_id,
            registered: Arc::clone(&self.registered),
            recovery: Arc::clone(&self.recovery),
            format_id: self.format_id.clone(),
        }
    }
}

impl SharedSourceDocument {
    /// Wraps an existing `DocumentHandle` + `DocumentLease` and registers `view_id`.
    pub fn from_handle(
        handle: DocumentHandle,
        lease: DocumentLease,
        view_id: DocumentViewInstanceId,
        format_id: FormatId,
    ) -> Result<Self> {
        {
            let mut controller = handle.lock().map_err(|e| anyhow::anyhow!(e.to_string()))?;
            controller.register_view(view_id);
        }
        let recovery = shared_recovery_state(&handle)?;
        Ok(Self {
            handle,
            lease: Some(lease),
            view_id,
            registered: Arc::new(AtomicBool::new(true)),
            recovery,
            format_id,
        })
    }

    /// Wraps an existing `DocumentHandle` + `DocumentLease` without registering or installing
    /// shared extensions, used as a panic-free fallback when handle registration fails.
    #[must_use]
    pub fn detached_from_handle(
        handle: DocumentHandle,
        lease: DocumentLease,
        view_id: DocumentViewInstanceId,
        format_id: FormatId,
    ) -> Self {
        Self {
            handle,
            lease: Some(lease),
            view_id,
            registered: Arc::new(AtomicBool::new(false)),
            recovery: Arc::new(SharedRecoveryState::new()),
            format_id,
        }
    }

    /// Wraps an existing `DocumentLease` (e.g. from `OpenRouter`) without acquiring an extra lease,
    /// synthesizing a matching [`OpenProbe`] from the active session.
    pub fn from_existing_lease(
        lease: DocumentLease,
        format_id: FormatId,
        file_path: Option<&Path>,
    ) -> Result<(Self, OpenProbe)> {
        let handle = lease.handle();
        let probe = {
            let controller = handle.lock().map_err(|e| anyhow::anyhow!(e.to_string()))?;
            let session = controller.session();
            let backend = session.store.kind();
            let strategy = match backend {
                DocumentBackendKind::Resident => OpenStrategy::Resident,
                DocumentBackendKind::Paged => OpenStrategy::Paged,
            };
            let len = session.len();
            let encoding = session.profile.encoding.clone();
            let estimated_lines = session.line_count().max(1);
            OpenProbe {
                len,
                identity: gmark_paged_document::FileIdentity {
                    path: file_path.map(Path::to_path_buf).unwrap_or_default(),
                    len,
                    modified_nanos: None,
                    os_file_id: None,
                },
                options: ProbeOptions::default(),
                format: format_id
                    .to_legacy_document_format()
                    .unwrap_or(DocumentFormat::PlainText),
                encoding,
                strategy,
                force_safe_source: strategy == OpenStrategy::Paged,
                estimated_lines,
                estimated_structural_units: 0,
            }
        };
        let doc = Self::from_handle(handle, lease, DocumentViewInstanceId::new(), format_id)?;
        Ok((doc, probe))
    }

    /// Creates a brand-new untitled Resident document backed by its own `DocumentController`.
    pub fn new_untitled(format_id: FormatId, initial_text: &str) -> Result<(Self, OpenProbe)> {
        let legacy_format = format_id
            .to_legacy_document_format()
            .unwrap_or(DocumentFormat::PlainText);
        let encoding = TextEncoding::Utf8 { bom: false };
        let line_count = initial_text.bytes().filter(|b| *b == b'\n').count() as u64 + 1;
        let profile = DocumentProfile {
            len: initial_text.len() as u64,
            format: legacy_format.clone(),
            encoding: encoding.clone(),
            estimated_lines: line_count,
            estimated_structural_units: 0,
        };
        let policy = LoadingPolicy::default();
        let plan = OpenPolicyResolver.resolve(policy, &profile);
        let paged_identity = gmark_paged_document::FileIdentity {
            path: PathBuf::new(),
            len: initial_text.len() as u64,
            modified_nanos: None,
            os_file_id: None,
        };
        let runtime_identity = FileIdentity::from(&paged_identity);
        let resident =
            ResidentDocument::new(initial_text, encoding.clone(), paged_identity.clone());
        let session = DocumentSession::new(
            profile,
            DocumentStore::Resident(Box::new(resident)),
            plan,
            runtime_identity,
        )
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        let controller = DocumentController::new(DocumentId::new(), session);
        let handle = DocumentHandle::new(controller);
        let lease = handle.lease();
        let probe = OpenProbe {
            len: initial_text.len() as u64,
            identity: paged_identity,
            options: ProbeOptions::default(),
            format: legacy_format,
            encoding,
            strategy: OpenStrategy::Resident,
            force_safe_source: false,
            estimated_lines: line_count,
            estimated_structural_units: 0,
        };
        let doc = Self::from_handle(handle, lease, DocumentViewInstanceId::new(), format_id)?;
        Ok((doc, probe))
    }

    /// Opens a file on disk into either Resident (<= limit) or Paged (> limit / forced) backend.
    pub fn open_path(
        path: &Path,
        format_id: FormatId,
        policy: LoadingPolicy,
        service: Option<&DocumentService>,
    ) -> Result<(Self, OpenProbe)> {
        let limits = policy.effective_limits();
        let mut probe = probe_file(
            path,
            ProbeOptions {
                max_resident_bytes: limits.max_resident_bytes,
                ..ProbeOptions::default()
            },
        )
        .with_context(|| format!("failed to probe '{}'", path.display()))?;
        probe.force_safe_source = policy.force_safe_source;
        let plan = OpenPolicyResolver.resolve(policy, &probe.profile());
        probe.strategy = match plan.backend {
            DocumentBackendKind::Resident => OpenStrategy::Resident,
            DocumentBackendKind::Paged => OpenStrategy::Paged,
        };

        if let Some(service) = service {
            let opened = service
                .open_document_host(path, probe.clone(), policy, |target, probed, _| {
                    let source = FileSource::open(target)?;
                    prepare_utf8_source(source, probed.encoding.clone())
                })
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            let handle = opened.lease.handle();
            let doc = Self::from_handle(
                handle,
                opened.lease,
                DocumentViewInstanceId::new(),
                format_id,
            )?;
            return Ok((doc, opened.probe));
        }

        let session = build_session_for_path(path, &probe, policy)?;
        let controller = DocumentController::new(DocumentId::new(), session);
        let handle = DocumentHandle::new(controller);
        let lease = handle.lease();
        let doc = Self::from_handle(handle, lease, DocumentViewInstanceId::new(), format_id)?;
        Ok((doc, probe))
    }

    /// Acquires a new `DocumentLease` and distinct `DocumentViewInstanceId` for split views.
    pub fn fork_view_instance(&self) -> Result<Self> {
        let new_lease = self.handle.lease();
        Self::from_handle(
            self.handle.clone(),
            new_lease,
            DocumentViewInstanceId::new(),
            self.format_id.clone(),
        )
    }

    /// Returns whether the current instance still holds independent ownership of `DocumentLease`.
    #[must_use]
    pub fn owns_lease(&self) -> bool {
        self.lease.is_some()
    }

    /// After the view is replaced by the new one, the lease is returned to its original state. This prevents GPUI from delaying `Drop`, thereby avoiding false cross-window lease counts.
    ///
    /// Directly assign `DocumentLease::try_release_if_not_last` to `gmark-document-runtime`. Under
    /// the supervision of `handle.lock_lease_gate()`, this task will be completed efficiently:
    /// checking whether it's the last lease agreement being processed, and releasing resources
    /// accordingly. This will effectively eliminate cross-crate TOCTOU issues (BUG-012).
    pub fn release_replaced_lease(&mut self) -> bool {
        let Some(lease) = self.lease.take() else {
            return false;
        };
        match lease.try_release_if_not_last() {
            Ok(()) => true,
            Err(lease) => {
                self.lease = Some(lease);
                false
            }
        }
    }

    /// Linearly transfers the owned `DocumentLease` out of this view without releasing it.
    pub fn take_detached_parts(
        &mut self,
    ) -> Option<(DocumentHandle, DocumentLease, DocumentViewInstanceId)> {
        let lease = self.lease.take()?;
        let handle = self.handle.clone();
        let view_id = self.view_id;
        if let Ok(mut controller) = handle.lock() {
            controller.close_view(view_id);
        }
        self.registered.store(false, Ordering::Release);
        Some((handle, lease, view_id))
    }

    /// Returns the underlying shared `DocumentHandle`.
    #[must_use]
    pub fn handle(&self) -> DocumentHandle {
        self.handle.clone()
    }

    /// Returns the shared recovery mailbox anchored to the underlying `DocumentHandle`.
    #[must_use]
    pub fn recovery_state(&self) -> Arc<SharedRecoveryState> {
        Arc::clone(&self.recovery)
    }

    /// Returns the view-scoped instance identifier registered on the shared controller.
    #[must_use]
    pub const fn view_id(&self) -> DocumentViewInstanceId {
        self.view_id
    }

    /// Returns the format identifier associated with this view.
    #[must_use]
    pub fn format_id(&self) -> FormatId {
        self.format_id.clone()
    }

    /// Returns the total active lease count across all views of this shared document.
    #[must_use]
    pub fn lease_count(&self) -> usize {
        self.handle.lease_count()
    }

    /// Returns the stable `DocumentId` of the shared controller.
    #[must_use]
    pub fn document_id(&self) -> Option<DocumentId> {
        self.handle.lock().ok().map(|ctrl| ctrl.document_id())
    }

    /// Subscribes to shared controller events starting from the current sequence cursor.
    pub fn subscribe_events(&self) -> Result<(DocumentId, DocumentEventSubscription)> {
        let (snapshot, sub) = self
            .handle
            .subscribe_with_snapshot()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        Ok((snapshot.document_id, sub))
    }

    /// Returns the active backend kind (`Resident` or `Paged`).
    #[must_use]
    pub fn backend_kind(&self) -> DocumentBackendKind {
        self.with_session(|s| s.store.kind())
            .unwrap_or(DocumentBackendKind::Resident)
    }

    /// Returns the current text encoding of the shared session.
    #[must_use]
    pub fn encoding(&self) -> TextEncoding {
        self.with_session(|s| s.encoding().clone())
            .unwrap_or(TextEncoding::Utf8 { bom: false })
    }

    /// Returns the current monotonic revision number.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.with_session(DocumentSession::revision)
            .unwrap_or_default()
    }

    /// Returns `true` when the shared session has unsaved modifications.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.with_session(|s| s.dirty).unwrap_or(false)
    }

    /// Returns logical document byte length.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.with_session(DocumentSession::len).unwrap_or_default()
    }

    /// Returns `true` when the logical document has zero bytes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.with_session(DocumentSession::is_empty).unwrap_or(true)
    }

    /// Returns total logical line count (at least 1).
    #[must_use]
    pub fn line_count(&self) -> u64 {
        self.with_session(DocumentSession::line_count)
            .unwrap_or(1)
            .max(1)
    }

    /// Returns the byte range of logical `line` including line ending.
    #[must_use]
    pub fn line_range(&self, line: u64) -> Option<Range<u64>> {
        self.with_session(|s| s.line_range(line)).ok().flatten()
    }

    /// Maps a byte offset inside the document to its zero-based logical line number.
    #[must_use]
    pub fn line_for_offset(&self, offset: u64) -> Option<u64> {
        self.with_session(|s| s.line_for_offset(offset))
            .ok()
            .flatten()
    }

    /// Returns the Paged `LineIndex` when backed by a Paged store.
    #[must_use]
    pub fn line_index(&self) -> Option<LineIndex> {
        self.with_session(DocumentSession::line_index)
            .ok()
            .flatten()
    }

    /// Returns the current `FileIdentity` from the shared session.
    pub fn identity(&self) -> Result<FileIdentity> {
        self.with_session(|s| s.file_identity.clone())
    }

    /// Return the current external conflict classification of the shared controller, for use in views and gatekeeping queries.
    #[must_use]
    pub fn external_conflict_reason(&self) -> Option<ExternalConflictReason> {
        self.handle
            .lock()
            .ok()
            .and_then(|controller| controller.external_conflict_reason())
    }

    /// Returns dominant line-ending label (`"LF"`, `"CRLF"`, or `"CR"`).
    ///
    /// Uses `SourceFormatSnapshot` on Resident documents and inspects a bounded 64 KiB sample
    /// on Paged documents so CRLF/CR large files report their true line ending.
    #[must_use]
    pub fn line_ending_label(&self) -> &'static str {
        if let Ok(Some(label)) = self.with_session(|s| {
            s.source_format_snapshot().map(|fmt| match fmt.dominant {
                LineEnding::Lf => "LF",
                LineEnding::CrLf => "CRLF",
                LineEnding::Cr => "CR",
            })
        }) {
            return label;
        }
        if let Ok(Ok(bytes)) = self.with_session(|s| {
            let sample_end = s.len().min(64 * 1024);
            s.read_range(0..sample_end)
        }) {
            let (mut crlf, mut lf, mut cr) = (0usize, 0usize, 0usize);
            let mut idx = 0usize;
            while idx < bytes.len() {
                match bytes[idx] {
                    b'\r' if bytes.get(idx + 1) == Some(&b'\n') => {
                        crlf += 1;
                        idx += 2;
                    }
                    b'\r' => {
                        cr += 1;
                        idx += 1;
                    }
                    b'\n' => {
                        lf += 1;
                        idx += 1;
                    }
                    _ => idx += 1,
                }
            }
            if crlf > 0 && crlf >= lf && crlf >= cr {
                return "CRLF";
            }
            if cr > 0 && cr > lf && cr > crlf {
                return "CR";
            }
        }
        "LF"
    }

    /// Reads an immutable UTF-8 byte range from the shared store.
    pub fn read_range(&self, range: Range<u64>) -> Result<Vec<u8>, PagedDocumentError> {
        self.with_session(|s| s.read_range(range))
            .map_err(|error| PagedDocumentError::InvalidTransaction(error.to_string()))?
    }

    /// Reads a cancellable byte range for background tasks.
    pub fn read_range_cancellable(
        &self,
        range: Range<u64>,
        cancellation: &SearchCancellation,
    ) -> Result<Vec<u8>, PagedDocumentError> {
        self.with_session(|s| s.read_range_cancellable(range, cancellation))
            .map_err(|error| PagedDocumentError::InvalidTransaction(error.to_string()))?
    }

    /// Executes full-document search across Resident or Paged store.
    pub fn search(
        &self,
        query: &str,
        options: SearchOptions,
        cancellation: &SearchCancellation,
    ) -> Result<Vec<SearchMatch>, PagedDocumentError> {
        self.with_session(|s| s.search(query, options, cancellation))
            .map_err(|error| PagedDocumentError::InvalidTransaction(error.to_string()))?
    }

    /// Queries external disk change status relative to the opened baseline.
    pub fn external_change(&self) -> Result<ExternalChange, PagedDocumentError> {
        self.with_session(DocumentSession::external_change)
            .map_err(|error| PagedDocumentError::InvalidTransaction(error.to_string()))?
    }

    pub(super) fn lock_controller(&self) -> Result<MutexGuard<'_, DocumentController>> {
        self.handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }

    pub(super) fn with_session<T>(&self, f: impl FnOnce(&DocumentSession) -> T) -> Result<T> {
        let controller = self.lock_controller()?;
        Ok(f(controller.session()))
    }
}

impl BoundedSourceReader for SharedSourceDocument {
    fn line_range(&self, line: u64) -> Option<Range<u64>> {
        SharedSourceDocument::line_range(self, line)
    }

    fn read_range(&self, range: Range<u64>) -> Result<Vec<u8>, PagedDocumentError> {
        SharedSourceDocument::read_range(self, range)
    }
}

impl Drop for SharedSourceDocument {
    fn drop(&mut self) {
        let Some(lease) = self.lease.take() else {
            return;
        };
        if let Ok(mut controller) = self.handle.lock() {
            controller.close_view(self.view_id);
        }
        self.registered.store(false, Ordering::Release);
        drop(lease);
    }
}

#[cfg(test)]
#[path = "../../tests/unit/shared_doc_lease.rs"]
mod tests;

fn shared_recovery_state(handle: &DocumentHandle) -> Result<Arc<SharedRecoveryState>> {
    if let Some(existing) = handle
        .shared_extension::<SharedRecoveryState>()
        .map_err(|error| anyhow::anyhow!(error.to_string()))?
    {
        return Ok(existing);
    }
    handle
        .install_shared_extension(Arc::new(SharedRecoveryState::new()))
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}
