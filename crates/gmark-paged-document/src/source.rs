// @author kongweiguang

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lru::LruCache;
use sha2::{Digest, Sha256};
use thiserror::Error;

/// A SHA-256 hash of the original disk bytes, used to verify that the content remains consistent even when the identity metadata or timestamp changes.
pub type FileDigest = [u8; 32];

/// Streaming computation uses memory byte summaries to avoid the need for storing additional copies of large files.
pub fn digest_bytes(bytes: &[u8]) -> FileDigest {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

/// Read disk files in fixed-sized chunks and calculate summaries without materializing the entire content, with all data stored in resident memory.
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

/// Perform streaming computation of disk summaries within a fixed byte budget. Large files are
/// directly returned as `None`, allowing for opening/watch operations without unconditional full
/// reading. At the same time, precise summaries that reflect changes in small files over the same
/// period of time are preserved.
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

/// Check whether the current raw bytes on the disk still match the expected baseline summary. Any discrepancies will be reported as SourceChanged.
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
    // Reason: `#[source]` has been exposed through `Error::source()` to the underlying `io::Error`.
    // The message template no longer interpolates `{source}`. This prevents the same OS error from
    // occurring twice due to the chaining of `anyhow` and `{:#}` in the printing process.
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

/// The private marker is only attached to the confirmed target and the temporary file remains intact. This results in a failure of the ReplaceFile operation, preventing misjudgments during other persistence stages.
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
/// For small files within the budget, use page-by-page summaries. For larger files, use generation credentials to avoid reading the entire file when opening it.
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
    /// The byte offset of the logical view relative to the physical file start point (for example, the zero-copy slice of the UTF-8 BOM is 3, and the rest are 0).
    base_offset: u64,
    opened_identity: FileIdentity,
    /// The handle version remains fixed when the cache is opened. When len/mtime or content
    /// fingerprints are inconsistent, SourceChanged is returned. The cache is no longer cleared,
    /// allowing new bytes from the outside to be mixed into the old Paged revisions.
    opened_version: SourceVersion,
    /// A detailed summary of each page of small files within the budget; validate the current handle bytes before reading each page, and reject any replacement with the same mtime.
    page_hashes: Option<Arc<[FileDigest]>>,
    /// Windows file timestamps can update lazily, so guard large-file cache generations with kernel write notifications.
    #[cfg(windows)]
    change_watch: Option<Arc<gmark_file_platform::FileChangeWatch>>,
    /// When there is no OPLock, the establishment of each page is delayed. During this period, temporary read-only sharing mechanisms are used to prevent any writes from occurring.
    #[cfg(windows)]
    fallback: Option<Arc<fallback::FallbackState>>,
    /// The full-text summaries calculated during index scanning can be used to verify old prefixes before additional entries are added. When no scanning is performed, these fields remain empty.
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
    /// A zero-copy logical view starting from `offset` is created based on the same file handle, page hashing, and LRU cache.
    ///
    /// For large files using UTF-8 BOM notation, the first 3 bytes can be skipped, thereby avoiding the need to copy files of several GiBs to the `%TEMP%` shadow file.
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

    /// Returns the byte offset of the logical view relative to the starting point of the physical file.
    pub fn base_offset(&self) -> u64 {
        self.base_offset
    }

    /// Returns the byte length of the logical view (physical file length minus `base_offset`).
    pub fn logical_len(&self) -> u64 {
        self.opened_len.saturating_sub(self.base_offset)
    }

    /// Returns the kernel change time of the current handle (Windows ChangeTime / Unix ctime).
    pub fn current_change_marker(&self) -> Option<i128> {
        let metadata = self.file.metadata().ok()?;
        file_change_marker(&self.file, &metadata)
    }

    /// The handle version is synchronized only when the caller has independently proven that the
    /// content remains unchanged; the content credentials remain unchanged. At the same time, the
    /// page cache is cleared to ensure that subsequent reads are still reviewed by the content
    /// summary even after metadata changes.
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

    /// Check the generation of files with open handles; large files are rejected due to lack of reliable credentials or when writing notifications.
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

    /// Check each generation; for small files, check each page separately to avoid relying on system changes that may occur unexpectedly.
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

    /// The index saves a summary when the entire text is read sequentially; no additional scanning of the main content is required when the document is opened normally.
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

    /// The full text summary is only provided when the original generation has been scanned by an index. In the event of a missing index, the caller must fall back conservatively.
    pub(crate) fn indexed_digest(&self) -> Option<FileDigest> {
        self.indexed_digest.lock().ok().and_then(|digest| *digest)
    }

    /// Additional validation calculates the digest based on the full old length, and still checks the current generation of the file during reading.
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

    /// During the same scan, the complete old prefixes are verified, and a new generation summary is calculated. Continuous additions do not require losing any reliable baselines.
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

    /// While maintaining generation checks, reuse the incremental SHA-256 status to avoid rereading the old prefix for additional summaries.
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

    /// The summary is calculated only when the handle of each generation is stable, so as to facilitate the review of large files without pre-stored summaries.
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
        // In determining whether there is a conflict between the sidecar and the saved file, it's
        // necessary to assign relative paths, symbolic links, and other aliases to the same file
        // identity. The main path remains as it was written by the user during opening, and this
        // format is used in both the interface and the "Save As" option.
        let canonical_path =
            std::fs::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone());
        Ok(FileIdentity {
            path: canonical_path,
            len: metadata.len(),
            modified_nanos,
            os_file_id,
        })
    }

    /// The reading of generation-by-generation overwrite always validates the original bytes based
    /// on the open length, allowing for additional data and atomic replacement of old handles. When
    /// there is no generation-by-generation summary, the generation is strictly checked to prevent
    /// mixing of cache data with subsequent written bytes.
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

    /// For internal page reading, it is directly preloaded after the caller has verified the handle version, thereby avoiding duplicate metadata queries for the same page.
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

    /// A quick sampling is performed on the specified historical data, but this only serves for a rough selection. It cannot be used to determine whether the prefixes of the unsampled data are indeed equal.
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

    /// Prioritize accessing LRU page cache to avoid repeated disk reads and SHA-256 calculations
    /// for each viewport read. Only validate and read the page summary when it is not hit or when
    /// the handle metadata changes. For small files with overwritten summaries, if the original
    /// page bytes remain unchanged after renaming/pure addition of the fallback source, continued
    /// reading is allowed. In-place rewriting (including pages with the same length and mtime) will
    /// trigger a `SourceChanged` return due to mismatched page summaries. In non-Windows file
    /// systems, `ctime`/`mtime` may exist due to coarse-grained time slices (e.g., ext4 ~4ms).
    /// Therefore, when using page summaries, non-Windows systems do not simply skip content
    /// verification based on metadata.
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

/// Read a fixed-length interval and automatically fill in the missing parts; only used for reading within the budget during the opening/validation stage.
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

/// The content summary is generated using 256 KiB pages. This baseline is suitable for small files and storage mechanisms that do not support oplocks.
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

    // It allows the log writer to append, rotate, or replace files; the current handle still points to the file object that was opened at the beginning.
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
    // Windows does not have a stable fsync contract for directories; ReplaceFile/rename can be used with the target handle as a valid boundary.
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
/// Cancel the response before calling the platform's persistence function, to avoid submitting expired cached content.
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

/// For non-Windows paths, there is no mechanism to retry after a failure to replace the file. The summary is ignored, thereby maintaining the original semantics of the replacement operation and minimizing any additional processing costs.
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
