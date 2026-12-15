// @author kongweiguang

//! 冲突写盘安全端口：按冻结文档身份复核原稿与磁盘，复用现有原子保存/格式树完成写入与收敛。
//!
//! 设计约束：
//! - 所有写动作绑定 `DocumentId + 规范化路径 + revision + 本地身份 + 磁盘 FileIdentity + 内容摘要`，
//!   写前在控制器锁内重检两端，过期一律 `Stale` 且不触碰原稿/磁盘；
//! - `save_resolved` 先在克隆会话上准备原格式内容（保留编码/BOM/行尾/Paged 原始字节），
//!   单次原子写盘成功后才把同一事务应用到真实控制器并走 `complete_save`，失败不污染原稿；
//! - 外删重建使用 `hard_link`/`persist_noclobber`/`create_new` 语义，绝不覆盖新出现的同名文件；
//! - 仅复用现有 DocumentService / DocumentDiffHost / Controller / 保存快照，不新增通用框架。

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
use gmark_workbench::document_diff::{DiffCapture, DiffScenario, DocumentDiffHost};
use sha2::{Digest, Sha256};

use super::diff_host::{MAX_DIFF_BYTES, PagedRawSourceMap};

/// 冻结磁盘身份的摘要标签；借用 FileIdentity.platform_id 承载原始字节摘要，保持 B/C 类型不变。
const FROZEN_DIGEST_TAG: &str = "gmark-conflict-v1";
/// 大文件流式摘要块大小，避免为计算原始内容指纹常驻全文。
const STREAM_DIGEST_CHUNK_BYTES: u64 = 256 * 1024;

/// 根包安全端口错误：区分旧绑定失效（禁止重试）与可重试失败（保留编辑）。
#[derive(Debug)]
enum ConflictFailure {
    Stale(String),
    Failed(String),
}

impl ConflictFailure {
    /// 转成 B 契约错误，丢弃仅供内部诊断的 Stale 文本而保留可读失败原因。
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

/// 最近一次观察/捕获的磁盘身份缓存；只服务 UI 只读状态，绝不参与任何旧绑定校验。
#[derive(Clone)]
struct DiskBinding {
    path: PathBuf,
    identity: FileIdentity,
}

/// 持有共享句柄与短租约的绑定对象；租约随方法返回自动释放，避免文档在操作中被回收。
struct BoundDocument {
    handle: DocumentHandle,
    _lease: DocumentLease,
}

/// 磁盘读取分类：缺失用于外删/重建，读失败与身份变化分别决定失败或过期。
enum DiskFailure {
    Missing,
    Unavailable(String),
    Changed(String),
}

/// 一次磁盘读取结果；原始字节摘要与解码事实用于严格比较 BOM/行尾/编码，而非只比归一文本。
struct DiskSnapshot {
    identity: FileIdentity,
    decoded_text: Option<String>,
    detected_encoding: Option<TextEncoding>,
    raw_digest: [u8; 32],
}

/// 外删重建/另存提交失败：目标已出现时必须是 Stale，不得降级为覆盖写。
enum CommitCreateNewError {
    Exists,
    Failed(String),
}

/// 已完整写入私有阶段目录的待提交文件；仅通过无覆盖原子提交发布到目标。
struct StagedCreateFile {
    _stage_dir: tempfile::TempDir,
    payload: PathBuf,
    payload_identity: gmark_paged_document::FileIdentity,
}

/// 无覆盖原子提交方式；两者都只发布完整阶段文件，绝不直写可见目标。
enum CommittedCreate {
    HardLinked,
    CopiedThroughTemp,
}

/// 冲突宿主实现：与旧差异宿主共享同一进程注册表/控制器，并缓存最近磁盘摘要。
pub(super) struct RootConflictHost {
    service: AppDocumentService,
    diff_host: Arc<dyn DocumentDiffHost>,
    bindings: Mutex<HashMap<DocumentId, DiskBinding>>,
    routes: Mutex<HashMap<DocumentId, DocumentRegistryKey>>,
}

impl RootConflictHost {
    /// 由共享文档服务与既有差异宿主构造安全端口；不复制注册表或持有 GPUI 状态。
    pub(super) fn new(service: AppDocumentService, diff_host: Arc<dyn DocumentDiffHost>) -> Self {
        Self {
            service,
            diff_host,
            bindings: Mutex::new(HashMap::new()),
            routes: Mutex::new(HashMap::new()),
        }
    }

    /// 按冻结请求捕获一次外部冲突差异；把实际磁盘原始摘要写入冻结的磁盘身份。
    pub(super) fn capture_for_request(
        &self,
        document_id: DocumentId,
        path: &Path,
    ) -> Result<DiffCapture, String> {
        let normalized = normalize_operation_path(path)?;
        let mut capture = self
            .diff_host
            .capture_external_conflict(document_id, &normalized)?;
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

    /// 供 C 适配器/B 合并保存调用：把冻结预期映射为内部单次确认写盘/收敛流程。
    pub(super) fn save_resolved_expected(
        &self,
        expected: &ConflictExpected,
        local_identity: &FileIdentity,
        draft: &str,
    ) -> Result<DocumentRevision, ConflictWriteError> {
        self.save_resolved_inner(expected, Some(local_identity), draft)
            .map_err(ConflictFailure::into_write_error)
    }

    /// 校验差异捕获完整绑定到冻结文档与同一时刻磁盘身份，防止半成品捕获流入 Diff 标签。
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
        // 捕获后再取一次共享锁，确认本地修订/身份未在读取磁盘期间变化。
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

    /// 缓存最近一次观察/捕获的富化磁盘身份，仅用于渲染层只读状态，不参与任何写前校验。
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

    /// 读取当前文档缓存绑定副本；锁只覆盖克隆，绝不在持锁时做磁盘/控制器 IO。
    fn binding_for(&self, document_id: DocumentId) -> Option<DiskBinding> {
        self.bindings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&document_id)
            .cloned()
    }

    /// 清除某文档的缓存磁盘身份；仅防止渲染缓存滞留，不影响冻结请求校验。
    fn clear_binding(&self, document_id: DocumentId) {
        self.bindings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&document_id);
    }

    /// 保存/重载/重建成功后，仅在精确已保存修订仍干净时同步清理该文档恢复日志。
    ///
    /// 快照与修订必须在同一控制器锁内冻结：锁释放后出现的新稿不能被旧保存的
    /// checkpoint 屏障覆盖，否则随后同修订的恢复记录会被 worker 当作过期丢弃。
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

    /// 在同一控制器锁内确认仍处于精确已保存修订且干净/无保存队列，再返回该修订的不可变快照。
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

    /// 记录文档当前注册表路由，供纯内存状态查询避免走文件系统规范化。
    fn record_route(&self, document_id: DocumentId, key: DocumentRegistryKey) {
        self.routes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(document_id, key);
    }

