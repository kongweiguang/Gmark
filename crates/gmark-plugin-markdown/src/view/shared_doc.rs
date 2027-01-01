// @author kongweiguang

//! Shared Markdown document handle, lease management, and read-only queries built on `gmark-document-runtime`.
//!
//! Key invariants:
//! - Never clone multiple `DocumentLease`s: only `fork_view_instance` requests a new lease and a new `DocumentViewInstanceId`;
//! - When multiple `MarkdownView`s share one `DocumentHandle`, selections are maintained independently per `view_id` while body changes broadcast in real time;
//! - On Drop, the `view_id` is unregistered and the uniquely held `DocumentLease` released automatically, keeping close dedup counting exact.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use gmark_application::DocumentService;
use gmark_document::{DocumentSnapshot as ResidentDocumentSnapshot, LineEnding, SourceDocument};
use gmark_document_core::{
    DocumentBackendKind, DocumentFormat, DocumentProfile, DocumentRevision,
    DocumentSnapshot as CoreDocumentSnapshot, DocumentViewId, LoadingPolicy, OpenPolicyResolver,
    RecoveryAction, RecoveryRecord, SourceSelection, TextEncoding, Transaction,
};
use gmark_document_runtime::{
    DocumentController, DocumentEventSubscription, DocumentHandle, DocumentId, DocumentLease,
    DocumentSaveSnapshot, DocumentSession, DocumentStore, DocumentViewInstanceId,
    ExternalConflictReason, FileIdentity, ResidentDocument, WeakDocumentHandle,
};
use gmark_infrastructure::recovery::RecoveryJournal;
use gmark_paged_document::{
    FileSource, OpenProbe, OpenStrategy, ProbeOptions, prepare_utf8_source, probe_file,
};
use gmark_plugin_source::recovery::{RecoveryJob, SharedRecoveryState, SourceRecoveryJournal};

use super::projection_coordinator::{DocumentProjectionCoordinator, shared_projection_coordinator};
use super::shared_doc_live::{LiveRecoveryRegistry, SharedMutationLog, shared_mutation_log};
use super::shared_doc_ops::TypingCoalesceState;

pub use super::shared_doc_ops::{
    build_markdown_session_for_path, events_include_body_change, events_include_external_conflict,
    events_latest_external_conflict_sequence, events_latest_external_sync_conflict,
    events_latest_external_sync_resolution, events_saved_identity, markdown_encoding_label,
    markdown_format_id,
};

const RECOVERY_CONFIRM_TIMEOUT: Duration = Duration::from_secs(2);

/// Recovery-checkpoint wrapper hanging off the shared `DocumentHandle`, delegating Markdown requests to the single `SharedRecoveryState`
/// background worker shared with Source, avoiding a second journal and a separate cleanup channel.
pub struct MarkdownRecoveryCheckpointState {
    /// Weakly holds the shared handle, avoiding a strong reference cycle from the DocumentHandle back-holding it as a shared_extension.
    handle: WeakDocumentHandle,
    recovery: Arc<SharedRecoveryState>,
    context_configured: AtomicBool,
    checkpoint_count: AtomicU64,
    last_checkpoint_revision: AtomicU64,
}

impl MarkdownRecoveryCheckpointState {
    /// Construct the shared-state wrapper; the caller guarantees installation happens only once per `DocumentHandle`.
    fn new(handle: WeakDocumentHandle, recovery: Arc<SharedRecoveryState>) -> Self {
        Self {
            handle,
            recovery,
            context_configured: AtomicBool::new(false),
            checkpoint_count: AtomicU64::new(0),
            last_checkpoint_revision: AtomicU64::new(0),
        }
    }

    /// Rebind the raw `.journal` replayed during startup crash recovery to the shared worker, marking `recovered_from_crash`.
    pub fn attach_resumed_journal(&self, journal: RecoveryJournal) -> Result<()> {
        self.context_configured.store(false, Ordering::Release);
        self.recovery
            .attach_resumed_journal(
                None,
                None,
                SourceRecoveryJournal::Resident(Box::new(journal.into_resident_journal())),
            )
            .map_err(|error| anyhow::anyhow!("failed to attach markdown recovery journal: {error}"))
    }

    /// Return the shared crash-recovery protection flag, letting the shell register downcast-free queries per `DocumentId`.
    #[must_use]
    pub fn recovered_flag(&self) -> &Arc<AtomicBool> {
        self.recovery.recovered_flag()
    }

    /// Whether the document was opened from crash recovery and has not been explicitly saved yet.
    #[must_use]
    pub fn is_recovered_from_crash(&self) -> bool {
        self.recovery.is_recovered_from_crash()
    }

    /// Clear the crash-recovery protection marker after the user explicitly saves, reloads, or discards.
    pub fn clear_recovered_from_crash(&self) {
        self.recovery.clear_recovered_from_crash();
    }

