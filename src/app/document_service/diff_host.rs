// @author kongweiguang

//! 根包文档服务对 `gmark-workbench` 差异桥接的实现：读取共享快照/磁盘快照、观察目标身份、
//! 应用单事务合并并执行真正绑定目标身份的原子覆盖写入。
//!
//! 仅负责宿主侧快照与身份事实，不保存第二份权威正文；所有读取受差异输入预算限制，非 UTF-8
//! 磁盘文本复用既有解码器；超预算输入只生成有界只读摘要。写入通过 Controller 保存快照在
//! 暂存前与替换前双重校验预期磁盘身份，无法证明目标未变时拒绝覆盖。

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gmark_document_core::{
    DocumentBackendKind, DocumentRevision, DocumentSnapshot, SourceEdit, SourceSelection,
    Transaction,
};
use gmark_document_runtime::{
    ControllerError, DocumentCommand as RuntimeDocumentCommand, DocumentHandle, DocumentId,
    DocumentLease, DocumentRegistryKey, DocumentViewInstanceId, FileIdentity, SaveFailureCode,
};
use gmark_workbench::document_diff::{
    BoundWriteError, DEFAULT_DIFF_BUDGET, DiffCapture, DiffScenario, DiffSnapshot,
    DocumentDiffHost, MergeTarget, OversizeSummary, TargetObservation, normalize_diff_text,
};

/// 差异输入单侧最大字节数；超过后仅生成有界只读摘要，不把整份文本读入内存。
pub(super) const MAX_DIFF_BYTES: u64 = DEFAULT_DIFF_BUDGET.max_input_bytes_per_side as u64;
/// 超限摘要流式统计时的读取块大小，保证内存占用恒定。
const SUMMARY_CHUNK_BYTES: u64 = 256 * 1024;
/// 超限摘要截取文件首部样本的最大字节数。
const EXCERPT_SAMPLE_BYTES: usize = 512;
/// 超限摘要展示文本的最大字节数（按字符边界截断）。
const EXCERPT_MAX_BYTES: usize = 160;

/// 恢复打开时记录的原文件对比种子；只保存待比较的原文件路径。
#[derive(Clone)]
struct RecoverySeed {
    file_path: PathBuf,
}

/// 宿主差异状态：恢复种子与已捕获文档的注册表路由（恢复文档使用 Untitled key）。
#[derive(Default)]
pub(super) struct DiffHostState {
    recovery_seeds: Mutex<HashMap<DocumentId, RecoverySeed>>,
    routes: Mutex<HashMap<DocumentId, DocumentRegistryKey>>,
}

impl DiffHostState {
    /// 记录恢复文档对应的原文件路径，供挂载后按需读取原文件进行对比。
    pub(super) fn record_recovery(
        &self,
        document_id: DocumentId,
        file_path: PathBuf,
    ) -> Result<(), String> {
        if file_path.as_os_str().is_empty() {
            return Ok(());
        }
        self.recovery_seeds
            .lock()
            .map_err(|_| "diff recovery state lock poisoned".to_owned())?
            .insert(document_id, RecoverySeed { file_path });
        Ok(())
    }

    /// 返回是否存在待处理的恢复对比种子；不存在时普通打开不启动后台差异探测。
    fn has_recovery_seed(&self, document_id: DocumentId) -> bool {
        self.recovery_seeds
            .lock()
            .map(|seeds| seeds.contains_key(&document_id))
            .unwrap_or(false)
    }

    /// 取出恢复种子副本（不清除，允许目标变化后刷新时重新读取原文件）。
    fn recovery_seed(&self, document_id: DocumentId) -> Option<RecoverySeed> {
        self.recovery_seeds
            .lock()
            .ok()
            .and_then(|seeds| seeds.get(&document_id).cloned())
    }

    /// 记住共享文档当前路由 key，供确认与落盘前按 DocumentId 复核。
    fn record_route(
        &self,
        document_id: DocumentId,
        key: DocumentRegistryKey,
    ) -> Result<(), String> {
        self.routes
            .lock()
            .map_err(|_| "diff route state lock poisoned".to_owned())?
            .insert(document_id, key);
        Ok(())
    }

    /// 查询已记录的共享文档路由。
    fn route(&self, document_id: DocumentId) -> Option<DocumentRegistryKey> {
        self.routes
            .lock()
            .ok()
            .and_then(|routes| routes.get(&document_id).cloned())
    }

    /// 文档保存、丢弃或关闭后同时删除恢复种子与路由，避免同一文档重新挂载时重复探测。
    fn forget(&self, document_id: DocumentId) -> Result<(), String> {
        self.recovery_seeds
            .lock()
            .map_err(|_| "diff recovery state lock poisoned".to_owned())?
            .remove(&document_id);
        self.routes
            .lock()
            .map_err(|_| "diff route state lock poisoned".to_owned())?
            .remove(&document_id);
        Ok(())
    }
}

/// 持有共享句柄与租约的短期查询对象，方法返回后自动释放租约。
struct LeasedDocument {
    handle: DocumentHandle,
    _lease: DocumentLease,
}

/// 超限侧的有界摘要事实：只保留字节数、行数计数与首个截断摘录。
#[derive(Clone)]
struct SideSummary {
    bytes: u64,
    lines: u64,
    excerpt: String,
    truncated: bool,
}

/// 本地共享快照读取结果；超限时 snapshot 正文为空但保留修订与身份。
struct LocalRead {
    revision: DocumentRevision,
    identity: FileIdentity,
    snapshot: DiffSnapshot,
    oversize: Option<SideSummary>,
}

/// 磁盘快照读取结果；非 UTF-8 复用既有解码器，超限时仅保留有界摘要。
struct DiskRead {
    identity: FileIdentity,
    snapshot: DiffSnapshot,
    oversize: Option<SideSummary>,
}

