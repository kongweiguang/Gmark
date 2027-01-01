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
use gmark_workbench::document_diff::{DiffCapture, DiffScenario};
use sha2::{Digest, Sha256};

mod capture;
mod raw_source_map;

pub(super) use capture::DiffHostState;
use capture::{MAX_DIFF_BYTES, capture_external_conflict_snapshot};
use raw_source_map::PagedRawSourceMap;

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

/// 冲突宿主实现：与根服务共享同一进程注册表/控制器，并缓存最近磁盘摘要。
pub(super) struct RootConflictHost {
    service: AppDocumentService,
    diff_state: Arc<DiffHostState>,
    bindings: Mutex<HashMap<DocumentId, DiskBinding>>,
    routes: Mutex<HashMap<DocumentId, DocumentRegistryKey>>,
}

impl RootConflictHost {
    /// 由共享文档服务与差异状态构造安全端口；不复制注册表或持有 GPUI 状态。
    pub(super) fn new(service: AppDocumentService, diff_state: Arc<DiffHostState>) -> Self {
        Self {
            service,
            diff_state,
            bindings: Mutex::new(HashMap::new()),
            routes: Mutex::new(HashMap::new()),
        }
    }

    /// 清除文档关联的恢复种子与差异路由。
    pub(super) fn forget_document(&self, document_id: DocumentId) {
        if let Err(error) = self.diff_state.forget(document_id) {
            eprintln!("failed to clear diff recovery state: {error}");
        }
    }

    /// 按冻结请求捕获一次外部冲突差异；把实际磁盘原始摘要写入冻结的磁盘身份。
    pub(super) fn capture_for_request(
        &self,
        document_id: DocumentId,
        path: &Path,
    ) -> Result<DiffCapture, String> {
        let normalized = normalize_operation_path(path)?;
        let mut capture = capture_external_conflict_snapshot(
            &self.service,
            &self.diff_state,
            document_id,
            &normalized,
        )?;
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
}

#[cfg(test)]
#[path = "../../../tests/unit/conflict_host.rs"]
mod tests;
mod write;

mod port;
use port::*;
