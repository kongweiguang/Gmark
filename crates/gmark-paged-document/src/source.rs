// @author kongweiguang

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lru::LruCache;
use sha2::{Digest, Sha256};
use thiserror::Error;

/// 原始磁盘字节的 SHA-256 摘要，用于在身份元数据相同或时间戳变化时证明内容是否一致。
pub type FileDigest = [u8; 32];

/// 流式计算内存字节摘要，避免为大文件保留第二份正文。
pub fn digest_bytes(bytes: &[u8]) -> FileDigest {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

/// 以固定大小块流式读取磁盘文件并计算摘要，不物化全文常驻内存。
pub fn file_content_digest(path: &Path) -> Result<FileDigest, PagedDocumentError> {
    let mut file = File::open(path).map_err(|source| PagedDocumentError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 256 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|source| PagedDocumentError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finalize().into())
}

/// 在固定字节预算内流式计算磁盘摘要；大文件直接返回 `None`，供打开/监听避免
/// 无条件全量读取，同时保留小文件同长度同时间改写的精确摘要保护。
pub fn file_content_digest_within_budget(
    path: &Path,
    max_bytes: u64,
) -> Result<Option<FileDigest>, PagedDocumentError> {
    let mut file = File::open(path).map_err(|source| PagedDocumentError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let metadata = file.metadata().map_err(|source| PagedDocumentError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if metadata.len() > max_bytes {
        return Ok(None);
    }
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 256 * 1024];
    let mut total = 0u64;
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|source| PagedDocumentError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as u64);
        if total > max_bytes {
            return Ok(None);
        }
        hasher.update(&buffer[..read]);
    }
    Ok(Some(hasher.finalize().into()))
}

