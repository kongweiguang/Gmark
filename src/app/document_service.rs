// @author kongweiguang

//! 根包 GPUI `Global` 薄门面：组合 `gmark_application::DocumentService` 与基础设施端口。
//!
//! 全部单飞注册表编排、30 秒探测单飞、Save As 防覆盖占位与监视器生命周期均已下沉至
//! `gmark-application`；本模块仅提供 GPUI `Global` 绑定与 `gmark-infrastructure` 端口桥接。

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

/// 将 `gmark-infrastructure` 防抖文件监视器适配为 `gmark-application` 的纯 `FileWatcherPort`。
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

/// 将根包带性能埋点的 `probe_document_with_policy` 适配为 `DocumentProbePort`。
struct InfraDocumentProbePort;

impl DocumentProbePort for InfraDocumentProbePort {
    fn probe_with_policy(&self, path: &Path, policy: LoadingPolicy) -> anyhow::Result<OpenProbe> {
        probe_document_with_policy(path, policy)
    }
}

/// 进程级文档服务的 GPUI `Global` 薄包装。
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
    /// 组合 `gmark-application` 文档服务与真实 OS 监视/探测端口。
    pub(crate) fn new() -> Self {
        Self {
            inner: gmark_application::DocumentService::with_ports(
                Arc::new(InfraFileWatcherPort),
                Arc::new(InfraDocumentProbePort),
            ),
            diff_state: Arc::new(conflict_host::DiffHostState::default()),
        }
    }

    /// 在 GPUI 应用上下文中安装全局文档服务与冲突安全端口句柄。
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

    /// 记录恢复对比种子；共享包装层与 Paged 恢复窗口入口都经此登记原文件路径。
    pub(crate) fn record_recovery_seed(&self, document_id: DocumentId, file_path: PathBuf) {
        if let Err(error) = self.diff_state.record_recovery(document_id, file_path) {
            eprintln!("failed to record recovery diff seed: {error}");
        }
    }

    /// 返回底层纯应用层 `gmark_application::DocumentService`，供组合根与 `OpenRouter` 共享同一注册表与监视器。
    pub(crate) fn inner(&self) -> &gmark_application::DocumentService {
        &self.inner
    }

    /// 返回进程级共享 `DocumentRegistry` 引用。
    #[cfg(test)]
    pub(crate) fn registry(cx: &App) -> Arc<DocumentRegistry> {
        cx.global::<Self>().inner.registry_arc()
    }

    /// 委托纯应用层服务为 Save As 目标路径申请原子占位。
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

    /// 委托纯应用层服务执行单飞探测。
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

    /// 委托纯应用层服务打开常驻 Markdown 文件。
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

    /// 委托纯应用层服务打开结构化或分页宿主文档。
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

    /// 委托纯应用层服务打开大文件分页宿主文档。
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

    /// 委托纯应用层服务注册或复用未命名 Markdown 文档。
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

    /// 委托纯应用层服务注册崩溃恢复文档，并记录原文件路径供恢复对比 UI 捕获。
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
