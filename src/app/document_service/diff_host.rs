// @author kongweiguang

//! 根包文档服务对 `gmark-workbench` 差异桥接的实现：读取共享快照/磁盘快照、观察目标身份、
//! 应用单事务合并并执行真正绑定目标身份的原子覆盖写入。
//!
//! 仅负责宿主侧快照与身份事实，不保存第二份权威正文；所有读取受差异输入预算限制，非 UTF-8
//! 磁盘文本复用既有解码器；超预算输入只生成有界只读摘要。写入通过 Controller 保存快照在
//! 暂存前与替换前双重校验预期磁盘身份，无法证明目标未变时拒绝覆盖。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gmark_document_core::{
    DocumentBackendKind, DocumentRevision, DocumentSnapshot, SourceSelection, Transaction,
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
    // 原因：保留完整错误上下文，统一错误类型缩小后移除。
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

#[cfg(test)]
#[path = "../../../tests/unit/app/document_service_parts/diff_host.rs"]
mod tests;

mod port;

mod raw_source_map;

pub(super) use raw_source_map::PagedRawSourceMap;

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