/// 根包差异桥接实现；通过 `gmark_application::DocumentService` 共享单一注册表与 Controller。
pub(super) struct RootDocumentDiffHost {
    service: gmark_application::DocumentService,
    state: Arc<DiffHostState>,
}

impl RootDocumentDiffHost {
    /// 以共享文档服务与恢复/路由状态构造桥接，二者均由根 `DocumentService` 全局共享。
    pub(super) fn new(
        service: gmark_application::DocumentService,
        state: Arc<DiffHostState>,
    ) -> Self {
        Self { service, state }
    }

    /// 按注册表 key 取得现有文档的短期租约；文档未打开时返回明确错误且不创建新文档。
    #[allow(clippy::result_large_err)]
    fn lease_existing(&self, key: DocumentRegistryKey) -> Result<LeasedDocument, String> {
        let registry = self.service.registry_arc();
        let (handle, lease, _) = registry
            .open_or_insert_leased(key, || {
                Err(ControllerError::OpenFailed(
                    "document is not open in shared registry".to_owned(),
                ))
            })
            .map_err(|error| error.to_string())?;
        Ok(LeasedDocument {
            handle,
            _lease: lease,
        })
    }

    /// 读取共享文档快照；超过输入预算时流式统计摘要，不读取整份正文。
    fn read_local_for_diff(
        &self,
        handle: &DocumentHandle,
        document_id: DocumentId,
    ) -> Result<LocalRead, String> {
        let controller = handle.lock().map_err(|error| error.to_string())?;
        if controller.document_id() != document_id {
            return Err("shared document identity changed".to_owned());
        }
        let session = controller.session();
        let revision = DocumentRevision(session.revision());
        let identity = session.file_identity.clone();
        let snapshot = session.snapshot();
        drop(controller);
        let len = snapshot.len();
        if len > MAX_DIFF_BYTES {
            let side = Self::summarize_snapshot(&snapshot, len)?;
            let empty = DiffSnapshot::shared(document_id, revision, identity.clone(), "");
            return Ok(LocalRead {
                revision,
                identity,
                snapshot: empty,
                oversize: Some(side),
            });
        }
        let bytes = if len == 0 {
            Vec::new()
        } else {
            snapshot
                .read_range(0..len)
                .map_err(|error| error.to_string())?
        };
        let text = String::from_utf8(bytes)
            .map_err(|_| "document snapshot is not valid UTF-8".to_owned())?;
        // Resident 快照以 LF 维护；Paged 快照保留原始行尾，仅在比较键上归一，
        // 合并时再于 apply_merge_transaction 局部映射回 Paged 原始字节范围。
        let normalized = normalize_diff_text(&text).into_owned();
        let full =
            DiffSnapshot::shared(document_id, revision, identity.clone(), normalized.as_str());
        Ok(LocalRead {
            revision,
            identity,
            snapshot: full,
            oversize: None,
        })
    }

    /// 读取磁盘文本；使用既有编码探测器解码非 UTF-8，超限时流式生成有界摘要。
    fn read_disk_for_diff(path: &Path) -> Result<DiskRead, String> {
        let source =
            gmark_paged_document::FileSource::open(path).map_err(|error| error.to_string())?;
        let before = source.identity().map_err(|error| error.to_string())?;
        let identity = FileIdentity::from(&before);
        if before.len > MAX_DIFF_BYTES {
            let side = Self::summarize_source(&source, before.len)?;
            let after = source.identity().map_err(|error| error.to_string())?;
            if before != after {
                return Err("disk file changed while reading diff summary".to_owned());
            }
            let snapshot = DiffSnapshot::plain("").with_identity(identity.clone());
            return Ok(DiskRead {
                identity,
                snapshot,
                oversize: Some(side),
            });
        }
        let bytes = if before.len == 0 {
            Vec::new()
        } else {
            source
                .read_range(0, before.len)
                .map_err(|error| error.to_string())?
        };
        let after = source.identity().map_err(|error| error.to_string())?;
        if before != after {
            return Err("disk file changed while reading diff snapshot".to_owned());
        }
        let text = decode_disk_text(&bytes)?;
        // 磁盘解码保留原始 BOM/CRLF 供编码/格式还原；差异比较键统一为规范 LF，
        // Paged 手动合并时仅把变化范围映射回原始字节，未变区不动。
        let normalized = normalize_diff_text(&text).into_owned();
        let snapshot = DiffSnapshot::plain(normalized.as_str()).with_identity(identity.clone());
        Ok(DiskRead {
            identity,
            snapshot,
            oversize: None,
        })
    }

    /// 流式统计不可变快照的行数与首段摘录，内存只与固定块大小相关。
    fn summarize_snapshot(
        snapshot: &Arc<dyn DocumentSnapshot>,
        len: u64,
    ) -> Result<SideSummary, String> {
        let mut state = LineStreamState::default();
        let mut sample = Vec::new();
        let mut offset = 0u64;
        while offset < len {
            let end = offset.saturating_add(SUMMARY_CHUNK_BYTES).min(len);
            let chunk = snapshot
                .read_range(offset..end)
                .map_err(|error| error.to_string())?;
            if sample.len() < EXCERPT_SAMPLE_BYTES {
                let remaining = EXCERPT_SAMPLE_BYTES - sample.len();
                sample.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
            }
            state.push(&chunk);
            offset = end;
        }
        let lines = state.finish();
        let (excerpt, truncated) = bounded_excerpt(&sample, len);
        Ok(SideSummary {
            bytes: len,
            lines,
            excerpt,
            truncated,
        })
    }

