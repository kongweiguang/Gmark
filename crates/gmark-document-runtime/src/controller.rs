// @author kongweiguang

//! Public contract and shared state of the shared-document Controller and Registry.
//!
//! File, Watcher, Recovery and other adapters are provided by the application layer; this module
//! only serializes document commands, save requests, and generation validation. As a result,
//! windows can share the body, undo history, and save queue, while each DocumentTab still
//! exclusively owns selection, scrolling, and the active ViewMode. The concrete implementation is
//! split by lifecycle, commands, leases, and Registry into [`controller`], so a single entry file
//! does not carry unrelated implementation details.

// Reason: typed identity/path errors preserve recovery details across lock and transition boundaries; remove when the public error contract is boxed without losing those details.
#![allow(clippy::result_large_err)]
// Reason: the callback registry keeps its Send/Sync trait object inline for allocation-free registration; remove when the registry is factored into named callback aliases.
#![allow(clippy::type_complexity)]

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::Duration;

use gmark_document::{LineEnding, SourceFormatSnapshot};
use gmark_document_core::{
    DocumentMutationMap, DocumentRevision, SourceEdit, SourceSelection, TextEncoding, Transaction,
    TypingGroupId,
};
use gmark_paged_document::{FileSource, LineIndex};
use thiserror::Error;
use uuid::Uuid;

use crate::{
    DocumentSaveSnapshot, DocumentSession, DocumentStore, ExternalConflictReason,
    ExternalSyncResolution, FileIdentity, MAX_AUTO_MERGE_BYTES, SessionEditError,
    diff_to_source_edits, normalize_external_text,
};

/// Document identity writable into recovery records. Decoupled from the file path, so Save As does not rebuild the body identity.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct DocumentId(Uuid);

impl DocumentId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    pub const fn from_uuid(value: Uuid) -> Self {
        Self(value)
    }

    pub const fn uuid(self) -> Uuid {
        self.0
    }
}

impl Default for DocumentId {
    fn default() -> Self {
        Self::new()
    }
}

pub use gmark_document_core::DocumentViewInstanceId;

/// Caller-generated transaction identity, used to correlate state-change events with the original command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TransactionId(pub u64);