    /// 读取已记录路由；仅返回克隆，调用方随后自行获取注册表租约。
    fn route_for(&self, document_id: DocumentId) -> Option<DocumentRegistryKey> {
        self.routes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&document_id)
            .cloned()
    }

    /// 取得已存在文档的短租约；缺失时明确失败且不创建新文档。
    // 原因：runtime 的 ControllerError 固定较大且此处复用于只读查询；等待 runtime 装箱后再移除 allow。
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

    /// 按冻结文档与规范化路径获取已打开文档；优先复用已记录路由，再按路径键查找。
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

    /// 纯内存状态查询专用：只做词法路径键查找，不做 canonicalize/stat 等磁盘 IO。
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

    /// 在控制器锁内验证保存门禁与队列空闲，防止受保护写盘绕过待恢复输入或并发保存。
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

    /// 在控制器锁内核对身份/路径/修订/冲突态；返回锁内本地文件身份供后续绑定比较。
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

    /// 复核磁盘仍匹配冻结在请求身份里的原始摘要与真实身份；不读取任何可变缓存。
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

    /// 短锁内校验本地文档身份/修订/冲突态与类别绑定，禁止在锁内做磁盘读取或全文摘要。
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

    /// 锁外校验磁盘端：Modified 按冻结身份/原始摘要复核；Deleted 要求文件仍缺失。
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

    /// 单次确认保存核心：短锁校验并占位 -> 锁外准备/原子写盘 -> 再校验后短锁收敛与保存确认。
    fn save_resolved_inner(
        &self,
        expected: &ConflictExpected,
        expected_local_identity: Option<&FileIdentity>,
        draft: &str,
    ) -> Result<DocumentRevision, ConflictFailure> {
        let normalized_target =
            normalize_operation_path(&expected.path).map_err(ConflictFailure::Failed)?;
        if expected.kind != ConflictKind::Modified {
            return Err(ConflictFailure::Stale(
                "磁盘文件已删除，无法保存合并结果".to_owned(),
            ));
        }
        let bound = self
            .lease_for_path(expected.document_id, &normalized_target)
            .map_err(ConflictFailure::Stale)?;
        let expected_disk_identity = expected
            .disk_identity
            .clone()
            .ok_or_else(|| ConflictFailure::Stale("缺少磁盘快照绑定".to_owned()))?;
        let resolved = normalize_external_text(draft);
        let base_revision = expected.document_revision;
        let (current_local_identity, backend_kind, mut simulated) = {
            let controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            Self::ensure_save_ready(&controller)?;
            let current_local =
                Self::verify_local_expected(&controller, expected, &normalized_target)?;
            if let Some(expected_local) = expected_local_identity
                && expected_local != &current_local
            {
                return Err(ConflictFailure::Stale(
                    "本地快照身份已变化，需要重新比较".to_owned(),
                ));
            }
            (
                current_local,
                controller.session().store.kind(),
                controller.session().clone(),
            )
        };
        self.validate_disk_expected(expected, &normalized_target)?;

        let edits = compute_resolved_edits(&simulated, base_revision, &resolved)?;
        if !edits.is_empty() {
            let transaction = Transaction::new(base_revision, edits.clone());
            simulated
                .apply_transaction(&transaction)
                .map_err(|error| ConflictFailure::Failed(format!("准备保存内容失败：{error}")))?;
        }
        let simulated_snapshot = simulated.snapshot();
        let simulated_text = read_snapshot_normalized(&simulated_snapshot)
            .map_err(|error| ConflictFailure::Failed(format!("校验待保存内容失败：{error}")))?;
        if simulated_text != resolved {
            return Err(ConflictFailure::Failed(
                "合并内容未通过格式与行尾校验".to_owned(),
            ));
        }
        let (frozen_disk_actual, frozen_digest) =
            decode_frozen_disk_identity(&expected_disk_identity)?;
        let mut write_snapshot = simulated.save_snapshot();
        write_snapshot.identity = frozen_disk_actual.clone();
        // 复用保存快照基线身份/摘要字段，让原子写盘器在暂存前与替换前都重新校验冻结摘要。
        write_snapshot.baseline_identity = frozen_disk_actual;
        write_snapshot.baseline_digest = Some(frozen_digest);

        // 原子写前在短锁内再次复核原稿修订/身份与冻结磁盘摘要，并占用保存队列让 watcher 延迟自身写入。
        {
            let mut controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            Self::ensure_save_ready(&controller)?;
            let local_now = Self::verify_local_expected(&controller, expected, &normalized_target)?;
            if local_now != current_local_identity {
                return Err(ConflictFailure::Stale(
                    "本地快照身份已变化，需要重新比较".to_owned(),
                ));
            }
            let reservation = controller
                .request_save_snapshot()
                .map_err(|error| ConflictFailure::Failed(format!("无法占位保存：{error}")))?
                .ok_or_else(|| ConflictFailure::Failed("保存队列正忙，请稍后重试".to_owned()))?;
            if reservation.revision != base_revision {
                let _ = controller.fail_save(reservation.revision, SaveFailureCode::Conflict);
                return Err(ConflictFailure::Stale(
                    "文档修订已变化，需要重新比较".to_owned(),
                ));
            }
        }
        // 占位后、写盘前在锁外再次读取磁盘，确认原始身份与内容摘要仍匹配；写盘器还会在暂存/替换前双检身份。
        if let Err(error) = self.validate_disk_expected(expected, &normalized_target) {
            let _ = bound
                .handle
                .fail_save(base_revision, SaveFailureCode::Conflict);
            return Err(error);
        }

        let cancellation = SearchCancellation::default();
        let new_identity =
            match write_snapshot.save_atomic_cancellable(&normalized_target, &cancellation) {
                Ok(identity) => identity,
                Err(PagedDocumentError::SourceChanged) => {
                    let _ = bound
                        .handle
                        .fail_save(base_revision, SaveFailureCode::Conflict);
                    return Err(ConflictFailure::Stale(
                        "磁盘文件已变化，需要重新比较".to_owned(),
                    ));
                }
                Err(PagedDocumentError::Cancelled) => {
                    let _ = bound
                        .handle
                        .fail_save(base_revision, SaveFailureCode::Other);
                    return Err(ConflictFailure::Failed("保存已取消".to_owned()));
                }
                Err(error) => {
                    let _ = bound
                        .handle
                        .fail_save(base_revision, SaveFailureCode::Other);
                    return Err(ConflictFailure::Failed(format!("写入磁盘失败：{error}")));
                }
            };
        let paged_identity = if backend_kind == DocumentBackendKind::Paged {
            FileSource::open(&normalized_target)
                .and_then(|source| source.identity())
                .ok()
                .filter(|identity| FileIdentity::from(identity) == new_identity)
        } else {
            None
        };

        // 写盘已提交：在同一个短锁内完成原稿收敛/队列收口，避免磁盘变更后留下半收敛状态。
        let saved_revision = {
            let mut controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            let local_now =
                match Self::verify_local_expected(&controller, expected, &normalized_target) {
                    Ok(identity) => identity,
                    Err(error) => {
                        drop(controller);
                        let _ = bound
                            .handle
                            .fail_save(base_revision, SaveFailureCode::Conflict);
                        return Err(error);
                    }
                };
            if local_now != current_local_identity {
                drop(controller);
                let _ = bound
                    .handle
                    .fail_save(base_revision, SaveFailureCode::Conflict);
                return Err(ConflictFailure::Stale(
                    "文档在保存期间发生变化，请重新比较".to_owned(),
                ));
            }
            if edits.is_empty() {
                match controller.complete_save(base_revision, new_identity) {
                    Ok(Some(promoted)) => {
                        let _ = controller.fail_save(promoted.revision, SaveFailureCode::Other);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        let _ = controller.fail_save(base_revision, SaveFailureCode::Other);
                        return Err(ConflictFailure::Failed(format!("确认保存失败：{error}")));
                    }
                }
                base_revision
            } else {
                controller
                    .fail_save(base_revision, SaveFailureCode::Other)
                    .map_err(|error| {
                        ConflictFailure::Failed(format!("释放保存占位失败：{error}"))
                    })?;
                let view_id = DocumentViewInstanceId::new();
                let transaction_id = controller.next_transaction_id();
                controller
                    .dispatch(DocumentCommand::ApplyTransaction {
                        view_id,
                        transaction_id,
                        transaction: Transaction::new(base_revision, edits),
                        selection_before: SourceSelection::default(),
                        selection_after: SourceSelection::default(),
                    })
                    .map_err(|error| ConflictFailure::Failed(format!("同步原稿失败：{error}")))?;
                controller.close_view(view_id);
                let actual = DocumentRevision(controller.session().revision());
                if actual.0 != base_revision.0.saturating_add(1) {
                    return Err(ConflictFailure::Failed(
                        "同步原稿后的修订与预期不一致".to_owned(),
                    ));
                }
                let converged_snapshot = controller.session().snapshot();
                let converged = read_snapshot_normalized(&converged_snapshot).map_err(|error| {
                    ConflictFailure::Failed(format!("校验原稿收敛失败：{error}"))
                })?;
                if converged != resolved {
                    return Err(ConflictFailure::Failed(
                        "原稿收敛内容与草稿不一致".to_owned(),
                    ));
                }
                let save_snapshot = controller
                    .request_save_snapshot()
                    .map_err(|error| ConflictFailure::Failed(format!("无法确认保存：{error}")))?
                    .ok_or_else(|| {
                        ConflictFailure::Failed("保存队列正忙，请稍后重试".to_owned())
                    })?;
                if save_snapshot.revision != actual {
                    let _ = controller.fail_save(save_snapshot.revision, SaveFailureCode::Other);
                    return Err(ConflictFailure::Failed(
                        "确认保存的修订与收敛结果不一致".to_owned(),
                    ));
                }
                if let Some(identity) = paged_identity {
                    save_snapshot.record_written_paged_identity(identity);
                }
                match controller.complete_save(actual, new_identity) {
                    Ok(Some(promoted)) => {
                        let _ = controller.fail_save(promoted.revision, SaveFailureCode::Other);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        let _ = controller.fail_save(actual, SaveFailureCode::Other);
                        return Err(ConflictFailure::Failed(format!("确认保存失败：{error}")));
                    }
                }
                actual
            }
        };
        self.clear_binding(expected.document_id);
        self.diff_host.forget_document(expected.document_id);
        self.clear_recovery_after_commit(&bound.handle, &normalized_target, saved_revision);
        Ok(saved_revision)
    }

    /// 覆盖已修改磁盘或按 create_new 重建外删文件；写盘在短锁外执行，成功才确认保存。
    fn overwrite_inner(&self, expected: &ConflictExpected) -> Result<(), ConflictFailure> {
        let normalized_target =
            normalize_operation_path(&expected.path).map_err(ConflictFailure::Failed)?;
        let bound = self
            .lease_for_path(expected.document_id, &normalized_target)
            .map_err(ConflictFailure::Stale)?;
        match expected.kind {
            ConflictKind::Modified => {
                let expected_disk_identity = expected
                    .disk_identity
                    .clone()
                    .ok_or_else(|| ConflictFailure::Stale("缺少磁盘快照绑定".to_owned()))?;
                let (frozen_disk_actual, frozen_digest) =
                    decode_frozen_disk_identity(&expected_disk_identity)?;
                let snapshot = {
                    let mut controller = bound
                        .handle
                        .lock()
                        .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
                    Self::ensure_save_ready(&controller)?;
                    Self::verify_local_expected(&controller, expected, &normalized_target)?;
                    let mut snapshot = controller
                        .request_save_snapshot()
                        .map_err(|error| ConflictFailure::Failed(error.to_string()))?
                        .ok_or_else(|| {
                            ConflictFailure::Failed("保存队列正忙，请稍后重试".to_owned())
                        })?;
                    if snapshot.revision != expected.document_revision {
                        let _ = controller.fail_save(snapshot.revision, SaveFailureCode::Conflict);
                        return Err(ConflictFailure::Stale(
                            "文档修订已变化，需要重新比较".to_owned(),
                        ));
                    }
                    snapshot.identity = frozen_disk_actual.clone();
                    snapshot.baseline_identity = frozen_disk_actual;
                    snapshot.baseline_digest = Some(frozen_digest);
                    snapshot
                };
                // 锁外复核磁盘身份与冻结原始摘要；写盘器仍在暂存/替换前双检身份与摘要。
                if let Err(error) = self.validate_disk_expected(expected, &normalized_target) {
                    let _ = bound
                        .handle
                        .fail_save(snapshot.revision, SaveFailureCode::Conflict);
                    return Err(error);
                }
                let cancellation = SearchCancellation::default();
                let revision = snapshot.revision;
                let clean =
                    match snapshot.save_atomic_cancellable(&normalized_target, &cancellation) {
                        Ok(new_identity) => {
                            let mut controller = bound
                                .handle
                                .lock()
                                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
                            match controller.complete_save(revision, new_identity) {
                                Ok(Some(promoted)) => {
                                    let _ = controller
                                        .fail_save(promoted.revision, SaveFailureCode::Other);
                                }
                                Ok(None) => {}
                                Err(error) => {
                                    let _ = controller.fail_save(revision, SaveFailureCode::Other);
                                    return Err(ConflictFailure::Failed(format!(
                                        "确认覆盖结果失败：{error}"
                                    )));
                                }
                            }
                            !controller.session().dirty
                        }
                        Err(PagedDocumentError::SourceChanged) => {
                            let _ = bound.handle.fail_save(revision, SaveFailureCode::Conflict);
                            return Err(ConflictFailure::Stale(
                                "磁盘文件已变化，需要重新比较".to_owned(),
                            ));
                        }
                        Err(error) => {
                            let _ = bound.handle.fail_save(revision, SaveFailureCode::Other);
                            return Err(ConflictFailure::Failed(format!("覆盖磁盘失败：{error}")));
                        }
                    };
                self.clear_binding(expected.document_id);
                self.diff_host.forget_document(expected.document_id);
                if clean {
                    self.clear_recovery_after_commit(&bound.handle, &normalized_target, revision);
                }
                Ok(())
            }
            ConflictKind::Deleted => {
                self.recreate_deleted_inner(expected, &normalized_target, &bound)
            }
        }
    }

    /// 外删重建：私有阶段文件完整写入后，仅用原子无覆盖提交发布目标并按提交身份收敛。
    fn recreate_deleted_inner(
        &self,
        expected: &ConflictExpected,
        normalized_target: &Path,
        bound: &BoundDocument,
    ) -> Result<(), ConflictFailure> {
        let (local_identity, backend_kind, staged_snapshot) = {
            let controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            Self::ensure_save_ready(&controller)?;
            let local_identity =
                Self::verify_local_expected(&controller, expected, normalized_target)?;
            (
                local_identity,
                controller.session().store.kind(),
                controller.session().save_snapshot(),
            )
        };
        self.validate_disk_expected(expected, normalized_target)?;
        let parent = normalized_target
            .parent()
            .filter(|candidate| !candidate.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)
            .map_err(|error| ConflictFailure::Failed(format!("无法创建目标目录：{error}")))?;
        let cancellation = SearchCancellation::default();
        let staged = stage_snapshot_for_create_new(&staged_snapshot, parent, &cancellation)?;
        let reservation = {
            let mut controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            Self::ensure_save_ready(&controller)?;
            let local_now = Self::verify_local_expected(&controller, expected, normalized_target)?;
            if local_now != local_identity {
                return Err(ConflictFailure::Stale(
                    "本地快照身份已变化，需要重新比较".to_owned(),
                ));
            }
            let snapshot = controller
                .request_save_snapshot()
                .map_err(|error| ConflictFailure::Failed(format!("无法占位重建保存：{error}")))?
                .ok_or_else(|| ConflictFailure::Failed("保存队列正忙，请稍后重试".to_owned()))?;
            if snapshot.revision != expected.document_revision {
                let _ = controller.fail_save(snapshot.revision, SaveFailureCode::Conflict);
                return Err(ConflictFailure::Stale(
                    "文档修订已变化，需要重新比较".to_owned(),
                ));
            }
            snapshot
        };
        let reservation_revision = reservation.revision;
        if let Err(error) = self.validate_disk_expected(expected, normalized_target) {
            let _ = bound
                .handle
                .fail_save(reservation_revision, SaveFailureCode::Conflict);
            return Err(error);
        }
        let committed = match commit_staged_no_replace(&staged, normalized_target) {
            Ok(committed) => committed,
            Err(CommitCreateNewError::Exists) => {
                let _ = bound
                    .handle
                    .fail_save(reservation_revision, SaveFailureCode::Conflict);
                return Err(ConflictFailure::Stale(
                    "同名文件已重新出现，需要重新比较".to_owned(),
                ));
            }
            Err(CommitCreateNewError::Failed(message)) => {
                let _ = bound
                    .handle
                    .fail_save(reservation_revision, SaveFailureCode::Other);
                return Err(ConflictFailure::Failed(message));
            }
        };
        // 提交后的身份回读失败时沿用已提交阶段文件的平台身份，不再把目标已存在的成功提交误报失败。
        let (new_identity, committed_paged) =
            committed_create_identity(&staged, normalized_target, committed);
        if backend_kind == DocumentBackendKind::Paged {
            reservation.record_written_paged_identity(committed_paged);
        }
        let clean = {
            let mut controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            let still_current = controller.document_id() == expected.document_id
                && DocumentRevision(controller.session().revision()) == expected.document_revision
                && controller.session().file_identity == local_identity
                && controller.external_conflict_reason().is_some();
            if !still_current {
                drop(controller);
                let _ = bound
                    .handle
                    .fail_save(reservation_revision, SaveFailureCode::Conflict);
                return Err(ConflictFailure::Stale(
                    "文档在重建期间发生变化，请重新比较".to_owned(),
                ));
            }
            match controller.complete_save(reservation_revision, new_identity) {
                Ok(Some(promoted)) => {
                    let _ = controller.fail_save(promoted.revision, SaveFailureCode::Other);
                }
                Ok(None) => {}
                Err(error) => {
                    let _ = controller.fail_save(reservation_revision, SaveFailureCode::Other);
                    return Err(ConflictFailure::Failed(format!(
                        "确认重建结果失败：{error}"
                    )));
                }
            }
            !controller.session().dirty
        };
        self.clear_binding(expected.document_id);
        self.diff_host.forget_document(expected.document_id);
        if clean {
            self.clear_recovery_after_commit(
                &bound.handle,
                normalized_target,
                reservation_revision,
            );
        }
        Ok(())
    }

    /// 放弃本地编辑并安装磁盘当前版本；保留磁盘编码/BOM/行尾，成功后发 Saved 通知视图清理。
    fn reload_disk_inner(&self, expected: &ConflictExpected) -> Result<(), ConflictFailure> {
        let normalized_target =
            normalize_operation_path(&expected.path).map_err(ConflictFailure::Failed)?;
        if expected.kind != ConflictKind::Modified {
            return Err(ConflictFailure::Stale(
                "磁盘文件已删除，无法重载".to_owned(),
            ));
        }
        let expected_disk_identity = expected
            .disk_identity
            .clone()
            .ok_or_else(|| ConflictFailure::Stale("缺少磁盘快照绑定".to_owned()))?;
        let (frozen_disk_actual, _) = decode_frozen_disk_identity(&expected_disk_identity)?;
        let bound = self
            .lease_for_path(expected.document_id, &normalized_target)
            .map_err(ConflictFailure::Stale)?;
        let (base_revision, local_identity, local_format, limits, force_paged) = {
            let controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            Self::ensure_save_ready(&controller)?;
            let local_identity =
                Self::verify_local_expected(&controller, expected, &normalized_target)?;
            let session = controller.session();
            (
                expected.document_revision,
                local_identity,
                session.profile.format.clone(),
                session.loading_limits,
                session.store.kind() == DocumentBackendKind::Paged,
            )
        };
        self.validate_disk_expected(expected, &normalized_target)?;

        let policy = LoadingPolicy {
            max_resident_bytes: Some(limits.max_resident_bytes),
            force_safe_source: force_paged,
        };
        let probe = gmark_application::DocumentProbePort::probe_with_policy(
            self.service.prober().as_ref(),
            &normalized_target,
            policy,
        )
        .map_err(|error| ConflictFailure::Failed(format!("无法探测磁盘文件：{error}")))?;
        if FileIdentity::from(&probe.identity) != frozen_disk_actual {
            return Err(ConflictFailure::Stale(
                "磁盘文件已变化，需要重新比较".to_owned(),
            ));
        }
        let prepared = match build_session_from_probe(&normalized_target, probe, local_format) {
            Ok(session) => session,
            Err(message) => {
                return Err(reload_prepare_failure(
                    &normalized_target,
                    &expected_disk_identity,
                    message,
                ));
            }
        };
        if prepared.file_identity != frozen_disk_actual {
            return Err(ConflictFailure::Stale(
                "磁盘文件在读取期间发生变化".to_owned(),
            ));
        }
        self.validate_disk_expected(expected, &normalized_target)?;
        let paged_identity = if prepared.store.kind() == DocumentBackendKind::Paged {
            let identity = FileSource::open(&normalized_target)
                .and_then(|source| source.identity())
                .map_err(|error| ConflictFailure::Failed(format!("回读磁盘身份失败：{error}")))?;
            if FileIdentity::from(&identity) != frozen_disk_actual {
                return Err(ConflictFailure::Stale(
                    "磁盘文件在重载期间发生变化".to_owned(),
                ));
            }
            Some(identity)
        } else {
            None
        };

        let new_revision = {
            let mut controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            Self::ensure_save_ready(&controller)?;
            let current_local =
                Self::verify_local_expected(&controller, expected, &normalized_target)?;
            if current_local != local_identity {
                return Err(ConflictFailure::Stale(
                    "文档身份已变化，需要重新比较".to_owned(),
                ));
            }
            controller
                .reload_prepared_document_after_confirmation(
                    base_revision,
                    local_identity,
                    prepared,
                )
                .map_err(|error| match error {
                    ControllerError::ExternalRevisionMismatch { .. }
                    | ControllerError::ExternalIdentityMismatch { .. } => {
                        ConflictFailure::Stale("文档在重载期间发生变化".to_owned())
                    }
                    error => ConflictFailure::Failed(format!("安装磁盘版本失败：{error}")),
                })?;
            let new_revision = DocumentRevision(controller.session().revision());
            let save_snapshot = controller
                .request_save_snapshot()
                .map_err(|error| ConflictFailure::Failed(format!("无法确认重载结果：{error}")))?
                .ok_or_else(|| ConflictFailure::Failed("保存队列正忙，请稍后重试".to_owned()))?;
            if save_snapshot.revision != new_revision {
                let _ = controller.fail_save(save_snapshot.revision, SaveFailureCode::Other);
                return Err(ConflictFailure::Failed(
                    "确认重载的修订与安装结果不一致".to_owned(),
                ));
            }
            if let Some(identity) = paged_identity {
                save_snapshot.record_written_paged_identity(identity);
            }
            match controller.complete_save(new_revision, frozen_disk_actual) {
                Ok(Some(promoted)) => {
                    let _ = controller.fail_save(promoted.revision, SaveFailureCode::Other);
                }
                Ok(None) => {}
                Err(error) => {
                    let _ = controller.fail_save(new_revision, SaveFailureCode::Other);
                    return Err(ConflictFailure::Failed(format!(
                        "确认重载结果失败：{error}"
                    )));
                }
            }
            new_revision
        };
        self.clear_binding(expected.document_id);
        self.diff_host.forget_document(expected.document_id);
        self.clear_recovery_after_commit(&bound.handle, &normalized_target, new_revision);
        Ok(())
    }

    /// 将冻结原文档当前不可变快照另存为新副本；拒绝写回原件或覆盖任何已存在目标。
    fn save_copy_inner(
        &self,
        expected: &ConflictExpected,
        destination: &Path,
    ) -> Result<(), ConflictFailure> {
        if destination.as_os_str().is_empty() {
            return Err(ConflictFailure::Failed("副本目标路径为空".to_owned()));
        }
        let normalized_target =
            normalize_operation_path(&expected.path).map_err(ConflictFailure::Failed)?;
        let normalized_destination = normalize_operation_path(destination)
            .map_err(|error| ConflictFailure::Failed(format!("无法规范化副本目标：{error}")))?;
        if lexical_paths_match(&normalized_target, &normalized_destination) {
            return Err(ConflictFailure::Failed(
                "副本目标不能与原文档路径相同".to_owned(),
            ));
        }
        let bound = self
            .lease_for_path(expected.document_id, &normalized_target)
            .map_err(ConflictFailure::Stale)?;
        {
            let controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            Self::ensure_save_ready(&controller)?;
            Self::verify_local_expected(&controller, expected, &normalized_target)?;
        }
        self.validate_disk_expected(expected, &normalized_target)?;
        match std::fs::symlink_metadata(&normalized_destination) {
            Ok(_) => {
                return Err(ConflictFailure::Failed(
                    "副本目标已存在，请选择其他路径".to_owned(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(ConflictFailure::Failed(format!(
                    "无法检查副本目标：{error}"
                )));
            }
        }
        // 无等待地占用目标注册表键，既避免 UI 线程等待正在打开的槽位，也阻止写副本期间新打开目标。
        let _destination_reservation = match self
            .service
            .registry_arc()
            .reserve_save_as_outcome(&bound.handle, key_for_path(&normalized_destination))
        {
            Ok(SaveAsReserveOutcome::Reserved(reservation)) => reservation,
            Ok(SaveAsReserveOutcome::Occupied { .. }) => {
                return Err(ConflictFailure::Failed(
                    "副本目标正被其他文档打开".to_owned(),
                ));
            }
            Err(_) => {
                return Err(ConflictFailure::Failed(
                    "副本目标正被其他文档占用".to_owned(),
                ));
            }
        };
        self.validate_disk_expected(expected, &normalized_target)?;
        let snapshot = {
            let controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            Self::ensure_save_ready(&controller)?;
            Self::verify_local_expected(&controller, expected, &normalized_target)?;
            controller.session().save_snapshot()
        };
        let parent = normalized_destination
            .parent()
            .filter(|candidate| !candidate.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)
            .map_err(|error| ConflictFailure::Failed(format!("无法创建副本目录：{error}")))?;
        let cancellation = SearchCancellation::default();
        let staged = stage_snapshot_for_create_new(&snapshot, parent, &cancellation)?;
        match commit_staged_no_replace(&staged, &normalized_destination) {
            Ok(_) => Ok(()),
            Err(CommitCreateNewError::Exists) => Err(ConflictFailure::Failed(
                "副本目标已存在，请选择其他路径".to_owned(),
            )),
            Err(CommitCreateNewError::Failed(message)) => Err(ConflictFailure::Failed(message)),
        }
    }
}

impl ConflictHost for RootConflictHost {
    /// 纯内存读取控制器冲突原因与最近缓存磁盘身份；不触发磁盘探测或 canonicalize。
    fn conflict_state(&self, document_id: DocumentId, path: &Path) -> Option<ConflictObservation> {
        if path.as_os_str().is_empty() {
            return None;
        }
        let bound = self.lookup_handle_memory(document_id, path)?;
        let controller = bound.handle.lock().ok()?;
        if controller.document_id() != document_id {
            return None;
        }
        let reason = controller.external_conflict_reason()?;
        let session = controller.session();
        let local_path = session.file_identity.canonical_path.clone();
        if local_path.as_os_str().is_empty() {
            return None;
        }
        let simplified = simplify_verbatim_path(local_path);
        if !lexical_paths_match(&simplified, path) {
            return None;
        }
        let kind = if reason == ExternalConflictReason::DiskDeleted {
            ConflictKind::Deleted
        } else {
            ConflictKind::Modified
        };
        let disk_identity = if kind == ConflictKind::Deleted {
            None
        } else {
            self.binding_for(document_id).and_then(|binding| {
                // 渲染路径禁止 canonicalize/磁盘 IO；仅做词法路径与缓存身份读取。
                lexical_paths_match(&binding.path, &simplified).then_some(binding.identity)
            })
        };
        Some(ConflictObservation {
            kind,
            document_revision: DocumentRevision(session.revision()),
            path: simplified,
            disk_identity,
        })
    }

    /// 重新读取磁盘并与本地实际保存字节比较：缺失判外删、真实字节一致判解除，其余返回最新磁盘身份。
    fn observe(
        &self,
        document_id: DocumentId,
        path: &Path,
    ) -> Result<Option<ConflictObservation>, String> {
        if path.as_os_str().is_empty() {
            return Ok(None);
        }
        let normalized = normalize_operation_path(path)?;
        let bound = self.lease_for_path(document_id, &normalized)?;
        let snapshot = {
            let controller = bound.handle.lock().map_err(|error| error.to_string())?;
            if controller.document_id() != document_id {
                return Err("共享文档身份与冻结目标不一致".to_owned());
            }
            if controller.external_conflict_reason().is_none() {
                return Ok(None);
            }
            let session = controller.session();
            let local_path = session.file_identity.canonical_path.clone();
            if local_path.as_os_str().is_empty() || !lexical_paths_match(&local_path, &normalized) {
                return Err("共享文档路径与冻结目标不一致".to_owned());
            }
            (
                DocumentRevision(session.revision()),
                session.clone(),
                simplify_verbatim_path(local_path),
            )
        };
        let stored_path = snapshot.2;
        match inspect_disk(&normalized) {
            Err(DiskFailure::Missing) => {
                self.clear_binding(document_id);
                Ok(Some(ConflictObservation {
                    kind: ConflictKind::Deleted,
                    document_revision: snapshot.0,
                    path: stored_path,
                    disk_identity: None,
                }))
            }
            Err(DiskFailure::Unavailable(message)) => Err(format!("无法读取磁盘文件：{message}")),
            Err(DiskFailure::Changed(message)) => Err(message),
            Ok(disk) => {
                if !lexical_paths_match(&disk.identity.canonical_path, &stored_path) {
                    return Err("磁盘目标路径已解析到其他文件".to_owned());
                }
                if session_matches_disk_bytes(&snapshot.1, &disk) {
                    self.clear_binding(document_id);
                    return Ok(None);
                }
                let identity = enrich_disk_identity(&disk.identity, disk.raw_digest);
                self.store_binding(document_id, &stored_path, identity.clone());
                Ok(Some(ConflictObservation {
                    kind: ConflictKind::Modified,
                    document_revision: snapshot.0,
                    path: stored_path,
                    disk_identity: Some(identity),
                }))
            }
        }
    }

    /// 复用既有差异宿主捕获外部冲突；目标缺失或读取变化直接返回错误。
    fn capture(&self, document_id: DocumentId, path: &Path) -> Result<DiffCapture, String> {
        self.capture_for_request(document_id, path)
    }

    /// B 合并保存入口：与 C 端口共享单次确认写盘/收敛核心与过期分类。
    fn save_resolved(
        &self,
        expected: &ConflictExpected,
        local_identity: &FileIdentity,
        draft: &str,
    ) -> Result<DocumentRevision, ConflictWriteError> {
        self.save_resolved_expected(expected, local_identity, draft)
    }

    /// 重载磁盘版本并通知保存完成；任何冻结绑定变化在安装前拒绝且不改本地编辑。
    fn reload_disk(&self, expected: &ConflictExpected) -> Result<(), ConflictWriteError> {
        self.reload_disk_inner(expected)
            .map_err(ConflictFailure::into_write_error)
    }

    /// 覆写修改磁盘或按 create_new 语义重建外删文件；成功清冲突/dirty 并同步视图。
    fn overwrite(&self, expected: &ConflictExpected) -> Result<(), ConflictWriteError> {
        self.overwrite_inner(expected)
            .map_err(ConflictFailure::into_write_error)
    }

    /// 另存当前本地内容到用户选定目标；不改变原稿内容、dirty 或冲突状态。
    fn save_copy(
        &self,
        expected: &ConflictExpected,
        destination: &Path,
    ) -> Result<(), ConflictWriteError> {
        self.save_copy_inner(expected, destination)
            .map_err(ConflictFailure::into_write_error)
    }
}

/// 将规范化编辑应用到模拟/真实会话；Paged 映射回原始行尾/BOM 字节坐标，保留未触及格式。
fn compute_resolved_edits(
    session: &DocumentSession,
    base_revision: DocumentRevision,
    resolved: &str,
) -> Result<Vec<SourceEdit>, ConflictFailure> {
    let snapshot = session.snapshot();
    let len = snapshot.len();
    if len > MAX_DIFF_BYTES {
        return Err(ConflictFailure::Failed(
            "文档超过冲突保存校验预算".to_owned(),
        ));
    }
    let bytes = if len == 0 {
        Vec::new()
    } else {
        snapshot
            .read_range(0..len)
            .map_err(|error| ConflictFailure::Failed(error.to_string()))?
    };
    let old_raw = String::from_utf8(bytes)
        .map_err(|_| ConflictFailure::Failed("文档快照不是有效 UTF-8".to_owned()))?;
    let old_normalized = normalize_external_text(&old_raw);
    if old_normalized == resolved {
        return Ok(Vec::new());
    }
    let normalized_edits = match diff_to_source_edits(&old_normalized, resolved) {
        Some(edits) if !edits.is_empty() => edits,
        _ => vec![SourceEdit::new(
            0..old_normalized.len() as u64,
            resolved.to_owned(),
        )],
    };
    let normalized_transaction = Transaction::new(base_revision, normalized_edits);
    match &session.store {
        DocumentStore::Resident(_) => Ok(normalized_transaction.edits),
        DocumentStore::Paged(_) => {
            let mapping = PagedRawSourceMap::new(&old_raw);
            let mapped = mapping
                .map_transaction(&normalized_transaction)
                .map_err(|error| {
                    ConflictFailure::Failed(format!("映射原始字节范围失败：{error}"))
                })?;
            Ok(mapped.edits)
        }
    }
}

/// 读取快照并返回规范化 LF 文本；用于校验模拟/真实控制器收敛内容一致。
fn read_snapshot_normalized(snapshot: &Arc<dyn DocumentSnapshot>) -> Result<String, String> {
    let len = snapshot.len();
    let bytes = if len == 0 {
        Vec::new()
    } else {
        snapshot
            .read_range(0..len)
            .map_err(|error| error.to_string())?
    };
    let text = String::from_utf8(bytes).map_err(|_| "文档快照不是有效 UTF-8".to_owned())?;
    Ok(normalize_external_text(&text))
}

/// 判断本地会话按当前编码/源格式产出的实际字节是否与磁盘原始字节完全一致。
///
/// 不能只比较归一文本：BOM 或逐行换行被改写时归一文本相同，但磁盘实际内容已变，
/// 此时应继续保留冲突而不是误判为“已一致”。
fn session_matches_disk_bytes(session: &DocumentSession, disk: &DiskSnapshot) -> bool {
    if matches!(&session.store, DocumentStore::Resident(_)) {
        return match session.serialized_bytes() {
            Ok(bytes) => disk.raw_digest == gmark_paged_document::digest_bytes(&bytes),
            Err(_) => false,
        };
    }
    let (Some(decoded), Some(detected_encoding)) = (
        disk.decoded_text.as_deref(),
        disk.detected_encoding.as_ref(),
    ) else {
        return false;
    };
    if &session.profile.encoding != detected_encoding {
        return false;
    }
    match &session.store {
        DocumentStore::Resident(_) => false,
        DocumentStore::Paged(_) => {
            let snapshot = session.snapshot();
            let len = snapshot.len();
            if len > MAX_DIFF_BYTES {
                return false;
            }
            let bytes = match snapshot.read_range(0..len) {
                Ok(bytes) => bytes,
                Err(_) => return false,
            };
            let raw = match String::from_utf8(bytes) {
                Ok(text) => text,
                Err(_) => return false,
            };
            let expected = match detected_encoding {
                TextEncoding::Utf8 { bom: true } => {
                    decoded.strip_prefix('\u{feff}').unwrap_or(decoded)
                }
                _ => decoded,
            };
            raw.as_str() == expected
        }
    }
}

/// 读取磁盘文件身份与原始字节摘要，并保留解码文本/编码供严格等值判断。
fn inspect_disk(path: &Path) -> Result<DiskSnapshot, DiskFailure> {
    match std::fs::metadata(path) {
        Ok(metadata) if !metadata.is_file() => {
            return Err(DiskFailure::Unavailable("目标不是普通文件".to_owned()));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(DiskFailure::Missing);
        }
        Err(error) => return Err(DiskFailure::Unavailable(error.to_string())),
    }
    let source = match FileSource::open(path) {
        Ok(source) => source,
        Err(PagedDocumentError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::NotFound =>
        {
            return Err(DiskFailure::Missing);
        }
        Err(error) => return Err(DiskFailure::Unavailable(error.to_string())),
    };
    let before = source
        .identity()
        .map_err(|error| DiskFailure::Unavailable(error.to_string()))?;
    let identity = FileIdentity::from(&before);
    let len = before.len;
    if len > MAX_DIFF_BYTES {
        // 大文件也流式哈希原始字节，不能因跳过摘要而使同身份原地改写漏检。
        let mut hasher = Sha256::new();
        let mut offset = 0_u64;
        while offset < len {
            let end = offset.saturating_add(STREAM_DIGEST_CHUNK_BYTES).min(len);
            let chunk = source
                .read_range(offset, end)
                .map_err(|error| DiskFailure::Unavailable(error.to_string()))?;
            hasher.update(&chunk);
            offset = end;
        }
        let after = source
            .identity()
            .map_err(|error| DiskFailure::Unavailable(error.to_string()))?;
        if before != after {
            return Err(DiskFailure::Changed(
                "磁盘文件在读取期间发生变化".to_owned(),
            ));
        }
        let raw_digest: [u8; 32] = hasher.finalize().into();
        return Ok(DiskSnapshot {
            identity,
            decoded_text: None,
            detected_encoding: None,
            raw_digest,
        });
    }
    let bytes = if len == 0 {
        Vec::new()
    } else {
        source
            .read_range(0, len)
            .map_err(|error| DiskFailure::Unavailable(error.to_string()))?
    };
    let after = source
        .identity()
        .map_err(|error| DiskFailure::Unavailable(error.to_string()))?;
    if before != after {
        return Err(DiskFailure::Changed(
            "磁盘文件在读取期间发生变化".to_owned(),
        ));
    }
    let raw_digest = gmark_paged_document::digest_bytes(&bytes);
    let (decoded_text, detected_encoding) =
        decode_disk_bytes(&bytes).map_err(DiskFailure::Unavailable)?;
    Ok(DiskSnapshot {
        identity,
        decoded_text: Some(decoded_text),
        detected_encoding: Some(detected_encoding),
        raw_digest,
    })
}

/// 复用既有解码器识别 UTF-8/UTF-16/legacy 文本，同时保留原始字节摘要所覆盖的 BOM/行尾事实。
fn decode_disk_bytes(bytes: &[u8]) -> Result<(String, TextEncoding), String> {
    gmark_infrastructure::document_io::decode_markdown_bytes(bytes)
        .map(|opened| (opened.text, opened.text_encoding))
        .map_err(|error| error.to_string())
}

/// 将实际磁盘身份与原始字节摘要编码为冻结身份；调用方回传后无需修改 B/C 请求类型。
fn enrich_disk_identity(actual: &FileIdentity, digest: [u8; 32]) -> FileIdentity {
    let mut token = String::with_capacity(96);
    token.push_str(FROZEN_DIGEST_TAG);
    token.push('|');
    token.push_str(actual.platform_id.as_deref().unwrap_or(""));
    token.push('|');
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut token, "{byte:02x}");
    }
    FileIdentity {
        canonical_path: actual.canonical_path.clone(),
        len: actual.len,
        modified_nanos: actual.modified_nanos,
        platform_id: Some(Arc::<str>::from(token)),
    }
}

/// 解码冻结身份中的真实平台身份与原始字节摘要；缺失标签或格式损坏一律判过期。
fn decode_frozen_disk_identity(
    expected: &FileIdentity,
) -> Result<(FileIdentity, [u8; 32]), ConflictFailure> {
    let token = expected
        .platform_id
        .as_deref()
        .ok_or_else(|| ConflictFailure::Stale("旧绑定缺少内容摘要，需要重新比较".to_owned()))?;
    let prefix = format!("{FROZEN_DIGEST_TAG}|");
    let rest = token
        .strip_prefix(prefix.as_str())
        .ok_or_else(|| ConflictFailure::Stale("旧绑定缺少内容摘要，需要重新比较".to_owned()))?;
    let (actual_platform, hex) = rest
        .rsplit_once('|')
        .ok_or_else(|| ConflictFailure::Stale("冻结磁盘身份格式损坏".to_owned()))?;
    if hex.len() != 64 {
        return Err(ConflictFailure::Stale("冻结磁盘身份格式损坏".to_owned()));
    }
    let mut digest = [0_u8; 32];
    for (index, chunk) in hex.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let high = (chunk[0] as char)
            .to_digit(16)
            .ok_or_else(|| ConflictFailure::Stale("冻结磁盘身份格式损坏".to_owned()))?;
        let low = (chunk[1] as char)
            .to_digit(16)
            .ok_or_else(|| ConflictFailure::Stale("冻结磁盘身份格式损坏".to_owned()))?;
        digest[index] = ((high << 4) | low) as u8;
    }
    let actual = FileIdentity {
        canonical_path: expected.canonical_path.clone(),
        len: expected.len,
        modified_nanos: expected.modified_nanos,
        platform_id: if actual_platform.is_empty() {
            None
        } else {
            Some(Arc::<str>::from(actual_platform))
        },
    };
    Ok((actual, digest))
}