    /// 流式统计磁盘文件块的行数与首段摘录，避免超限文件进入整文缓冲。
    fn summarize_source(
        source: &gmark_paged_document::FileSource,
        len: u64,
    ) -> Result<SideSummary, String> {
        let mut state = LineStreamState::default();
        let mut sample = Vec::new();
        let mut offset = 0u64;
        while offset < len {
            let end = offset.saturating_add(SUMMARY_CHUNK_BYTES).min(len);
            let chunk = source
                .read_range(offset, end)
                .map_err(|error| error.to_string())?;
            if sample.len() < EXCERPT_SAMPLE_BYTES {
                let remaining = EXCERPT_SAMPLE_BYTES - sample.len();
                sample.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
            }
            state.push(&chunk);
            offset = end;
        }
        let lines = state.finish();
        let (excerpt, truncated) = bounded_excerpt(&sample, len);
        Ok(SideSummary {
            bytes: len,
            lines,
            excerpt,
            truncated,
        })
    }

    /// 将本地与磁盘读取结果组合为共享目标捕获；任一侧超限时只提供只读摘要。
    fn build_shared_capture(
        scenario: DiffScenario,
        document_id: DocumentId,
        normalized_path: PathBuf,
        local: LocalRead,
        disk: DiskRead,
    ) -> Result<DiffCapture, String> {
        let oversize = Self::combine_oversize(&local, &disk);
        let base_revision = local.revision;
        let disk_identity = disk.identity.clone();
        let target = MergeTarget {
            document_id,
            target_path: normalized_path.clone(),
            base_revision,
            disk_identity,
        };
        let old_snapshot = if oversize.is_some() {
            DiffSnapshot::shared(document_id, local.revision, local.identity, "")
        } else {
            local.snapshot
        };
        let new_snapshot = if oversize.is_some() {
            DiffSnapshot::plain("").with_identity(disk.identity)
        } else {
            disk.snapshot
        };
        Ok(DiffCapture {
            scenario,
            document_id: Some(document_id),
            target_path: Some(normalized_path),
            old: old_snapshot,
            new: new_snapshot,
            target: Some(target),
            oversize,
        })
    }

    /// 合并两侧超限/正常侧事实为有界摘录；仅任一侧超预算时触发。
    fn combine_oversize(local: &LocalRead, disk: &DiskRead) -> Option<OversizeSummary> {
        if local.oversize.is_none() && disk.oversize.is_none() {
            return None;
        }
        let old = local
            .oversize
            .clone()
            .unwrap_or_else(|| summary_from_text(local.snapshot.text.as_ref()));
        let new = disk
            .oversize
            .clone()
            .unwrap_or_else(|| summary_from_text(disk.snapshot.text.as_ref()));
        Some(OversizeSummary {
            old_bytes: old.bytes,
            new_bytes: new.bytes,
            old_lines: old.lines,
            new_lines: new.lines,
            old_excerpt: old.excerpt,
            new_excerpt: new.excerpt,
            old_truncated: old.truncated,
            new_truncated: new.truncated,
        })
    }

    /// 对共享文档与其磁盘外部版本构造同一时刻绑定的差异捕获上下文。
    fn capture_shared(
        &self,
        scenario: DiffScenario,
        document_id: DocumentId,
        path: &Path,
        key: DocumentRegistryKey,
    ) -> Result<DiffCapture, String> {
        let leased = self.lease_existing(key.clone())?;
        self.state.record_route(document_id, key)?;
        let local = self.read_local_for_diff(&leased.handle, document_id)?;
        let normalized_path = normalize_path(path).unwrap_or_else(|_| path.to_path_buf());
        let disk = Self::read_disk_for_diff(&normalized_path)?;
        Self::build_shared_capture(scenario, document_id, normalized_path, local, disk)
    }

    /// 读取恢复文档当前共享快照与原始磁盘文件；原文件缺失时返回 None 供工作台静默跳过。
    fn capture_recovery(&self, document_id: DocumentId) -> Result<Option<DiffCapture>, String> {
        let Some(seed) = self.state.recovery_seed(document_id) else {
            return Ok(None);
        };
        let key = DocumentRegistryKey::Untitled(document_id);
        let leased = self.lease_existing(key.clone())?;
        self.state.record_route(document_id, key)?;
        let local = self.read_local_for_diff(&leased.handle, document_id)?;
        let normalized_path =
            normalize_path(&seed.file_path).unwrap_or_else(|_| seed.file_path.clone());
        let disk = match Self::read_disk_for_diff(&normalized_path) {
            Ok(disk) => disk,
            Err(_) => return Ok(None),
        };
        Self::build_shared_capture(
            DiffScenario::RecoveryComparison,
            document_id,
            normalized_path,
            local,
            disk,
        )
        .map(Some)
    }

    /// 取得文档路由：优先使用捕获时记录的路由，缺失时按规范化文件路径构造 key。
    fn route_for(
        &self,
        document_id: DocumentId,
        path: &Path,
    ) -> Result<DocumentRegistryKey, String> {
        if let Some(route) = self.state.route(document_id) {
            return Ok(route);
        }
        let normalized = normalize_path(path)?;
        let placeholder = FileIdentity {
            canonical_path: normalized,
            len: 0,
            modified_nanos: None,
            platform_id: None,
        };
        Ok(DocumentRegistryKey::for_file(&placeholder))
    }
}

impl DocumentDiffHost for RootDocumentDiffHost {
    /// 捕获当前共享文档与磁盘冲突版本；使用同一规范化路径与同一读取时刻身份。
    fn capture_external_conflict(
        &self,
        document_id: DocumentId,
        path: &Path,
    ) -> Result<DiffCapture, String> {
        let normalized = normalize_path(path)?;
        let placeholder = FileIdentity {
            canonical_path: normalized.clone(),
            len: 0,
            modified_nanos: None,
            platform_id: None,
        };
        let key = DocumentRegistryKey::for_file(&placeholder);
        self.capture_shared(
            DiffScenario::ExternalConflict,
            document_id,
            &normalized,
            key,
        )
    }

