// @author kongweiguang

//! Document session runtime: the unified authoritative state over Resident Rope and Paged PieceDocument.

use std::io::{Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub use gmark_document::atomic_write;
use gmark_document::{
    DocumentError, LineEnding, LineEndingStatus, SourceFormatSnapshot, SourceFormatSummary,
};
use gmark_document_core::{
    DocumentBackendKind, DocumentFormat, DocumentProfile, DocumentRevision, DocumentSnapshot,
    DocumentViewId, EditError, FormatId, FormatRegistry, LoadingLimits, OpenError, OpenPlan,
    OpenReason, TextEncoding, Transaction,
};
use gmark_paged_document::{
    EncodedSavePlan, ExternalChange, FileSource, LineIndex, PagedDocument, PagedDocumentError,
    SearchCancellation, SearchMatch, SearchOptions, ViewportRequest, ViewportSnapshot,
    file_content_digest_within_budget,
};
use thiserror::Error;

mod controller;
mod external_sync;
mod recovery;
mod resident;
#[path = "save_snapshot.rs"]
mod save_snapshot;
#[path = "session_io.rs"]
mod session_io;

pub use controller::{
    ControllerError, DocumentCommand, DocumentController, DocumentEvent, DocumentEventSubscription,
    DocumentHandle, DocumentId, DocumentLease, DocumentRegistry, DocumentRegistryKey,
    DocumentStateSnapshot, DocumentViewInstanceId, RegistryOpen, SaveAsReservation,
    SaveAsReserveOutcome, SaveFailureCode, SaveStateCallbackRegistration, SaveStateNotification,
    TransactionId, WeakDocumentHandle,
};
pub use external_sync::{
    ExternalConflictReason, ExternalSyncResolution, MAX_AUTO_MERGE_BYTES, MAX_AUTO_MERGE_LINES,
    MAX_BASELINE_DIGEST_BYTES, ThreeWayMergeOutcome, diff_to_source_edits, merge_three_way,
    normalize_external_text,
};
pub use recovery::{
    RecoveredResidentDocument, RecoveredResidentJournal, ResidentFileFingerprint,
    ResidentRecoveryError, ResidentRecoveryJournal, ResidentRecoveryReadStatus,
    ResidentRecoverySelection, cleanup_resident_recovery_artifacts, fingerprint_resident_file,
    load_resident_recovery_documents, load_resident_recovery_journals,
    replay_resident_recovery_journal, replay_resident_recovery_journal_with_metadata,
};
pub use resident::ResidentDocument;
pub use save_snapshot::DocumentSaveSnapshot;
use save_snapshot::paged_identity_for_save;

/// Low-copy read-only view of the persisted baseline; text is materialized within budget only when external comparison/merge needs it.
#[derive(Clone)]
pub enum DocumentBaselineSnapshot {
    Snapshot(gmark_document::DocumentSnapshot),
    Text(Arc<str>),
}

impl DocumentBaselineSnapshot {
    /// Materialize normalized text for three-way merge or equivalence comparison; only call when triggered by external events and within budget.
    pub fn to_text(&self) -> String {
        match self {
            Self::Snapshot(snapshot) => snapshot.text(),
            Self::Text(text) => text.as_ref().to_owned(),
        }
    }
}

/// File identity validated at open time. The backend type is not part of the persistent identity and must be re-planned on every open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileIdentity {
    pub canonical_path: PathBuf,
    pub len: u64,
    pub modified_nanos: Option<u128>,
    pub platform_id: Option<Arc<str>>,
}

/// Whether the save event and the target path recorded by the view point to the same disk location.
///
/// Windows save identity may carry a canonical `\\?\` prefix while views keep the plain path from open time;
/// this only performs canonicalize/absolute and verbatim-prefix normalization for idempotent post-save cleanup,
/// so the same save cannot run checkpoint twice via host confirmation plus a late `Saved` poll.
pub fn same_saved_target_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    let normalize = |path: &Path| {
        let resolved = std::fs::canonicalize(path)
            .or_else(|_| std::path::absolute(path))
            .unwrap_or_else(|_| path.to_path_buf());
        strip_verbatim_prefix(resolved)
    };
    let left = normalize(left);
    let right = normalize(right);
    if cfg!(windows) {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    } else {
        left == right
    }
}