    /// Whether the recovery state machine has entered the `Discarded` terminal state.
    #[must_use]
    pub fn is_discarded(&self) -> bool {
        self.recovery.is_discarded()
    }

    /// Immediately seal off all subsequent recovery writes, entering the `Discarded` terminal state.
    pub fn mark_discarded(&self) {
        self.recovery.mark_discarded();
    }

    /// Whether an active recovery journal or background worker is currently bound.
    #[must_use]
    pub fn has_active_journal(&self) -> bool {
        self.recovery.has_active_journal()
    }

    /// Whether the shared recovery background worker is running.
    #[must_use]
    pub fn has_active_worker(&self) -> bool {
        self.recovery.has_active_worker()
    }

    /// Wait for the shared recovery worker to acknowledge its current ordered queue.
    pub fn flush_and_confirm(&self, timeout: Duration) -> Result<()> {
        self.recovery
            .flush_and_confirm(timeout)
            .map_err(|error| anyhow::anyhow!(error))
    }

    /// Atomically rebind the current recovery session to the target format, optional source language, and view mode.
    ///
    /// Reuse the single background worker and journal without triggering a legacy `Configure` overwrite; only when an active worker already exists
    /// and the directory has not been synced are `recovery_dir`/`file_path` backfilled (`format_id` passed as `None`).
    // Reason: one-to-one correspondence with SharedRecoveryState::rebind_format fields; remove when the recovery layer converges onto a RebindFormatPayload parameter object.
    #[allow(clippy::too_many_arguments)]
    pub fn rebind_format(
        &self,
        recovery_dir: Option<&Path>,
        file_path: Option<&Path>,
        format_id: &str,
        source_language: Option<&str>,
        snapshot: DocumentSaveSnapshot,
        selection: SourceSelection,
        anchor_affinity: Option<gmark_document_core::SourceAffinity>,
        head_affinity: Option<gmark_document_core::SourceAffinity>,
        view_mode: &str,
        dirty: bool,
    ) -> Result<()> {
        if self.is_discarded() {
            bail!("markdown recovery session is discarded");
        }
        if recovery_dir.is_none() && !self.recovery.has_active_worker() {
            return Ok(());
        }
        let was_active = self.recovery.has_active_worker();
        if let Some(dir) = recovery_dir
            && was_active
            && !self.context_configured.load(Ordering::Acquire)
        {
            self.recovery
                .configure_recovery_context(
                    Some(dir.to_path_buf()),
                    file_path.map(Path::to_path_buf),
                    None,
                )
                .map_err(|error| anyhow::anyhow!(error))?;
            self.context_configured.store(true, Ordering::Release);
        }
        self.recovery
            .rebind_format(
                recovery_dir,
                file_path,
                format_id,
                source_language,
                snapshot,
                selection,
                anchor_affinity,
                head_affinity,
                view_mode,
                dirty,
            )
            .map_err(|error| anyhow::anyhow!(error))?;
        if !was_active && recovery_dir.is_some() && self.recovery.has_active_worker() {
            self.context_configured.store(true, Ordering::Release);
        }
        Ok(())
    }

    /// Record one recovery-state checkpoint (triggered after saving or discarding unsaved changes).
    pub fn record_checkpoint(&self, revision: u64, _path: Option<&Path>) {
        self.checkpoint_count.fetch_add(1, Ordering::AcqRel);
        self.last_checkpoint_revision
            .store(revision, Ordering::Release);
    }

    /// Start/configure the shared worker at view creation so subsequent edits share one ordered queue with the Source side.
    pub fn configure_worker_started(
        &self,
        recovery_dir: &Path,
        file_path: Option<&Path>,
        base_source: &str,
    ) -> Result<()> {
        if self.is_discarded() {
            return Ok(());
        }
        let revision = self.current_revision()?;
        let snapshot = self.snapshot_from_source(base_source, revision, file_path)?;
        self.ensure_worker_started(recovery_dir, file_path, &snapshot)
    }

    /// Start the worker by directly capturing the controller's immutable Rope/format snapshot; the main thread never materializes or diffs the full text.
    pub fn configure_worker_started_current(
        &self,
        recovery_dir: &Path,
        file_path: Option<&Path>,
    ) -> Result<()> {
        if self.is_discarded() {
            return Ok(());
        }
        let snapshot = self.capture_controller_snapshot(file_path)?;
        self.ensure_worker_started(recovery_dir, file_path, &snapshot)
    }