/// 按探测结果构造磁盘会话，复用既有编码准备与分页/常驻会话构造规则。
fn build_session_from_probe(
    path: &Path,
    probe: OpenProbe,
    original_format: DocumentFormat,
) -> Result<DocumentSession, String> {
    let source = FileSource::open(path).map_err(|error| error.to_string())?;
    let prepared =
        prepare_utf8_source(source, probe.encoding.clone()).map_err(|error| error.to_string())?;
    let source_identity = prepared
        .save_plan()
        .map(|plan| plan.original_identity().clone())
        .map_or_else(
            || {
                prepared
                    .source()
                    .identity()
                    .map_err(|error| error.to_string())
            },
            Ok,
        )?;
    if source_identity != probe.identity {
        return Err("磁盘文件在准备会话期间发生变化".to_owned());
    }
    let mut profile = probe.profile();
    profile.format = original_format;
    let mut policy = LoadingPolicy {
        max_resident_bytes: Some(probe.options.max_resident_bytes),
        force_safe_source: probe.force_safe_source,
    };
    if probe.strategy == OpenStrategy::Paged
        && OpenPolicyResolver.resolve(policy, &profile).backend == DocumentBackendKind::Resident
    {
        policy.force_safe_source = true;
    }
    let plan = OpenPolicyResolver.resolve(policy, &profile);
    let store = if probe.strategy == OpenStrategy::Paged {
        let index = LineIndex::build(prepared.source()).map_err(|error| error.to_string())?;
        let document =
            PagedDocument::from_prepared(prepared, index).map_err(|error| error.to_string())?;
        DocumentStore::Paged(Box::new(document))
    } else {
        let source = prepared.source();
        let len = source.identity().map_err(|error| error.to_string())?.len;
        let bytes = if len == 0 {
            Vec::new()
        } else {
            source
                .read_range(0, len)
                .map_err(|error| error.to_string())?
        };
        let text =
            String::from_utf8(bytes).map_err(|_| "准备的磁盘正文不是有效 UTF-8".to_owned())?;
        DocumentStore::Resident(Box::new(ResidentDocument::new(
            &text,
            probe.encoding.clone(),
            source_identity.clone(),
        )))
    };
    DocumentSession::new(profile, store, plan, FileIdentity::from(&source_identity))
        .map_err(|error| error.to_string())
}