#[cfg(windows)]
/// Windows long paths and canonical identity may carry the `\\?\` prefix on only one side; both drive and UNC forms are normalized.
fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path;
    };
    let Some(stripped) = raw.strip_prefix(r"\\?\") else {
        return path;
    };
    if let Some(unc) = stripped.strip_prefix("UNC\\") {
        return PathBuf::from(format!(r"\\{unc}"));
    }
    let bytes = stripped.as_bytes();
    let is_drive_path =
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    if is_drive_path {
        PathBuf::from(stripped)
    } else {
        path
    }
}

#[cfg(not(windows))]
/// Non-Windows paths need no verbatim-prefix handling.
fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

impl From<&gmark_paged_document::FileIdentity> for FileIdentity {
    fn from(value: &gmark_paged_document::FileIdentity) -> Self {
        Self {
            canonical_path: value.path.clone(),
            len: value.len,
            modified_nanos: value.modified_nanos,
            platform_id: value
                .os_file_id
                .as_ref()
                .map(|value| Arc::<str>::from(format!("{value:?}"))),
        }
    }
}

/// Explicit sum type of the two known backends; format Providers must not branch view capabilities on it.
#[derive(Clone)]
pub enum DocumentStore {
    Resident(Box<ResidentDocument>),
    Paged(Box<PagedDocument>),
}

impl DocumentStore {
    pub const fn kind(&self) -> DocumentBackendKind {
        match self {
            Self::Resident(_) => DocumentBackendKind::Resident,
            Self::Paged(_) => DocumentBackendKind::Paged,
        }
    }

    pub fn revision(&self) -> DocumentRevision {
        match self {
            Self::Resident(document) => DocumentRevision(document.revision()),
            Self::Paged(document) => DocumentRevision(document.revision()),
        }
    }

    pub fn snapshot(&self) -> Arc<dyn DocumentSnapshot> {
        match self {
            Self::Resident(document) => document.snapshot(),
            Self::Paged(document) => Arc::new((**document).clone()),
        }
    }

    /// Ordinary transactions keep individual undo boundaries; even for a stale revision, close the backend typing group first.
    fn apply_transaction(&mut self, transaction: &Transaction) -> Result<(), SessionEditError> {
        if transaction.base_revision != self.revision() {
            self.break_typing_group();
            return Err(SessionEditError::Edit(EditError::StaleRevision {
                expected: self.revision(),
                actual: transaction.base_revision,
            }));
        }
        match self {
            Self::Resident(document) => document
                .apply_transaction(transaction)
                .map_err(SessionEditError::Resident),
            Self::Paged(document) => apply_paged_transaction(document, transaction),
        }
    }

    /// Only transactions explicitly approved by the Controller may join continuous-typing undo groups.
    fn apply_typing_transaction(
        &mut self,
        transaction: &Transaction,
        group_id: gmark_document_core::TypingGroupId,
    ) -> Result<(), SessionEditError> {
        if transaction.base_revision != self.revision() {
            self.break_typing_group();
            return Err(SessionEditError::Edit(EditError::StaleRevision {
                expected: self.revision(),
                actual: transaction.base_revision,
            }));
        }
        match self {
            Self::Resident(document) => document
                .apply_typing_transaction(transaction, group_id)
                .map_err(SessionEditError::Resident),
            Self::Paged(document) => {
                apply_paged_typing_transaction(document, transaction, group_id)
            }
        }
    }

    /// Close typing-merge eligibility in both backends while keeping existing undo/redo entries.
    fn break_typing_group(&mut self) {
        match self {
            Self::Resident(document) => document.source_document_mut().break_typing_group(),
            Self::Paged(document) => document.break_typing_group(),
        }
    }
}