    /// Enqueue the current controller snapshot non-blockingly; serialization, format preservation, and disk writes stay in the shared worker.
    pub fn enqueue_dirty_current_snapshot(
        &self,
        recovery_dir: &Path,
        file_path: Option<PathBuf>,
        selection: SourceSelection,
        view_mode: &str,
    ) -> Result<()> {
        if self.is_discarded() {
            return Ok(());
        }
        let snapshot = self.capture_controller_snapshot(file_path.as_deref())?;
        let revision = snapshot.revision;
        self.ensure_worker_started(recovery_dir, file_path.as_deref(), &snapshot)?;
        let record = markdown_recovery_record(revision, Some(selection), Some(view_mode));
        self.recovery
            .enqueue(RecoveryJob::Record {
                revision,
                snapshot,
                record,
            })
            .map_err(|error| anyhow::anyhow!(error))
    }

    /// Synchronously wait for the worker to confirm the current snapshot write; the caller locks the controller only once while reading the snapshot.
    pub fn record_dirty_current_snapshot(
        &self,
        recovery_dir: &Path,
        file_path: Option<PathBuf>,
        selection: SourceSelection,
        view_mode: &str,
    ) -> Result<bool> {
        if self.is_discarded() {
            return Ok(false);
        }
        self.enqueue_dirty_current_snapshot(recovery_dir, file_path, selection, view_mode)?;
        self.recovery
            .flush_and_confirm(RECOVERY_CONFIRM_TIMEOUT)
            .map_err(|error| anyhow::anyhow!(error))?;
        Ok(true)
    }

    /// Enqueue the current dirty snapshot non-blockingly; used by debounced background scheduling without waiting for disk ACK on the UI thread.
    pub fn enqueue_dirty_snapshot(
        &self,
        recovery_dir: &Path,
        file_path: Option<PathBuf>,
        base_source: &str,
        current_source: &str,
        selection: SourceSelection,
        view_mode: &str,
    ) -> Result<()> {
        if self.is_discarded() {
            return Ok(());
        }
        let revision = self.current_revision()?;
        let base_snapshot =
            self.snapshot_from_source(base_source, revision, file_path.as_deref())?;
        self.ensure_worker_started(recovery_dir, file_path.as_deref(), &base_snapshot)?;
        let current_snapshot =
            self.snapshot_from_source(current_source, revision, file_path.as_deref())?;
        let record = markdown_recovery_record(revision, Some(selection), Some(view_mode));
        self.recovery
            .enqueue(RecoveryJob::Record {
                revision,
                snapshot: current_snapshot,
                record,
            })
            .map_err(|error| anyhow::anyhow!(error))
    }

    /// After the dirty-change debounce, actually write one crash-recovery journal record into `recovery_dir` and confirm via Flush.
    pub fn record_dirty_snapshot(
        &self,
        recovery_dir: &Path,
        file_path: Option<PathBuf>,
        base_source: &str,
        current_source: &str,
        selection: SourceSelection,
        view_mode: &str,
    ) -> Result<bool> {
        if self.is_discarded() {
            return Ok(false);
        }
        self.enqueue_dirty_snapshot(
            recovery_dir,
            file_path,
            base_source,
            current_source,
            selection,
            view_mode,
        )?;
        self.recovery
            .flush_and_confirm(RECOVERY_CONFIRM_TIMEOUT)
            .map_err(|error| anyhow::anyhow!(error))?;
        Ok(true)
    }

    /// Clean up the on-disk recovery journal via the shared worker after saving, reloading, or returning to a clean state.
    pub fn checkpoint_and_clear(
        &self,
        revision: u64,
        file_path: Option<&Path>,
        clean_source: String,
    ) -> Result<()> {
        self.clear_recovered_from_crash();
        self.record_checkpoint(revision, file_path);
        if !self.recovery.has_active_journal() {
            return Ok(());
        }
        let revision = DocumentRevision(revision);
        let snapshot = self.snapshot_from_source(&clean_source, revision, file_path)?;
        self.recovery
            .checkpoint_and_flush(revision, snapshot, None, Some(RECOVERY_CONFIRM_TIMEOUT))
            .map_err(|error| anyhow::anyhow!(error))
    }

    /// Clean the recovery journal with the current controller snapshot; the main thread no longer materializes the full clean_source text.
    pub fn checkpoint_current_and_clear(&self, file_path: Option<&Path>) -> Result<()> {
        self.clear_recovered_from_crash();
        if !self.recovery.has_active_journal() {
            let revision = self.current_revision()?;
            self.record_checkpoint(revision.0, file_path);
            return Ok(());
        }
        let snapshot = self.capture_controller_snapshot(file_path)?;
        let revision = snapshot.revision;
        self.record_checkpoint(revision.0, file_path);
        self.recovery
            .checkpoint_and_flush(revision, snapshot, None, Some(RECOVERY_CONFIRM_TIMEOUT))
            .map_err(|error| anyhow::anyhow!(error))
    }