/// 磁盘准备失败时再按冻结身份/摘要复核：目标已变归为 Stale，否则才是可重试 Failed。
fn reload_prepare_failure(
    normalized_target: &Path,
    expected_disk_identity: &FileIdentity,
    message: String,
) -> ConflictFailure {
    match RootConflictHost::verify_disk_expected(normalized_target, expected_disk_identity) {
        Ok(_) => ConflictFailure::Failed(format!("准备磁盘版本失败：{message}")),
        Err(error) => error,
    }
}

/// 把不可变快照完整编码到目标目录内的私有阶段目录，避免任何按可见路径写入的抢占窗口。
fn stage_snapshot_for_create_new(
    snapshot: &DocumentSaveSnapshot,
    parent: &Path,
    cancellation: &SearchCancellation,
) -> Result<StagedCreateFile, ConflictFailure> {
    let stage_dir = tempfile::Builder::new()
        .prefix(".gmark-conflict-stage-")
        .tempdir_in(parent)
        .map_err(|error| ConflictFailure::Failed(format!("无法创建暂存目录：{error}")))?;
    let payload = stage_dir.path().join("payload");
    snapshot
        .save_as_atomic_cancellable(&payload, cancellation)
        .map_err(|error| ConflictFailure::Failed(format!("写入重建暂存文件失败：{error}")))?;
    let payload_identity = FileSource::open(&payload)
        .and_then(|source| source.identity())
        .map_err(|error| ConflictFailure::Failed(format!("读取暂存文件身份失败：{error}")))?;
    Ok(StagedCreateFile {
        _stage_dir: stage_dir,
        payload,
        payload_identity,
    })
}