    /// 恢复内容与原文件对比：仅在恢复文档有效且原文件可读时生成捕获。
    fn capture_recovery_conflict(
        &self,
        document_id: DocumentId,
    ) -> Result<Option<DiffCapture>, String> {
        self.capture_recovery(document_id)
    }

    /// 读取两个普通文件并返回无共享目标绑定的对比捕获。
    fn capture_files(&self, left: &Path, right: &Path) -> Result<DiffCapture, String> {
        let left = Self::read_disk_for_diff(left)?;
        let right = Self::read_disk_for_diff(right)?;
        let oversize = if left.oversize.is_some() || right.oversize.is_some() {
            let old = left
                .oversize
                .clone()
                .unwrap_or_else(|| summary_from_text(left.snapshot.text.as_ref()));
            let new = right
                .oversize
                .clone()
                .unwrap_or_else(|| summary_from_text(right.snapshot.text.as_ref()));
            Some(OversizeSummary {
                old_bytes: old.bytes,
                new_bytes: new.bytes,
                old_lines: old.lines,
                new_lines: new.lines,
                old_excerpt: old.excerpt,
                new_excerpt: new.excerpt,
                old_truncated: old.truncated,
                new_truncated: new.truncated,
            })
        } else {
            None
        };
        let old_snapshot = if oversize.is_some() {
            DiffSnapshot::plain("").with_identity(left.identity)
        } else {
            left.snapshot
        };
        let new_snapshot = if oversize.is_some() {
            DiffSnapshot::plain("").with_identity(right.identity)
        } else {
            right.snapshot
        };
        Ok(DiffCapture {
            scenario: DiffScenario::FileComparison,
            document_id: None,
            target_path: None,
            old: old_snapshot,
            new: new_snapshot,
            target: None,
            oversize,
        })
    }

    /// 仅当宿主确实记录了恢复种子时才允许工作台启动恢复对比探测。
    fn has_recovery_seed(&self, document_id: DocumentId) -> bool {
        self.state.has_recovery_seed(document_id)
    }

    /// 清除已保存/丢弃/关闭文档的差异种子与路由，防止同一 `DocumentId` 重复恢复弹窗。
    fn forget_document(&self, document_id: DocumentId) {
        if let Err(error) = self.state.forget(document_id) {
            eprintln!("failed to clear diff recovery state: {error}");
        }
    }

    /// 重新观察共享文档修订、规范化路径与当前磁盘身份，供确认/落盘双检使用。
    fn observe_target(
        &self,
        document_id: DocumentId,
        path: &Path,
    ) -> Result<TargetObservation, String> {
        let route = self.route_for(document_id, path)?;
        let leased = self.lease_existing(route)?;
        let controller = leased.handle.lock().map_err(|error| error.to_string())?;
        if controller.document_id() != document_id {
            return Err("shared document identity changed".to_owned());
        }
        let revision = DocumentRevision(controller.session().revision());
        drop(controller);
        let target_path = normalize_path(path).unwrap_or_else(|_| path.to_path_buf());
        let disk_identity = gmark_paged_document::FileSource::open(&target_path)
            .ok()
            .and_then(|source| source.identity().ok())
            .map(|identity| FileIdentity::from(&identity));
        Ok(TargetObservation {
            document_id,
            target_path,
            local_revision: revision,
            disk_identity,
        })
    }

    /// 通过共享 Controller 的单事务命令应用合并，保留历史、事件与所有视图选区重映射。
    fn apply_merge_transaction(
        &self,
        document_id: DocumentId,
        transaction: &Transaction,
    ) -> Result<DocumentRevision, String> {
        if transaction.edits.is_empty() {
            return Err("empty merge transaction is not applicable".to_owned());
        }
        let route = self
            .state
            .route(document_id)
            .ok_or_else(|| "no captured route for document".to_owned())?;
        let leased = self.lease_existing(route)?;
        let mut controller = leased.handle.lock().map_err(|error| error.to_string())?;
        if controller.document_id() != document_id {
            return Err("shared document identity changed".to_owned());
        }
        let applied_transaction = {
            let session = controller.session();
            if session.store.kind() == DocumentBackendKind::Paged {
                if DocumentRevision(session.revision()) != transaction.base_revision {
                    return Err("merge transaction base revision is stale".to_owned());
                }
                let snapshot = session.snapshot();
                let len = snapshot.len();
                if len > MAX_DIFF_BYTES {
                    return Err("paged document exceeds diff input budget".to_owned());
                }
                let bytes = if len == 0 {
                    Vec::new()
                } else {
                    snapshot
                        .read_range(0..len)
                        .map_err(|error| error.to_string())?
                };
                let raw = String::from_utf8(bytes)
                    .map_err(|_| "paged document snapshot is not valid UTF-8".to_owned())?;
                let mapping = PagedRawSourceMap::new(&raw);
                mapping.map_transaction(transaction)?
            } else {
                transaction.clone()
            }
        };
        let view_id = DocumentViewInstanceId::new();
        let transaction_id = controller.next_transaction_id();
        let selection_before = SourceSelection::default();
        let selection_after = SourceSelection::default();
        controller
            .dispatch(RuntimeDocumentCommand::ApplyTransaction {
                view_id,
                transaction_id,
                transaction: applied_transaction,
                selection_before,
                selection_after,
            })
            .map_err(|error| error.to_string())?;
        let revision = DocumentRevision(controller.session().revision());
        controller.close_view(view_id);
        Ok(revision)
    }