    /// Clean the recovery journal using the exact saved-revision snapshot the caller confirmed inside the controller lock.
    ///
    /// Do not re-read the current revision after releasing the lock: if new input arrived meanwhile, the old save can only barrier on the old revision,
    /// and the new revision's recovery records must not be misjudged as stale and discarded.
    pub fn checkpoint_locked_snapshot_and_clear(
        &self,
        mut snapshot: DocumentSaveSnapshot,
        file_path: Option<&Path>,
    ) -> Result<()> {
        preserve_encoding_bom(&mut snapshot);
        if let Some(path) = file_path.filter(|path| !path.as_os_str().is_empty()) {
            snapshot.identity.canonical_path = path.to_path_buf();
        }
        let revision = snapshot.revision;
        self.clear_recovered_from_crash();
        self.record_checkpoint(revision.0, file_path);
        if !self.recovery.has_active_journal() {
            return Ok(());
        }
        self.recovery
            .checkpoint_and_flush(revision, snapshot, None, Some(RECOVERY_CONFIRM_TIMEOUT))
            .map_err(|error| anyhow::anyhow!(error))
    }

    /// Enter the `Discarded` terminal state and delete the on-disk recovery journal via the shared worker.
    pub fn discard_and_clear(
        &self,
        revision: u64,
        file_path: Option<&Path>,
        _clean_source: String,
    ) -> Result<()> {
        self.record_checkpoint(revision, file_path);
        if !self.recovery.has_active_journal() {
            self.mark_discarded();
            return Ok(());
        }
        self.recovery
            .discard_and_flush(RECOVERY_CONFIRM_TIMEOUT)
            .map_err(|error| anyhow::anyhow!(error))?;
        self.mark_discarded();
        Ok(())
    }

    /// Complete discard cleanup with the current controller snapshot, avoiding reading/serializing the full text for already-discarded content.
    pub fn discard_current_and_clear(&self, file_path: Option<&Path>) -> Result<()> {
        if !self.recovery.has_active_journal() {
            let revision = self.current_revision()?;
            self.record_checkpoint(revision.0, file_path);
            self.mark_discarded();
            return Ok(());
        }
        let revision = self.current_revision()?;
        self.record_checkpoint(revision.0, file_path);
        self.recovery
            .discard_and_flush(RECOVERY_CONFIRM_TIMEOUT)
            .map_err(|error| anyhow::anyhow!(error))?;
        self.mark_discarded();
        Ok(())
    }

    /// When the last holder closes, only enqueue the barrier asynchronously: dirty documents take a final snapshot then Flush; clean documents clear the journal on demand.
    /// Do not wait for ACK/join in Drop, avoiding blocking the UI on slow disks; the application exit gate can query Flush state.
    pub fn enqueue_close_barrier(
        &self,
        snapshot: DocumentSaveSnapshot,
        dirty: bool,
        selection: Option<SourceSelection>,
        view_mode: Option<&str>,
    ) {
        if self.is_discarded() || !self.recovery.begin_close_barrier() {
            return;
        }
        if dirty {
            if self.recovery.has_active_journal() {
                let record = markdown_recovery_record(snapshot.revision, selection, view_mode);
                if let Err(error) = self.recovery.enqueue(RecoveryJob::Record {
                    revision: snapshot.revision,
                    snapshot,
                    record,
                }) {
                    eprintln!(
                        "gmark-plugin-markdown: failed to enqueue close recovery snapshot: {error}"
                    );
                    return;
                }
                if let Err(error) = self.recovery.request_flush_async() {
                    eprintln!(
                        "gmark-plugin-markdown: failed to schedule close recovery flush: {error}"
                    );
                }
            }
            return;
        }
        if self.recovery.has_active_journal() {
            if self.recovery.journal_path().is_some() {
                if let Err(error) =
                    self.recovery
                        .checkpoint_and_flush_async(snapshot.revision, snapshot, false)
                {
                    eprintln!(
                        "gmark-plugin-markdown: failed to schedule close recovery checkpoint: {error}"
                    );
                }
            } else if let Err(error) = self.recovery.request_flush_async() {
                eprintln!(
                    "gmark-plugin-markdown: failed to schedule close recovery flush: {error}"
                );
            }
        }
    }

