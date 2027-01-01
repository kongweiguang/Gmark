// @author kongweiguang

use std::path::Path;
use std::sync::{Arc, Mutex};

#[cfg(windows)]
use super::fallback::FallbackState;
use super::{
    FileIdentity, FileSource, PageCache, PagedDocumentError, SOURCE_FULL_VERIFY_BYTES,
    SourceVersion, compute_page_hashes, file_change_marker, open_shared,
};

impl FileSource {
    /// Fixed source handle generation; the system does not provide write notifications, so a page-by-page content baseline is established during read-only sharing.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, PagedDocumentError> {
        Self::open_inner(path.as_ref(), true)
    }

    /// Test the unavailable oplock file system fallback mechanism to avoid relying on network shares that may or may not be available on the machine.
    #[cfg(all(test, windows))]
    pub(super) fn open_without_change_watch(path: &Path) -> Result<Self, PagedDocumentError> {
        Self::open_inner(path, false)
    }

    /// Reject concurrent writes that cannot establish a reliable baseline. Release temporary sharing restrictions after the baseline is completed.
    fn open_inner(path: &Path, _request_watch: bool) -> Result<Self, PagedDocumentError> {
        let path = path.to_path_buf();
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
        #[cfg(windows)]
        let (metadata, change_watch, fallback) = if metadata.len() > SOURCE_FULL_VERIFY_BYTES {
            let watch = _request_watch
                .then(|| gmark_file_platform::FileChangeWatch::open(&file, &path))
                .flatten()
                .map(Arc::new);
            let fallback = if watch.is_none() {
                let fence = gmark_file_platform::FileChangeWatch::read_fence(&file, &path).ok_or_else(
                    || PagedDocumentError::Io {
                        path: path.clone(),
                        source: std::io::Error::new(
                            std::io::ErrorKind::WouldBlock,
                            "cannot establish a stable file baseline while another writer is active",
                        ),
                    },
                )?;
                Some(Arc::new(FallbackState::new(fence)))
            } else {
                None
            };
            let metadata = file.metadata().map_err(|source| PagedDocumentError::Io {
                path: path.clone(),
                source,
            })?;
            (metadata, watch, fallback)
        } else {
            (metadata, None, None)
        };
        let modified_nanos = metadata
            .modified()
            .ok()
            .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|value| value.as_nanos());
        let len = metadata.len();
        let opened_version = SourceVersion {
            len,
            modified_nanos,
            change_marker: file_change_marker(&file, &metadata),
        };
        let page_hashes = if len <= SOURCE_FULL_VERIFY_BYTES {
            Some(Arc::from(compute_page_hashes(&file, &path, len, None)?))
        } else {
            None
        };
        let opened_identity = FileIdentity {
            path: std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone()),
            len,
            modified_nanos,
            os_file_id: file_id::get_file_id(&path).ok(),
        };
        let source = Self {
            path,
            file: Arc::new(file),
            opened_len: len,
            base_offset: 0,
            opened_identity,
            opened_version,
            page_hashes,
            #[cfg(windows)]
            change_watch,
            #[cfg(windows)]
            fallback,
            indexed_digest: Arc::new(Mutex::new(None)),
            cache: Arc::new(Mutex::new(PageCache::default())),
        };
        Ok(source)
    }
}