    /// 原子覆盖写入：校验目标路径/修订/磁盘身份，并由快照保存在暂存与替换前双重绑定身份。
    fn write_bound_overwrite(
        &self,
        document_id: DocumentId,
        path: &Path,
        expected_revision: DocumentRevision,
        expected_disk_identity: &FileIdentity,
    ) -> Result<(), BoundWriteError> {
        let route = self.state.route(document_id).ok_or_else(|| {
            BoundWriteError::Rejected("no captured route for document".to_owned())
        })?;
        let leased = self
            .lease_existing(route)
            .map_err(BoundWriteError::Rejected)?;
        let normalized_target = normalize_path(path).map_err(BoundWriteError::Rejected)?;
        let expected_path = normalize_path(&expected_disk_identity.canonical_path)
            .map_err(BoundWriteError::Rejected)?;
        if normalized_target != expected_path {
            return Err(BoundWriteError::Rejected(
                "target path does not match bound disk identity".to_owned(),
            ));
        }
        {
            let controller = leased
                .handle
                .lock()
                .map_err(|error| BoundWriteError::Rejected(error.to_string()))?;
            if controller.document_id() != document_id {
                return Err(BoundWriteError::SourceChanged);
            }
            if DocumentRevision(controller.session().revision()) != expected_revision {
                return Err(BoundWriteError::SourceChanged);
            }
            let local_path = controller.session().file_identity.canonical_path.clone();
            if !local_path.as_os_str().is_empty() {
                let normalized_local =
                    normalize_path(&local_path).map_err(BoundWriteError::Rejected)?;
                if normalized_local != normalized_target {
                    return Err(BoundWriteError::SourceChanged);
                }
            }
        }
        let mut snapshot = leased
            .handle
            .request_save_snapshot()
            .map_err(|error| BoundWriteError::Rejected(error.to_string()))?
            .ok_or_else(|| {
                BoundWriteError::Rejected("a save operation is already in flight".to_owned())
            })?;
        if snapshot.revision != expected_revision {
            let _ = leased
                .handle
                .fail_save(snapshot.revision, SaveFailureCode::Conflict);
            return Err(BoundWriteError::SourceChanged);
        }
        // 将快照期望身份改为本次确认过的磁盘身份：保存入口在暂存前和原子替换前都会
        // 与当前磁盘身份比较，任何迟到改写都会返回 SourceChanged 而不是无条件覆盖。
        snapshot.identity = expected_disk_identity.clone();
        let cancellation = gmark_paged_document::SearchCancellation::default();
        match snapshot.save_atomic_cancellable(&normalized_target, &cancellation) {
            Ok(saved_identity) => {
                let _ = leased
                    .handle
                    .complete_save(snapshot.revision, saved_identity)
                    .map_err(|error| BoundWriteError::Rejected(error.to_string()))?;
                Ok(())
            }
            Err(gmark_paged_document::PagedDocumentError::SourceChanged) => {
                let _ = leased
                    .handle
                    .fail_save(snapshot.revision, SaveFailureCode::Conflict);
                Err(BoundWriteError::SourceChanged)
            }
            Err(error) => {
                let _ = leased
                    .handle
                    .fail_save(snapshot.revision, SaveFailureCode::Other);
                Err(BoundWriteError::Rejected(error.to_string()))
            }
        }
    }
}

/// 原始文本单个换行的字节样式，仅用于 Paged 差异合并的局部映射。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RawLineEnding {
    Lf,
    CrLf,
    Cr,
}

impl RawLineEnding {
    /// 返回原始字节片段，确保插入行沿用本地已有行尾样式。
    fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
            Self::Cr => "\r",
        }
    }
}

/// 仅在差异合并入口局部构造的 Paged 原始快照映射。
///
/// 差异引擎使用规范 LF 坐标，而 Paged 后端保持原始 UTF-8 影子字节和行尾；
/// 此映射把合并事务的 LF 范围换算回原始字节范围，未编辑区不进入事务、原样保留。
pub(super) struct PagedRawSourceMap<'a> {
    raw: &'a str,
    normalized_to_raw: Vec<usize>,
    newline_offsets: Vec<usize>,
    endings: Vec<RawLineEnding>,
    dominant: RawLineEnding,
}

impl<'a> PagedRawSourceMap<'a> {
    /// 扫描原始快照一次，建立规范 LF 边界到原始 UTF-8 字节偏移的映射；
    /// BOM 仅映射前跳过，不进入事务范围，从而在保存时保持原样。
    pub(super) fn new(raw: &'a str) -> Self {
        let body = raw.strip_prefix('\u{feff}').unwrap_or(raw);
        let body_offset = raw.len().saturating_sub(body.len());
        let mut normalized_to_raw = Vec::with_capacity(body.len().saturating_add(1));
        normalized_to_raw.push(body_offset);
        let mut newline_offsets = Vec::new();
        let mut endings = Vec::new();
        let mut counts = [0usize; 3];
        let mut normalized_cursor = 0usize;
        let mut chars = body.char_indices().peekable();
        while let Some((offset, character)) = chars.next() {
            let raw_start = body_offset.saturating_add(offset);
            if character == '\r' {
                let (ending, width, count_index) =
                    if chars.peek().is_some_and(|(_, next)| *next == '\n') {
                        chars.next();
                        (RawLineEnding::CrLf, 2usize, 1usize)
                    } else {
                        (RawLineEnding::Cr, 1usize, 2usize)
                    };
                endings.push(ending);
                counts[count_index] = counts[count_index].saturating_add(1);
                newline_offsets.push(normalized_cursor);
                normalized_cursor = normalized_cursor.saturating_add(1);
                normalized_to_raw.push(raw_start.saturating_add(width));
            } else if character == '\n' {
                endings.push(RawLineEnding::Lf);
                counts[0] = counts[0].saturating_add(1);
                newline_offsets.push(normalized_cursor);
                normalized_cursor = normalized_cursor.saturating_add(1);
                normalized_to_raw.push(raw_start.saturating_add(1));
            } else {
                let width = character.len_utf8();
                normalized_cursor = normalized_cursor.saturating_add(width);
                for byte_index in 1..=width {
                    normalized_to_raw.push(raw_start.saturating_add(byte_index));
                }
            }
        }
        let dominant = if counts[1] > counts[0] && counts[1] >= counts[2] {
            RawLineEnding::CrLf
        } else if counts[2] > counts[0] && counts[2] > counts[1] {
            RawLineEnding::Cr
        } else {
            RawLineEnding::Lf
        };
        Self {
            raw,
            normalized_to_raw,
            newline_offsets,
            endings,
            dominant,
        }
    }