/// The single narrow write entry point of the Controller. UI/Provider never touch backend entities or write to disk directly.
#[derive(Clone)]
pub enum DocumentCommand {
    ApplyTransaction {
        view_id: DocumentViewInstanceId,
        transaction_id: TransactionId,
        transaction: Transaction,
        selection_before: SourceSelection,
        selection_after: SourceSelection,
    },
    ApplyTypingTransaction {
        view_id: DocumentViewInstanceId,
        transaction_id: TransactionId,
        transaction: Transaction,
        selection_before: SourceSelection,
        selection_after: SourceSelection,
        group_id: TypingGroupId,
    },
    NormalizeLineEndings {
        view_id: DocumentViewInstanceId,
        transaction_id: TransactionId,
        ending: LineEnding,
        selection_before: SourceSelection,
        selection_after: SourceSelection,
    },
    RestoreSourceFormat {
        view_id: DocumentViewInstanceId,
        transaction_id: TransactionId,
        format: SourceFormatSnapshot,
        selection_before: SourceSelection,
        selection_after: SourceSelection,
    },
    SetEncoding {
        view_id: DocumentViewInstanceId,
        transaction_id: TransactionId,
        encoding: TextEncoding,
    },
    /// Commit an IO-prepared append while validating the revision and file
    /// identity observed before the lock-free probe.
    AcceptExternalAppend {
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        source: FileSource,
        index: LineIndex,
        identity: FileIdentity,
    },
    /// Atomically install an IO-prepared session after validating the
    /// revision, identity, and dirty state observed before the load.
    ReloadPreparedDocument {
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        prepared: DocumentSession,
    },
    /// Reload after an explicit user decision to discard edits, while still
    /// rejecting any revision or file-identity change that happened during IO.
    ReloadPreparedDocumentAfterConfirmation {
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        prepared: DocumentSession,
    },
    /// Sync the on-disk identity baseline after the external watcher confirms a timestamp-only or same-content rewrite, without advancing revision or dirty.
    AdoptExternalBaselineIdentity {
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        backend_identity: gmark_paged_document::FileIdentity,
    },
    /// Resolve the conflict and return to clean when the unsaved local content matches the disk text, keeping the body and existing undo history.
    ResolveIdenticalExternalContent {
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        backend_identity: gmark_paged_document::FileIdentity,
        disk_digest: gmark_paged_document::FileDigest,
    },
    /// External refresh with no local modifications; after validating revision/identity, install the new disk session and map view selections as well as possible.
    InstallExternalReload {
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        prepared: DocumentSession,
    },
    /// Safe merge based on a reliable common baseline: the controller generates edits itself against current snapshot coordinates as a single undoable transaction,
    /// the baseline becomes the disk text and raw disk digest, and local dirty is preserved.
    ApplyExternalAutoMerge {
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        backend_identity: gmark_paged_document::FileIdentity,
        disk_text: String,
        disk_digest: gmark_paged_document::FileDigest,
        merged_text: String,
    },
    /// Update the baseline raw digest after the external watcher passes identity/content validation (append or format-equivalent refresh).
    RecordExternalBaselineDigest {
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        digest: gmark_paged_document::FileDigest,
    },
    /// The external watcher found a change that cannot be resolved automatically; only set the document-level conflict state without showing the legacy modal.
    ReportExternalConflict {
        reason: ExternalConflictReason,
    },
    Undo {
        view_id: DocumentViewInstanceId,
        transaction_id: TransactionId,
    },
    Redo {
        view_id: DocumentViewInstanceId,
        transaction_id: TransactionId,
    },
    /// Acknowledge the current shared body as discarded/persisted after the
    /// caller has made its close decision. The handle-level helper enforces
    /// that the caller owns the final lease before issuing this command.
    DiscardChanges {
        expected_revision: DocumentRevision,
    },
    /// Coalesced into "save the latest revision"; the actual IO is executed by the Save adapter after receiving the event.
    RequestSave,
    SaveSucceeded {
        revision: DocumentRevision,
        identity: FileIdentity,
    },
    SaveFailed {
        revision: DocumentRevision,
        code: SaveFailureCode,
    },
    ExternalConflict {
        identity: FileIdentity,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveFailureCode {
    Cancelled,
    Conflict,
    PermissionDenied,
    NoSpace,
    Uncertain,
    Other,
}

/// Controller events carry no body text, paths, or external error strings, making them suitable for status-bar, recovery, and security-diagnostic subscriptions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentEvent {
    RevisionChanged {
        sequence: u64,
        document_id: DocumentId,
        view_id: DocumentViewInstanceId,
        transaction_id: TransactionId,
        revision: DocumentRevision,
        dirty: bool,
        mutation: DocumentMutationMap,
        selection: SourceSelection,
    },
    DirtyChanged {
        sequence: u64,
        document_id: DocumentId,
        revision: DocumentRevision,
        dirty: bool,
    },
    Saved {
        sequence: u64,
        document_id: DocumentId,
        revision: DocumentRevision,
        dirty: bool,
        identity: FileIdentity,
    },
    IdentityChanged {
        sequence: u64,
        document_id: DocumentId,
        revision: DocumentRevision,
        identity: FileIdentity,
    },
    ExternalConflict {
        sequence: u64,
        document_id: DocumentId,
        revision: DocumentRevision,
        identity: FileIdentity,
    },
    /// Unresolved conflict detected by the watcher layer: views only update state and stop auto-save, without requesting a modal.
    ExternalSyncConflict {
        sequence: u64,
        document_id: DocumentId,
        revision: DocumentRevision,
        identity: FileIdentity,
        reason: ExternalConflictReason,
    },
    /// External sync has finished (ignored / identical-content resolution / silent refresh / auto-merge); views use this to clear conflict flags and restore state.
    ExternalSyncResolved {
        sequence: u64,
        document_id: DocumentId,
        revision: DocumentRevision,
        dirty: bool,
        identity: FileIdentity,
        resolution: ExternalSyncResolution,
    },
}

impl DocumentEvent {
    pub const fn sequence(&self) -> u64 {
        match self {
            Self::RevisionChanged { sequence, .. }
            | Self::DirtyChanged { sequence, .. }
            | Self::Saved { sequence, .. }
            | Self::IdentityChanged { sequence, .. }
            | Self::ExternalConflict { sequence, .. }
            | Self::ExternalSyncConflict { sequence, .. }
            | Self::ExternalSyncResolved { sequence, .. } => *sequence,
        }
    }
}

/// Serial queue for the writer. At most one "latest" pending revision may wait behind the in-flight save.
#[derive(Clone, Debug, Default)]
struct SaveQueue {
    in_flight: Option<DocumentSaveSnapshot>,
    pending: Option<DocumentSaveSnapshot>,
}

/// Side-effect coordinator of DocumentSession; it does not itself hold selection, scrolling, or projection state.
pub struct DocumentController {
    document_id: DocumentId,
    session: DocumentSession,
    save_queue: SaveQueue,
    events: VecDeque<DocumentEvent>,
    event_sequence: u64,
    views: BTreeMap<DocumentViewInstanceId, ViewRuntimeState>,
    undo_transactions: VecDeque<TransactionRuntimeRecord>,
    redo_transactions: Vec<TransactionRuntimeRecord>,
    active_typing_group: Option<ActiveTypingGroup>,
    next_transaction_id: u64,
    /// Document-wide recovery gate shared by Markdown, Source, and controller save requests.
    save_blocked_reason: Option<String>,
    /// The document-level external conflict state is held by the shared Controller, so multiple views do not lose it or each raise their own modal.
    external_conflict: Option<ExternalConflictReason>,
    /// Local snapshot taken before the auto-merge, so views can write an independent recovery copy of the pre-merge version.
    external_merge_backup: Option<DocumentSaveSnapshot>,
}

const MAX_EVENT_LOG: usize = 4_096;
/// Matches the backend history limit (`HISTORY_LIMIT = 1_024`) so undo metadata never grows unbounded.
const MAX_UNDO_TRANSACTIONS: usize = 1_024;

#[derive(Clone, Copy, Debug)]
struct ViewRuntimeState {
    selection: SourceSelection,
}

#[derive(Clone, Debug)]
struct TransactionRuntimeRecord {
    view_id: DocumentViewInstanceId,
    mutation: DocumentMutationMap,
    selection_before: SourceSelection,
    selection_after: SourceSelection,
    typing_group: Option<TypingGroupId>,
}

#[derive(Clone, Debug)]
struct ActiveTypingGroup {
    group_id: TypingGroupId,
    view_id: DocumentViewInstanceId,
    revision: DocumentRevision,
    selection_after: SourceSelection,
    mutation: DocumentMutationMap,
}

impl DocumentController {
    /// Clear grouping eligibility in both the Controller and backend, so old IDs cannot rejoin history after a boundary.
    fn break_typing_group(&mut self) {
        self.active_typing_group = None;
        self.session.break_typing_group();
    }

