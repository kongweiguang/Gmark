// @author kongweiguang

//! Core orchestration of the process-wide shared document service: single-flight registry open, Save As target reservation, and lease-safe discard.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gmark_document_core::{DocumentBackendKind, LoadingLimits, LoadingPolicy};
use gmark_document_runtime::{
    ControllerError, DocumentController, DocumentHandle, DocumentId, DocumentLease,
    DocumentRegistry, DocumentRegistryKey, DocumentSession, FileIdentity, RegistryOpen,
    SaveAsReserveOutcome, WeakDocumentHandle,
};
use gmark_paged_document::{OpenProbe, OpenStrategy, PreparedUtf8Source, ProbeOptions};

use crate::ports::{
    BoundedFileProbePort, DocumentProbePort, FileWatcherPort, NoopFileWatcherPort, OpenedMarkdown,
};

use super::runtime::{
    build_controller, build_host_controller, build_resident_text_host_controller, display_encoding,
    file_key, map_registry_error, normalize_open_error_message, normalize_path, registry_key_path,
    simplify_verbatim_path,
};
use super::source::ResidentMarkdownSource;
use super::types::{
    DocumentSaveAsReservation, DocumentServiceError, SaveAsTargetReservation,
    SharedDocumentHostOpen, SharedResidentOpen, SharedSaveAsTarget,
};
use super::watcher::{ProbeKey, ProbeSlot, ProbeSlotState, WatcherEntry};

/// Upper bound for waiting on a background probe; after it expires the caller regains control and late results are discarded via generation isolation.
pub const OPEN_WAIT_DEADLINE: Duration = Duration::from_secs(30);

/// Process-wide shared document service (pure Rust, zero GPUI dependency).
///
/// Uniformly orchestrates `DocumentRegistry` single-flight open, out-of-lock IO, `DocumentLease`
/// atomic lifecycle cleanup, Save As anti-overwrite target reservation, and external file watchers.
#[derive(Clone)]
pub struct DocumentService {
    pub(super) registry: Arc<DocumentRegistry>,
    pub(super) open_path_aliases: Arc<Mutex<BTreeMap<DocumentRegistryKey, OpenPathAlias>>>,
    pub(super) watchers: Arc<Mutex<BTreeMap<DocumentRegistryKey, WatcherEntry>>>,
    pub(super) probes: Arc<Mutex<BTreeMap<ProbeKey, Arc<ProbeSlot>>>>,
    pub(super) watcher_port: Arc<dyn FileWatcherPort>,
    pub(super) probe_port: Arc<dyn DocumentProbePort>,
}

impl Default for DocumentService {
    fn default() -> Self {
        Self::new()
    }
}

impl DocumentService {
    /// Constructs the document service with the default headless watcher port and the 64 KiB bounded probe port.
    pub fn new() -> Self {
        Self::with_ports(
            Arc::new(NoopFileWatcherPort),
            Arc::new(BoundedFileProbePort),
        )
    }

    /// Constructs the document service with explicit port injection; the desktop shell injects a real OS watcher, tests inject controllable stubs.
    pub fn with_ports(
        watcher: Arc<dyn FileWatcherPort>,
        prober: Arc<dyn DocumentProbePort>,
    ) -> Self {
        Self {
            registry: Arc::new(DocumentRegistry::default()),
            open_path_aliases: Arc::new(Mutex::new(BTreeMap::new())),
            watchers: Arc::new(Mutex::new(BTreeMap::new())),
            probes: Arc::new(Mutex::new(BTreeMap::new())),
            watcher_port: watcher,
            probe_port: prober,
        }
    }

    /// Returns a strong-reference handle to the underlying shared `DocumentRegistry`.
    pub fn registry_arc(&self) -> Arc<DocumentRegistry> {
        Arc::clone(&self.registry)
    }

    /// Returns the currently injected bounded probe port, so the routing layer and watchers can reuse the same implementation.
    pub fn prober(&self) -> Arc<dyn DocumentProbePort> {
        Arc::clone(&self.probe_port)
    }

