// @author kongweiguang

//! Root-crate GPUI `Global` thin facade: composes `gmark_application::DocumentService` with infrastructure ports.
//!
//! All single-flight registry orchestration, 30-second probe single-flighting, Save As anti-overwrite placeholders, and watcher lifecycle have been sunk into
//! `gmark-application`; this module only provides GPUI `Global` binding and `gmark-infrastructure` port bridging.

#[cfg(test)]
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
#[cfg(test)]
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gmark_document_core::LoadingPolicy;
use gmark_document_runtime::DocumentId;
#[cfg(test)]
use gmark_document_runtime::{DocumentHandle, DocumentRegistry};
use gmark_paged_document::OpenProbe;
#[cfg(test)]
use gmark_paged_document::PreparedUtf8Source;
use gpui::{App, Global};

#[cfg(test)]
pub(crate) use gmark_application::DocumentServiceError;
use gmark_application::{DocumentProbePort, FileWatchHandle, FileWatchSignal, FileWatcherPort};

mod conflict_diff_port;
mod conflict_host;
#[path = "document_service_types.rs"]
mod types;

pub(crate) use types::{ResidentMarkdownSource, SharedResidentOpen};
#[cfg(test)]
pub(crate) use types::{SaveAsTargetReservation, SharedDocumentHostOpen, SharedExistingOpen};

struct InfraFileWatchHandle {
    _guard: gmark_infrastructure::file_watch::FileWatchGuard,
}

impl FileWatchHandle for InfraFileWatchHandle {}

/// Adapt the `gmark-infrastructure` debounced file watcher into `gmark-application`'s pure `FileWatcherPort`.
struct InfraFileWatcherPort;

impl FileWatcherPort for InfraFileWatcherPort {
    fn start_watch(
        &self,
        path: PathBuf,
    ) -> anyhow::Result<(Box<dyn FileWatchHandle>, UnboundedReceiver<FileWatchSignal>)> {
        let (guard, mut infra_receiver) = gmark_infrastructure::file_watch::start_file_watch(path)?;
        let (sender, receiver) = unbounded();
        thread::spawn(move || {
            futures::executor::block_on(async move {
                while let Some(signal) = infra_receiver.next().await {
                    let mapped = match signal {
                        gmark_infrastructure::file_watch::FileWatchSignal::Changed => {
                            FileWatchSignal::Changed
                        }
                        gmark_infrastructure::file_watch::FileWatchSignal::Error(detail) => {
                            FileWatchSignal::Error(detail)
                        }
                    };
                    if sender.unbounded_send(mapped).is_err() {
                        break;
                    }
                }
            });
        });
        Ok((Box::new(InfraFileWatchHandle { _guard: guard }), receiver))
    }
}

/// Adapt the root crate's performance-instrumented `probe_document_with_policy` into `DocumentProbePort`.
struct InfraDocumentProbePort;

impl DocumentProbePort for InfraDocumentProbePort {
    fn probe_with_policy(&self, path: &Path, policy: LoadingPolicy) -> anyhow::Result<OpenProbe> {
        probe_document_with_policy(path, policy)
    }
}

/// GPUI `Global` thin wrapper of the process-wide document service.
#[derive(Clone)]
pub(crate) struct DocumentService {
    inner: gmark_application::DocumentService,
    diff_state: Arc<conflict_host::DiffHostState>,
}

impl Global for DocumentService {}

impl Default for DocumentService {
    fn default() -> Self {
        Self::new()
    }
}

impl DocumentService {
    /// Compose the `gmark-application` document service with real OS watch/probe ports.
    pub(crate) fn new() -> Self {
        Self {
            inner: gmark_application::DocumentService::with_ports(
                Arc::new(InfraFileWatcherPort),
                Arc::new(InfraDocumentProbePort),
            ),
            diff_state: Arc::new(conflict_host::DiffHostState::default()),
        }
    }

