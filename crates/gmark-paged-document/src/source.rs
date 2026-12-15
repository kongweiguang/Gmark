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
/// 预算内小文件使用逐页摘要；大文件依靠句柄的变化时间识别文件代次，避免打开时全量读盘。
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
    opened_identity: FileIdentity,
    /// 打开时固定的句柄版本；len/mtime 或内容指纹不一致时返回 SourceChanged，
    /// 不再清缓存后把外部新字节混入旧 Paged 修订。
    opened_version: SourceVersion,
    /// 预算内小文件的逐页摘要；每页读取前校验当前句柄字节，拒绝同 mtime 原位替换。
    page_hashes: Option<Arc<[FileDigest]>>,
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
        let capacity = NonZeroUsize::new(capacity).expect("page cache capacity must be non-zero");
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
}

impl FileSource {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, PagedDocumentError> {
        let path = path.as_ref().to_path_buf();
        let file = open_shared(&path).map_err(|source| PagedDocumentError::Io {
            path: path.clone(),
            source,
        })?;
        let metadata = file.metadata().map_err(|source| PagedDocumentError::Io {
            path: path.clone(),
            source,
        })?;
        if !metadata.is_file() {
            return Err(PagedDocumentError::Io {
                path,
                source: std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "path is not a regular file",
                ),
            });
        }
        let opened_modified_nanos = metadata
            .modified()
            .ok()
            .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|value| value.as_nanos());
        let len = metadata.len();
        let opened_version = SourceVersion {
            len,
            modified_nanos: opened_modified_nanos,
            change_marker: file_change_marker(&file, &metadata),
        };
        let page_hashes = if len <= SOURCE_FULL_VERIFY_BYTES {
            Some(Arc::from(compute_page_hashes(&file, &path, len)?))
        } else {
            None
        };
        let opened_identity = FileIdentity {
            path: std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone()),
            len,
            modified_nanos: opened_modified_nanos,
            os_file_id: file_id::get_file_id(&path).ok(),
        };
        Ok(Self {
            path,
            file: Arc::new(file),
            opened_len: len,
            opened_identity,
            opened_version,
            page_hashes,
            indexed_digest: Arc::new(Mutex::new(None)),
            cache: Arc::new(Mutex::new(PageCache::default())),
        })
    }

    /// 仅在调用方已独立证明内容未变时同步句柄版本；内容凭据保持不变。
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
    }

    /// 检查打开句柄的文件代次；大文件缺少可用变化时间时保守拒绝读取。
    fn ensure_metadata_unmodified(&self) -> Result<(), PagedDocumentError> {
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
            || (self.page_hashes.is_none() && current.change_marker.is_none())
        {
            return Err(PagedDocumentError::SourceChanged);
        }
        Ok(())
    }

    /// 核对打开代次；小文件额外逐页核对，避免依赖缺失的系统变化时间。
    pub fn ensure_unmodified(&self) -> Result<(), PagedDocumentError> {
        self.ensure_metadata_unmodified()?;
        if let Some(hashes) = self.page_hashes.as_deref() {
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

    /// 保存门禁必须核对捕获时的文件身份，不能把路径上后来出现的文件当作旧句柄。
    pub fn opened_identity(&self) -> &FileIdentity {
        &self.opened_identity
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

    pub fn read_range(&self, start: u64, end: u64) -> Result<Vec<u8>, PagedDocumentError> {
        // 读取绑定打开时的稳定句柄与长度；原位改写时拒绝混合旧页/新字节。
        self.ensure_metadata_unmodified()?;
        if start > end || end > self.opened_len {
            return Err(PagedDocumentError::InvalidRange {
                start,
                end,
                len: self.opened_len,
            });
        }
        let len = usize::try_from(end - start).map_err(|_| PagedDocumentError::RangeTooLarge)?;
        let mut output = Vec::with_capacity(len);
        let mut cursor = start;
        while cursor < end {
            let page_number = cursor / CACHE_PAGE_BYTES;
            let page_start = page_number * CACHE_PAGE_BYTES;
            let page = self.page(page_number, page_start, self.opened_len)?;
            let relative_start = usize::try_from(cursor - page_start)
                .map_err(|_| PagedDocumentError::RangeTooLarge)?;
            let take =
                usize::try_from((end - cursor).min(page.len() as u64 - relative_start as u64))
                    .map_err(|_| PagedDocumentError::RangeTooLarge)?;
            output.extend_from_slice(&page[relative_start..relative_start + take]);
            cursor += take as u64;
        }
        self.ensure_metadata_unmodified()?;
        Ok(output)
    }

    pub fn read_exact_at(&self, offset: u64, buffer: &mut [u8]) -> Result<(), PagedDocumentError> {
        self.ensure_unmodified()?;
        self.read_exact_at_unchecked(offset, buffer)?;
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

    /// Open an independent sequential reader with the same sharing contract.
    /// A `File::try_clone` would share the seek cursor on Windows, so scanners
    /// use a fresh handle while retaining FILE_SHARE_DELETE.
    pub(crate) fn try_clone_file(&self) -> Result<File, PagedDocumentError> {
        open_shared(&self.path).map_err(|source| PagedDocumentError::Io {
            path: self.path.clone(),
            source,
        })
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

    fn page(
        &self,
        page_number: u64,
        page_start: u64,
        file_len: u64,
    ) -> Result<Arc<[u8]>, PagedDocumentError> {
        self.ensure_metadata_unmodified()?;
        let page_len = usize::try_from((file_len - page_start).min(CACHE_PAGE_BYTES))
            .map_err(|_| PagedDocumentError::RangeTooLarge)?;
        if let Some(hashes) = self.page_hashes.as_deref() {
            let expected = hashes
                .get(page_number as usize)
                .ok_or(PagedDocumentError::SourceChanged)?;
            let bytes = read_file_range(&self.file, &self.path, page_start, page_len as u64)?;
            if digest_bytes(&bytes) != *expected {
                return Err(PagedDocumentError::SourceChanged);
            }
            let page: Arc<[u8]> = bytes.into();
            let mut cache = self
                .cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            cache.insert(page_number, Arc::clone(&page));
            return Ok(page);
        }
        {
            let mut cache = self
                .cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(page) = cache.get(page_number) {
                return Ok(page);
            }
        }

        let mut bytes = vec![0; page_len];
        self.read_exact_at_unchecked(page_start, &mut bytes)?;
        let page: Arc<[u8]> = bytes.into();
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

/// 为预算内小文件计算逐页摘要（最多 16 页），让页读取能发现同 mtime 原位改写。
fn compute_page_hashes(
    file: &File,
    path: &Path,
    len: u64,
) -> Result<Vec<FileDigest>, PagedDocumentError> {
    let mut hashes = Vec::new();
    let mut page_start = 0u64;
    while page_start < len {
        let page_len = (len - page_start).min(CACHE_PAGE_BYTES);
        let bytes = read_file_range(file, path, page_start, page_len)?;
        hashes.push(digest_bytes(&bytes));
        page_start += CACHE_PAGE_BYTES;
    }
    Ok(hashes)
}

/// Windows 的 ChangeTime 由系统维护，独立于可由写入者恢复的 LastWriteTime。
/// 系统不提供变化时间时返回 None，调用者不能据此把大文件判为未变。
#[cfg(windows)]
#[allow(unsafe_code)]
fn file_change_marker(file: &File, _metadata: &std::fs::Metadata) -> Option<i128> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx,
    };

    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: 句柄由借用的 File 持有且在调用期间有效，缓冲区大小与 FileBasicInfo 类型一致。
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle() as _,
            FileBasicInfo,
            &mut info as *mut _ as _,
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    (ok != 0 && info.ChangeTime > 0).then_some(info.ChangeTime as i128)
}

/// Unix ctime 记录 inode 内容或元数据变化，不受单独恢复 mtime 的影响。
#[cfg(unix)]
fn file_change_marker(_file: &File, metadata: &std::fs::Metadata) -> Option<i128> {
    use std::os::unix::fs::MetadataExt;
    Some(i128::from(metadata.ctime()) * 1_000_000_000 + i128::from(metadata.ctime_nsec()))
}

/// 缺少可靠系统代次的平台不允许把大文件固定抽样视为完整内容证明。
#[cfg(not(any(windows, unix)))]
fn file_change_marker(_file: &File, _metadata: &std::fs::Metadata) -> Option<i128> {
    None
}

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

/// 把同目录、已 fsync 的临时文件原子替换为目标文件。
///
/// Windows 的通用 rename/persist 在目标仍被另一个编辑快照持有时会返回 AccessDenied；
/// 已有目标改用安全的 ReplaceFileW 封装，Save As 新目标再回退到 MoveFileExW。取消令牌覆盖
/// 有界重试等待，放弃前仍由 TempPath 清理未提交的暂存文件。无摘要的调用方保留原有语义。
#[cfg(windows)]
pub(crate) fn persist_temporary(
    temporary: tempfile::NamedTempFile,
    path: &Path,
    cancellation: &crate::SearchCancellation,
) -> Result<(), PagedDocumentError> {
    persist_temporary_with_digest(temporary, path, None, cancellation)
}

/// 将已在暂存前和提交前校验的摘要传入 Windows 重试，避免退避期间同身份改写被覆盖。
#[cfg(windows)]
pub(crate) fn persist_temporary_with_digest(
    temporary: tempfile::NamedTempFile,
    path: &Path,
    expected_digest: Option<&FileDigest>,
    cancellation: &crate::SearchCancellation,
) -> Result<(), PagedDocumentError> {
    let temporary_path = temporary.into_temp_path();
    if cancellation.is_cancelled() {
        return Err(PagedDocumentError::Cancelled);
    }
    match replace_existing_windows(&temporary_path, path, expected_digest, cancellation) {
        Ok(()) => Ok(()),
        Err(source) => Err(windows_persist_error(path, source)),
    }
}

/// 保留 ReplaceFile 的不确定错误，并把经私有标记确认的取消与外部改写送入对应领域流程。
#[cfg(windows)]
fn windows_persist_error(path: &Path, source: std::io::Error) -> PagedDocumentError {
    match source.get_ref() {
        Some(cause) if cause.downcast_ref::<AtomicReplacementCancelled>().is_some() => {
            PagedDocumentError::Cancelled
        }
        Some(cause)
            if cause
                .downcast_ref::<AtomicReplacementSourceChanged>()
                .is_some() =>
        {
            PagedDocumentError::SourceChanged
        }
        _ => PagedDocumentError::Persist {
            path: path.to_path_buf(),
            source,
        },
    }
}

/// 已有目标通过 ReplaceFileW 原子替换，并对短暂锁定做有界重试；每次重试前复核原目标、
/// 暂存文件及可选摘要。新目标或无法传入 winsafe 字符串接口的路径继续使用 Save As 原子回退。
#[cfg(windows)]
fn replace_existing_windows(
    source: &Path,
    destination: &Path,
    expected_digest: Option<&FileDigest>,
    cancellation: &crate::SearchCancellation,
) -> std::io::Result<()> {
    let source_path = source;
    let destination_path = destination;
    if cancellation.is_cancelled() {
        return Err(windows_replace_cancelled());
    }
    let destination_exists = match std::fs::metadata(destination) {
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    if source_path.to_str().is_none() || destination_path.to_str().is_none() {
        if cancellation.is_cancelled() {
            return Err(windows_replace_cancelled());
        }
        return atomicwrites::replace_atomic(source_path, destination_path);
    }
    if !destination_exists {
        if cancellation.is_cancelled() {
            return Err(windows_replace_cancelled());
        }
        return atomicwrites::replace_atomic(source_path, destination_path);
    }

    let original_identity = windows_file_identity(destination_path)?;
    replace_existing_windows_with_retry(
        source_path,
        destination_path,
        &original_identity,
        expected_digest,
        cancellation,
        replace_existing_windows_once,
        std::thread::sleep,
    )
}

#[cfg(windows)]
const WINDOWS_REPLACE_RETRY_DELAYS: [std::time::Duration; 3] = [
    std::time::Duration::from_millis(20),
    std::time::Duration::from_millis(40),
    std::time::Duration::from_millis(80),
];

#[cfg(windows)]
const WINDOWS_ERROR_SHARING_VIOLATION: i32 = 32;
#[cfg(windows)]
const WINDOWS_ERROR_LOCK_VIOLATION: i32 = 33;
#[cfg(windows)]
const WINDOWS_ERROR_UNABLE_TO_REMOVE_REPLACED: i32 = 1175;

/// identity 查询失败时保留底层 OS 错误，便于区分共享冲突与权限等不可重试原因。
#[cfg(windows)]
fn windows_file_identity(path: &Path) -> std::io::Result<FileIdentity> {
    FileSource::open(path)
        .and_then(|source| source.identity())
        .map_err(|error| match error {
            PagedDocumentError::Io { source, .. } => source,
            error => std::io::Error::other(error),
        })
}

/// 仅对仍可安全再次原子尝试的 Win32 错误重试；次数与退避总时长固定，并在尝试前检查取消。
/// 预期摘要用于退避后和预算耗尽时的状态复核，初次尝试不重复哈希。
#[cfg(windows)]
fn replace_existing_windows_with_retry(
    source: &Path,
    destination: &Path,
    original_identity: &FileIdentity,
    expected_digest: Option<&FileDigest>,
    cancellation: &crate::SearchCancellation,
    mut replace: impl FnMut(&Path, &Path) -> std::io::Result<()>,
    mut wait: impl FnMut(std::time::Duration),
) -> std::io::Result<()> {
    let mut retries = 0;
    loop {
        if cancellation.is_cancelled() {
            return Err(windows_replace_cancelled());
        }
        match replace(source, destination) {
            Ok(()) => return Ok(()),
            Err(error) => {
                if !is_retryable_windows_replace_error(&error) {
                    return Err(error);
                }
                if cancellation.is_cancelled() {
                    return Err(windows_replace_cancelled());
                }
                if retries >= WINDOWS_REPLACE_RETRY_DELAYS.len() {
                    verify_windows_replace_retry_state(
                        source,
                        destination,
                        original_identity,
                        expected_digest,
                    )?;
                    return Err(std::io::Error::new(
                        error.kind(),
                        AtomicReplacementNotCommitted(error),
                    ));
                }
                wait(WINDOWS_REPLACE_RETRY_DELAYS[retries]);
                if cancellation.is_cancelled() {
                    return Err(windows_replace_cancelled());
                }
                verify_windows_replace_retry_state(
                    source,
                    destination,
                    original_identity,
                    expected_digest,
                )?;
                retries += 1;
            }
        }
    }
}

/// 每次退避后同时核对目标身份、暂存文件和可选摘要，防止同身份改写或暂存丢失演变为覆盖。
#[cfg(windows)]
fn verify_windows_replace_retry_state(
    source: &Path,
    destination: &Path,
    original_identity: &FileIdentity,
    expected_digest: Option<&FileDigest>,
) -> std::io::Result<()> {
    let current_identity = match windows_file_identity(destination) {
        Ok(identity) => identity,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(windows_replace_source_changed());
        }
        Err(error) => return Err(error),
    };
    if current_identity != *original_identity {
        return Err(windows_replace_source_changed());
    }
    let source_metadata = std::fs::metadata(source)?;
    if !source_metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "temporary replacement source is no longer a file",
        ));
    }
    verify_windows_replace_digest(destination, expected_digest)?;
    Ok(())
}

/// 有基线摘要时才读取目标；内容变化或目标消失进入冲突流程，其他 I/O 错误保持原样。
#[cfg(windows)]
fn verify_windows_replace_digest(
    destination: &Path,
    expected_digest: Option<&FileDigest>,
) -> std::io::Result<()> {
    let Some(expected) = expected_digest else {
        return Ok(());
    };
    match verify_file_digest(destination, expected) {
        Ok(()) => Ok(()),
        Err(PagedDocumentError::SourceChanged) => Err(windows_replace_source_changed()),
        Err(PagedDocumentError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::NotFound =>
        {
            Err(windows_replace_source_changed())
        }
        Err(PagedDocumentError::Io { source, .. }) => Err(source),
        Err(error) => Err(std::io::Error::other(error)),
    }
}

/// 仅将共享/锁定冲突和 ReplaceFile 无法删除旧目标视为可重试；其它错误可能已越过部分替换边界。
#[cfg(windows)]
fn is_retryable_windows_replace_error(error: &std::io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(
            WINDOWS_ERROR_SHARING_VIOLATION
                | WINDOWS_ERROR_LOCK_VIOLATION
                | WINDOWS_ERROR_UNABLE_TO_REMOVE_REPLACED
        )
    )
}

/// 隔离真实原子 API，使测试能注入首轮失败并让后续尝试仍走同一 Windows 替换接口。
#[cfg(windows)]
fn replace_existing_windows_once(source: &Path, destination: &Path) -> std::io::Result<()> {
    let (Some(source_name), Some(destination_name)) = (source.to_str(), destination.to_str())
    else {
        return atomicwrites::replace_atomic(source, destination);
    };
    winsafe::ReplaceFile(
        destination_name,
        source_name,
        None,
        winsafe::co::REPLACEFILE::WRITE_THROUGH,
    )
    .map_err(|error| std::io::Error::from_raw_os_error(error.raw() as i32))
}

/// 用 Interrupted 表示取消的替换尝试；持久化边界再映射为领域取消错误并清理暂存文件。
#[cfg(windows)]
fn windows_replace_cancelled() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::Interrupted, AtomicReplacementCancelled)
}