    /// Atomically reserves the save-as target path while retaining ownership of the source document watcher.
    ///
    /// If the target path is already opened by another document in this process, returns `Occupied` carrying a valid lease to prevent overwrite conflicts.
    pub fn reserve_save_as_target(
        &self,
        source: &DocumentHandle,
        path: impl AsRef<Path>,
    ) -> Result<SaveAsTargetReservation, DocumentServiceError> {
        let target_path = normalize_path(path.as_ref())?;
        let target_len = std::fs::metadata(&target_path)
            .map(|metadata| metadata.len())
            .unwrap_or(0);
        let target_identity = FileIdentity {
            canonical_path: target_path.clone(),
            len: target_len,
            modified_nanos: None,
            platform_id: None,
        };
        let target_key = DocumentRegistryKey::for_file(&target_identity);
        let source_identity = source
            .lock()
            .map_err(map_registry_error)?
            .session()
            .file_identity
            .clone();
        let source_key = normalize_path(&source_identity.canonical_path)
            .map(|normalized| file_key(&normalized))
            .unwrap_or_else(|_| DocumentRegistryKey::for_file(&source_identity));
        let outcome = self
            .registry
            .reserve_save_as_outcome(source, target_key.clone())
            .map_err(map_registry_error)?;
        match outcome {
            SaveAsReserveOutcome::Reserved(reservation) => Ok(SaveAsTargetReservation::Reserved(
                DocumentSaveAsReservation {
                    service: self.clone(),
                    reservation: Some(reservation),
                    source_key,
                    target_key,
                    target_path,
                },
            )),
            SaveAsReserveOutcome::Occupied { handle, lease } => {
                let metadata = handle.lock().map_err(map_registry_error)?;
                let document_id = metadata.document_id();
                let text_encoding = metadata.session().profile.encoding.clone();
                let encoding = display_encoding(&text_encoding);
                let loading_limits = metadata.session().loading_limits;
                let probe = self.probe_for_existing_target(&target_key, metadata.session());
                drop(metadata);
                Ok(SaveAsTargetReservation::Occupied(SharedSaveAsTarget {
                    lease,
                    document_id,
                    key: target_key,
                    file_path: target_path,
                    encoding,
                    text_encoding,
                    loading_limits,
                    probe,
                }))
            }
        }
    }

    /// Atomically discards current unsaved changes only when the caller's owned lease count exactly equals all active leases of the document.
    ///
    /// This operation is serialized through the underlying `lease_gate`, preventing accidental loss of edits in other panes when multiple panes share one document.
    pub fn discard_current_changes_for_owned_leases(
        &self,
        handle: &DocumentHandle,
        expected_owned_leases: usize,
    ) -> Result<bool, DocumentServiceError> {
        handle
            .discard_current_changes_for_owned_leases(expected_owned_leases)
            .map_err(map_registry_error)
    }

    fn probe_for_existing_target(
        &self,
        key: &DocumentRegistryKey,
        session: &DocumentSession,
    ) -> OpenProbe {
        if let Some(probe) = self.cached_probe(key) {
            return probe;
        }
        let identity = gmark_paged_document::FileIdentity {
            path: session.file_identity.canonical_path.clone(),
            len: session.file_identity.len,
            modified_nanos: session.file_identity.modified_nanos,
            os_file_id: None,
        };
        let strategy = if session.store.kind() == DocumentBackendKind::Paged {
            OpenStrategy::Paged
        } else {
            OpenStrategy::Resident
        };
        OpenProbe {
            len: session.profile.len,
            identity,
            options: ProbeOptions {
                max_resident_bytes: session.loading_limits.max_resident_bytes,
                ..ProbeOptions::default()
            },
            format: session.profile.format.clone(),
            encoding: session.profile.encoding.clone(),
            strategy,
            force_safe_source: strategy == OpenStrategy::Paged,
            estimated_lines: session.profile.estimated_lines,
            estimated_structural_units: session.profile.estimated_structural_units,
        }
    }

    /// Reuses a ready probe result, avoiding another blocking disk probe when save-as hits an already-open target.
    fn cached_probe(&self, key: &DocumentRegistryKey) -> Option<OpenProbe> {
        let probes = match self.probes.lock() {
            Ok(probes) => probes,
            Err(poisoned) => poisoned.into_inner(),
        };
        for (probe_key, slot) in probes.iter() {
            if &probe_key.key != key {
                continue;
            }
            let state = match slot.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            if let ProbeSlotState::Ready(probe) = &*state {
                return Some(probe.clone());
            }
        }
        None
    }

    /// Removes the single-flight probe cache for the given path and loading policy (used for Paged or open-failure cleanup).
    pub fn clear_probe(&self, path: impl AsRef<Path>, policy: LoadingPolicy) {
        let Ok(normalized_path) = normalize_path(path.as_ref()) else {
            return;
        };
        let key = ProbeKey {
            key: file_key(&normalized_path),
            max_resident_bytes: policy.effective_limits().max_resident_bytes,
            force_safe_source: policy.force_safe_source,
        };
        let mut probes = match self.probes.lock() {
            Ok(probes) => probes,
            Err(poisoned) => poisoned.into_inner(),
        };
        probes.remove(&key);
    }