    /// Install the global document service and conflict-safe port handles into the GPUI application context.
    pub(crate) fn init(cx: &mut App) {
        let service = Self::new();
        let conflict_host = Arc::new(conflict_host::RootConflictHost::new(
            service.inner.clone(),
            Arc::clone(&service.diff_state),
        ));
        cx.set_global(service);
        let conflict_trait_host: Arc<dyn gmark_workbench::contracts::ConflictHost> =
            Arc::clone(&conflict_host) as Arc<dyn gmark_workbench::contracts::ConflictHost>;
        cx.set_global(gmark_workbench::contracts::ConflictHostHandle::new(
            conflict_trait_host,
        ));
        cx.set_global(gmark_workbench::document_diff::ConflictDiffPortHandle::new(
            conflict_diff_port::installable_port(conflict_host),
        ));
    }

    /// Record a recovery comparison seed; both the shared wrapper layer and the Paged recovery window entry register original file paths through this.
    pub(crate) fn record_recovery_seed(&self, document_id: DocumentId, file_path: PathBuf) {
        if let Err(error) = self.diff_state.record_recovery(document_id, file_path) {
            eprintln!("failed to record recovery diff seed: {error}");
        }
    }

    /// Return the underlying pure application-layer `gmark_application::DocumentService`, letting the composition root and `OpenRouter` share the same registry and watcher.
    pub(crate) fn inner(&self) -> &gmark_application::DocumentService {
        &self.inner
    }

    /// Return a reference to the process-wide shared `DocumentRegistry`.
    #[cfg(test)]
    pub(crate) fn registry(cx: &App) -> Arc<DocumentRegistry> {
        cx.global::<Self>().inner.registry_arc()
    }

    /// Delegate to the pure application-layer service to claim an atomic placeholder for a Save As target path.
    #[cfg(test)]
    pub(crate) fn reserve_save_as_target(
        &self,
        source: &DocumentHandle,
        path: impl AsRef<Path>,
    ) -> Result<SaveAsTargetReservation, gmark_application::DocumentServiceError> {
        self.inner
            .reserve_save_as_target(source, path)
            .map(SaveAsTargetReservation::from_app)
    }

    /// Delegate to the pure application-layer service to perform single-flight probing.
    #[cfg(test)]
    pub(crate) fn probe_file<F, E>(
        &self,
        path: impl AsRef<Path>,
        policy: LoadingPolicy,
        loader: F,
    ) -> Result<OpenProbe, gmark_application::DocumentServiceError>
    where
        F: FnOnce(&Path, LoadingPolicy) -> Result<OpenProbe, E>,
        E: fmt::Display,
    {
        self.inner.probe_file(path, policy, loader)
    }

    #[cfg(test)]
    pub(crate) fn probe_file_with_deadline<F, E>(
        &self,
        path: impl AsRef<Path>,
        policy: LoadingPolicy,
        deadline: Duration,
        loader: F,
    ) -> Result<OpenProbe, gmark_application::DocumentServiceError>
    where
        F: FnOnce(&Path, LoadingPolicy) -> Result<OpenProbe, E>,
        E: fmt::Display,
    {
        self.inner
            .probe_file_with_deadline(path, policy, deadline, loader)
    }

    /// Delegate to the pure application-layer service to open a resident Markdown file.
    #[cfg(test)]
    pub(crate) fn open_resident_file<F, E>(
        &self,
        path: impl AsRef<Path>,
        policy: LoadingPolicy,
        loader: F,
    ) -> Result<SharedResidentOpen, gmark_application::DocumentServiceError>
    where
        F: FnOnce(&Path, LoadingPolicy) -> Result<ResidentMarkdownSource, E>,
        E: fmt::Display,
    {
        self.inner
            .open_resident_file(path, policy, |normalized, loading| {
                loader(normalized, loading).map(|source| source.inner)
            })
            .map(SharedResidentOpen::from_app)
    }

