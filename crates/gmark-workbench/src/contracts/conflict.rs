// @author kongweiguang

//! Observation of external conflicts and the host port contract for protected writes.
//!
//! The entry/save dialog box for B only reads conflicting snapshots and executes frozen target
//! actions through this contract. It does not directly access `DocumentController` or the disk. The
//! specific security implementation is provided by the root package documentation service and
//! installed as GPUI Global. The type only describes the binding facts; it does not carry any UI
//! state or difference calculations. This prevents the workbench from relying on the root package
//! for implementation.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gmark_document_core::DocumentRevision;
use gmark_document_runtime::{DocumentId, FileIdentity};

use crate::document_diff::DiffCapture;

/// Conflicting user-visible categories: modifications to disk content (with unclear reasons), and deletion of disk files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConflictKind {
    Modified,
    Deleted,
}

/// A snapshot of the conflict obtained through reobservation; `disk_identity` is only set to `Some` when the disk exists and is readable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictObservation {
    pub kind: ConflictKind,
    pub document_revision: DocumentRevision,
    pub path: PathBuf,
    pub disk_identity: Option<FileIdentity>,
}

/// Target bound during the opening of the save dialog box remains frozen. All subsequent write operations will re-evaluate the states of both ends based on this frozen state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictExpected {
    pub document_id: DocumentId,
    pub path: PathBuf,
    pub document_revision: DocumentRevision,
    pub disk_identity: Option<FileIdentity>,
    pub kind: ConflictKind,
}

/// Protection-related write operation failed. Category: `Stale`. Retry is prohibited for old bindings. Category: `Failed`. Editing can be retried after modification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictWriteError {
    /// The document/path, revisions, or disk identity has changed due to conflicts. No writing has occurred yet; it's necessary to re-examine or compare the situation again.
    Stale,
    /// Failed to save/encode or manage the gate: The original manuscript and drafts are retained, and the process can be retried.
    Failed(String),
}

impl fmt::Display for ConflictWriteError {
    /// The reason for the stable output is used by the localization module in B to directly display the reasons for failure, and to determine whether retrying is allowed or not.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stale => formatter.write_str("冲突目标已变化，请重新比较"),
            Self::Failed(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for ConflictWriteError {}

/// It handles conflicts related to secure ports involved in root injection process. This implementation must be thread-safe, and can be executed either in background threads or through UI callbacks.
pub trait ConflictHost: Send + Sync {
    /// Perform pure memory queries to determine the current conflict status. No disk I/O is involved; if the disk identity is unknown, `None` will be returned.
    fn conflict_state(&self, document_id: DocumentId, path: &Path) -> Option<ConflictObservation>;

    /// Rechecked shared documents and disks: Returning to `None` indicates that the conflicts have been resolved or the contents on both sides are now consistent.
    fn observe(
        &self,
        document_id: DocumentId,
        path: &Path,
    ) -> Result<Option<ConflictObservation>, String>;

    /// Captured differences between local edits and disk versions under frozen requests; returned errors for missing/inreadable targets.
    fn capture(&self, document_id: DocumentId, path: &Path) -> Result<DiffCapture, String>;

    /// Single confirmation for writing to disk and convergence: The draft is written to the disk, and the original text remains unchanged. Only the actually revised version will be returned.
    fn save_resolved(
        &self,
        expected: &ConflictExpected,
        local_identity: &FileIdentity,
        draft: &str,
    ) -> Result<DocumentRevision, ConflictWriteError>;

    /// Abandon local editing and install the disk version. After successful installation, clear any conflicts or corrupted files; do not modify the disk itself.
    fn reload_disk(&self, expected: &ConflictExpected) -> Result<(), ConflictWriteError>;

    /// Overwrite the modified disk with the current local content, or recreate the file using the "create_new" semantics after deletion from outside.
    fn overwrite(&self, expected: &ConflictExpected) -> Result<(), ConflictWriteError>;

    /// Overwrite the current content of the original document to create a **new** copy. Do not write back to the original document, and do not overwrite any existing targets. The original text content remains unchanged, and any conflicts are not resolved.
    fn save_copy(
        &self,
        expected: &ConflictExpected,
        destination: &Path,
    ) -> Result<(), ConflictWriteError>;

    /// After the document is saved or explicitly closed, the differences are cleared and the seeds and routes are restored. By default, no action is taken to ensure compatibility with lightweight test proxies.
    fn forget_document(&self, _document_id: DocumentId) {}
}

/// The handle is installed as a global conflict handle in GPUI; if not installed, B will use the original safe save/differences path.
#[derive(Clone)]
pub struct ConflictHostHandle {
    host: Arc<dyn ConflictHost>,
}

impl ConflictHostHandle {
    /// The conflict in the implementation of the packaging combination root is shared by the host, allowing B to have the same read-only/writable value in both the UI and callback scenarios.
    #[must_use]
    pub fn new(host: Arc<dyn ConflictHost>) -> Self {
        Self { host }
    }

    /// Return the reference to the underlying read-only port, so that the UI thread can query the current conflict status.
    #[must_use]
    pub fn host(&self) -> &dyn ConflictHost {
        self.host.as_ref()
    }

    /// Return the shared port reference for capturing tasks that require writing to disk or reloading across threads.
    #[must_use]
    pub fn host_arc(&self) -> Arc<dyn ConflictHost> {
        Arc::clone(&self.host)
    }

    /// Clear the differences in the cache on the host side for the specified documents, and restore the routing state.
    pub fn forget_document(&self, document_id: DocumentId) {
        self.host.forget_document(document_id);
    }
}

impl gpui::Global for ConflictHostHandle {}