    /// Centralizes calls to `DocumentRegistry::open_or_insert_leased` so the large `ControllerError` mapping lives in one place.
    // Reason: upstream `DocumentRegistry::open_or_insert_leased` requires the closure to return `ControllerError` (192 bytes); remove this allow once `gmark-document-runtime` boxes `ControllerError`.
    #[allow(clippy::result_large_err)]
    fn open_or_insert_controller(
        &self,
        key: DocumentRegistryKey,
        init: impl FnOnce() -> Result<DocumentController, String>,
    ) -> Result<(DocumentHandle, DocumentLease, RegistryOpen), DocumentServiceError> {
        self.registry
            .open_or_insert_leased(key, || init().map_err(ControllerError::open_failed))
            .map_err(map_registry_error)
    }

    /// Opens a resident Markdown file through a single canonical key; all file IO and decoding run outside the lock only on the `Opening` owner.
    /// After a successful open, records the path alias for later conflict-state queries that do not touch disk.
    pub fn open_resident_file<F, E>(
        &self,
        path: impl AsRef<Path>,
        policy: LoadingPolicy,
        loader: F,
    ) -> Result<SharedResidentOpen, DocumentServiceError>
    where
        F: FnOnce(&Path, LoadingPolicy) -> Result<ResidentMarkdownSource, E>,
        E: std::fmt::Display,
    {
        let normalized_path = normalize_path(path.as_ref())?;
        let key = file_key(&normalized_path);
        let loader_path = normalized_path.clone();
        let result = self.open_or_insert_controller(key.clone(), || {
            let mut source = loader(&loader_path, policy)
                .map_err(|error| normalize_open_error_message(&error))?;
            source.loading_limits = policy.effective_limits();
            // The registry key folds Windows path aliases, but the file identity must keep the real canonical path returned by the probe.
            build_controller(DocumentId::new(), source, false)
        });
        let opened = self.finish_open(key, result)?;
        self.remember_open_path_alias(
            path.as_ref(),
            &opened.file_path,
            opened.document_id,
            &opened.handle(),
        );
        Ok(opened)
    }

    /// Opens a structured, SVG, or paged host document through the unified registry; the prepare callback runs outside the lock only on the `Opening` owner.
    /// Records the open path of paged and structured files so aliases and the shared identity stay consistent.
    pub fn open_document_host<F, E>(
        &self,
        path: impl AsRef<Path>,
        probe: OpenProbe,
        policy: LoadingPolicy,
        loader: F,
    ) -> Result<SharedDocumentHostOpen, DocumentServiceError>
    where
        F: FnOnce(&Path, &OpenProbe, LoadingPolicy) -> Result<PreparedUtf8Source, E>,
        E: std::fmt::Display,
    {
        let normalized_path = normalize_path(path.as_ref())?;
        let key = file_key(&normalized_path);
        let loader_path = normalized_path.clone();
        let owner_probe = probe.clone();
        let result = self.open_or_insert_controller(key.clone(), || {
            let prepared = loader(&loader_path, &owner_probe, policy)
                .map_err(|error| normalize_open_error_message(&error))?;
            build_host_controller(DocumentId::new(), owner_probe, policy, prepared)
        });
        let opened = self.finish_host_open(key, probe, result)?;
        self.remember_open_path_alias(
            path.as_ref(),
            &opened.file_path,
            opened.document_id,
            &opened.handle(),
        );
        Ok(opened)
    }