/// 发布完整阶段文件到目标：硬链接优先；回退时完整复制到私有临时文件后 persist_noclobber 提交。
fn commit_staged_no_replace(
    staged: &StagedCreateFile,
    target: &Path,
) -> Result<CommittedCreate, CommitCreateNewError> {
    match std::fs::hard_link(&staged.payload, target) {
        Ok(()) => return Ok(CommittedCreate::HardLinked),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(CommitCreateNewError::Exists);
        }
        Err(_) => {}
    }
    let parent = target
        .parent()
        .filter(|candidate| !candidate.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut input = std::fs::File::open(&staged.payload)
        .map_err(|error| CommitCreateNewError::Failed(format!("打开暂存文件失败：{error}")))?;
    let mut temporary = tempfile::Builder::new()
        .prefix(".gmark-conflict-commit-")
        .tempfile_in(parent)
        .map_err(|error| CommitCreateNewError::Failed(format!("创建提交暂存失败：{error}")))?;
    std::io::copy(&mut input, temporary.as_file_mut())
        .map_err(|error| CommitCreateNewError::Failed(format!("复制暂存内容失败：{error}")))?;
    temporary
        .as_file_mut()
        .flush()
        .map_err(|error| CommitCreateNewError::Failed(format!("刷新提交暂存失败：{error}")))?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| CommitCreateNewError::Failed(format!("同步提交暂存失败：{error}")))?;
    match temporary.persist_noclobber(target) {
        Ok(file) => {
            drop(file);
            Ok(CommittedCreate::CopiedThroughTemp)
        }
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
            drop(error);
            Err(CommitCreateNewError::Exists)
        }
        Err(error) => {
            let message = error.error.to_string();
            drop(error);
            Err(CommitCreateNewError::Failed(message))
        }
    }
}

/// 按已提交阶段文件解析新身份；目标回读失败时沿用阶段文件平台身份而不是误报提交失败。
fn committed_create_identity(
    staged: &StagedCreateFile,
    target: &Path,
    _committed: CommittedCreate,
) -> (FileIdentity, gmark_paged_document::FileIdentity) {
    if let Ok(identity) = FileSource::open(target).and_then(|source| source.identity()) {
        return (FileIdentity::from(&identity), identity);
    }
    let mut identity = staged.payload_identity.clone();
    identity.path = target.to_path_buf();
    (FileIdentity::from(&identity), identity)
}

/// 操作路径只做词法绝对化与 verbatim 归一；不动态 canonicalize，避免链接改指后旧路径绑定到另一文件。
fn normalize_operation_path(path: &Path) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("文档路径为空".to_owned());
    }
    Ok(lexical_normalize_path(path))
}

/// 纯内存路径规范化：不访问磁盘，仅在缺失/未规范化输入上做绝对化与 verbatim 归一。
fn lexical_normalize_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
    };
    simplify_verbatim_path(absolute)
}

/// 由规范化路径构造注册表键占位身份；Windows 大小写折叠由 `DocumentRegistryKey` 负责。
fn key_for_path(path: &Path) -> DocumentRegistryKey {
    let placeholder = FileIdentity {
        canonical_path: path.to_path_buf(),
        len: 0,
        modified_nanos: None,
        platform_id: None,
    };
    DocumentRegistryKey::for_file(&placeholder)
}

/// 纯内存路径比较：只做词法绝对化/verbatim 与 Windows 大小写折叠，不读文件系统。
fn lexical_paths_match(left: &Path, right: &Path) -> bool {
    let left = lexical_normalize_path(left);
    let right = lexical_normalize_path(right);
    if cfg!(windows) {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    } else {
        left == right
    }
}