/// 复核磁盘当前原始字节是否仍等于预期基线摘要；不匹配统一按 SourceChanged 返回。
pub fn verify_file_digest(path: &Path, expected: &FileDigest) -> Result<(), PagedDocumentError> {
    if file_content_digest(path)? == *expected {
        Ok(())
    } else {
        Err(PagedDocumentError::SourceChanged)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileIdentity {
    pub path: PathBuf,
    pub len: u64,
    pub modified_nanos: Option<u128>,
    pub os_file_id: Option<file_id::FileId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileCacheStats {
    pub page_bytes: u64,
    pub max_pages: usize,
    pub resident_pages: usize,
}

#[derive(Debug, Error)]
pub enum PagedDocumentError {
    // 原因：`#[source]` 已通过 `Error::source()` 暴露底层 `io::Error`，消息模板不再插值 `{source}`，
    // 避免与 `anyhow` `{:#}` 链式打印叠加导致同一条 OS 错误重复出现两次。
    #[error("failed to access '{path}'")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid byte range {start}..{end} for a {len}-byte file")]
    InvalidRange { start: u64, end: u64, len: u64 },
    #[error("byte range length does not fit this platform")]
    RangeTooLarge,
    #[error("edit range is not on a UTF-8 character boundary")]
    InvalidUtf8Boundary,
    #[error("file is binary or uses an unsupported encoding")]
    Binary,
    #[error("unsupported text encoding '{0}'")]
    UnsupportedEncoding(String),
    #[error("text contains characters that cannot be represented in '{encoding}'")]
    UnrepresentableEncoding { encoding: String },
    #[error("operation was cancelled")]
    Cancelled,
    #[error("invalid JSON near byte {offset}: {message}")]
    InvalidJson { offset: u64, message: String },
    #[error("invalid delimited record near byte {offset}: {message}")]
    InvalidDelimited { offset: u64, message: String },
    #[error("invalid regular expression: {0}")]
    InvalidRegex(String),
    #[error("large-document search failed: {0}")]
    Search(String),
    #[error("invalid source transaction: {0}")]
    InvalidTransaction(String),
    #[error("the source file changed on disk")]
    SourceChanged,
    #[error("failed to atomically replace '{path}'")]
    Persist {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("large-document recovery failed: {0}")]
    Recovery(String),
}

impl PagedDocumentError {
    /// Whether the failure crossed the atomic replacement boundary and the
    /// caller must refresh its disk baseline before offering another save.
    #[must_use]
    pub fn target_may_have_changed(&self) -> bool {
        match self {
            Self::Persist { source, .. } => !source.get_ref().is_some_and(|cause| {
                cause
                    .downcast_ref::<AtomicReplacementNotCommitted>()
                    .is_some()
            }),
            _ => false,
        }
    }
}

/// 私有标记只附加到确认目标与暂存文件仍完整的 ReplaceFile 失败，避免误判其它持久化阶段。
#[derive(Debug, Error)]
#[error("atomic replacement did not commit")]
struct AtomicReplacementNotCommitted(#[source] std::io::Error);

#[cfg(windows)]
#[derive(Debug, Error)]
#[error("atomic replacement was cancelled before commit")]
struct AtomicReplacementCancelled;

#[cfg(windows)]
#[derive(Debug, Error)]
#[error("atomic replacement destination changed during retry")]
struct AtomicReplacementSourceChanged;

const CACHE_PAGE_BYTES: u64 = 256 * 1024;
const CACHE_PAGE_COUNT: usize = 256;
/// 预算内小文件使用逐页摘要；大文件使用平台代次凭据，避免打开时全量读盘。
const SOURCE_FULL_VERIFY_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SourceVersion {
    len: u64,
    modified_nanos: Option<u128>,
    change_marker: Option<i128>,
}

#[derive(Clone)]
pub struct FileSource {
    path: PathBuf,
    file: Arc<File>,
    opened_len: u64,
    /// 逻辑视图相对物理文件起点的字节偏移（如 UTF-8 BOM 零拷贝切片为 3，其余为 0）。
    base_offset: u64,
    opened_identity: FileIdentity,
    /// 打开时固定的句柄版本；len/mtime 或内容指纹不一致时返回 SourceChanged，
    /// 不再清缓存后把外部新字节混入旧 Paged 修订。
    opened_version: SourceVersion,
    /// 预算内小文件的逐页摘要；每页读取前校验当前句柄字节，拒绝同 mtime 原位替换。
    page_hashes: Option<Arc<[FileDigest]>>,
    /// Windows 文件时间可能延迟更新，以内核写入通知保护大文件的缓存代次。
    #[cfg(windows)]
    change_watch: Option<Arc<gmark_file_platform::FileChangeWatch>>,
    /// 无 oplock 时延迟建立逐页基线，期间以临时只读共享防止写入。
    #[cfg(windows)]
    fallback: Option<Arc<fallback::FallbackState>>,
    /// 索引扫描时顺带计算的全文摘要，供追加前验证旧前缀；未扫描时保持空。
    indexed_digest: Arc<Mutex<Option<FileDigest>>>,
    cache: Arc<Mutex<PageCache>>,
}

struct PageCache {
    pages: LruCache<u64, Arc<[u8]>>,
}

impl Default for PageCache {
    fn default() -> Self {
        Self::with_capacity(CACHE_PAGE_COUNT)
    }
}

impl PageCache {
    fn with_capacity(capacity: usize) -> Self {
        let capacity = NonZeroUsize::new(capacity).unwrap_or(NonZeroUsize::MIN);
        Self {
            pages: LruCache::new(capacity),
        }
    }

    fn get(&mut self, page_number: u64) -> Option<Arc<[u8]>> {
        self.pages.get(&page_number).cloned()
    }

    fn insert(&mut self, page_number: u64, page: Arc<[u8]>) {
        self.pages.put(page_number, page);
    }

    fn len(&self) -> usize {
        self.pages.len()
    }

    fn clear(&mut self) {
        self.pages.clear();
    }
}

impl FileSource {
    /// 基于同一文件句柄、页哈希与 LRU 缓存创建从 `offset` 开始的零拷贝逻辑视图。
    ///
    /// 用于 UTF-8 BOM 大文件直接跳过前 3 字节，避免把数 GiB 文件拷贝到 `%TEMP%` 影子文件。
    pub fn slice_from(&self, offset: u64) -> Result<Self, PagedDocumentError> {
        let next_base = self
            .base_offset
            .checked_add(offset)
            .filter(|value| *value <= self.opened_len)
            .ok_or(PagedDocumentError::InvalidRange {
                start: offset,
                end: offset,
                len: self.logical_len(),
            })?;
        let mut sliced = self.clone();
        sliced.base_offset = next_base;
        sliced.opened_identity.len = self.opened_len.saturating_sub(next_base);
        Ok(sliced)
    }

    /// 返回逻辑视图相对物理文件起点的字节偏移。
    pub fn base_offset(&self) -> u64 {
        self.base_offset
    }

    /// 返回逻辑视图的字节长度（物理文件长度减去 `base_offset`）。
    pub fn logical_len(&self) -> u64 {
        self.opened_len.saturating_sub(self.base_offset)
    }

    /// 返回当前句柄的内核变化时间（Windows ChangeTime / Unix ctime）。
    pub fn current_change_marker(&self) -> Option<i128> {
        let metadata = self.file.metadata().ok()?;
        file_change_marker(&self.file, &metadata)
    }

    /// 仅在调用方已独立证明内容未变时同步句柄版本；内容凭据保持不变。
    /// 同时清空页缓存，确保后续读取在元数据变更后仍经过内容摘要复核。
    pub(crate) fn adopt_current_metadata_version(&mut self) {
        let Ok(metadata) = self.file.metadata() else {
            return;
        };
        let modified = metadata
            .modified()
            .ok()
            .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|value| value.as_nanos());
        self.opened_version = SourceVersion {
            len: metadata.len(),
            modified_nanos: modified,
            change_marker: file_change_marker(&self.file, &metadata),
        };
        if let Ok(mut cache) = self.cache.lock() {
            cache.clear();
        }
    }

    /// 检查打开句柄的文件代次；缺少可靠凭据或写入通知时保守拒绝大文件读取。
    fn ensure_metadata_unmodified(&self) -> Result<(), PagedDocumentError> {
        #[cfg(windows)]
        if self.page_hashes.is_none() {
            if let Some(watch) = &self.change_watch {
                if !watch.is_unbroken() {
                    return Err(PagedDocumentError::SourceChanged);
                }
            } else if let Some(fallback) = &self.fallback {
                if fallback.failed() {
                    return Err(PagedDocumentError::SourceChanged);
                }
            } else {
                return Err(PagedDocumentError::Io {
                    path: self.path.clone(),
                    source: std::io::Error::new(
                        std::io::ErrorKind::Unsupported,
                        "the filesystem cannot provide a reliable change watch for this large file",
                    ),
                });
            }
        }
        let metadata = self
            .file
            .metadata()
            .map_err(|source| PagedDocumentError::Io {
                path: self.path.clone(),
                source,
            })?;
        let modified = metadata
            .modified()
            .ok()
            .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|value| value.as_nanos());
        let current = SourceVersion {
            len: metadata.len(),
            modified_nanos: modified,
            change_marker: file_change_marker(&self.file, &metadata),
        };
        if current.len != self.opened_version.len
            || current.modified_nanos != self.opened_version.modified_nanos
            || current.change_marker != self.opened_version.change_marker
            || (cfg!(not(windows)) && self.page_hashes.is_none() && current.change_marker.is_none())
        {
            return Err(PagedDocumentError::SourceChanged);
        }
        Ok(())
    }

    /// 核对打开代次；小文件额外逐页核对，避免依赖缺失的系统变化时间。
    pub fn ensure_unmodified(&self) -> Result<(), PagedDocumentError> {
        self.ensure_metadata_unmodified()?;
        if let Some(hashes) = self.verified_page_hashes()?.as_deref() {
            let mut page_number = 0usize;
            let mut page_start = 0u64;
            while page_start < self.opened_len {
                let expected = hashes
                    .get(page_number)
                    .ok_or(PagedDocumentError::SourceChanged)?;
                let page_len = (self.opened_len - page_start).min(CACHE_PAGE_BYTES);
                let bytes = read_file_range(&self.file, &self.path, page_start, page_len)?;
                if digest_bytes(&bytes) != *expected {
                    return Err(PagedDocumentError::SourceChanged);
                }
                page_number += 1;
                page_start += CACHE_PAGE_BYTES;
            }
        }
        self.ensure_metadata_unmodified()
    }

    /// 索引已经顺序读取全文时保存摘要；不在普通打开时额外扫描正文。
    pub(crate) fn record_indexed_digest(
        &self,
        digest: FileDigest,
    ) -> Result<(), PagedDocumentError> {
        self.ensure_metadata_unmodified()?;
        let mut slot = self
            .indexed_digest
            .lock()
            .map_err(|_| PagedDocumentError::SourceChanged)?;
        *slot = Some(digest);
        Ok(())
    }

    /// 仅在索引扫描过原始代次时提供全文摘要；缺失时调用者必须保守回退。
    pub(crate) fn indexed_digest(&self) -> Option<FileDigest> {
        self.indexed_digest.lock().ok().and_then(|digest| *digest)
    }

    /// 追加校验按完整旧长度计算摘要，读取期间仍检查当前文件代次。
    pub(crate) fn prefix_digest(&self, len: u64) -> Result<FileDigest, PagedDocumentError> {
        if len > self.opened_len {
            return Err(PagedDocumentError::SourceChanged);
        }
        let mut hasher = Sha256::new();
        let mut offset = 0;
        self.hash_until(&mut hasher, &mut offset, len)?;
        self.ensure_metadata_unmodified()?;
        Ok(hasher.finalize().into())
    }

    /// 同一次扫描验证完整旧前缀并计算新代次摘要，连续追加无需丢失可靠基线。
    pub(crate) fn verify_append_prefix(
        &self,
        prefix_len: u64,
        expected: FileDigest,
    ) -> Result<(), PagedDocumentError> {
        if prefix_len > self.opened_len {
            return Err(PagedDocumentError::SourceChanged);
        }
        let mut hasher = Sha256::new();
        let mut offset = 0;
        self.hash_until(&mut hasher, &mut offset, prefix_len)?;
        let actual: FileDigest = hasher.clone().finalize().into();
        if actual != expected {
            return Err(PagedDocumentError::SourceChanged);
        }
        self.hash_until(&mut hasher, &mut offset, self.opened_len)?;
        self.record_indexed_digest(hasher.finalize().into())
    }

    /// 在保持代次检查的同时复用增量 SHA-256 状态，避免为追加摘要再读一遍旧前缀。
    fn hash_until(
        &self,
        hasher: &mut Sha256,
        offset: &mut u64,
        end: u64,
    ) -> Result<(), PagedDocumentError> {
        let mut buffer = vec![0; 256 * 1024];
        while *offset < end {
            let count = (end - *offset).min(buffer.len() as u64) as usize;
            self.read_exact_at(*offset, &mut buffer[..count])?;
            hasher.update(&buffer[..count]);
            *offset += count as u64;
        }
        Ok(())
    }

    /// 仅在句柄代次前后均稳定时计算正文摘要，供没有预存摘要的大文件保存复核。
    pub fn verified_digest(&self) -> Result<FileDigest, PagedDocumentError> {
        self.prefix_digest(self.opened_len)
    }

    pub fn identity(&self) -> Result<FileIdentity, PagedDocumentError> {
        let metadata = std::fs::metadata(&self.path).map_err(|source| PagedDocumentError::Io {
            path: self.path.clone(),
            source,
        })?;
        let modified_nanos = metadata
            .modified()
            .ok()
            .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|value| value.as_nanos());
        let os_file_id = file_id::get_file_id(&self.path).ok();
        // sidecar 与保存冲突判断必须把相对路径、符号链接等别名归一到同一文件身份；
        // 正文路径仍保留用户打开的写法，用于界面和 Save As。
        let canonical_path =
            std::fs::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone());
        Ok(FileIdentity {
            path: canonical_path,
            len: metadata.len(),
            modified_nanos,
            os_file_id,
        })
    }

    /// 逐页摘要覆盖的读取始终按打开长度校验原始字节，允许追加及原子替换后的旧句柄。
    /// 无逐页摘要时严格检查代次，避免缓存与后续写入的字节混合。
    pub fn read_range(&self, start: u64, end: u64) -> Result<Vec<u8>, PagedDocumentError> {
        let logical_len = self.logical_len();
        if start > end || end > logical_len {
            return Err(PagedDocumentError::InvalidRange {
                start,
                end,
                len: logical_len,
            });
        }
        let len = usize::try_from(end - start).map_err(|_| PagedDocumentError::RangeTooLarge)?;
        let mut output = Vec::with_capacity(len);
        let phys_start = start
            .checked_add(self.base_offset)
            .ok_or(PagedDocumentError::RangeTooLarge)?;
        let phys_end = end
            .checked_add(self.base_offset)
            .ok_or(PagedDocumentError::RangeTooLarge)?;
        let mut cursor = phys_start;
        while cursor < phys_end {
            let page_number = cursor / CACHE_PAGE_BYTES;
            let page_start = page_number * CACHE_PAGE_BYTES;
            let page = self.page(page_number, page_start, self.opened_len)?;
            let relative_start = usize::try_from(cursor - page_start)
                .map_err(|_| PagedDocumentError::RangeTooLarge)?;
            let take =
                usize::try_from((phys_end - cursor).min(page.len() as u64 - relative_start as u64))
                    .map_err(|_| PagedDocumentError::RangeTooLarge)?;
            output.extend_from_slice(&page[relative_start..relative_start + take]);
            cursor += take as u64;
        }
        #[cfg(windows)]
        let has_page_baseline = self.page_hashes.is_some() || self.fallback.is_some();
        #[cfg(not(windows))]
        let has_page_baseline = self.page_hashes.is_some();
        if !has_page_baseline || start == end {
            self.ensure_metadata_unmodified()?;
        }
        Ok(output)
    }

    pub fn read_exact_at(&self, offset: u64, buffer: &mut [u8]) -> Result<(), PagedDocumentError> {
        let end = offset
            .checked_add(buffer.len() as u64)
            .ok_or(PagedDocumentError::RangeTooLarge)?;
        if end > self.logical_len() {
            return Err(PagedDocumentError::InvalidRange {
                start: offset,
                end,
                len: self.logical_len(),
            });
        }
        if self.verified_page_hashes()?.is_some() {
            self.ensure_metadata_unmodified()?;
            let bytes = self.read_range(offset, end)?;
            buffer.copy_from_slice(&bytes);
            return self.ensure_metadata_unmodified();
        }
        self.ensure_unmodified()?;
        self.read_exact_at_unchecked(self.base_offset + offset, buffer)?;
        self.ensure_metadata_unmodified()
    }

    /// 内部页读取在调用方已核对句柄版本后直接 pread，避免同页双重元数据查询。
    fn read_exact_at_unchecked(
        &self,
        mut offset: u64,
        mut buffer: &mut [u8],
    ) -> Result<(), PagedDocumentError> {
        while !buffer.is_empty() {
            let read =
                read_at(&self.file, buffer, offset).map_err(|source| PagedDocumentError::Io {
                    path: self.path.clone(),
                    source,
                })?;
            if read == 0 {
                return Err(PagedDocumentError::Io {
                    path: self.path.clone(),
                    source: std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "file changed while it was being read",
                    ),
                });
            }
            offset += read as u64;
            buffer = &mut buffer[read..];
        }
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn cache_stats(&self) -> FileCacheStats {
        let cache = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        FileCacheStats {
            page_bytes: CACHE_PAGE_BYTES,
            max_pages: CACHE_PAGE_COUNT,
            resident_pages: cache.len(),
        }
    }

    /// 对指定历史长度做快速抽样，仅供粗略筛选，不能证明未抽样的前缀内容相等。
    pub fn sampled_prefix_hash(&self, prefix_len: u64) -> Result<u32, PagedDocumentError> {
        const SAMPLE_BYTES: u64 = 64 * 1024;
        let current_len = self.identity()?.len;
        if prefix_len > current_len {
            return Err(PagedDocumentError::SourceChanged);
        }
        let mut hasher = crc32fast::Hasher::new();
        for start in [
            0,
            prefix_len.saturating_sub(SAMPLE_BYTES) / 2,
            prefix_len.saturating_sub(SAMPLE_BYTES),
        ] {
            let end = start.saturating_add(SAMPLE_BYTES).min(prefix_len);
            if start < end {
                hasher.update(&self.read_range(start, end)?);
            }
        }
        Ok(hasher.finalize())
    }

    /// 优先命中 LRU 页缓存避免每次视口读取都重复读盘和 SHA-256；仅在未命中或句柄元数据发生变化时读取并校验页摘要。
    /// 逐页摘要覆盖的小文件与 fallback 源在重命名/纯追加后若原页字节未变仍允许继续读取，
    /// 原位改写（含同长度同 mtime）则会触发页摘要失配返回 `SourceChanged`。
    /// 非 Windows 文件系统的 `ctime`/`mtime` 可能存在粗粒度时间片（如 ext4 ~4ms），
    /// 因此有逐页摘要时在非 Windows 上不单凭元数据跳过内容复核。
    fn page(
        &self,
        page_number: u64,
        page_start: u64,
        file_len: u64,
    ) -> Result<Arc<[u8]>, PagedDocumentError> {
        let page_len = usize::try_from((file_len - page_start).min(CACHE_PAGE_BYTES))
            .map_err(|_| PagedDocumentError::RangeTooLarge)?;
        #[cfg(windows)]
        let has_verified_hashes = self.page_hashes.is_some() || self.fallback.is_some();
        #[cfg(not(windows))]
        let has_verified_hashes = self.page_hashes.is_some();
        let metadata_stable = match self.ensure_metadata_unmodified() {
            Ok(()) => true,
            Err(error) if has_verified_hashes => {
                let _ = error;
                false
            }
            Err(error) => return Err(error),
        };
        if metadata_stable && !(cfg!(not(windows)) && has_verified_hashes) {
            let mut cache = self
                .cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(page) = cache.get(page_number) {
                return Ok(page);
            }
        }

        let page: Arc<[u8]> = if let Some(hashes) = self.verified_page_hashes()?.as_deref() {
            let expected = hashes
                .get(page_number as usize)
                .ok_or(PagedDocumentError::SourceChanged)?;
            let bytes = read_file_range(&self.file, &self.path, page_start, page_len as u64)?;
            if digest_bytes(&bytes) != *expected {
                return Err(PagedDocumentError::SourceChanged);
            }
            bytes.into()
        } else {
            let mut bytes = vec![0; page_len];
            self.read_exact_at_unchecked(page_start, &mut bytes)?;
            bytes.into()
        };
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.insert(page_number, Arc::clone(&page));
        Ok(page)
    }
}