    /// Opens a structured, SVG, or plain-text host document as resident text through a `DocumentReaderPort`-style callback.
    ///
    /// Shares the same registry key and watcher with `open_document_host`, avoiding duplicate disk reads by `OpenRouter`.
    /// Records the binding between the user-input path and the canonical path to support in-memory alias queries.
    pub fn open_resident_text_host<F, E>(
        &self,
        path: impl AsRef<Path>,
        probe: OpenProbe,
        policy: LoadingPolicy,
        loader: F,
    ) -> Result<SharedDocumentHostOpen, DocumentServiceError>
    where
        F: FnOnce(&Path, &OpenProbe, LoadingLimits) -> Result<OpenedMarkdown, E>,
        E: std::fmt::Display,
    {
        if probe.strategy != OpenStrategy::Resident {
            return Err(DocumentServiceError::OpenFailed(
                "resident host open received a paged probe".to_owned(),
            ));
        }
        let normalized_path = normalize_path(path.as_ref())?;
        let key = file_key(&normalized_path);
        let loader_path = normalized_path.clone();
        let owner_probe = probe.clone();
        let limits = policy.effective_limits();
        let result = self.open_or_insert_controller(key.clone(), || {
            let opened = loader(&loader_path, &owner_probe, limits)
                .map_err(|error| normalize_open_error_message(&error))?;
            build_resident_text_host_controller(DocumentId::new(), owner_probe, opened)
        });
        let opened = self.finish_host_open(key, probe, result)?;
        self.remember_open_path_alias(
            path.as_ref(),
            &opened.file_path,
            opened.document_id,
            &opened.handle(),
        );
        Ok(opened)
    }

    /// Dedicated entry for large-file paged hosts; enforces `probe.strategy == OpenStrategy::Paged` to prevent accidentally building a resident session.
    pub fn open_paged<F, E>(
        &self,
        path: impl AsRef<Path>,
        probe: OpenProbe,
        policy: LoadingPolicy,
        loader: F,
    ) -> Result<SharedDocumentHostOpen, DocumentServiceError>
    where
        F: FnOnce(&Path, &OpenProbe, LoadingPolicy) -> Result<PreparedUtf8Source, E>,
        E: std::fmt::Display,
    {
        if probe.strategy != OpenStrategy::Paged {
            return Err(DocumentServiceError::OpenFailed(
                "paged host open received a resident probe".to_owned(),
            ));
        }
        self.open_document_host(path, probe, policy, loader)
    }

    /// Registers or reuses an untitled Markdown document; passing an existing UUID reconnects to the same in-process shared session.
    pub fn open_untitled(
        &self,
        document_id: Option<DocumentId>,
        source: ResidentMarkdownSource,
    ) -> Result<SharedResidentOpen, DocumentServiceError> {
        let document_id = document_id.unwrap_or_default();
        let key = DocumentRegistryKey::Untitled(document_id);
        let result = self.open_or_insert_controller(key.clone(), || {
            build_controller(document_id, source, false)
        });
        self.finish_open(key, result)
    }

    /// Registers a crash-recovery document and marks it initially dirty, bringing it into the regular save and close-protection loop.
    pub fn open_recovery(
        &self,
        document_id: DocumentId,
        source: ResidentMarkdownSource,
    ) -> Result<SharedResidentOpen, DocumentServiceError> {
        let key = DocumentRegistryKey::Untitled(document_id);
        let result = self
            .open_or_insert_controller(key.clone(), || build_controller(document_id, source, true));
        self.finish_open(key, result)
    }

    fn finish_open(
        &self,
        key: DocumentRegistryKey,
        result: Result<(DocumentHandle, DocumentLease, RegistryOpen), DocumentServiceError>,
    ) -> Result<SharedResidentOpen, DocumentServiceError> {
        let (handle, lease, open) = result?;
        let metadata = handle.lock().map_err(map_registry_error)?;
        let document_id = metadata.document_id();
        let text_encoding = metadata.session().profile.encoding.clone();
        let encoding = display_encoding(&text_encoding);
        let loading_limits = metadata.session().loading_limits;
        let canonical = metadata.session().file_identity.canonical_path.clone();
        let file_path = if canonical.as_os_str().is_empty() {
            registry_key_path(&key)
        } else {
            simplify_verbatim_path(canonical)
        };
        drop(metadata);
        let shared = SharedResidentOpen {
            lease,
            open,
            document_id,
            encoding,
            text_encoding,
            loading_limits,
            key,
            file_path,
        };
        if shared.open == RegistryOpen::Inserted {
            self.start_watcher(&shared);
        }
        Ok(shared)
    }