    /// 把规范 LF 字节边界换算为原始 UTF-8 字节边界，越界或非边界显式拒绝。
    fn raw_offset(&self, normalized_offset: u64) -> Result<usize, String> {
        let index = usize::try_from(normalized_offset)
            .map_err(|_| "normalized merge offset overflow".to_owned())?;
        self.normalized_to_raw
            .get(index)
            .copied()
            .ok_or_else(|| "normalized merge offset is out of range".to_owned())
    }

    /// 将 LF 快照上的编辑范围对齐到 Paged 原始快照范围。
    fn raw_range(&self, range: &Range<u64>) -> Result<Range<u64>, String> {
        if range.start > range.end {
            return Err("merge edit range is reversed".to_owned());
        }
        let start = self.raw_offset(range.start)?;
        let end = self.raw_offset(range.end)?;
        if start > end || end > self.raw.len() {
            return Err("mapped raw merge range is invalid".to_owned());
        }
        Ok(start as u64..end as u64)
    }

    /// 把 LF 合并替换文本转换为原始行尾样式：优先沿用被替换行的原始行尾，
    /// 新增行再取邻近行尾或本地主导样式，未触及文本不重写。
    fn raw_replacement(&self, old_range: &Range<u64>, replacement: &str) -> Result<String, String> {
        if !replacement
            .bytes()
            .any(|byte| matches!(byte, b'\r' | b'\n'))
        {
            return Ok(replacement.to_owned());
        }
        let start = usize::try_from(old_range.start)
            .map_err(|_| "normalized merge offset overflow".to_owned())?;
        let end = usize::try_from(old_range.end)
            .map_err(|_| "normalized merge offset overflow".to_owned())?;
        let replaced_endings = self
            .newline_offsets
            .iter()
            .zip(self.endings.iter())
            .filter_map(|(offset, ending)| (*offset >= start && *offset < end).then_some(*ending))
            .collect::<Vec<_>>();
        let fallback = self
            .newline_offsets
            .iter()
            .rposition(|offset| *offset < start)
            .and_then(|index| self.endings.get(index).copied())
            .or_else(|| {
                self.newline_offsets
                    .iter()
                    .position(|offset| *offset >= end)
                    .and_then(|index| self.endings.get(index).copied())
            })
            .unwrap_or(self.dominant);
        let mut output = String::with_capacity(replacement.len().saturating_add(16));
        let bytes = replacement.as_bytes();
        let mut index = 0usize;
        let mut segment_start = 0usize;
        let mut newline_index = 0usize;
        while index < bytes.len() {
            let width = match bytes[index] {
                b'\r' if bytes.get(index + 1) == Some(&b'\n') => 2,
                b'\r' | b'\n' => 1,
                _ => {
                    index += 1;
                    continue;
                }
            };
            output.push_str(&replacement[segment_start..index]);
            let ending = replaced_endings
                .get(newline_index)
                .copied()
                .or_else(|| replaced_endings.last().copied())
                .unwrap_or(fallback);
            output.push_str(ending.as_str());
            newline_index = newline_index.saturating_add(1);
            index += width;
            segment_start = index;
        }
        output.push_str(&replacement[segment_start..]);
        Ok(output)
    }

    /// 将差异步长事务映射成原始字节范围事务，保留基线修订和全部未触及区域。
    pub(super) fn map_transaction(&self, transaction: &Transaction) -> Result<Transaction, String> {
        let mut edits = Vec::with_capacity(transaction.edits.len());
        for edit in &transaction.edits {
            let range = self.raw_range(&edit.range)?;
            let replacement = self.raw_replacement(&edit.range, &edit.replacement)?;
            edits.push(SourceEdit::new(range, replacement));
        }
        Ok(Transaction::new(transaction.base_revision, edits))
    }
}

/// 流式行计数状态：处理跨块 CRLF，并在末尾无换行时补计最后一行。
#[derive(Default)]
struct LineStreamState {
    lines: u64,
    any: bool,
    last_was_cr: bool,
    last_was_newline: bool,
}

impl LineStreamState {
    /// 消费一个字节块并累计行数；只保留跨块边界标志，内存恒定。
    fn push(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.any = true;
            match byte {
                b'\r' => {
                    self.lines = self.lines.saturating_add(1);
                    self.last_was_cr = true;
                    self.last_was_newline = true;
                }
                b'\n' => {
                    if self.last_was_cr {
                        self.last_was_cr = false;
                    } else {
                        self.lines = self.lines.saturating_add(1);
                    }
                    self.last_was_newline = true;
                }
                _ => {
                    self.last_was_cr = false;
                    self.last_was_newline = false;
                }
            }
        }
    }

    /// 返回与行切分口径一致的总行数。
    fn finish(self) -> u64 {
        if self.any && !self.last_was_newline {
            self.lines.saturating_add(1)
        } else {
            self.lines
        }
    }
}

/// 将普通文本转为超限摘要侧信息，用于另一侧超限时保持两侧摘要格式一致。
fn summary_from_text(text: &str) -> SideSummary {
    let (excerpt, truncated) = bounded_excerpt(text.as_bytes(), text.len() as u64);
    SideSummary {
        bytes: text.len() as u64,
        lines: count_text_lines(text),
        excerpt,
        truncated,
    }
}