    /// Return the shared worker's most recent recovery error, for error visibility and retry entry points.
    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        self.recovery.last_error()
    }

    /// Whether the shared worker still retains failed commands waiting for in-order retry.
    #[must_use]
    pub fn has_failed_commands(&self) -> bool {
        self.recovery.has_failed_commands()
    }

    /// Return the number of retained failed commands.
    #[must_use]
    pub fn failed_command_count(&self) -> usize {
        self.recovery.failed_command_count()
    }

    /// Explicitly trigger one ordered retry of retained failed commands on the shared worker.
    pub fn retry_failed(&self, timeout: Duration) -> Result<()> {
        self.recovery
            .retry_failed(timeout)
            .map_err(|error| anyhow::anyhow!(error))
    }

    /// Return the pending Flush acknowledgement count, queried by the exit gate and regression tests.
    #[must_use]
    pub fn pending_flushes(&self) -> usize {
        self.recovery.pending_flushes()
    }

    /// Return the completed Flush acknowledgement count.
    #[must_use]
    pub fn completed_flushes(&self) -> u64 {
        self.recovery.completed_flushes()
    }

    /// Return the currently open on-disk recovery journal path (if any).
    #[must_use]
    pub fn journal_path(&self) -> Option<PathBuf> {
        self.recovery.journal_path()
    }

    /// Return the cumulative checkpoint count, verified by close/discard recovery regression tests.
    #[must_use]
    pub fn checkpoint_count(&self) -> u64 {
        self.checkpoint_count.load(Ordering::Acquire)
    }

    /// Return the document revision of the most recent checkpoint.
    #[must_use]
    pub fn last_checkpoint_revision(&self) -> u64 {
        self.last_checkpoint_revision.load(Ordering::Acquire)
    }

    fn ensure_worker_started(
        &self,
        recovery_dir: &Path,
        file_path: Option<&Path>,
        initial_snapshot: &DocumentSaveSnapshot,
    ) -> Result<()> {
        if self.is_discarded() {
            return Ok(());
        }
        let was_active = self.recovery.has_active_worker();
        let format_id = markdown_format_id();
        self.recovery
            .ensure_started_with_format(
                recovery_dir,
                file_path,
                initial_snapshot,
                Some(format_id.as_str()),
            )
            .map_err(|error| {
                anyhow::anyhow!("failed to start markdown recovery worker: {error}")
            })?;
        if !was_active {
            // A freshly started worker already carries the initial directory, path, and format; avoid enqueuing a redundant Configure.
            self.context_configured.store(true, Ordering::Release);
            return Ok(());
        }
        if !self.context_configured.load(Ordering::Acquire) {
            // With an already-active worker (e.g. a legacy journal rebound by recovery): only backfill when the worker has not recorded a format_id,
            // never overwrite a format rebind that already happened or is in progress.
            self.recovery
                .configure_recovery_context(
                    Some(recovery_dir.to_path_buf()),
                    file_path.map(Path::to_path_buf),
                    Some(format_id.as_str()),
                )
                .map_err(|error| anyhow::anyhow!(error))?;
            self.context_configured.store(true, Ordering::Release);
        }
        Ok(())
    }

    fn shared_handle(&self) -> Result<DocumentHandle> {
        self.handle
            .upgrade()
            .ok_or_else(|| anyhow::anyhow!("shared markdown document handle has been released"))
    }

    fn current_revision(&self) -> Result<DocumentRevision> {
        let handle = self.shared_handle()?;
        let controller = handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        Ok(DocumentRevision(controller.session().revision()))
    }

    /// Read-only capture of the current controller snapshot and view-path metadata on the main thread; format and body both remain immutable handles.
    pub(super) fn capture_controller_snapshot(
        &self,
        file_path: Option<&Path>,
    ) -> Result<DocumentSaveSnapshot> {
        let mut snapshot = self
            .shared_handle()?
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?
            .save_snapshot();
        preserve_encoding_bom(&mut snapshot);
        if let Some(path) = file_path.filter(|path| !path.as_os_str().is_empty()) {
            snapshot.identity.canonical_path = path.to_path_buf();
        }
        Ok(snapshot)
    }
}

impl MarkdownRecoveryCheckpointState {
    /// Legacy-API-compatible source-string snapshot construction; the new main-thread path uses capture_controller_snapshot.
    fn snapshot_from_source(
        &self,
        source: &str,
        revision: DocumentRevision,
        file_path: Option<&Path>,
    ) -> Result<DocumentSaveSnapshot> {
        let mut snapshot = self
            .shared_handle()?
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?
            .save_snapshot();
        preserve_encoding_bom(&mut snapshot);
        snapshot.revision = revision;
        if let Some(path) = file_path.filter(|path| !path.as_os_str().is_empty()) {
            snapshot.identity.canonical_path = path.to_path_buf();
        }
        let matches_current = snapshot
            .resident_baseline
            .as_ref()
            .is_some_and(|current| current.matches_text(source));
        if matches_current {
            return Ok(snapshot);
        }

        let document = SourceDocument::new(source);
        let newline_count = document
            .text()
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count();
        let source_format = snapshot
            .source_format
            .clone()
            .filter(|format| format.endings.len() == newline_count)
            .unwrap_or_else(|| document.source_format());
        let resident_snapshot = document.snapshot();
        snapshot.source_format = Some(source_format);
        preserve_encoding_bom(&mut snapshot);
        let snapshot_arc: Arc<dyn CoreDocumentSnapshot> = Arc::new(resident_snapshot.clone());
        snapshot.snapshot = snapshot_arc;
        snapshot.resident_baseline = Some(resident_snapshot);
        snapshot.paged_save_plan = None;
        Ok(snapshot)
    }
}