/// The single authoritative body state of a shared document. View active mode, selection, and scrolling are not part of the session;
/// they are managed by DocumentController keyed by DocumentViewInstanceId.
#[derive(Clone)]
pub struct DocumentSession {
    pub profile: DocumentProfile,
    /// Open format identifier bound to the current session; independent of legacy `profile.format` it precisely distinguishes Typst/SVG and other formats.
    format_id: FormatId,
    pub store: DocumentStore,
    pub dirty: bool,
    pub file_identity: FileIdentity,
    pub loading_limits: LoadingLimits,
    persisted_encoding: TextEncoding,
    /// Source format snapshot of the Resident persisted baseline; used to distinguish unsaved metadata dirty state from newline/format-only changes.
    persisted_source_format: Option<SourceFormatSnapshot>,
    /// O(1) format summary of the persisted baseline for high-frequency metadata-dirty checks, avoiding repeated scanning/copying of endings.
    persisted_format_summary: Option<SourceFormatSummary>,
    /// Non-body format dirty marker left by explicit format operations (normalize/restore format); ordinary line insertion/deletion does not set it.
    format_metadata_dirty: bool,
    resident_growth_reason: Option<OpenReason>,
    allowed_views: Arc<[DocumentViewId]>,
    /// Whether the persisted baseline provably corresponds to the disk content of the last open/save; crash-recovery initially dirty sessions lack this baseline.
    baseline_trusted: bool,
    /// SHA-256 of the baseline raw disk bytes; proves content identity even when identity metadata is equal or only the timestamp changed.
    baseline_digest: Option<gmark_paged_document::FileDigest>,
}

impl DocumentSession {
    /// Establish the save baseline from the body at open time, so concurrent writes cannot bind the digest to newer content that was never displayed.
    pub fn new(
        profile: DocumentProfile,
        store: DocumentStore,
        plan: OpenPlan,
        file_identity: FileIdentity,
    ) -> Result<Self, OpenError> {
        if store.kind() != plan.backend {
            return Err(OpenError::BackendMismatch {
                planned: plan.backend,
                actual: store.kind(),
            });
        }
        let loading_limits = plan.limits;
        let allowed_views: Arc<[DocumentViewId]> = plan
            .allowed_views
            .into_iter()
            .map(|descriptor| descriptor.id)
            .collect::<Vec<_>>()
            .into();
        if !allowed_views.contains(&plan.initial_view) {
            return Err(OpenError::InitialViewUnavailable(plan.initial_view));
        }
        let persisted_encoding = profile.encoding.clone();
        let persisted_source_format = match &store {
            DocumentStore::Resident(document) => Some(document.source_document().source_format()),
            DocumentStore::Paged(_) => None,
        };
        let persisted_format_summary = persisted_source_format.as_ref().map(format_summary);
        let baseline_digest = if let DocumentStore::Resident(document) = &store {
            // The digest must come from the same data that constructed the body; a reopen path could read a later generation of the file.
            if file_identity.len <= MAX_BASELINE_DIGEST_BYTES {
                document.encoded_bytes().ok().map(|bytes| {
                    // Import may preselect a new save encoding. Original UTF-8 input still computes the baseline with the original endings and BOM;
                    // conversion results not yet written must not be treated as disk content.
                    if bytes.len() as u64 != file_identity.len {
                        let original = document.source_document().serialized_bytes();
                        if original.len() as u64 == file_identity.len {
                            return gmark_paged_document::digest_bytes(&original);
                        }
                    }
                    gmark_paged_document::digest_bytes(&bytes)
                })
            } else {
                None
            }
        } else if file_identity.len <= MAX_BASELINE_DIGEST_BYTES {
            // Small-file baseline digests come from actual old disk bytes; large files are not fully read unbounded at open time,
            // falling back to watcher/backend conservative rules and paged source-handle change detection.
            file_content_digest_within_budget(
                &file_identity.canonical_path,
                MAX_BASELINE_DIGEST_BYTES,
            )
            .ok()
            .flatten()
        } else {
            None
        };
        let format_id = profile.format.format_id();
        Ok(Self {
            profile,
            format_id,
            store,
            dirty: false,
            file_identity,
            loading_limits,
            persisted_encoding,
            persisted_source_format,
            persisted_format_summary,
            format_metadata_dirty: false,
            resident_growth_reason: None,
            allowed_views,
            baseline_trusted: true,
            baseline_digest,
        })
    }

    pub fn allowed_views(&self) -> &[DocumentViewId] {
        &self.allowed_views
    }

    /// Return the canonical open format identifier bound to the current session, so multi-format plugins and recovery flows identify the document type precisely.
    pub fn format_id(&self) -> &FormatId {
        &self.format_id
    }

    /// Whether the current session uses the Resident backend; in-place format rebinding is only allowed on Resident documents.
    pub fn is_resident(&self) -> bool {
        matches!(self.store, DocumentStore::Resident(_))
    }