/// 统计字符串行数且不分配行数组，口径与差异引擎行切分保持一致。
fn count_text_lines(text: &str) -> u64 {
    let bytes = text.as_bytes();
    let mut lines = 0u64;
    let mut start = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'\r' => {
                index += usize::from(bytes.get(index + 1) == Some(&b'\n'));
                index += 1;
                lines = lines.saturating_add(1);
                start = index;
            }
            b'\n' => {
                index += 1;
                lines = lines.saturating_add(1);
                start = index;
            }
            _ => index += 1,
        }
    }
    if start < bytes.len() {
        lines = lines.saturating_add(1);
    }
    lines
}

/// 使用既有文件解码器解码磁盘文本，遵循非 UTF-8 与 BOM 探测规则。
fn decode_disk_text(bytes: &[u8]) -> Result<String, String> {
    gmark_infrastructure::document_io::decode_markdown_bytes(bytes)
        .map(|opened| opened.text)
        .map_err(|error| error.to_string())
}

/// 将文件首部样本解码并按 UTF-8 字符边界截断为有界摘录。
fn bounded_excerpt(sample: &[u8], total_bytes: u64) -> (String, bool) {
    let mut sample = sample;
    if sample.starts_with(&[0xff, 0xfe]) || sample.starts_with(&[0xfe, 0xff]) {
        sample = &sample[..sample.len() - (sample.len() % 2)];
    }
    let text = match std::str::from_utf8(sample) {
        Ok(text) => text.to_owned(),
        Err(error) if error.error_len().is_none() => {
            String::from_utf8_lossy(&sample[..error.valid_up_to()]).into_owned()
        }
        Err(_) => match decode_disk_text(sample) {
            Ok(text) => text,
            Err(_) => String::from_utf8_lossy(sample).into_owned(),
        },
    };
    let excerpt = truncate_utf8(&text, EXCERPT_MAX_BYTES);
    let truncated = total_bytes > excerpt.len() as u64;
    (excerpt, truncated)
}

/// 按 UTF-8 字符边界截取最多 `max_bytes` 字节的文本。
fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut output = String::new();
    for character in text.chars() {
        if output.len().saturating_add(character.len_utf8()) > max_bytes {
            break;
        }
        output.push(character);
    }
    output
}

/// 将路径规范化为稳定绝对路径；Windows 下仅剥离常规驱动器 verbatim 前缀，保持与注册表键一致。
fn normalize_path(path: &Path) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("document path is empty".to_owned());
    }
    let resolved = std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .map_err(|error| error.to_string())?;
    Ok(simplify_verbatim_path(resolved))
}

#[cfg(target_os = "windows")]
/// Windows 下剥离常规 `<Drive>:\...` 的 `\\?\` 前缀，与根文档服务注册表 key 语义保持一致。
fn simplify_verbatim_path(path: PathBuf) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path;
    };
    let Some(stripped) = raw.strip_prefix(r"\\?\") else {
        return path;
    };
    let bytes = stripped.as_bytes();
    let is_drive_path =
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    if !is_drive_path || stripped.len() >= 260 {
        return path;
    }
    PathBuf::from(stripped)
}