/// Construct a record carrying only the Resident snapshot: Markdown recovery writes the full immutable snapshot,
/// while the view mode is preserved via `DocumentViewId` so the original mode is restored after a crash reopen.
/// Controller source text is normalized without the BOM while the encoding retains it;
/// mirror the encoding BOM into the recovery format before journaling or checkpointing.
fn preserve_encoding_bom(snapshot: &mut DocumentSaveSnapshot) {
    if matches!(&snapshot.encoding, TextEncoding::Utf8 { bom: true })
        && let Some(format) = snapshot.source_format.as_mut()
    {
        format.utf8_bom = true;
    }
}

fn markdown_recovery_record(
    revision: DocumentRevision,
    selection: Option<SourceSelection>,
    view_mode: Option<&str>,
) -> RecoveryRecord {
    let view_id = view_mode
        .map(str::trim)
        .filter(|mode| !mode.is_empty())
        .map(DocumentViewId::new)
        .unwrap_or_else(DocumentViewId::source);
    RecoveryRecord {
        action: RecoveryAction::Transaction(Transaction::new(revision, Vec::new())),
        selection,
        view_id,
    }
}

/// Shared-document lease and view-instance handle bound to a single `MarkdownView`.
pub struct SharedMarkdownDocument {
    pub(super) handle: DocumentHandle,
    pub(super) lease: Option<DocumentLease>,
    pub(super) replaced: bool,
    pub(super) view_id: DocumentViewInstanceId,
    pub(super) owns_view_registration: bool,
    pub(super) registered: Arc<AtomicBool>,
    pub(super) recovery: Arc<MarkdownRecoveryCheckpointState>,
    pub(super) live_recovery: Arc<LiveRecoveryRegistry>,
    pub(super) live_mutations: Arc<SharedMutationLog>,
    pub(super) projection_coordinator: Arc<DocumentProjectionCoordinator>,
    pub(super) typing_state: Arc<Mutex<TypingCoalesceState>>,
}

impl Clone for SharedMarkdownDocument {
    /// For background-task read/write access; never copy `DocumentLease` to avoid polluting the active lease count.
    fn clone(&self) -> Self {
        Self {
            handle: self.handle.clone(),
            lease: None,
            replaced: self.replaced,
            view_id: self.view_id,
            owns_view_registration: false,
            registered: Arc::clone(&self.registered),
            recovery: Arc::clone(&self.recovery),
            live_recovery: Arc::clone(&self.live_recovery),
            live_mutations: Arc::clone(&self.live_mutations),
            projection_coordinator: Arc::clone(&self.projection_coordinator),
            typing_state: Arc::clone(&self.typing_state),
        }
    }
}

impl SharedMarkdownDocument {
    /// Register an independent view instance with an existing `DocumentHandle` and `DocumentLease`.
    pub fn from_handle(
        handle: DocumentHandle,
        lease: DocumentLease,
        view_id: DocumentViewInstanceId,
    ) -> Result<Self> {
        {
            let mut controller = handle
                .lock()
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            controller.register_view(view_id);
        }
        let recovery = shared_recovery_checkpoint(&handle)?;
        let live_recovery = shared_live_recovery(&handle)?;
        let live_mutations = shared_mutation_log(&handle)?;
        let projection_coordinator = shared_projection_coordinator(&handle)?;
        Ok(Self {
            handle,
            lease: Some(lease),
            replaced: false,
            view_id,
            owns_view_registration: true,
            registered: Arc::new(AtomicBool::new(true)),
            recovery,
            live_recovery,
            live_mutations,
            projection_coordinator,
            typing_state: Arc::new(Mutex::new(TypingCoalesceState::default())),
        })
    }

    /// Hand the uniquely held `DocumentLease` over to the embedded `SourceSurfaceView`, keeping zero double leases on the shared document.
    pub(super) fn take_lease(&mut self) -> Option<DocumentLease> {
        self.lease.take()
    }

    /// Mark that this view has been taken over in place by a new view during a cross-plugin switch; a later deferred `Drop` must no longer trigger the close recovery barrier.
    pub(super) fn mark_replaced(&mut self) {
        self.replaced = true;
    }

    /// Whether this view has been replaced in place by a new view.
    #[must_use]
    pub(super) fn is_replaced(&self) -> bool {
        self.replaced
    }