/// 剥离常规驱动器与 UNC 的 `\\?\` 前缀，保持纯内存比较与现有路径身份语义一致。
fn simplify_verbatim_path(path: PathBuf) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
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
        let is_drive_path = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\';
        if !is_drive_path || stripped.len() >= 260 {
            return path;
        }
        PathBuf::from(stripped)
    }
    #[cfg(not(target_os = "windows"))]
    {
        path
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::fs;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use gmark_document_core::{
        DocumentRevision, DocumentViewId, LoadingPolicy, RecoveryAction, RecoveryRecord,
        SourceEdit, TextEncoding, Transaction,
    };
    use gmark_document_runtime::{
        DocumentCommand, DocumentEvent, DocumentHandle, DocumentId, DocumentViewInstanceId,
        ExternalConflictReason, FileIdentity,
    };
    use gmark_paged_document::{PagedDocumentError, SearchCancellation};
    use gmark_workbench::contracts::{
        ConflictExpected, ConflictHost, ConflictKind, ConflictWriteError,
    };
    use gmark_workbench::document_diff::{
        ConflictDiffPort, ConflictDiffRequest, ConflictSaveError, ConflictSaveRequest, DiffScenario,
    };

    use super::super::diff_host::{DiffHostState, RootDocumentDiffHost};
    use super::super::{DocumentService, ResidentMarkdownSource};
    use super::{
        CommitCreateNewError, RootConflictHost, StagedCreateFile, commit_staged_no_replace,
        decode_frozen_disk_identity, lexical_paths_match,
    };

    type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

    /// 用无文件监视器的应用文档服务构造根服务，避免后台 watcher 抢跑测试中的同步冲突动作。
    fn test_service() -> DocumentService {
        let inner = gmark_application::DocumentService::with_ports(
            Arc::new(gmark_application::NoopFileWatcherPort),
            Arc::new(gmark_application::BoundedFileProbePort),
        );
        DocumentService {
            inner,
            diff_state: Arc::new(DiffHostState::default()),
        }
    }

    /// 以当前测试根服务装配安全端口与差异宿主，三者共享同一注册表与差异状态。
    fn test_host(service: &DocumentService) -> (Arc<RootConflictHost>, Arc<dyn ConflictDiffPort>) {
        let diff_host = Arc::new(RootDocumentDiffHost::new(
            service.inner().clone(),
            Arc::clone(&service.diff_state),
        ));
        let host = Arc::new(RootConflictHost::new(service.inner().clone(), diff_host));
        let port = super::super::conflict_diff_port::installable_port(Arc::clone(&host));
        (host, port)
    }

    /// 通过根 DocumentService 打开磁盘上的真实 Markdown 文件，保留探测到的编码与身份。
    fn open_markdown_file(
        service: &DocumentService,
        path: &Path,
        policy: LoadingPolicy,
    ) -> TestResult<super::super::SharedResidentOpen> {
        let opened = service.open_resident_file(path, policy, |normalized, policy| {
            let probe = crate::document_io::probe_document_with_policy(normalized, policy)?;
            let opened = crate::document_io::read_resident_text_from_probe(
                normalized,
                &probe,
                policy.effective_limits(),
            )?;
            Ok::<_, anyhow::Error>(ResidentMarkdownSource::from_opened(normalized, opened))
        })?;
        Ok(opened)
    }

    /// 以强制分页策略打开真实文件，用于验证 Paged 原始行尾映射与保存收敛。
    fn open_paged_file(
        service: &DocumentService,
        path: &Path,
    ) -> TestResult<super::super::SharedDocumentHostOpen> {
        let policy = LoadingPolicy {
            max_resident_bytes: Some(1),
            force_safe_source: false,
        };
        let probe = crate::document_io::probe_document_with_policy(path, policy)?;
        let opened = service.open_paged(path, probe.clone(), policy, |normalized, _, _| {
            let source = gmark_paged_document::FileSource::open(normalized)?;
            gmark_paged_document::prepare_utf8_source(source, probe.encoding.clone())
        })?;
        Ok(opened)
    }

    /// 在共享控制器内以单个事务替换全文，模拟用户冲突前的本地编辑并保留 dirty。
    fn replace_local_text(handle: &DocumentHandle, text: &str) -> TestResult {
        let mut controller = handle.lock()?;
        let revision = DocumentRevision(controller.session().revision());
        let len = controller.session().len();
        let view_id = DocumentViewInstanceId::new();
        let transaction_id = controller.next_transaction_id();
        controller.dispatch(DocumentCommand::ApplyTransaction {
            view_id,
            transaction_id,
            transaction: Transaction::new(revision, vec![SourceEdit::new(0..len, text.to_owned())]),
            selection_before: Default::default(),
            selection_after: Default::default(),
        })?;
        controller.close_view(view_id);
        Ok(())
    }

    /// 模拟外部写入并上报 Modified 冲突，冻结当前修订与磁盘身份供后续断言。
    fn mark_disk_conflict(handle: &DocumentHandle, path: &Path, disk_bytes: &[u8]) -> TestResult {
        fs::write(path, disk_bytes)?;
        handle.report_external_conflict(ExternalConflictReason::DiskChanged)?;
        Ok(())
    }

    /// 当前控制器本地身份、修订、dirty 与冲突原因快照，用于断言失败不改原稿与成功收敛。
    fn controller_state(
        handle: &DocumentHandle,
    ) -> TestResult<(
        DocumentRevision,
        FileIdentity,
        bool,
        Option<ExternalConflictReason>,
        String,
    )> {
        let controller = handle.lock()?;
        let session = controller.session();
        let snapshot = session.snapshot();
        let len = snapshot.len();
        let bytes = if len == 0 {
            Vec::new()
        } else {
            snapshot.read_range(0..len)?
        };
        let text = String::from_utf8(bytes)?;
        Ok((
            DocumentRevision(session.revision()),
            session.file_identity.clone(),
            session.dirty,
            controller.external_conflict_reason(),
            text,
        ))
    }

    /// 取得当前冻结目标的 Modified 预期绑定（来自真实 observe）。
    fn modified_expected(
        host: &RootConflictHost,
        document_id: DocumentId,
        path: &Path,
    ) -> TestResult<ConflictExpected> {
        let observation = host
            .observe(document_id, path)?
            .ok_or("expected active conflict observation")?;
        Ok(ConflictExpected {
            document_id,
            path: observation.path,
            document_revision: observation.document_revision,
            disk_identity: observation.disk_identity,
            kind: ConflictKind::Modified,
        })
    }

    /// 同长度、同文件 ID 并恢复 mtime 的原地改写，用于验证冻结摘要而不只是元数据。
    fn rewrite_preserving_identity(path: &Path, bytes: &[u8]) -> TestResult<FileIdentity> {
        let metadata = fs::metadata(path)?;
        let modified = metadata.modified()?;
        {
            use std::io::Write as _;
            let mut file = fs::OpenOptions::new().write(true).open(path)?;
            file.set_len(0)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            file.set_modified(modified)?;
        }
        Ok(FileIdentity::from(
            &gmark_paged_document::FileSource::open(path)?.identity()?,
        ))
    }

    /// UTF-16LE BOM 字节编码，用于验证编码与 BOM/CRLF 原样保持。
    fn utf16le(text: &str) -> Vec<u8> {
        let mut bytes = vec![0xff, 0xfe];
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn conflict_state_observe_and_capture_bind_revision_identity_and_digest() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("note.md");
        fs::write(&path, b"base\r\n")?;
        let service = test_service();
        let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        let handle = opened.handle();
        replace_local_text(&handle, "local\n")?;
        mark_disk_conflict(&handle, &path, b"disk\r\n")?;
        let (host, port) = test_host(&service);
        let document_id = opened.document_id;

        let state = host
            .conflict_state(document_id, &path)
            .ok_or("conflict state should be visible from memory")?;
        assert_eq!(state.kind, ConflictKind::Modified);

        let expected = modified_expected(&host, document_id, &path)?;
        assert!(lexical_paths_match(&expected.path, &path));
        assert_eq!(expected.document_revision, state.document_revision);
        let disk_identity = expected.disk_identity.clone().expect("disk identity");
        assert!(disk_identity.platform_id.is_some());

        let request = ConflictDiffRequest::new(document_id, path.clone());
        let capture = port.capture(&request)?;
        assert_eq!(capture.scenario, DiffScenario::ExternalConflict);
        assert_eq!(capture.document_id, Some(document_id));
        assert_eq!(capture.old.text.as_ref(), "local\n");
        assert_eq!(capture.new.text.as_ref(), "disk\n");
        let target = capture.target.as_ref().expect("capture target");
        assert_eq!(target.document_id, document_id);
        assert_eq!(target.base_revision, expected.document_revision);
        assert_eq!(target.disk_identity, disk_identity);
        assert_eq!(capture.old.identity, Some(opened_identity(&handle)?));

        // 冲突解除：磁盘内容与本地一致时 observe 返回 None，不再提供操作。
        fs::write(&path, "local\r\n")?;
        assert!(host.observe(document_id, &path)?.is_none());
        Ok(())
    }

    /// 取得当前共享会话本地身份，供捕获绑定断言。
    fn opened_identity(handle: &DocumentHandle) -> TestResult<FileIdentity> {
        Ok(handle.lock()?.session().file_identity.clone())
    }

    #[test]
    fn save_resolved_preserves_utf8_bom_crlf_and_converges_document() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("bom.md");
        fs::write(&path, b"\xef\xbb\xbfalpha\r\nbeta\r\n")?;
        let service = test_service();
        let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        let handle = opened.handle();
        replace_local_text(&handle, "alpha\nlocal\n")?;
        mark_disk_conflict(&handle, &path, b"\xef\xbb\xbfalpha\r\nbeta changed\r\n")?;
        let (host, port) = test_host(&service);
        let request = ConflictDiffRequest::new(opened.document_id, path.clone());
        let capture = port.capture(&request)?;
        let target = capture.target.clone().expect("target");
        let old_identity = capture.old.identity.clone().expect("old identity");

        let outcome = port
            .save_resolved(ConflictSaveRequest {
                target,
                local_identity: old_identity,
                resolved_text: "alpha\nmerged\nnew line\n".to_owned(),
            })
            .map_err(|error| format!("save should succeed: {error}"))?;
        assert_eq!(outcome.saved_revision, DocumentRevision(2));
        assert_eq!(
            fs::read(&path)?,
            b"\xef\xbb\xbfalpha\r\nmerged\r\nnew line\r\n".as_slice()
        );
        let (revision, identity, dirty, conflict, text) = controller_state(&handle)?;
        assert_eq!(revision, DocumentRevision(2));
        assert!(!dirty);
        assert!(conflict.is_none());
        assert_eq!(text, "alpha\nmerged\nnew line\n");
        assert_eq!(
            identity,
            FileIdentity::from(&gmark_paged_document::FileSource::open(&path)?.identity()?)
        );
        assert!(host.observe(opened.document_id, &path)?.is_none());
        assert!(host.conflict_state(opened.document_id, &path).is_none());
        Ok(())
    }

    #[test]
    fn save_resolved_preserves_utf16le_bom_and_crlf() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("utf16.md");
        fs::write(&path, utf16le("alpha\r\nbeta\r\n"))?;
        let service = test_service();
        let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        let handle = opened.handle();
        replace_local_text(&handle, "alpha\nlocal\n")?;
        mark_disk_conflict(&handle, &path, &utf16le("alpha\r\nbeta changed\r\n"))?;
        let (host, port) = test_host(&service);
        let request = ConflictDiffRequest::new(opened.document_id, path.clone());
        let capture = port.capture(&request)?;
        let target = capture.target.clone().expect("target");
        let old_identity = capture.old.identity.clone().expect("old identity");
        port.save_resolved(ConflictSaveRequest {
            target,
            local_identity: old_identity,
            resolved_text: "alpha\nmerged\n".to_owned(),
        })
        .map_err(|error| format!("save should succeed: {error}"))?;
        assert_eq!(fs::read(&path)?, utf16le("alpha\r\nmerged\r\n"));
        let (_, _, dirty, conflict, text) = controller_state(&handle)?;
        assert!(!dirty);
        assert!(conflict.is_none());
        assert_eq!(text, "alpha\nmerged\n");
        assert!(host.observe(opened.document_id, &path)?.is_none());
        Ok(())
    }

    #[test]
    fn save_resolved_paged_preserves_raw_crlf_and_converges() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("paged.md");
        fs::write(&path, b"alpha\r\nbeta\r\n")?;
        let service = test_service();
        let opened = open_paged_file(&service, &path)?;
        let handle = opened.handle();
        replace_local_text(&handle, "alpha\r\nlocal\r\n")?;
        mark_disk_conflict(&handle, &path, b"alpha\r\nbeta changed\r\n")?;
        let (host, port) = test_host(&service);
        let request = ConflictDiffRequest::new(opened.document_id, path.clone());
        let capture = port.capture(&request)?;
        assert_eq!(capture.old.text.as_ref(), "alpha\nlocal\n");
        assert_eq!(capture.new.text.as_ref(), "alpha\nbeta changed\n");
        let target = capture.target.clone().expect("target");
        let old_identity = capture.old.identity.clone().expect("old identity");
        port.save_resolved(ConflictSaveRequest {
            target,
            local_identity: old_identity,
            resolved_text: "alpha\nmerged\n".to_owned(),
        })
        .map_err(|error| format!("paged save should succeed: {error}"))?;
        assert_eq!(fs::read(&path)?, b"alpha\r\nmerged\r\n".as_slice());
        let (_, _, dirty, conflict, text) = controller_state(&handle)?;
        assert!(!dirty);
        assert!(conflict.is_none());
        assert_eq!(text, "alpha\r\nmerged\r\n");
        assert!(host.observe(opened.document_id, &path)?.is_none());
        Ok(())
    }

    #[test]
    fn save_resolved_rejects_stale_revision_disk_and_spoofed_metadata() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("stale.md");
        fs::write(&path, b"base\n")?;
        let service = test_service();
        let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        let handle = opened.handle();
        replace_local_text(&handle, "local\n")?;
        mark_disk_conflict(&handle, &path, b"disk\n")?;
        let (_host, port) = test_host(&service);
        let request = ConflictDiffRequest::new(opened.document_id, path.clone());
        let capture = port.capture(&request)?;
        let target = capture.target.clone().expect("target");
        let old_identity = capture.old.identity.clone().expect("old identity");

        // 本地修订再变 -> Stale 且不写盘。
        replace_local_text(&handle, "local newer\n")?;
        let error = port
            .save_resolved(ConflictSaveRequest {
                target: target.clone(),
                local_identity: old_identity.clone(),
                resolved_text: "resolved\n".to_owned(),
            })
            .expect_err("stale local revision must reject");
        assert!(matches!(error, ConflictSaveError::Stale { .. }));
        assert_eq!(fs::read(&path)?, b"disk\n");

        // 重新捕获绑定新修订，再改磁盘 -> Stale，保留磁盘新内容不被覆盖。
        mark_disk_conflict(&handle, &path, b"disk2\n")?;
        let capture = port.capture(&request)?;
        let target2 = capture.target.clone().expect("target2");
        let old_identity2 = capture.old.identity.clone().expect("old identity2");
        fs::write(&path, b"disk changed again\n")?;
        let error = port
            .save_resolved(ConflictSaveRequest {
                target: target2.clone(),
                local_identity: old_identity2.clone(),
                resolved_text: "resolved\n".to_owned(),
            })
            .expect_err("changed disk identity must reject");
        assert!(matches!(error, ConflictSaveError::Stale { .. }));
        assert_eq!(fs::read(&path)?, b"disk changed again\n");

        // 同长度、同文件 ID、恢复 mtime 的原地改写必须被内容摘要识别。
        mark_disk_conflict(&handle, &path, b"disk-aaaa\n")?;
        replace_local_text(&handle, "local\n")?;
        let capture = port.capture(&request)?;
        let target3 = capture.target.clone().expect("target3");
        let old_identity3 = capture.old.identity.clone().expect("old identity3");
        let metadata = fs::metadata(&path)?;
        let modified = metadata.modified()?;
        {
            use std::io::Write as _;
            let mut file = fs::OpenOptions::new().write(true).open(&path)?;
            file.set_len(0)?;
            file.write_all(b"disk-bbbb\n")?;
            file.sync_all()?;
            file.set_modified(modified)?;
        }
        let (frozen_actual, _) =
            decode_frozen_disk_identity(&target3.disk_identity).expect("frozen identity");
        let new_identity =
            FileIdentity::from(&gmark_paged_document::FileSource::open(&path)?.identity()?);
        assert_eq!(
            new_identity, frozen_actual,
            "test precondition: in-place rewrite preserves FileIdentity"
        );
        let error = port
            .save_resolved(ConflictSaveRequest {
                target: target3,
                local_identity: old_identity3,
                resolved_text: "resolved\n".to_owned(),
            })
            .expect_err("spoofed metadata content change must reject via digest");
        assert!(matches!(error, ConflictSaveError::Stale { .. }));
        assert_eq!(fs::read(&path)?, b"disk-bbbb\n");
        Ok(())
    }

    #[test]
    fn save_resolved_encoding_failure_keeps_document_and_disk_then_retries() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("legacy.md");
        fs::write(&path, b"alpha\r\n")?;
        let service = test_service();
        let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        let handle = opened.handle();
        {
            let mut controller = handle.lock()?;
            let view_id = DocumentViewInstanceId::new();
            let transaction_id = controller.next_transaction_id();
            controller.dispatch(DocumentCommand::SetEncoding {
                view_id,
                transaction_id,
                encoding: TextEncoding::Legacy("windows-1252".to_owned()),
            })?;
            controller.close_view(view_id);
        }
        replace_local_text(&handle, "local\n")?;
        mark_disk_conflict(&handle, &path, b"disk\r\n")?;
        let (host, port) = test_host(&service);
        let request = ConflictDiffRequest::new(opened.document_id, path.clone());
        let capture = port.capture(&request)?;
        let target = capture.target.clone().expect("target");
        let old_identity = capture.old.identity.clone().expect("old identity");
        let before = controller_state(&handle)?;

        let error = port
            .save_resolved(ConflictSaveRequest {
                target: target.clone(),
                local_identity: old_identity.clone(),
                resolved_text: "local 😀\n".to_owned(),
            })
            .expect_err("unrepresentable emoji must fail");
        assert!(matches!(error, ConflictSaveError::Failed { .. }));
        let after = controller_state(&handle)?;
        assert_eq!(after.0, before.0);
        assert_eq!(after.2, before.2);
        assert_eq!(after.3, before.3);
        assert_eq!(after.4, before.4);
        {
            let controller = handle.lock()?;
            assert!(controller.save_in_flight_revision().is_none());
            assert!(controller.save_pending_revision().is_none());
        }
        assert_eq!(fs::read(&path)?, b"disk\r\n");

        // 同一冻结绑定可重试；成功保留 windows-1252 与 CRLF。
        port.save_resolved(ConflictSaveRequest {
            target,
            local_identity: old_identity,
            resolved_text: "local ok\n".to_owned(),
        })
        .map_err(|error| format!("retry should succeed: {error}"))?;
        assert_eq!(fs::read(&path)?, b"local ok\r\n");
        assert!(host.observe(opened.document_id, &path)?.is_none());
        Ok(())
    }

    #[test]
    fn overwrite_modified_clears_conflict_and_recreate_uses_create_new() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("recreate.md");
        fs::write(&path, b"\xef\xbb\xbfalpha\r\n")?;
        let service = test_service();
        let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        let handle = opened.handle();
        replace_local_text(&handle, "local\n")?;
        mark_disk_conflict(&handle, &path, b"\xef\xbb\xbfdisk\r\n")?;
        let (host, _port) = test_host(&service);

        let expected = modified_expected(&host, opened.document_id, &path)?;
        host.overwrite(&expected)?;
        assert_eq!(fs::read(&path)?, b"\xef\xbb\xbflocal\r\n".as_slice());
        let (_, _, dirty, conflict, text) = controller_state(&handle)?;
        assert!(!dirty);
        assert!(conflict.is_none());
        assert_eq!(text, "local\n");

        // 外删：记录删除冲突，capture 失败、save_resolved 拒绝，observe 返回 Deleted。
        fs::remove_file(&path)?;
        handle.report_external_conflict(ExternalConflictReason::DiskDeleted)?;
        let deleted = host
            .observe(opened.document_id, &path)?
            .ok_or("deleted observation")?;
        assert_eq!(deleted.kind, ConflictKind::Deleted);
        assert!(deleted.disk_identity.is_none());
        assert!(host.capture(opened.document_id, &path).is_err());
        let diff_error = test_host(&service)
            .1
            .capture(&ConflictDiffRequest::new(opened.document_id, path.clone()));
        assert!(diff_error.is_err());
        let expected_deleted = ConflictExpected {
            document_id: opened.document_id,
            path: deleted.path.clone(),
            document_revision: deleted.document_revision,
            disk_identity: None,
            kind: ConflictKind::Deleted,
        };
        assert!(matches!(
            host.save_resolved(
                &expected_deleted,
                &controller_state(&handle)?.1,
                "resolved\n"
            ),
            Err(ConflictWriteError::Stale)
        ));

        // 同名文件在冻结后出现：拒绝重建且新文件内容不被覆盖。
        fs::write(&path, b"\xef\xbb\xbfnew same name\r\n")?;
        assert!(matches!(
            host.overwrite(&expected_deleted),
            Err(ConflictWriteError::Stale)
        ));
        assert_eq!(fs::read(&path)?, b"\xef\xbb\xbfnew same name\r\n");

        // 删除后重新观察并重建：保留 BOM/CRLF，置净清冲突。
        fs::remove_file(&path)?;
        handle.report_external_conflict(ExternalConflictReason::DiskDeleted)?;
        let deleted = host
            .observe(opened.document_id, &path)?
            .ok_or("deleted observation again")?;
        let expected_deleted = ConflictExpected {
            document_id: opened.document_id,
            path: deleted.path.clone(),
            document_revision: deleted.document_revision,
            disk_identity: None,
            kind: ConflictKind::Deleted,
        };
        host.overwrite(&expected_deleted)?;
        assert_eq!(fs::read(&path)?, b"\xef\xbb\xbflocal\r\n".as_slice());
        let (_, _, dirty, conflict, _) = controller_state(&handle)?;
        assert!(!dirty);
        assert!(conflict.is_none());
        Ok(())
    }

    #[test]
    fn recreate_commit_helper_never_overwrites_or_deletes_existing_target() -> TestResult {
        let root = tempfile::tempdir()?;
        let target = root.path().join("target.md");
        fs::write(&target, b"existing bytes")?;
        let stage_dir = tempfile::Builder::new()
            .prefix("stage-")
            .tempdir_in(root.path())?;
        let payload = stage_dir.path().join("payload");
        fs::write(&payload, b"new bytes")?;
        let payload_identity = gmark_paged_document::FileSource::open(&payload)?.identity()?;
        let staged = StagedCreateFile {
            _stage_dir: stage_dir,
            payload,
            payload_identity: payload_identity.clone(),
        };
        assert!(matches!(
            commit_staged_no_replace(&staged, &target),
            Err(CommitCreateNewError::Exists)
        ));
        assert_eq!(fs::read(&target)?, b"existing bytes");

        // 提交失败（缺暂存文件）只能清理自己的暂存，绝不能删除或改写已有用户文件。
        let missing_dir = tempfile::Builder::new()
            .prefix("missing-")
            .tempdir_in(root.path())?;
        let missing_stage = StagedCreateFile {
            payload: missing_dir.path().join("missing"),
            _stage_dir: missing_dir,
            payload_identity,
        };
        assert!(matches!(
            commit_staged_no_replace(&missing_stage, &target),
            Err(CommitCreateNewError::Failed(_))
        ));
        assert_eq!(fs::read(&target)?, b"existing bytes");
        Ok(())
    }

    #[test]
    fn reload_disk_installs_disk_version_and_rejects_stale_binding() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("reload.md");
        fs::write(&path, b"base\r\n")?;
        let service = test_service();
        let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        let handle = opened.handle();
        replace_local_text(&handle, "local dirty\n")?;
        mark_disk_conflict(&handle, &path, b"\xef\xbb\xbfdisk\r\nversion\r\n")?;
        let (host, _port) = test_host(&service);
        let expected = modified_expected(&host, opened.document_id, &path)?;

        // 过期绑定：先改文档修订再重载必须 Stale 且不改本地。
        replace_local_text(&handle, "local dirty 2\n")?;
        let before = controller_state(&handle)?;
        assert!(matches!(
            host.reload_disk(&expected),
            Err(ConflictWriteError::Stale)
        ));
        let after = controller_state(&handle)?;
        assert_eq!(after.0, before.0);
        assert_eq!(after.4, before.4);
        assert_eq!(fs::read(&path)?, b"\xef\xbb\xbfdisk\r\nversion\r\n");

        let expected = modified_expected(&host, opened.document_id, &path)?;
        host.reload_disk(&expected)?;
        let (revision, identity, dirty, conflict, text) = controller_state(&handle)?;
        assert_eq!(revision, DocumentRevision(3));
        assert!(!dirty);
        assert!(conflict.is_none());
        assert_eq!(text, "disk\nversion\n");
        assert_eq!(
            identity,
            FileIdentity::from(&gmark_paged_document::FileSource::open(&path)?.identity()?)
        );
        assert_eq!(fs::read(&path)?, b"\xef\xbb\xbfdisk\r\nversion\r\n");
        assert!(host.observe(opened.document_id, &path)?.is_none());

        // 重载后的下一次普通保存仍保留磁盘 BOM/CRLF 与编码。
        let controller = handle.lock()?;
        assert!(matches!(
            controller.session().profile.encoding,
            TextEncoding::Utf8 { bom: true }
        ));
        Ok(())
    }

    #[test]
    fn save_copy_preserves_format_and_leaves_original_conflict_untouched() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("copy-source.md");
        let destination = root.path().join("copy-target.md");
        fs::write(&path, utf16le("alpha\r\nbase\r\n"))?;
        let service = test_service();
        let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        let handle = opened.handle();
        replace_local_text(&handle, "alpha\nlocal\n")?;
        mark_disk_conflict(&handle, &path, &utf16le("alpha\r\ndisk\r\n"))?;
        let (host, _port) = test_host(&service);
        let expected = modified_expected(&host, opened.document_id, &path)?;
        let before = controller_state(&handle)?;

        host.save_copy(&expected, &destination)?;
        assert_eq!(fs::read(&destination)?, utf16le("alpha\r\nlocal\r\n"));
        assert_eq!(fs::read(&path)?, utf16le("alpha\r\ndisk\r\n"));
        let after = controller_state(&handle)?;
        assert_eq!(after.0, before.0);
        assert_eq!(after.2, before.2);
        assert_eq!(after.3, before.3);
        assert_eq!(after.4, before.4);

        assert!(matches!(
            host.save_copy(&expected, &path),
            Err(ConflictWriteError::Failed(_))
        ));

        // 原文档再变后冻结绑定过期，不得再写副本。
        replace_local_text(&handle, "local newer\n")?;
        let stale_destination = root.path().join("stale-copy.md");
        assert!(matches!(
            host.save_copy(&expected, &stale_destination),
            Err(ConflictWriteError::Stale)
        ));
        assert!(!stale_destination.exists());
        Ok(())
    }

    #[test]
    fn observe_does_not_treat_normalized_equal_bom_or_line_endings_as_resolved() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("strict.md");
        fs::write(&path, b"alpha\r\nbase\r\n")?;
        let service = test_service();
        let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        let handle = opened.handle();
        replace_local_text(&handle, "alpha\nlocal\n")?;
        let (host, _port) = test_host(&service);

        // 归一文本相同但新增 BOM：仍必须保留冲突，不能误判一致。
        mark_disk_conflict(&handle, &path, b"\xef\xbb\xbfalpha\r\nlocal\r\n")?;
        let observation = host
            .observe(opened.document_id, &path)?
            .ok_or("BOM difference must remain a conflict")?;
        assert_eq!(observation.kind, ConflictKind::Modified);

        // 归一文本相同但行尾改为 LF：仍保留冲突。
        fs::write(&path, b"alpha\nlocal\n")?;
        assert!(
            host.observe(opened.document_id, &path)?.is_some(),
            "line-ending difference must remain a conflict"
        );

        // 只有与本地实际保存字节完全一致才视为一致解除。
        fs::write(&path, b"alpha\r\nlocal\r\n")?;
        assert!(host.observe(opened.document_id, &path)?.is_none());
        Ok(())
    }

    #[test]
    fn save_copy_refuses_existing_destination_without_overwriting_it() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("copy-existing-source.md");
        let destination = root.path().join("existing.md");
        fs::write(&path, b"base\r\n")?;
        fs::write(&destination, b"other document\r\n")?;
        let service = test_service();
        let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        let handle = opened.handle();
        replace_local_text(&handle, "local\n")?;
        mark_disk_conflict(&handle, &path, b"disk\r\n")?;
        let (host, _port) = test_host(&service);
        let expected = modified_expected(&host, opened.document_id, &path)?;
        assert!(matches!(
            host.save_copy(&expected, &destination),
            Err(ConflictWriteError::Failed(_))
        ));
        assert_eq!(fs::read(&destination)?, b"other document\r\n");
        assert_eq!(fs::read(&path)?, b"disk\r\n");
        let (_, _, dirty, conflict, _) = controller_state(&handle)?;
        assert!(dirty);
        assert!(conflict.is_some());
        Ok(())
    }

    #[test]
    fn observe_refresh_cannot_refresh_old_overwrite_or_reload_binding() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("refresh.md");
        fs::write(&path, b"base\n")?;
        let service = test_service();
        let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        let handle = opened.handle();
        replace_local_text(&handle, "local\n")?;
        mark_disk_conflict(&handle, &path, b"disk-aaaa\n")?;
        let (host, _port) = test_host(&service);
        let old_expected = modified_expected(&host, opened.document_id, &path)?;
        let (old_actual, _) =
            decode_frozen_disk_identity(&old_expected.disk_identity.clone().expect("disk"))
                .expect("old frozen identity");

        // 同元数据原地改写后再 observe：新观测必须是新摘要，旧 Expected 仍被拒绝。
        let current = rewrite_preserving_identity(&path, b"disk-bbbb\n")?;
        assert_eq!(current, old_actual, "same metadata preserves raw identity");
        let fresh = host
            .observe(opened.document_id, &path)?
            .ok_or("fresh observation")?;
        assert_ne!(fresh.disk_identity, old_expected.disk_identity);
        assert!(matches!(
            host.overwrite(&old_expected),
            Err(ConflictWriteError::Stale)
        ));
        assert!(matches!(
            host.reload_disk(&old_expected),
            Err(ConflictWriteError::Stale)
        ));
        assert_eq!(fs::read(&path)?, b"disk-bbbb\n");
        let local_identity = controller_state(&handle)?.1;
        assert!(matches!(
            host.save_resolved(&old_expected, &local_identity, "resolved\n"),
            Err(ConflictWriteError::Stale)
        ));
        assert_eq!(fs::read(&path)?, b"disk-bbbb\n");

        // 使用新观测冻结的新 Expected 覆盖成功，证明新确认没有被误判过期。
        let new_expected = modified_expected(&host, opened.document_id, &path)?;
        assert_ne!(new_expected.disk_identity, old_expected.disk_identity);
        host.overwrite(&new_expected)?;
        assert_eq!(fs::read(&path)?, b"local\n");
        let (_, _, dirty, conflict, _) = controller_state(&handle)?;
        assert!(!dirty);
        assert!(conflict.is_none());
        Ok(())
    }

    #[test]
    fn reopened_capture_rejects_old_save_binding_and_accepts_new_one() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("capture-digest.md");
        fs::write(&path, b"base\n")?;
        let service = test_service();
        let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        let handle = opened.handle();
        replace_local_text(&handle, "local\n")?;
        mark_disk_conflict(&handle, &path, b"disk-aaaa\n")?;
        let (host, port) = test_host(&service);
        let request = ConflictDiffRequest::new(opened.document_id, path.clone());
        let old_capture = port.capture(&request)?;
        let old_target = old_capture.target.clone().expect("old target");
        let old_local = old_capture.old.identity.clone().expect("old local");
        let (old_frozen_actual, _) =
            decode_frozen_disk_identity(&old_target.disk_identity).expect("decode old");

        let current = rewrite_preserving_identity(&path, b"disk-bbbb\n")?;
        assert_eq!(current, old_frozen_actual);
        let fresh_observation = host
            .observe(opened.document_id, &path)?
            .ok_or("fresh observation")?;
        assert_ne!(
            fresh_observation.disk_identity.as_ref(),
            Some(&old_target.disk_identity)
        );
        let error = port
            .save_resolved(ConflictSaveRequest {
                target: old_target.clone(),
                local_identity: old_local.clone(),
                resolved_text: "resolved-old\n".to_owned(),
            })
            .expect_err("old capture must be rejected after disk rewrite");
        assert!(matches!(error, ConflictSaveError::Stale { .. }));
        assert_eq!(fs::read(&path)?, b"disk-bbbb\n");

        let new_capture = port.capture(&request)?;
        assert_ne!(new_capture.target, old_capture.target);
        let outcome = port
            .save_resolved(ConflictSaveRequest {
                target: new_capture.target.clone().expect("new target"),
                local_identity: new_capture.old.identity.clone().expect("new local"),
                resolved_text: "resolved-new\n".to_owned(),
            })
            .map_err(|error| format!("new binding should save: {error}"))?;
        assert_eq!(outcome.saved_revision, DocumentRevision(2));
        assert_eq!(fs::read(&path)?, b"resolved-new\n");
        assert!(host.observe(opened.document_id, &path)?.is_none());
        Ok(())
    }

    #[test]
    fn foreign_document_path_binding_is_rejected() -> TestResult {
        let root = tempfile::tempdir()?;
        let first_path = root.path().join("first.md");
        let second_path = root.path().join("second.md");
        fs::write(&first_path, b"first\r\n")?;
        fs::write(&second_path, b"second\r\n")?;
        let service = test_service();
        let first = open_markdown_file(&service, &first_path, LoadingPolicy::default())?;
        let second = open_markdown_file(&service, &second_path, LoadingPolicy::default())?;
        let first_handle = first.handle();
        replace_local_text(&first_handle, "local\n")?;
        mark_disk_conflict(&first_handle, &first_path, b"disk\r\n")?;
        let (host, _port) = test_host(&service);
        let expected = modified_expected(&host, first.document_id, &first_path)?;
        let mut cross_bound = expected.clone();
        cross_bound.path = second_path.clone();
        assert!(matches!(
            host.overwrite(&cross_bound),
            Err(ConflictWriteError::Stale)
        ));
        assert_eq!(fs::read(&second_path)?, b"second\r\n");
        assert_eq!(
            controller_state(&second.handle())?.3,
            None,
            "other document conflict state must stay untouched"
        );
        Ok(())
    }

    #[test]
    fn large_file_inspect_disk_streams_digest_instead_of_skipping() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("large.bin");
        let len = super::MAX_DIFF_BYTES + 1;
        {
            let file = fs::File::create(&path)?;
            file.set_len(len)?;
        }
        let inspected = match super::inspect_disk(&path) {
            Ok(disk) => disk,
            Err(_) => return Err("large disk inspection failed".into()),
        };
        assert!(inspected.decoded_text.is_none());
        assert_eq!(
            inspected.raw_digest,
            gmark_paged_document::file_content_digest(&path)?
        );
        Ok(())
    }

    #[test]
    fn atomic_write_pre_replace_digest_guard_rejects_staging_period_rewrite() -> TestResult {
        use std::io::Write as _;
        let root = tempfile::tempdir()?;
        let path = root.path().join("staging-race.md");
        fs::write(&path, b"alpha\r\n")?;
        let expected_identity = gmark_paged_document::FileSource::open(&path)?.identity()?;
        let expected_digest = gmark_paged_document::file_content_digest(&path)?;
        let cancellation = SearchCancellation::default();
        let result = gmark_paged_document::atomic_write_stream_with_digest(
            &path,
            Some(&expected_identity),
            Some(&expected_digest),
            &cancellation,
            |output, _| {
                // 暂存期间原地改写目标并保留同元数据；替换前摘要检查必须拒绝提交。
                let metadata = fs::metadata(&path)
                    .map_err(|error| PagedDocumentError::InvalidTransaction(error.to_string()))?;
                let modified = metadata
                    .modified()
                    .map_err(|error| PagedDocumentError::InvalidTransaction(error.to_string()))?;
                let mut file = fs::OpenOptions::new()
                    .write(true)
                    .open(&path)
                    .map_err(|error| PagedDocumentError::InvalidTransaction(error.to_string()))?;
                file.set_len(0)
                    .and_then(|_| file.write_all(b"EVIL\r\n"))
                    .and_then(|_| file.sync_all())
                    .and_then(|_| file.set_modified(modified))
                    .map_err(|error| PagedDocumentError::InvalidTransaction(error.to_string()))?;
                output
                    .write_all(b"replacement\r\n")
                    .map_err(|error| PagedDocumentError::InvalidTransaction(error.to_string()))
            },
        );
        assert!(matches!(result, Err(PagedDocumentError::SourceChanged)));
        assert_eq!(fs::read(&path)?, b"EVIL\r\n");
        Ok(())
    }

    #[test]
    fn write_snapshot_baseline_digest_guard_rejects_same_metadata_rewrite() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("snapshot-guard.md");
        fs::write(&path, b"alpha\r\n")?;
        let service = test_service();
        let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        let handle = opened.handle();
        let snapshot = handle.lock()?.session().save_snapshot();
        assert!(snapshot.baseline_digest.is_some());

        let current = rewrite_preserving_identity(&path, b"ALPHA\r\n")?;
        let frozen =
            FileIdentity::from(&gmark_paged_document::FileSource::open(&path)?.identity()?);
        assert_eq!(current, frozen);
        let error = snapshot
            .save_atomic_cancellable(&path, &SearchCancellation::default())
            .expect_err("atomic writer must reject frozen digest mismatch");
        assert!(matches!(error, PagedDocumentError::SourceChanged));
        assert_eq!(fs::read(&path)?, b"ALPHA\r\n");
        Ok(())
    }

    #[test]
    fn shared_document_two_windows_converge_after_resolution() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("shared-window.md");
        fs::write(&path, b"base\n")?;
        let service = test_service();
        let first = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        let second = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        assert_eq!(first.document_id, second.document_id);
        let first_handle = first.handle();
        let second_handle = second.handle();
        replace_local_text(&first_handle, "local\n")?;
        mark_disk_conflict(&first_handle, &path, b"disk\n")?;
        let (_host, port) = test_host(&service);
        let request = ConflictDiffRequest::new(first.document_id, path.clone());
        let capture = port.capture(&request)?;
        port.save_resolved(ConflictSaveRequest {
            target: capture.target.clone().expect("target"),
            local_identity: capture.old.identity.clone().expect("local identity"),
            resolved_text: "resolved\n".to_owned(),
        })
        .map_err(|error| format!("shared save failed: {error}"))?;
        for handle in [&first_handle, &second_handle] {
            let (_, _, dirty, conflict, text) = controller_state(handle)?;
            assert!(!dirty);
            assert!(conflict.is_none());
            assert_eq!(text, "resolved\n");
        }
        Ok(())
    }

    #[test]
    fn save_resolved_clears_source_recovery_journal_before_return() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("recovery.md");
        fs::write(&path, b"base\r\n")?;
        let service = test_service();
        let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        let handle = opened.handle();
        let recovery = Arc::new(gmark_plugin_source::SharedRecoveryState::new());
        let _ = handle
            .install_shared_extension(Arc::clone(&recovery))
            .map_err(|error| error.to_string())?;
        let initial = handle.lock()?.session().save_snapshot();
        recovery
            .ensure_started(root.path(), Some(&path), &initial)
            .map_err(|error| error.to_string())?;
        replace_local_text(&handle, "local\n")?;
        let dirty_snapshot = handle.lock()?.session().save_snapshot();
        let record = RecoveryRecord {
            action: RecoveryAction::Transaction(Transaction::new(
                DocumentRevision(1),
                vec![SourceEdit::new(0..0, "local")],
            )),
            selection: Some(Default::default()),
            view_id: DocumentViewId::source(),
        };
        recovery
            .enqueue(gmark_plugin_source::RecoveryJob::Record {
                revision: DocumentRevision(1),
                snapshot: dirty_snapshot,
                record,
            })
            .map_err(|error| error.to_string())?;
        recovery
            .flush_and_confirm(Duration::from_secs(2))
            .map_err(|error| error.to_string())?;
        assert!(recovery.has_active_journal());
        let before = recovery.checkpoint_count();
        mark_disk_conflict(&handle, &path, b"disk\r\n")?;
        let (_host, port) = test_host(&service);
        let request = ConflictDiffRequest::new(opened.document_id, path.clone());
        let capture = port.capture(&request)?;
        port.save_resolved(ConflictSaveRequest {
            target: capture.target.clone().expect("target"),
            local_identity: capture.old.identity.clone().expect("local identity"),
            resolved_text: "resolved\n".to_owned(),
        })
        .map_err(|error| format!("save should succeed: {error}"))?;
        assert!(
            recovery.checkpoint_count() > before,
            "successful resolution must sync checkpoint recovery before returning"
        );
        assert!(recovery.last_error().is_none());
        let _ = recovery.shutdown_and_join();
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn unreadable_disk_is_not_misclassified_as_deleted_or_recreated() -> TestResult {
        use std::os::windows::fs::OpenOptionsExt as _;
        let root = tempfile::tempdir()?;
        let path = root.path().join("locked.md");
        fs::write(&path, b"base\r\n")?;
        let service = test_service();
        let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        let handle = opened.handle();
        replace_local_text(&handle, "local\n")?;
        mark_disk_conflict(&handle, &path, b"disk\r\n")?;
        let (host, _port) = test_host(&service);
        let expected = modified_expected(&host, opened.document_id, &path)?;

        let locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)?;
        assert!(
            host.observe(opened.document_id, &path).is_err(),
            "sharing violation must be reported as unreadable, not deleted"
        );
        assert!(matches!(
            host.overwrite(&expected),
            Err(ConflictWriteError::Failed(_))
        ));
        drop(locked);
        assert_eq!(fs::read(&path)?, b"disk\r\n");
        let (_, _, dirty, conflict, _) = controller_state(&handle)?;
        assert!(dirty);
        assert!(conflict.is_some());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn retargeted_junction_cannot_redirect_old_binding_to_other_file() -> TestResult {
        let root = tempfile::tempdir()?;
        let live = root.path().join("live");
        let other = root.path().join("other");
        fs::create_dir_all(&live)?;
        fs::create_dir_all(&other)?;
        let path = live.join("note.md");
        fs::write(&path, b"alpha\r\n")?;
        let other_file = other.join("note.md");
        fs::write(&other_file, b"beta\r\n")?;
        let service = test_service();
        let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        let handle = opened.handle();
        replace_local_text(&handle, "local\n")?;
        mark_disk_conflict(&handle, &path, b"disk\r\n")?;
        let (host, port) = test_host(&service);
        let expected = modified_expected(&host, opened.document_id, &path)?;

        let moved = root.path().join("live-moved");
        fs::rename(&live, &moved)?;
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&live)
            .arg(&other)
            .status()?;
        if !status.success() {
            return Ok(());
        }
        assert!(
            host.observe(opened.document_id, &path).is_err(),
            "junction retarget must not be cached as the document disk identity"
        );
        assert!(matches!(
            host.overwrite(&expected),
            Err(ConflictWriteError::Stale | ConflictWriteError::Failed(_))
        ));
        assert!(
            port.capture(&ConflictDiffRequest::new(opened.document_id, path.clone()))
                .is_err(),
            "capture must not bind another file behind a retargeted junction"
        );
        assert_eq!(fs::read(&other_file)?, b"beta\r\n");
        Ok(())
    }

    #[test]
    fn late_recovery_cleanup_after_new_edit_skips_and_keeps_new_record() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("late-cleanup.md");
        fs::write(&path, b"base\r\n")?;
        let service = test_service();
        let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        let handle = opened.handle();
        let recovery = Arc::new(gmark_plugin_source::SharedRecoveryState::new());
        let _ = handle
            .install_shared_extension(Arc::clone(&recovery))
            .map_err(|error| error.to_string())?;
        let initial = handle.lock()?.session().save_snapshot();
        recovery
            .ensure_started(root.path(), Some(&path), &initial)
            .map_err(|error| error.to_string())?;
        replace_local_text(&handle, "local\n")?;
        let dirty_snapshot = handle.lock()?.session().save_snapshot();
        recovery
            .enqueue(gmark_plugin_source::RecoveryJob::Record {
                revision: DocumentRevision(1),
                snapshot: dirty_snapshot,
                record: RecoveryRecord {
                    action: RecoveryAction::Undo,
                    selection: Some(Default::default()),
                    view_id: DocumentViewId::source(),
                },
            })
            .map_err(|error| error.to_string())?;
        recovery
            .flush_and_confirm(Duration::from_secs(2))
            .map_err(|error| error.to_string())?;
        mark_disk_conflict(&handle, &path, b"disk\r\n")?;
        let (host, port) = test_host(&service);
        let request = ConflictDiffRequest::new(opened.document_id, path.clone());
        let capture = port.capture(&request)?;
        let saved_revision = port
            .save_resolved(ConflictSaveRequest {
                target: capture.target.clone().expect("target"),
                local_identity: capture.old.identity.clone().expect("local"),
                resolved_text: "resolved\n".to_owned(),
            })
            .map_err(|error| format!("save should succeed: {error}"))?
            .saved_revision;

        // 同文档新编辑推进到下一修订后，迟到的旧保存清理必须跳过而不是建立新屏障。
        replace_local_text(&handle, "newer\n")?;
        let checkpoints_before = recovery.checkpoint_count();
        host.clear_recovery_after_commit(&handle, &path, saved_revision);
        assert_eq!(
            recovery.checkpoint_count(),
            checkpoints_before,
            "late cleanup must skip when a newer local revision exists"
        );
        let newer_snapshot = handle.lock()?.session().save_snapshot();
        recovery
            .enqueue(gmark_plugin_source::RecoveryJob::Record {
                revision: newer_snapshot.revision,
                snapshot: newer_snapshot,
                record: RecoveryRecord {
                    action: RecoveryAction::Undo,
                    selection: Some(Default::default()),
                    view_id: DocumentViewId::source(),
                },
            })
            .map_err(|error| error.to_string())?;
        recovery
            .flush_and_confirm(Duration::from_secs(2))
            .map_err(|error| error.to_string())?;
        let journal_path = recovery
            .journal_path()
            .ok_or("new revision recovery journal should exist")?;
        let replayed = gmark_document_runtime::replay_resident_recovery_journal(&journal_path)
            .map_err(|error| error.to_string())?;
        assert_eq!(replayed.source, "newer\n");
        let _ = recovery.shutdown_and_join();
        Ok(())
    }

    #[test]
    fn saved_event_reports_actual_revision_and_identity() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("events.md");
        fs::write(&path, b"base\n")?;
        let service = test_service();
        let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
        let handle = opened.handle();
        replace_local_text(&handle, "local\n")?;
        mark_disk_conflict(&handle, &path, b"disk\n")?;
        let (_, mut events) = handle.subscribe_with_snapshot()?;
        let (_, port) = test_host(&service);
        let request = ConflictDiffRequest::new(opened.document_id, path.clone());
        let capture = port.capture(&request)?;
        port.save_resolved(ConflictSaveRequest {
            target: capture.target.clone().expect("target"),
            local_identity: capture.old.identity.clone().expect("old identity"),
            resolved_text: "resolved\n".to_owned(),
        })
        .map_err(|error| format!("save should succeed: {error}"))?;
        let drained = events.poll()?;
        assert!(drained.iter().any(|event| matches!(
            event,
            DocumentEvent::Saved { revision, dirty, .. }
                if *revision == DocumentRevision(2) && !dirty
        )));
        {
            let controller = handle.lock()?;
            assert!(controller.save_in_flight_revision().is_none());
            assert!(controller.save_pending_revision().is_none());
        }
        Ok(())
    }
}