    /// Push undo metadata while maintaining a bounded ring consistent with backend history depth, discarding the oldest record when exceeded.
    fn push_undo_transaction(&mut self, record: TransactionRuntimeRecord) {
        if self.undo_transactions.len() >= MAX_UNDO_TRANSACTIONS {
            let excess = self.undo_transactions.len() - MAX_UNDO_TRANSACTIONS + 1;
            self.undo_transactions.drain(..excess);
        }
        self.undo_transactions.push_back(record);
    }
}

/// Document handle shared across windows. The lock covers only Controller state transitions; slow IO is executed by adapters outside the lock.
#[derive(Clone)]
pub struct DocumentHandle(Arc<DocumentHandleInner>);

#[derive(Clone, Default)]
pub struct WeakDocumentHandle(Weak<DocumentHandleInner>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveStateNotification {
    pub in_flight_revision: Option<DocumentRevision>,
    pub pending_revision: Option<DocumentRevision>,
}

pub struct SaveStateCallbackRegistration {
    handle: Weak<DocumentHandleInner>,
    id: usize,
    active: AtomicBool,
}

struct DocumentHandleInner {
    controller: Mutex<DocumentController>,
    leases: AtomicUsize,
    /// Serializes lease acquisition with lifecycle decisions that validate
    /// the global count. Releases stay lock-free so dropping a lease while a
    /// controller guard is held cannot form a lock cycle.
    lease_gate: Mutex<()>,
    registry: Mutex<Option<(Weak<RegistryInner>, DocumentRegistryKey)>>,
    last_lease_callback: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    save_state_callbacks: Mutex<BTreeMap<usize, Arc<dyn Fn(SaveStateNotification) + Send + Sync>>>,
    next_save_callback_id: AtomicUsize,
    /// Adapter state is anchored to the shared Controller rather than a view
    /// Entity, so document-scoped background work survives pane migration.
    shared_extensions: Mutex<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
}

/// Explicitly represents one open view's lifecycle lease on the shared document. Cloning the handle does not extend the lease;
/// the Registry may only remove the entry when the last lease is released.
pub struct DocumentLease {
    handle: DocumentHandle,
    released: AtomicBool,
}

/// The same canonical path is shared; distinct canonical paths of hard links are not shared, because atomic replacement breaks their link relationship.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DocumentRegistryKey {
    Untitled(DocumentId),
    File(PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryOpen {
    Existing,
    Inserted,
}

pub enum SaveAsReserveOutcome {
    Reserved(SaveAsReservation),
    Occupied {
        handle: DocumentHandle,
        lease: DocumentLease,
    },
}

/// Application-level Registry; opening the same file returns the same Handle, while each Tab still starts from its own ViewState.
pub struct DocumentRegistry {
    inner: Arc<RegistryInner>,
}

struct RegistryInner {
    documents: Mutex<BTreeMap<DocumentRegistryKey, Arc<RegistrySlot>>>,
}

struct RegistrySlot {
    state: Mutex<RegistrySlotState>,
    ready: Condvar,
}

enum RegistrySlotState {
    Opening,
    Ready(DocumentHandle),
    Reserved(DocumentHandle),
    Failed(ControllerError),
}

/// Temporary occupation of the Save As target key. If the atomic save fails or the reservation is dropped, the target
/// key is released automatically; once committed successfully it points to the original shared handle.
pub struct SaveAsReservation {
    registry: Weak<RegistryInner>,
    target: DocumentRegistryKey,
    source: DocumentHandle,
    committed: bool,
}

#[derive(Clone, Debug)]
pub struct DocumentStateSnapshot {
    pub document_id: DocumentId,
    pub revision: DocumentRevision,
    pub dirty: bool,
    pub identity: FileIdentity,
    pub sequence: u64,
    pub save_in_flight_revision: Option<DocumentRevision>,
    pub save_pending_revision: Option<DocumentRevision>,
    pub save: DocumentSaveSnapshot,
    pub external_conflict: Option<ExternalConflictReason>,
}

/// The subscription cursor only reads events after the sequence at creation; the Controller event log is not
/// drained among subscribers, so the snapshot and the first event have no loss window under the same mutex.
pub struct DocumentEventSubscription {
    /// Weakly held document handle: the subscription can be attached back to the handle as a shared_extension without forming a strong cycle.
    handle: WeakDocumentHandle,
    next_sequence: u64,
}

#[derive(Clone, Debug, Error)]
pub enum ControllerError {
    #[error(transparent)]
    Session(#[from] SessionEditError),
    #[error("document controller lock was poisoned")]
    Poisoned,
    #[error("document open failed: {0}")]
    OpenFailed(String),
    #[error("document opening timed out after {timeout_ms}ms: {key:?}")]
    OpenTimedOut {
        key: DocumentRegistryKey,
        timeout_ms: u64,
    },
    #[error(
        "document event subscription lagged: expected sequence {expected}, oldest retained {oldest}"
    )]
    SubscriptionLagged { expected: u64, oldest: u64 },
    #[error("document mutation map failed: {0}")]
    Mutation(String),
    #[error("document key is already occupied: {0:?}")]
    KeyOccupied(DocumentRegistryKey),
    #[error("document key is reserved by another save")]
    KeyReserved(DocumentRegistryKey),
    #[error("document is not registered")]
    DocumentNotRegistered,
    #[error("a last-lease callback is already registered")]
    LastLeaseCallbackRegistered,
    #[error("external transition expected revision {expected:?}, current revision is {actual:?}")]
    ExternalRevisionMismatch {
        expected: DocumentRevision,
        actual: DocumentRevision,
    },
    #[error("external transition expected identity {expected:?}, current identity is {actual:?}")]
    ExternalIdentityMismatch {
        expected: FileIdentity,
        actual: FileIdentity,
    },
    #[error("external transition requires a clean document")]
    DocumentDirty,
    #[error("discard requires the final document lease")]
    SharedDocumentStillLeased,
    #[error("save-as reservation is missing or already committed")]
    SaveAsReservationMissing,
    #[error("save completion for {actual:?} does not match in-flight save {expected:?}")]
    UnexpectedSaveCompletion {
        expected: Option<DocumentRevision>,
        actual: DocumentRevision,
    },
    #[error("save is blocked until recovery input is resolved: {0}")]
    SaveBlocked(String),
    #[error("document handle has been released")]
    DocumentReleased,
}

impl ControllerError {
    pub fn open_failed(message: impl Into<String>) -> Self {
        Self::OpenFailed(message.into())
    }

    pub fn source_document_error(&self) -> Option<&gmark_document::DocumentError> {
        match self {
            Self::Session(SessionEditError::ResidentDocument(error)) => Some(error),
            _ => None,
        }
    }
}

/// Replace the placeholder sequence supplied by mutation helpers only when an event enters the
/// bounded log, so every subscriber observes one monotonic source of truth.
fn with_sequence(event: DocumentEvent, sequence: u64) -> DocumentEvent {
    match event {
        DocumentEvent::RevisionChanged {
            document_id,
            view_id,
            transaction_id,
            revision,
            dirty,
            mutation,
            selection,
            ..
        } => DocumentEvent::RevisionChanged {
            sequence,
            document_id,
            view_id,
            transaction_id,
            revision,
            dirty,
            mutation,
            selection,
        },
        DocumentEvent::DirtyChanged {
            document_id,
            revision,
            dirty,
            ..
        } => DocumentEvent::DirtyChanged {
            sequence,
            document_id,
            revision,
            dirty,
        },
        DocumentEvent::Saved {
            document_id,
            revision,
            dirty,
            identity,
            ..
        } => DocumentEvent::Saved {
            sequence,
            document_id,
            revision,
            dirty,
            identity,
        },
        DocumentEvent::IdentityChanged {
            document_id,
            revision,
            identity,
            ..
        } => DocumentEvent::IdentityChanged {
            sequence,
            document_id,
            revision,
            identity,
        },
        DocumentEvent::ExternalConflict {
            document_id,
            revision,
            identity,
            ..
        } => DocumentEvent::ExternalConflict {
            sequence,
            document_id,
            revision,
            identity,
        },
        DocumentEvent::ExternalSyncConflict {
            document_id,
            revision,
            identity,
            reason,
            ..
        } => DocumentEvent::ExternalSyncConflict {
            sequence,
            document_id,
            revision,
            identity,
            reason,
        },
        DocumentEvent::ExternalSyncResolved {
            document_id,
            revision,
            dirty,
            identity,
            resolution,
            ..
        } => DocumentEvent::ExternalSyncResolved {
            sequence,
            document_id,
            revision,
            dirty,
            identity,
            resolution,
        },
    }
}

/// Build an inverse map from the immutable pre-edit snapshot so selections can be relocated
/// without retaining mutable backend state in the view layer.
fn build_mutation_map(
    transaction: &Transaction,
    snapshot: &dyn gmark_document_core::DocumentSnapshot,
) -> Result<DocumentMutationMap, ControllerError> {
    let mut inverse = Vec::with_capacity(transaction.edits.len());
    let mut delta = 0_i128;
    for edit in &transaction.edits {
        let removed = snapshot
            .read_range(edit.range.clone())
            .map_err(|error| ControllerError::Mutation(error.to_string()))?;
        let removed = String::from_utf8(removed)
            .map_err(|error| ControllerError::Mutation(error.to_string()))?;
        let start = if delta >= 0 {
            edit.range
                .start
                .checked_add(delta as u64)
                .ok_or_else(|| ControllerError::Mutation("selection coordinate overflow".into()))?
        } else {
            edit.range
                .start
                .checked_sub((-delta) as u64)
                .ok_or_else(|| ControllerError::Mutation("selection coordinate underflow".into()))?
        };
        let end = start
            .checked_add(edit.replacement.len() as u64)
            .ok_or_else(|| ControllerError::Mutation("selection coordinate overflow".into()))?;
        inverse.push(SourceEdit::new(start..end, removed));
        delta += edit.replacement.len() as i128 - (edit.range.end - edit.range.start) as i128;
    }
    Ok(DocumentMutationMap::with_inverse(
        &transaction.edits,
        &inverse,
    ))
}

/// Advance revisions through one checked helper so external transitions and edits share the same
/// overflow error instead of silently wrapping a persisted document generation.
fn next_revision(current: DocumentRevision) -> Result<DocumentRevision, ControllerError> {
    current
        .0
        .checked_add(1)
        .map(DocumentRevision)
        .ok_or_else(|| ControllerError::Mutation("document revision overflow".to_owned()))
}

#[path = "controller/commands.rs"]
mod commands;
#[path = "controller/core.rs"]
mod core;
#[path = "controller/handle.rs"]
mod handle;
#[path = "controller/registry.rs"]
mod registry;

#[cfg(test)]
#[path = "../tests/unit/controller.rs"]
mod tests;