/// 读取固定长度区间并自动补齐短读；仅用于打开/校验阶段的预算内读取。
fn read_file_range(
    file: &File,
    path: &Path,
    start: u64,
    len: u64,
) -> Result<Vec<u8>, PagedDocumentError> {
    let mut bytes = vec![0; usize::try_from(len).map_err(|_| PagedDocumentError::RangeTooLarge)?];
    let mut offset = 0u64;
    while (offset as usize) < bytes.len() {
        let read =
            read_at(file, &mut bytes[offset as usize..], start + offset).map_err(|source| {
                PagedDocumentError::Io {
                    path: path.to_path_buf(),
                    source,
                }
            })?;
        if read == 0 {
            return Err(PagedDocumentError::Io {
                path: path.to_path_buf(),
                source: std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "file changed while it was being read",
                ),
            });
        }
        offset += read as u64;
    }
    Ok(bytes)
}

/// 按 256 KiB 页建立内容摘要；小文件及不支持 oplock 的存储使用该基线。
fn compute_page_hashes(
    file: &File,
    path: &Path,
    len: u64,
    cancellation: Option<&crate::SearchCancellation>,
) -> Result<Vec<FileDigest>, PagedDocumentError> {
    if cancellation.is_some_and(crate::SearchCancellation::is_cancelled) {
        return Err(PagedDocumentError::Cancelled);
    }
    let page_count = usize::try_from(len.div_ceil(CACHE_PAGE_BYTES))
        .map_err(|_| PagedDocumentError::RangeTooLarge)?;
    let mut hashes = Vec::new();
    hashes
        .try_reserve_exact(page_count)
        .map_err(|_| PagedDocumentError::RangeTooLarge)?;
    let mut page_start = 0u64;
    while page_start < len {
        if cancellation.is_some_and(crate::SearchCancellation::is_cancelled) {
            return Err(PagedDocumentError::Cancelled);
        }
        let page_len = (len - page_start).min(CACHE_PAGE_BYTES);
        let bytes = read_file_range(file, path, page_start, page_len)?;
        hashes.push(digest_bytes(&bytes));
        page_start += CACHE_PAGE_BYTES;
    }
    Ok(hashes)
}

