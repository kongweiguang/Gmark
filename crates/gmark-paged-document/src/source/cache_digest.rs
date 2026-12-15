// @author kongweiguang

use sha2::{Digest, Sha256};

use super::{FileDigest, FileSource, PagedDocumentError};

impl FileSource {
    /// Reuse a verified scan or hash every byte before trusting a cross-session index.
    /// Check cancellation between blocks so closing a large document does not pin the worker.
    pub(crate) fn cache_content_digest(
        &self,
        cancellation: &crate::SearchCancellation,
    ) -> Result<FileDigest, PagedDocumentError> {
        if cancellation.is_cancelled() {
            return Err(PagedDocumentError::Cancelled);
        }
        self.ensure_unmodified()?;
        if let Some(digest) = self.indexed_digest() {
            return Ok(digest);
        }
        let mut hasher = Sha256::new();
        let mut offset = 0u64;
        let mut buffer = vec![0; 256 * 1024];
        while offset < self.opened_len {
            if cancellation.is_cancelled() {
                return Err(PagedDocumentError::Cancelled);
            }
            let count = (self.opened_len - offset).min(buffer.len() as u64) as usize;
            self.read_exact_at(offset, &mut buffer[..count])?;
            hasher.update(&buffer[..count]);
            offset += count as u64;
        }
        if cancellation.is_cancelled() {
            return Err(PagedDocumentError::Cancelled);
        }
        let digest = hasher.finalize().into();
        self.record_indexed_digest(digest)?;
        Ok(digest)
    }
}