    /// Update the format identifier, compatible profile, and allowed views in place only on the Resident backend, preserving body, revision, undo stack, and save baseline.
    pub(crate) fn rebind_resident_format(
        &mut self,
        format_id: FormatId,
    ) -> Result<(), SessionEditError> {
        if !self.is_resident() {
            return Err(SessionEditError::Resident(
                "format rebinding requires a resident backend".to_owned(),
            ));
        }
        let allowed_views: Arc<[DocumentViewId]> = FormatRegistry::builtin_default()
            .get(format_id.as_str())
            .map(|descriptor| {
                descriptor
                    .allowed_views
                    .iter()
                    .map(|view| view.id.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| vec![DocumentViewId::source()])
            .into();
        self.profile.format = format_id
            .to_legacy_document_format()
            .unwrap_or(DocumentFormat::PlainText);
        self.format_id = format_id;
        self.allowed_views = allowed_views;
        Ok(())
    }

    /// Whether the persisted baseline is trusted; recovery sessions or baseline-less Paged bindings conservatively refuse automatic three-way merge.
    pub fn baseline_trusted(&self) -> bool {
        self.baseline_trusted
    }

    /// Mark the current persisted baseline as unusable for auto-merge; dirty and undo history are unchanged, and the digest that cannot represent old disk content
    /// is dropped, so crash-recovered body is never mistaken for the disk baseline.
    pub fn mark_baseline_untrusted(&mut self) {
        self.baseline_trusted = false;
        self.baseline_digest = None;
    }

    /// Whether there are unsaved local encoding or source-format (newline/BOM) metadata modifications;
    /// ordinary line insertion/deletion only changes the length of the endings vector and inherits neighbor/dominant newline style, which is not a format modification;
    /// explicit encoding change, newline normalization, or format restore must still retain dirty state.
    pub fn metadata_dirty(&self) -> bool {
        if self.profile.encoding != self.persisted_encoding {
            return true;
        }
        let Some(document) = self.resident_source_document() else {
            return false;
        };
        let Some(persisted) = self.persisted_format_summary else {
            return false;
        };
        let current = document.source_format_summary();
        if current.utf8_bom != persisted.utf8_bom {
            return true;
        }
        if self.is_pristine() {
            return current != persisted || self.format_metadata_dirty;
        }
        self.format_metadata_dirty || format_style_mismatch(current, persisted)
    }

    /// Auto-merge only proceeds when the disk format is provably compatible with the persisted baseline, avoiding erasing external format modifications.
    pub fn external_format_compatible(&self, disk_text: &str) -> bool {
        let Some(baseline) = self.persisted_source_format.as_ref() else {
            return false;
        };
        let disk = gmark_document::SourceDocument::new(disk_text).source_format();
        if baseline.utf8_bom != disk.utf8_bom {
            return false;
        }
        let baseline_summary = format_summary(baseline);
        let disk_summary = format_summary(&disk);
        if baseline_summary.line_endings == LineEndingStatus::Mixed
            || disk_summary.line_endings == LineEndingStatus::Mixed
        {
            return baseline.endings == disk.endings;
        }
        !format_style_mismatch(disk_summary, baseline_summary)
    }

    /// After undo/redo, recompute the explicit format dirty marker from before/after summaries; ordinary undo keeps other format state,
    /// while undoing a normalize/restore-format clears metadata differences that no longer exist.
    fn refresh_format_metadata_dirty_after_history(
        &mut self,
        before_summary: Option<SourceFormatSummary>,
    ) {
        let Some(document) = self.resident_source_document() else {
            self.format_metadata_dirty = false;
            return;
        };
        let Some(persisted) = self.persisted_format_summary else {
            self.format_metadata_dirty = false;
            return;
        };
        let current = document.source_format_summary();
        if self.is_pristine() {
            let full_mismatch = self
                .resident_source_document()
                .zip(self.persisted_source_format.as_ref())
                .is_some_and(|(document, format)| document.source_format() != *format);
            self.format_metadata_dirty = current != persisted || full_mismatch;
        } else if before_summary != Some(current) {
            self.format_metadata_dirty = format_style_mismatch(current, persisted);
        }
    }

    /// Return the content digest of the current session serialized with the save encoding/format; used for the Resident identical-content guard against incorrect clearing.
    pub fn serialized_content_digest(&self) -> Option<gmark_paged_document::FileDigest> {
        self.serialized_bytes()
            .ok()
            .map(|bytes| gmark_paged_document::digest_bytes(&bytes))
    }

    /// Return the current raw disk baseline digest; only present when the baseline provably matches disk content.
    pub fn baseline_digest(&self) -> Option<gmark_paged_document::FileDigest> {
        self.baseline_digest
    }

    /// Return the persisted baseline view only for the Resident backend; Paged large files keep no materializable full-text baseline.
    pub fn baseline_content(&self) -> Option<DocumentBaselineSnapshot> {
        match &self.store {
            DocumentStore::Resident(document) => Some(document.baseline_content()),
            DocumentStore::Paged(_) => None,
        }
    }

    pub fn resident_source_document(&self) -> Option<&gmark_document::SourceDocument> {
        match &self.store {
            DocumentStore::Resident(document) => Some(document.source_document()),
            DocumentStore::Paged(_) => None,
        }
    }

    fn resident_source_document_mut(&mut self) -> Option<&mut gmark_document::SourceDocument> {
        match &mut self.store {
            DocumentStore::Resident(document) => Some(document.source_document_mut()),
            DocumentStore::Paged(_) => None,
        }
    }

    pub fn resident_snapshot(&self) -> Option<gmark_document::DocumentSnapshot> {
        self.resident_source_document()
            .map(|document| document.snapshot())
    }

    pub fn source_format_snapshot(&self) -> Option<gmark_document::SourceFormatSnapshot> {
        self.resident_source_document()
            .map(|document| document.source_format())
    }

    pub fn paged_source(&self) -> Result<Option<FileSource>, PagedDocumentError> {
        match &self.store {
            DocumentStore::Resident(_) => Ok(None),
            DocumentStore::Paged(document) => document.prepared_source().map(Some),
        }
    }

    pub fn structured_source(&self) -> Result<Option<FileSource>, PagedDocumentError> {
        self.paged_source()
    }

    pub fn refresh_resident_source_state(&mut self) {
        let metadata_dirty = self.metadata_dirty();
        if let DocumentStore::Resident(document) = &mut self.store {
            document.refresh_source_state();
            let content_pristine = document.is_pristine();
            self.dirty = !content_pristine || metadata_dirty;
        }
        self.refresh_resident_profile();
    }
}

/// Compress a full source-format snapshot into an O(1) metadata summary; only called at low-frequency points like open/save.
fn format_summary(format: &SourceFormatSnapshot) -> SourceFormatSummary {
    SourceFormatSummary {
        utf8_bom: format.utf8_bom,
        dominant: format.dominant,
        line_endings: format.line_ending_status(),
    }
}

/// After body modification, compare only newline style for explicit metadata changes; under the same Uniform/None style,
/// inserting/deleting lines only changes counts and must not trigger a metadata conflict; Mixed-to-Uniform deletion is distinguished by the explicit dirty marker.
fn format_style_mismatch(current: SourceFormatSummary, persisted: SourceFormatSummary) -> bool {
    match (persisted.line_endings, current.line_endings) {
        (LineEndingStatus::Uniform(a), LineEndingStatus::Uniform(b)) => a != b,
        (LineEndingStatus::Uniform(_), LineEndingStatus::Mixed) => true,
        (LineEndingStatus::Mixed, LineEndingStatus::Uniform(_)) => false,
        (LineEndingStatus::Mixed, LineEndingStatus::Mixed) => false,
        (_, _) => current.dominant != persisted.dominant,
    }
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum SessionEditError {
    #[error(transparent)]
    Edit(#[from] EditError),
    #[error("Resident transaction 失败: {0}")]
    Resident(String),
    #[error("Resident 文档操作失败: {0}")]
    ResidentDocument(#[source] DocumentError),
    #[error("Paged transaction 失败: {0}")]
    Paged(String),
}

fn apply_paged_transaction(
    document: &mut PagedDocument,
    transaction: &Transaction,
) -> Result<(), SessionEditError> {
    document
        .apply_transaction(transaction)
        .map_err(|error| SessionEditError::Paged(error.to_string()))
}

/// Feed the Controller-approved typing group into PieceTree history, keeping the ordinary Paged stale validation.
fn apply_paged_typing_transaction(
    document: &mut PagedDocument,
    transaction: &Transaction,
    group_id: gmark_document_core::TypingGroupId,
) -> Result<(), SessionEditError> {
    document
        .apply_typing_transaction(transaction, group_id)
        .map_err(|error| SessionEditError::Paged(error.to_string()))
}

#[cfg(test)]
#[path = "../tests/unit/session.rs"]
mod tests;