use gmark_file_platform::file_change_marker;

#[cfg(windows)]
fn open_shared(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;

    // 允许日志写入方追加、轮转或替换文件；当前句柄仍稳定指向打开时的文件对象。
    const FILE_SHARE_READ_WRITE_DELETE: u32 = 0x0000_0001 | 0x0000_0002 | 0x0000_0004;
    const FILE_FLAG_POSIX_SEMANTICS: u32 = 0x0100_0000;
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ_WRITE_DELETE)
        .custom_flags(FILE_FLAG_POSIX_SEMANTICS)
        .open(path)
}

#[cfg(not(windows))]
fn open_shared(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().read(true).open(path)
}

#[cfg(unix)]
pub(crate) fn sync_parent_directory(parent: &Path) -> Result<(), PagedDocumentError> {
    File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(|source| PagedDocumentError::Io {
            path: parent.to_path_buf(),
            source,
        })
}

#[cfg(not(unix))]
pub(crate) fn sync_parent_directory(_parent: &Path) -> Result<(), PagedDocumentError> {
    // Windows 没有稳定的目录 fsync 契约；ReplaceFile/rename 与目标句柄 sync 是可用边界。
    Ok(())
}

#[cfg(windows)]
mod windows_persist;
#[cfg(all(test, windows))]
use windows_persist::windows_persist_error;
#[cfg(all(test, windows))]
use windows_persist::{
    WINDOWS_REPLACE_RETRY_DELAYS, replace_existing_windows, replace_existing_windows_once,
    replace_existing_windows_with_retry,
};
#[cfg(windows)]
pub(crate) use windows_persist::{persist_temporary, persist_temporary_with_digest};