/// 用私有原因标记身份变化，使持久化边界返回 SourceChanged 并进入既有冲突恢复流程。
#[cfg(windows)]
fn windows_replace_source_changed() -> std::io::Error {
    std::io::Error::other(AtomicReplacementSourceChanged)
}

/// Stream an immutable snapshot into an atomic replacement without retaining
/// the complete encoded output in memory.  The optional identity is checked
/// both before staging and immediately before replacement; a missing file or
/// identity mismatch leaves the existing target untouched.
pub fn atomic_write_stream(
    path: impl AsRef<Path>,
    expected_identity: Option<&FileIdentity>,
    cancellation: &crate::SearchCancellation,
    writer: impl FnOnce(&mut dyn Write, &crate::SearchCancellation) -> Result<(), PagedDocumentError>,
) -> Result<FileIdentity, PagedDocumentError> {
    atomic_write_stream_with_digest(path, expected_identity, None, cancellation, writer)
        .map(|(identity, _)| identity)
}

/// 统一个流式原子写入入口：同时校验预期磁盘身份与原始内容摘要，返回新身份与实际写入字节摘要。
/// 摘要在写入暂存文件时同步流式计算，不额外读取暂存内容，也不保留整份编码输出；Windows 重试沿用预期摘要。
pub fn atomic_write_stream_with_digest(
    path: impl AsRef<Path>,
    expected_identity: Option<&FileIdentity>,
    expected_digest: Option<&FileDigest>,
    cancellation: &crate::SearchCancellation,
    writer: impl FnOnce(&mut dyn Write, &crate::SearchCancellation) -> Result<(), PagedDocumentError>,
) -> Result<(FileIdentity, FileDigest), PagedDocumentError> {
    let path = path.as_ref();
    if cancellation.is_cancelled() {
        return Err(PagedDocumentError::Cancelled);
    }
    if let Some(expected) = expected_identity {
        let current = FileSource::open(path)?.identity()?;
        if !identity_matches(expected, &current) {
            return Err(PagedDocumentError::SourceChanged);
        }
    }
    if let Some(expected) = expected_digest {
        verify_file_digest(path, expected)?;
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temporary =
        tempfile::NamedTempFile::new_in(parent).map_err(|source| PagedDocumentError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    let digest = {
        let mut hashing = HashingWriter::new(&mut temporary);
        writer(&mut hashing, cancellation)?;
        hashing.finalize()
    };
    temporary
        .as_file()
        .sync_all()
        .map_err(|source| PagedDocumentError::Io {
            path: temporary.path().to_path_buf(),
            source,
        })?;
    if let Ok(metadata) = std::fs::metadata(path) {
        temporary
            .as_file()
            .set_permissions(metadata.permissions())
            .map_err(|source| PagedDocumentError::Io {
                path: temporary.path().to_path_buf(),
                source,
            })?;
    }
    if let Some(expected) = expected_identity {
        let current = FileSource::open(path)?.identity()?;
        if !identity_matches(expected, &current) {
            return Err(PagedDocumentError::SourceChanged);
        }
    }
    if let Some(expected) = expected_digest {
        verify_file_digest(path, expected)?;
    }
    if cancellation.is_cancelled() {
        return Err(PagedDocumentError::Cancelled);
    }
    persist_temporary_with_digest(temporary, path, expected_digest, cancellation)?;
    sync_parent_directory(parent).map_err(|error| post_persist_error(path, error))?;
    let identity = FileSource::open(path)
        .and_then(|source| source.identity())
        .map_err(|error| post_persist_error(path, error))?;
    Ok((identity, digest))
}

/// 写入时同步累计 SHA-256，避免为获取落盘内容摘要再次读取整份文件。
struct HashingWriter<'a> {
    inner: &'a mut dyn Write,
    hasher: Sha256,
}

impl<'a> HashingWriter<'a> {
    /// 绑定临时文件输出流并初始化摘要器。
    fn new(inner: &'a mut dyn Write) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
        }
    }

    /// 返回已写入字节的摘要，调用方只能在 writer 完整结束后读取。
    fn finalize(self) -> FileDigest {
        self.hasher.finalize().into()
    }
}

impl Write for HashingWriter<'_> {
    /// 仅摘要实际写入的字节片段，短写也保持与落盘内容一致。
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        let written = self.inner.write(buffer)?;
        self.hasher.update(&buffer[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn post_persist_error(path: &Path, error: PagedDocumentError) -> PagedDocumentError {
    let source = match error {
        PagedDocumentError::Io { source, .. } | PagedDocumentError::Persist { source, .. } => {
            source
        }
        error => std::io::Error::other(error.to_string()),
    };
    PagedDocumentError::Persist {
        path: path.to_path_buf(),
        source,
    }
}

fn identity_matches(expected: &FileIdentity, current: &FileIdentity) -> bool {
    expected.path == current.path
        && expected.len == current.len
        && expected.modified_nanos == current.modified_nanos
        && expected
            .os_file_id
            .as_ref()
            .is_none_or(|file_id| current.os_file_id.as_ref() == Some(file_id))
}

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