    fn finish_host_open(
        &self,
        key: DocumentRegistryKey,
        probe: OpenProbe,
        result: Result<(DocumentHandle, DocumentLease, RegistryOpen), DocumentServiceError>,
    ) -> Result<SharedDocumentHostOpen, DocumentServiceError> {
        let (handle, lease, open) = result?;
        let metadata = handle.lock().map_err(map_registry_error)?;
        let document_id = metadata.document_id();
        let text_encoding = metadata.session().profile.encoding.clone();
        let encoding = display_encoding(&text_encoding);
        let loading_limits = metadata.session().loading_limits;
        let canonical = metadata.session().file_identity.canonical_path.clone();
        let file_path = if canonical.as_os_str().is_empty() {
            registry_key_path(&key)
        } else {
            simplify_verbatim_path(canonical)
        };
        drop(metadata);
        let shared = SharedDocumentHostOpen {
            lease,
            open,
            probe,
            document_id,
            encoding,
            text_encoding,
            loading_limits,
            key,
            file_path,
        };
        if shared.open == RegistryOpen::Inserted {
            self.start_watcher_for_host(&shared);
        }
        Ok(shared)
    }
}

// === Open path alias cache ===

#[derive(Clone)]
pub(super) struct OpenPathAlias {
    document_id: DocumentId,
    canonical_path: PathBuf,
    handle: WeakDocumentHandle,
}

impl DocumentService {
    /// Records only aliases and identities of successfully opened documents; the weak reference does not extend the lease, and stale entries are reclaimed on later opens.
    pub(super) fn remember_open_path_alias(
        &self,
        requested: &Path,
        canonical: &Path,
        document_id: DocumentId,
        handle: &DocumentHandle,
    ) {
        let Ok(absolute) = std::path::absolute(requested) else {
            return;
        };
        let alias_key = file_key(&simplify_verbatim_path(absolute));
        let canonical_key = file_key(canonical);
        let mut aliases = self
            .open_path_aliases
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        aliases.retain(|_, entry| {
            entry
                .handle
                .upgrade()
                .is_some_and(|handle| handle.lease_count() > 0)
        });
        if alias_key != canonical_key {
            aliases.insert(
                alias_key,
                OpenPathAlias {
                    document_id,
                    canonical_path: canonical.to_path_buf(),
                    handle: handle.downgrade(),
                },
            );
        }
    }

    /// Reuses only the path bound at open time, and re-verifies the current identity and lease, avoiding reuse of stale aliases after close or save-as.
    pub fn resolve_open_path_alias(&self, path: &Path, document_id: DocumentId) -> Option<PathBuf> {
        let absolute = simplify_verbatim_path(std::path::absolute(path).ok()?);
        let alias = self
            .open_path_aliases
            .lock()
            .ok()?
            .get(&file_key(&absolute))?
            .clone();
        if alias.document_id != document_id {
            return None;
        }
        let handle = alias.handle.upgrade()?;
        if handle.lease_count() == 0 {
            return None;
        }
        let controller = handle.lock().ok()?;
        if controller.document_id() != document_id
            || file_key(&simplify_verbatim_path(
                controller.session().file_identity.canonical_path.clone(),
            )) != file_key(&alias.canonical_path)
        {
            return None;
        }
        Some(alias.canonical_path)
    }
}

// === Single-flight probe coordination ===

impl DocumentService {
    /// Performs a single-flight probe using the injected `DocumentProbePort`, avoiding duplicate probe-callback wiring at call sites.
    pub fn probe_file_with_port(
        &self,
        path: impl AsRef<Path>,
        policy: LoadingPolicy,
    ) -> Result<OpenProbe, DocumentServiceError> {
        let prober = Arc::clone(&self.probe_port);
        self.probe_file(path, policy, move |normalized, loading| {
            prober.probe_with_policy(normalized, loading)
        })
    }

    /// Performs a single-flight probe for the same path and policy before reading resident text; IO runs outside the lock only on the `Opening` owner.
    pub fn probe_file<F, E>(
        &self,
        path: impl AsRef<Path>,
        policy: LoadingPolicy,
        loader: F,
    ) -> Result<OpenProbe, DocumentServiceError>
    where
        F: FnOnce(&Path, LoadingPolicy) -> Result<OpenProbe, E>,
        E: std::fmt::Display,
    {
        self.probe_file_with_deadline(path, policy, OPEN_WAIT_DEADLINE, loader)
    }