#[cfg(not(target_os = "windows"))]
/// 非 Windows 平台保留规范化路径不变，避免跨平台路径语义差异。
fn simplify_verbatim_path(path: PathBuf) -> PathBuf {
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// 流式行计数必须跨块正确处理 CRLF 并统计末尾无换行行。
    #[test]
    fn line_stream_state_matches_mixed_line_endings_across_chunks() {
        let mut state = LineStreamState::default();
        state.push(b"a\r");
        state.push(b"\nb\nc\rd");
        assert_eq!(state.finish(), 4);
        let mut empty = LineStreamState::default();
        empty.push(b"");
        assert_eq!(empty.finish(), 0);
    }

    /// 超限摘要截断必须保持 UTF-8 字符边界且不超过字节上限。
    #[test]
    fn truncate_utf8_respects_character_boundaries() {
        let text = "你好世界";
        assert_eq!(truncate_utf8(text, 4), "你");
        assert_eq!(truncate_utf8(text, 6), "你好");
        assert_eq!(truncate_utf8(text, 12), text);
        assert!(truncate_utf8(text, 5).len() <= 5);
    }

    /// 差异入口必须把带 BOM/CRLF 的解码文本归一，避免误判整篇差异或写入原始行尾。
    #[test]
    fn diff_input_normalization_strips_bom_and_crlf() {
        let bytes = b"\xef\xbb\xbfalpha\r\nBETA\r\n";
        let decoded = match decode_disk_text(bytes) {
            Ok(text) => text,
            Err(error) => panic!("decode failed: {error}"),
        };
        let normalized = normalize_diff_text(&decoded);
        assert_eq!(&*normalized, "alpha\nBETA\n");
        assert!(!normalized.contains('\r'));
        assert!(!normalized.contains('\u{feff}'));
    }

    /// 磁盘快照必须复用现有 UTF-16 解码器而不是拒绝非 UTF-8 文本。
    #[test]
    fn disk_text_decode_uses_existing_encoding_detector() {
        let mut bytes = vec![0xff, 0xfe];
        for unit in "A\r\nB".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        match decode_disk_text(&bytes) {
            Ok(text) => assert_eq!(text, "A\r\nB"),
            Err(error) => panic!("decode failed: {error}"),
        }
        let (excerpt, truncated) = bounded_excerpt(&bytes, bytes.len() as u64);
        assert_eq!(excerpt, "A\r\nB");
        assert!(truncated);
    }

    /// 保存/丢弃/关闭后必须同时删除恢复种子与共享路由，避免同一文档重新挂载重复探测。
    #[test]
    fn forgetting_document_clears_recovery_seed_and_route() {
        let state = DiffHostState::default();
        let id = DocumentId::new();
        state
            .record_recovery(id, PathBuf::from("recovery.md"))
            .expect("record recovery");
        state
            .record_route(id, DocumentRegistryKey::Untitled(id))
            .expect("record route");
        assert!(state.has_recovery_seed(id));
        assert!(state.route(id).is_some());
        state.forget(id).expect("forget document");
        assert!(!state.has_recovery_seed(id));
        assert!(state.route(id).is_none());
    }

    /// Paged 局部映射必须保留 BOM、混合行尾与未触及原始字节，只替换对齐后范围。
    #[test]
    fn paged_raw_map_preserves_bom_mixed_endings_and_untouched_ranges() {
        let raw = "\u{feff}a\r\nb\nc\rd";
        let normalized = normalize_diff_text(raw);
        assert_eq!(&*normalized, "a\nb\nc\nd");
        let mapping = PagedRawSourceMap::new(raw);
        assert_eq!(mapping.raw_range(&(2..4)).expect("raw range"), 6..8);
        assert_eq!(
            mapping
                .raw_replacement(&(2..4), "B\nX\n")
                .expect("replacement"),
            "B\nX\n"
        );
        let transaction =
            Transaction::new(DocumentRevision(1), vec![SourceEdit::new(2..4, "B\nX\n")]);
        let mapped = mapping.map_transaction(&transaction).expect("mapped");
        assert_eq!(mapped.edits.len(), 1);
        assert_eq!(mapped.edits[0].range, 6..8);
        let start = usize::try_from(mapped.edits[0].range.start).expect("start");
        let end = usize::try_from(mapped.edits[0].range.end).expect("end");
        let mut applied = String::new();
        applied.push_str(&raw[..start]);
        applied.push_str(&mapped.edits[0].replacement);
        applied.push_str(&raw[end..]);
        assert_eq!(applied, "\u{feff}a\r\nB\nX\nc\rd");

        let crlf_edit = mapping
            .map_transaction(&Transaction::new(
                DocumentRevision(1),
                vec![SourceEdit::new(0..2, "A\n")],
            ))
            .expect("crlf mapped");
        assert_eq!(crlf_edit.edits[0].range, 3..6);
        assert_eq!(crlf_edit.edits[0].replacement.as_ref(), "A\r\n");
    }

    /// 映射到 Paged 原始范围的事务可撤销回原始混合行尾字节，再次变化也保留未变区。
    #[test]
    fn paged_raw_mapped_transaction_undo_restores_original_bytes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("paged-undo.txt");
        fs::write(&path, b"a\r\nb\r\n").expect("write fixture");
        let source = gmark_paged_document::FileSource::open(&path).expect("open source");
        let prepared = gmark_paged_document::prepare_utf8_source(
            source,
            gmark_document_core::TextEncoding::Utf8 { bom: false },
        )
        .expect("prepare");
        let index = gmark_paged_document::LineIndex::build(prepared.source()).expect("index");
        let mut document =
            gmark_paged_document::PagedDocument::from_prepared(prepared, index).expect("paged");
        let raw = String::from_utf8(
            document
                .read_range(0..document.len())
                .expect("raw snapshot"),
        )
        .expect("utf8");
        let mapping = PagedRawSourceMap::new(&raw);
        let normalized = normalize_diff_text(&raw);
        assert_eq!(&*normalized, "a\nb\n");
        let base = DocumentRevision(document.revision());
        let mapped = mapping
            .map_transaction(&Transaction::new(base, vec![SourceEdit::new(2..4, "B\n")]))
            .expect("mapped");
        document.apply_transaction(&mapped).expect("apply mapped");
        assert_eq!(
            document.read_range(0..document.len()).expect("edited raw"),
            b"a\r\nB\r\n"
        );
        assert!(document.undo(), "mapped raw transaction remains undoable");
        assert_eq!(
            document.read_range(0..document.len()).expect("undo raw"),
            b"a\r\nb\r\n",
            "undo must restore exact original CRLF bytes"
        );
        let raw_after_undo = String::from_utf8(
            document
                .read_range(0..document.len())
                .expect("raw after undo"),
        )
        .expect("utf8");
        let mapping_again = PagedRawSourceMap::new(&raw_after_undo);
        let second = mapping_again
            .map_transaction(&Transaction::new(
                DocumentRevision(document.revision()),
                vec![SourceEdit::new(2..4, "C\nD\n")],
            ))
            .expect("second mapped");
        document
            .apply_transaction(&second)
            .expect("apply second change");
        assert_eq!(
            document.read_range(0..document.len()).expect("second raw"),
            b"a\r\nC\r\nD\r\n",
            "a second change must still keep untouched first-line bytes"
        );
    }

    /// 磁盘 UTF-16/UTF-8 BOM 解码后差异键统一 LF，不把编码 BOM 误判为差异。
    #[test]
    fn diff_keys_normalize_utf16_and_bom_disk_bytes() {
        let mut utf16 = vec![0xff, 0xfe];
        for unit in "A\r\nB".encode_utf16() {
            utf16.extend_from_slice(&unit.to_le_bytes());
        }
        let decoded = decode_disk_text(&utf16).expect("decode utf16");
        assert_eq!(&*normalize_diff_text(&decoded), "A\nB");
        let decoded_bom = decode_disk_text(b"\xef\xbb\xbfA\r\nB").expect("decode bom");
        assert_eq!(&*normalize_diff_text(&decoded_bom), "A\nB");
    }

    /// 恢复种子登记后必须可被工作台探测并保留原文件路径。
    #[test]
    fn recovery_seed_records_and_queries_by_document_id() {
        let state = DiffHostState::default();
        let id = DocumentId::new();
        assert!(!state.has_recovery_seed(id));
        assert!(
            state
                .record_recovery(id, PathBuf::from("recovery.md"))
                .is_ok()
        );
        assert!(state.has_recovery_seed(id));
        let seed = match state.recovery_seed(id) {
            Some(seed) => seed,
            None => panic!("missing recovery seed"),
        };
        assert_eq!(seed.file_path, PathBuf::from("recovery.md"));
    }
}
