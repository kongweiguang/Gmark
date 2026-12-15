// @author kongweiguang

use std::sync::Arc;

use super::{FileDigest, FileSource, PagedDocumentError};

#[cfg(windows)]
use super::{compute_page_hashes, read_file_range};
#[cfg(windows)]
use std::fs::File;
#[cfg(windows)]
use std::sync::Mutex;
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, Ordering};

/// A temporary read-only share protects the baseline until the first content read.
#[cfg(windows)]
pub(super) struct FallbackState {
    inner: Mutex<FallbackInner>,
    failed: AtomicBool,
}

#[cfg(windows)]
struct FallbackInner {
    fence: Option<File>,
    hashes: Option<Arc<[FileDigest]>>,
}

#[cfg(windows)]
impl FallbackState {
    /// Share one pending baseline among cloned sources without retaining duplicate hashes.
    pub(super) fn new(fence: File) -> Self {
        Self {
            inner: Mutex::new(FallbackInner {
                fence: Some(fence),
                hashes: None,
            }),
            failed: AtomicBool::new(false),
        }
    }

    /// A failed baseline cannot be repaired after releasing its write exclusion.
    pub(super) fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    /// Hash the captured object once, then release the fence before returning verified pages.
    fn hashes(
        &self,
        source: &FileSource,
        cancellation: Option<&crate::SearchCancellation>,
    ) -> Result<Arc<[FileDigest]>, PagedDocumentError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| PagedDocumentError::SourceChanged)?;
        if let Some(hashes) = &inner.hashes {
            return Ok(Arc::clone(hashes));
        }
        let fence = inner
            .fence
            .take()
            .ok_or(PagedDocumentError::SourceChanged)?;
        let result =
            compute_page_hashes(&source.file, &source.path, source.opened_len, cancellation)
                .and_then(|hashes| {
                    source.ensure_metadata_unmodified()?;
                    Ok(Arc::from(hashes))
                });
        match result {
            Ok(hashes) => {
                inner.hashes = Some(Arc::clone(&hashes));
                drop(fence);
                Ok(hashes)
            }
            Err(error) => {
                self.failed.store(true, Ordering::Release);
                drop(fence);
                Err(error)
            }
        }
    }

    /// 轻量探测在只读共享期间直接读取样本，不为选择后端提前扫描整个大文件。
    fn probe_range(
        &self,
        source: &FileSource,
        start: u64,
        end: u64,
    ) -> Result<Vec<u8>, PagedDocumentError> {
        let inner = self
            .inner
            .lock()
            .map_err(|_| PagedDocumentError::SourceChanged)?;
        if inner.fence.is_some() {
            if start > end || end > source.opened_len {
                return Err(PagedDocumentError::InvalidRange {
                    start,
                    end,
                    len: source.opened_len,
                });
            }
            source.ensure_metadata_unmodified()?;
            let bytes = read_file_range(&source.file, &source.path, start, end - start)?;
            source.ensure_metadata_unmodified()?;
            return Ok(bytes);
        }
        drop(inner);
        source.read_range(start, end)
    }
}

impl FileSource {
    /// Return the immutable page baseline, constructing the guarded fallback only when needed.
    pub(super) fn verified_page_hashes(
        &self,
    ) -> Result<Option<Arc<[FileDigest]>>, PagedDocumentError> {
        if let Some(hashes) = &self.page_hashes {
            return Ok(Some(Arc::clone(hashes)));
        }
        #[cfg(windows)]
        if let Some(fallback) = &self.fallback {
            return fallback.hashes(self, None).map(Some);
        }
        Ok(None)
    }

    /// 让可取消的后台扫描先建立安全基线，并在取消时释放临时写入限制。
    pub(crate) fn prepare_verified_read(
        &self,
        cancellation: &crate::SearchCancellation,
    ) -> Result<(), PagedDocumentError> {
        #[cfg(windows)]
        if let Some(fallback) = &self.fallback {
            fallback.hashes(self, Some(cancellation))?;
        }
        if cancellation.is_cancelled() {
            return Err(PagedDocumentError::Cancelled);
        }
        Ok(())
    }

    /// 仅用于持有同一源句柄的有界编码探测，不承诺把样本作为可编辑正文。
    pub(crate) fn probe_range(&self, start: u64, end: u64) -> Result<Vec<u8>, PagedDocumentError> {
        #[cfg(windows)]
        if let Some(fallback) = &self.fallback {
            return fallback.probe_range(self, start, end);
        }
        self.read_range(start, end)
    }
}
