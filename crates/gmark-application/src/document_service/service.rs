// @author kongweiguang

//! 进程级共享文档服务核心编排：单飞注册表打开、Save As 目标占位与租约安全丢弃。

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

/// 后台探测等待的上限；超过后让调用方恢复控制权，迟到结果由代次隔离丢弃。
pub const OPEN_WAIT_DEADLINE: Duration = Duration::from_secs(30);

/// 进程级共享文档服务（纯 Rust，零 GPUI 依赖）。
///
/// 统一编排 `DocumentRegistry` 单飞打开、锁外 IO、`DocumentLease` 原子生命周期清理、
/// Save As 目标防覆盖占位与外部文件监视器。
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
    /// 使用默认的无头监视端口与 64 KiB 有界探测端口构造文档服务。
    pub fn new() -> Self {
        Self::with_ports(
            Arc::new(NoopFileWatcherPort),
            Arc::new(BoundedFileProbePort),
        )
    }

    /// 通过显式端口注入构造文档服务；桌面壳注入真实 OS watcher，测试注入可控桩实现。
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

    /// 返回底层共享 `DocumentRegistry` 的强引用句柄。
    pub fn registry_arc(&self) -> Arc<DocumentRegistry> {
        Arc::clone(&self.registry)
    }

    /// 返回当前注入的有界探测端口，便于路由层与监视器复用同一实现。
    pub fn prober(&self) -> Arc<dyn DocumentProbePort> {
        Arc::clone(&self.probe_port)
    }

    /// 为另存为目标路径申请原子占位，同时保留源文档监视器所有权。
    ///
    /// 若目标路径已由进程内其他文档打开，直接返回携带有效租约的 `Occupied`，防止覆盖冲突。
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

    /// 仅当调用方拥有的租约总数恰好等于文档全部活跃租约时，才原子丢弃当前未保存修改。
    ///
    /// 该操作经由底层 `lease_gate` 串行化，防止多窗格共享同一文档时误丢其他窗格的编辑。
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

    /// 复用已就绪探测结果，避免另存为遇到已打开目标时再次执行阻塞磁盘探测。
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

    /// 移除指定路径与加载策略对应的单飞探测缓存（用于 Paged 或打开失败清理）。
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

    /// 统一收敛对 `DocumentRegistry::open_or_insert_leased` 的调用，把大体积 `ControllerError` 映射限制在一处。
    // 原因：上游 `DocumentRegistry::open_or_insert_leased` 固定要求闭包返回 `ControllerError`（192 字节）；移除条件：当 `gmark-document-runtime` 将 `ControllerError` 装箱后删除此 allow。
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

    /// 通过单一规范键打开常驻 Markdown 文件；所有文件 IO 与解码仅在 `Opening` 所有者的锁外执行。
    /// 打开成功后记录路径别名，供后续无磁盘访问的冲突状态查询使用。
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
            // 注册表键折叠 Windows 路径别名，但文件身份必须保留探测器返回的真实 canonical path。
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

    /// 通过统一注册表打开结构化、SVG 或分页宿主文档；准备回调仅在 `Opening` 所有者内锁外运行。
    /// 记录分页与结构化文件的打开路径，确保别名和共享身份一致。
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

    /// 通过 `DocumentReaderPort` 风格回调以常驻文本打开结构化、SVG 或纯文本宿主文档。
    ///
    /// 与 `open_document_host` 共享同一注册表键与监视器，避免 `OpenRouter` 重复读盘。
    /// 记录用户输入路径与规范路径的绑定，以支持内存中的别名查询。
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

    /// 大文件分页宿主专用入口；强制校验 `probe.strategy == OpenStrategy::Paged` 防止误建常驻会话。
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

    /// 注册或复用未命名 Markdown 文档；传入既有 UUID 时可重连同一进程内共享会话。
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

    /// 注册崩溃恢复文档并标记初始脏状态，使其纳入常规保存与关闭保护闭环。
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
    /// 只记录已成功打开的别名与身份，弱引用不延长租约，后续打开时回收失效项。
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

    /// 只复用打开时绑定的路径，并复核当前身份与租约，避免关闭或另存后复用陈旧别名。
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
    /// 使用注入的 `DocumentProbePort` 执行单飞探测，避免调用方重复拼接探测回调。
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

    /// 在常驻正文读取前对同一路径和策略执行单飞探测；IO 只在 `Opening` 所有者锁外运行。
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

    /// 以有界等待复用同一路径的 probe；等待方超时后将当前代次标记为 `Abandoned` 并移出表项，
    /// 隔离迟到 owner 的结果，避免污染下一代重试。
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
                    // 原因：`result` 已经包装为 `DocumentServiceError::OpenFailed`，此处直接复用内层原因，
                    // 不再调用 `error.to_string()` 后二次套壳导致双层 `"document open failed:"`。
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

    /// 先标记超时槽位不可复用再移除表项，隔离仍在运行的旧 owner。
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

    /// 仅移除指针完全匹配的探测代次，避免旧 owner 误删同路径的新一代槽位。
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