    /// Create a new unnamed resident Markdown document, blank or with the given initial text.
    pub fn new_untitled(initial_text: &str) -> Result<(Self, OpenProbe)> {
        let encoding = TextEncoding::Utf8 { bom: false };
        let line_count = initial_text.bytes().filter(|byte| *byte == b'\n').count() as u64 + 1;
        let len = initial_text.len() as u64;
        let profile = DocumentProfile {
            len,
            format: DocumentFormat::Markdown,
            encoding: encoding.clone(),
            estimated_lines: line_count,
            estimated_structural_units: 0,
        };
        let plan = OpenPolicyResolver.resolve(LoadingPolicy::default(), &profile);
        let paged_identity = gmark_paged_document::FileIdentity {
            path: PathBuf::new(),
            len,
            modified_nanos: None,
            os_file_id: None,
        };
        let resident =
            ResidentDocument::new(initial_text, encoding.clone(), paged_identity.clone());
        let session = DocumentSession::new(
            profile,
            DocumentStore::Resident(Box::new(resident)),
            plan,
            FileIdentity::from(&paged_identity),
        )
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        let handle = DocumentHandle::new(DocumentController::new(DocumentId::new(), session));
        let lease = handle.lease();
        let probe = OpenProbe {
            len,
            identity: paged_identity,
            options: ProbeOptions::default(),
            format: DocumentFormat::Markdown,
            encoding,
            strategy: OpenStrategy::Resident,
            force_safe_source: false,
            estimated_lines: line_count,
            estimated_structural_units: 0,
        };
        Ok((
            Self::from_handle(handle, lease, DocumentViewInstanceId::new())?,
            probe,
        ))
    }

    /// Open a Markdown file from disk; oversized Markdown beyond 16 MiB is degraded by `OpenRouter` to Paged Source.
    pub fn open_path(
        path: &Path,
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
        probe.format = DocumentFormat::Markdown;
        probe.force_safe_source = policy.force_safe_source;
        let plan = OpenPolicyResolver.resolve(policy, &probe.profile());
        probe.strategy = match plan.backend {
            DocumentBackendKind::Resident => OpenStrategy::Resident,
            DocumentBackendKind::Paged => OpenStrategy::Paged,
        };
        if probe.strategy == OpenStrategy::Paged {
            bail!(
                "markdown file '{}' exceeds resident limit ({} bytes); route through OpenRouter Paged Source",
                path.display(),
                limits.max_resident_bytes
            );
        }

        if let Some(service) = service {
            let opened = service
                .open_document_host(path, probe.clone(), policy, |target, probed, _| {
                    let source = FileSource::open(target)?;
                    prepare_utf8_source(source, probed.encoding.clone())
                })
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            let handle = opened.lease.handle();
            let doc = Self::from_handle(handle, opened.lease, DocumentViewInstanceId::new())?;
            return Ok((doc, opened.probe));
        }

        let session = build_markdown_session_for_path(path, &probe, policy)?;
        let handle = DocumentHandle::new(DocumentController::new(DocumentId::new(), session));
        let lease = handle.lease();
        Ok((
            Self::from_handle(handle, lease, DocumentViewInstanceId::new())?,
            probe,
        ))
    }

    /// Split an independent view instance for the same underlying shared document (requesting a new `DocumentLease` and a new `DocumentViewInstanceId`).
    pub fn fork_view_instance(&self) -> Result<Self> {
        let new_lease = self.handle.lease();
        Self::from_handle(
            self.handle.clone(),
            new_lease,
            DocumentViewInstanceId::new(),
        )
    }

    /// Return the shared recovery checkpoint handle.
    #[must_use]
    pub fn recovery_state(&self) -> Arc<MarkdownRecoveryCheckpointState> {
        Arc::clone(&self.recovery)
    }

    /// Return the underlying `DocumentHandle`.
    #[must_use]
    pub fn handle(&self) -> DocumentHandle {
        self.handle.clone()
    }

    /// Return this view instance's identity in the shared controller.
    #[must_use]
    pub const fn view_id(&self) -> DocumentViewInstanceId {
        self.view_id
    }

    /// Return the shared document's current active lease count.
    #[must_use]
    pub fn lease_count(&self) -> usize {
        self.handle.lease_count()
    }

    /// Return the stable shared `DocumentId`.
    #[must_use]
    pub fn document_id(&self) -> Option<DocumentId> {
        self.handle.lock().ok().map(|c| c.document_id())
    }

    /// Return the shared Controller's current external-conflict classification (queried by UI/save gating while a conflict is unresolved).
    #[must_use]
    pub fn external_conflict_reason(&self) -> Option<ExternalConflictReason> {
        self.handle
            .lock()
            .ok()
            .and_then(|c| c.external_conflict_reason())
    }

    /// Subscribe to the underlying `DocumentController` event stream for real-time multi-pane sync of the same document.
    pub fn subscribe_events(&self) -> Result<(DocumentId, DocumentEventSubscription)> {
        let (snapshot, sub) = self
            .handle
            .subscribe_with_snapshot()
            .map_err(|e| anyhow::anyhow!(e.to_string()))?;
        Ok((snapshot.document_id, sub))
    }

    /// Return the current text encoding.
    #[must_use]
    pub fn encoding(&self) -> TextEncoding {
        self.with_session(|s| s.encoding().clone())
            .unwrap_or(TextEncoding::Utf8 { bom: false })
    }