mod cache_digest;
mod fallback;
mod open;
mod reader;
pub(crate) use reader::SourceReader;

mod atomic_stream;
pub use atomic_stream::{atomic_write_stream, atomic_write_stream_with_digest};

#[cfg(not(windows))]
/// 调用平台原子持久化前响应取消，避免提交已过期的暂存内容。
pub(crate) fn persist_temporary(
    temporary: tempfile::NamedTempFile,
    path: &Path,
    cancellation: &crate::SearchCancellation,
) -> Result<(), PagedDocumentError> {
    if cancellation.is_cancelled() {
        return Err(PagedDocumentError::Cancelled);
    }
    let persisted = temporary
        .persist(path)
        .map_err(|error| PagedDocumentError::Persist {
            path: path.to_path_buf(),
            source: error.error,
        })?;
    persisted
        .sync_all()
        .map_err(|source| PagedDocumentError::Persist {
            path: path.to_path_buf(),
            source,
        })
}

/// 非 Windows 路径没有 ReplaceFile 退避重试，忽略摘要以保持原有替换语义和读取成本。
#[cfg(not(windows))]
pub(crate) fn persist_temporary_with_digest(
    temporary: tempfile::NamedTempFile,
    path: &Path,
    _expected_digest: Option<&FileDigest>,
    cancellation: &crate::SearchCancellation,
) -> Result<(), PagedDocumentError> {
    persist_temporary(temporary, path, cancellation)
}

#[cfg(unix)]
fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.read_at(buffer, offset)
}

#[cfg(test)]
#[path = "../tests/unit/source.rs"]
mod tests;

#[cfg(windows)]
fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_read(buffer, offset)
}