    /// Reuses the probe for the same path with a bounded wait; when a waiter times out the current generation is marked `Abandoned` and removed from the table,
    /// isolating late owner results so they cannot pollute the next retry generation.
    pub fn probe_file_with_deadline<F, E>(
        &self,
        path: impl AsRef<Path>,
        policy: LoadingPolicy,
        deadline: Duration,
        loader: F,
    ) -> Result<OpenProbe, DocumentServiceError>
    where
        F: FnOnce(&Path, LoadingPolicy) -> Result<OpenProbe, E>,
        E: std::fmt::Display,
    {
        let normalized_path = normalize_path(path.as_ref())?;
        let probe_key = ProbeKey {
            key: file_key(&normalized_path),
            max_resident_bytes: policy.effective_limits().max_resident_bytes,
            force_safe_source: policy.force_safe_source,
        };
        let loader_path = normalized_path.clone();
        let (slot, inserted) = {
            let mut probes = match self.probes.lock() {
                Ok(probes) => probes,
                Err(poisoned) => poisoned.into_inner(),
            };
            if let Some(slot) = probes.get(&probe_key) {
                (Arc::clone(slot), false)
            } else {
                let slot = Arc::new(ProbeSlot {
                    state: Mutex::new(ProbeSlotState::Opening),
                    ready: std::sync::Condvar::new(),
                });
                probes.insert(probe_key.clone(), Arc::clone(&slot));
                (slot, true)
            }
        };

        if inserted {
            let result = loader(&loader_path, policy).map_err(|error| {
                DocumentServiceError::OpenFailed(normalize_open_error_message(&error))
            });
            let mut state = match slot.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            if matches!(&*state, ProbeSlotState::Abandoned) {
                drop(state);
                self.remove_probe_slot(&probe_key, &slot);
                return result;
            }
            match result {
                Ok(probe) => {
                    *state = ProbeSlotState::Ready(probe.clone());
                    slot.ready.notify_all();
                    Ok(probe)
                }
                Err(error) => {
                    // Reason: `result` is already wrapped as `DocumentServiceError::OpenFailed`; here we directly reuse the inner cause
                    // instead of calling `error.to_string()` and re-wrapping, which would produce a doubled `"document open failed:"`.
                    let message = match error {
                        DocumentServiceError::OpenFailed(inner) => inner,
                        other => other.to_string(),
                    };
                    *state = ProbeSlotState::Failed(message.clone());
                    slot.ready.notify_all();
                    drop(state);
                    self.remove_probe_slot(&probe_key, &slot);
                    Err(DocumentServiceError::OpenFailed(message))
                }
            }
        } else {
            let started = Instant::now();
            let mut state = match slot.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            loop {
                match &*state {
                    ProbeSlotState::Ready(probe) => return Ok(probe.clone()),
                    ProbeSlotState::Failed(message) => {
                        return Err(DocumentServiceError::OpenFailed(message.clone()));
                    }
                    ProbeSlotState::Opening => {
                        let Some(remaining) = deadline.checked_sub(started.elapsed()) else {
                            drop(state);
                            self.abandon_probe_slot(&probe_key, &slot);
                            return Err(DocumentServiceError::OpenFailed(
                                "timed out waiting for document probe".to_owned(),
                            ));
                        };
                        let (next_state, wait_result) =
                            match slot.ready.wait_timeout(state, remaining) {
                                Ok(result) => result,
                                Err(poisoned) => poisoned.into_inner(),
                            };
                        state = next_state;
                        if wait_result.timed_out() && matches!(&*state, ProbeSlotState::Opening) {
                            drop(state);
                            self.abandon_probe_slot(&probe_key, &slot);
                            return Err(DocumentServiceError::OpenFailed(
                                "timed out waiting for document probe".to_owned(),
                            ));
                        }
                    }
                    ProbeSlotState::Abandoned => {
                        return Err(DocumentServiceError::OpenFailed(
                            "timed out waiting for document probe".to_owned(),
                        ));
                    }
                }
            }
        }
    }

    /// Marks the timed-out slot as non-reusable before removing the entry, isolating the still-running old owner.
    fn abandon_probe_slot(&self, probe_key: &ProbeKey, slot: &Arc<ProbeSlot>) {
        let mut state = match slot.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        if matches!(&*state, ProbeSlotState::Opening) {
            *state = ProbeSlotState::Abandoned;
            slot.ready.notify_all();
        }
        drop(state);
        self.remove_probe_slot(probe_key, slot);
    }

    /// Removes only the probe generation whose pointer matches exactly, preventing an old owner from deleting a newer generation slot for the same path.
    fn remove_probe_slot(&self, probe_key: &ProbeKey, slot: &Arc<ProbeSlot>) {
        let mut probes = match self.probes.lock() {
            Ok(probes) => probes,
            Err(poisoned) => poisoned.into_inner(),
        };
        if probes
            .get(probe_key)
            .is_some_and(|candidate| Arc::ptr_eq(candidate, slot))
        {
            probes.remove(probe_key);
        }
    }
}