    /// Return the current monotonically increasing revision.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.with_session(DocumentSession::revision)
            .unwrap_or_default()
    }

    /// Whether the shared document has unsaved changes.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.with_session(|s| s.dirty).unwrap_or(false)
    }

    /// Return the logical document byte length.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.with_session(DocumentSession::len).unwrap_or_default()
    }

    /// Whether the document is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.with_session(DocumentSession::is_empty).unwrap_or(true)
    }

    /// Return the logical line count (at least 1).
    #[must_use]
    pub fn line_count(&self) -> u64 {
        self.with_session(DocumentSession::line_count)
            .unwrap_or(1)
            .max(1)
    }

    /// Return the byte range (including newline) of the given 0-based line.
    #[must_use]
    pub fn line_range(&self, line: u64) -> Option<Range<u64>> {
        self.with_session(|s| s.line_range(line)).ok().flatten()
    }

    /// Map a byte offset to a 0-based line number.
    #[must_use]
    pub fn line_for_offset(&self, offset: u64) -> Option<u64> {
        self.with_session(|s| s.line_for_offset(offset))
            .ok()
            .flatten()
    }

    /// Return a full normalized-LF text snapshot of the current resident document.
    #[must_use]
    pub fn text(&self) -> String {
        self.with_session(|s| {
            s.resident_snapshot()
                .map(|snap| snap.text())
                .unwrap_or_default()
        })
        .unwrap_or_default()
    }

    /// Read only a partial UTF-8 fragment by byte range, avoiding full-document clones in per-frame hot paths like the status bar.
    #[must_use]
    pub fn read_text_range(&self, range: Range<u64>) -> Option<String> {
        if range.end <= range.start {
            return Some(String::new());
        }
        let bytes = self.with_session(|s| s.read_range(range)).ok()?.ok()?;
        String::from_utf8(bytes).ok()
    }

    /// Return the resident `gmark_document::DocumentSnapshot` for incremental projection computation.
    #[must_use]
    pub fn resident_snapshot(&self) -> Option<ResidentDocumentSnapshot> {
        self.with_session(DocumentSession::resident_snapshot)
            .ok()
            .flatten()
    }

    /// Return the current file identity metadata.
    pub fn identity(&self) -> Result<FileIdentity> {
        self.with_session(|session| session.file_identity.clone())
    }

    /// Return the dominant line-ending label (`"LF"` / `"CRLF"` / `"CR"`).
    #[must_use]
    pub fn line_ending_label(&self) -> &'static str {
        self.with_session(|s| {
            s.source_format_snapshot().map(|fmt| match fmt.dominant {
                LineEnding::Lf => "LF",
                LineEnding::CrLf => "CRLF",
                LineEnding::Cr => "CR",
            })
        })
        .ok()
        .flatten()
        .unwrap_or("LF")
    }

    pub(super) fn with_session<T>(&self, f: impl FnOnce(&DocumentSession) -> T) -> Result<T> {
        let controller = self
            .handle
            .lock()
            .map_err(|e| anyhow::anyhow!(e.to_string()))?;
        Ok(f(controller.session()))
    }
}

impl Drop for SharedMarkdownDocument {
    fn drop(&mut self) {
        let lease = self.lease.take();
        if self.owns_view_registration {
            self.clear_typing_group();
            self.live_recovery.clear(self.view_id);
            if let Ok(mut controller) = self.handle.lock() {
                controller.close_view(self.view_id);
            }
            self.registered.store(false, Ordering::Release);
        }
        drop(lease);
    }
}

fn shared_recovery_checkpoint(
    handle: &DocumentHandle,
) -> Result<Arc<MarkdownRecoveryCheckpointState>> {
    if let Some(existing) = handle
        .shared_extension::<MarkdownRecoveryCheckpointState>()
        .map_err(|error| anyhow::anyhow!(error.to_string()))?
    {
        return Ok(existing);
    }
    let source_recovery = if let Some(existing) =
        handle
            .shared_extension::<SharedRecoveryState>()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?
    {
        existing
    } else {
        handle
            .install_shared_extension(Arc::new(SharedRecoveryState::new()))
            .map_err(|error| anyhow::anyhow!(error.to_string()))?
    };
    let state = Arc::new(MarkdownRecoveryCheckpointState::new(
        handle.downgrade(),
        source_recovery,
    ));
    handle
        .install_shared_extension(state)
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}

fn shared_live_recovery(handle: &DocumentHandle) -> Result<Arc<LiveRecoveryRegistry>> {
    if let Some(existing) = handle
        .shared_extension::<LiveRecoveryRegistry>()
        .map_err(|error| anyhow::anyhow!(error.to_string()))?
    {
        return Ok(existing);
    }
    handle
        .install_shared_extension(Arc::new(LiveRecoveryRegistry::new(handle.downgrade())))
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}