    /// Delegate to the pure application-layer service to open structured or paged host documents.
    #[cfg(test)]
    pub(crate) fn open_document_host<F, E>(
        &self,
        path: impl AsRef<Path>,
        probe: OpenProbe,
        policy: LoadingPolicy,
        loader: F,
    ) -> Result<SharedDocumentHostOpen, gmark_application::DocumentServiceError>
    where
        F: FnOnce(&Path, &OpenProbe, LoadingPolicy) -> Result<PreparedUtf8Source, E>,
        E: fmt::Display,
    {
        self.inner
            .open_document_host(path, probe, policy, loader)
            .map(SharedDocumentHostOpen::from_app)
    }

    /// Delegate to the pure application-layer service to open a large-file paged host document.
    #[cfg(test)]
    pub(crate) fn open_paged<F, E>(
        &self,
        path: impl AsRef<Path>,
        probe: OpenProbe,
        policy: LoadingPolicy,
        loader: F,
    ) -> Result<SharedDocumentHostOpen, gmark_application::DocumentServiceError>
    where
        F: FnOnce(&Path, &OpenProbe, LoadingPolicy) -> Result<PreparedUtf8Source, E>,
        E: fmt::Display,
    {
        self.inner
            .open_paged(path, probe, policy, loader)
            .map(SharedDocumentHostOpen::from_app)
    }

    /// Delegate to the pure application-layer service to register or reuse an unnamed Markdown document.
    #[cfg(test)]
    pub(crate) fn open_untitled(
        &self,
        document_id: Option<DocumentId>,
        source: ResidentMarkdownSource,
    ) -> Result<SharedResidentOpen, gmark_application::DocumentServiceError> {
        self.inner
            .open_untitled(document_id, source.inner)
            .map(SharedResidentOpen::from_app)
    }

    /// Delegate to the pure application-layer service to register a crash-recovery document, recording the original file path for recovery-comparison UI capture.
    pub(crate) fn open_recovery(
        &self,
        document_id: DocumentId,
        source: ResidentMarkdownSource,
    ) -> Result<SharedResidentOpen, gmark_application::DocumentServiceError> {
        let recovery_path = source.inner.file_identity.path.clone();
        let opened = self
            .inner
            .open_recovery(document_id, source.inner)
            .map(SharedResidentOpen::from_app)?;
        self.record_recovery_seed(document_id, recovery_path);
        Ok(opened)
    }

    #[cfg(test)]
    pub(crate) fn watcher_count(&self) -> usize {
        self.inner.watcher_count()
    }

    #[cfg(test)]
    pub(crate) fn pending_watcher_count(&self) -> usize {
        self.inner.pending_watcher_count()
    }
}

/// Probes a document via `gmark-infrastructure` and emits the root perf trace.
pub(crate) fn probe_document_with_policy(
    path: &Path,
    loading: LoadingPolicy,
) -> anyhow::Result<OpenProbe> {
    let probe_started = crate::perf::start();
    let (probe, profile, plan) =
        gmark_infrastructure::document_io::probe_document_plan(path, loading)?;
    if let Some(started) = probe_started {
        crate::perf::emit_document(
            "document_open_plan",
            started,
            usize::try_from(probe.len).ok(),
            Some(true),
            &profile.format,
            &plan,
            None,
        );
    }
    Ok(probe)
}

#[cfg(test)]
pub(crate) fn dispatch_external_conflict(handle: &DocumentHandle, path: &Path) {
    gmark_application::dispatch_external_conflict(handle, path);
}

#[cfg(test)]
pub(crate) fn process_external_change(
    handle: &DocumentHandle,
    path: &Path,
    probe: Option<&OpenProbe>,
) -> Result<bool, String> {
    let prober = InfraDocumentProbePort;
    gmark_application::process_external_change(handle, path, probe, &prober)
}

#[cfg(test)]
#[path = "../../tests/unit/app/document_service.rs"]
mod tests;
