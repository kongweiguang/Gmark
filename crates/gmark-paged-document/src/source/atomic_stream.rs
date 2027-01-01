// @author kongweiguang

use super::*;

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

/// A unified streaming atomic write entry: It validates the expected disk identity with the
/// original content summary, and returns the new identity along with the actual written bytes.
/// Streaming calculations are synchronized during the writing of the temporary file; no additional
/// data is read from the temporary file, nor is the entire encoded output retained. In Windows,
/// retries use the expected summary.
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
    let mut staged_change_marker: Option<i128> = None;
    if let Some(expected) = expected_identity {
        let opened = FileSource::open(path)?;
        let current = opened.identity()?;
        if !identity_matches(expected, &current) {
            return Err(PagedDocumentError::SourceChanged);
        }
        staged_change_marker = opened.current_change_marker();
    }
    if let Some(expected) = expected_digest {
        verify_file_digest(path, expected)?;
        if staged_change_marker.is_none() {
            staged_change_marker = FileSource::open(path)
                .ok()
                .and_then(|s| s.current_change_marker());
        }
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
    let mut marker_stable = false;
    if let Some(expected) = expected_identity {
        let opened = FileSource::open(path)?;
        let current = opened.identity()?;
        if !identity_matches(expected, &current) {
            return Err(PagedDocumentError::SourceChanged);
        }
        marker_stable = staged_change_marker.is_some()
            && opened.current_change_marker() == staged_change_marker;
    }
    // The full SHA-256 hash is only recalculated when there are any changes to the kernel configuration. This prevents the need to save large files three times, thereby avoiding unnecessary disk read operations.
    if let Some(expected) = expected_digest
        && !marker_stable
    {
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

/// Write-once synchronization is used for cumulative SHA-256 calculations, avoiding the need to read the entire file again to obtain the persistent disk content summary.
struct HashingWriter<'a> {
    inner: &'a mut dyn Write,
    hasher: Sha256,
}

impl<'a> HashingWriter<'a> {
    /// Bind the temporary file output stream and initialize the summarizer.
    fn new(inner: &'a mut dyn Write) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
        }
    }

    /// Returns a summary of the bytes that have been written. The caller can read this information only after the writer has completed its operation.
    fn finalize(self) -> FileDigest {
        self.hasher.finalize().into()
    }
}

impl Write for HashingWriter<'_> {
    /// Only the actual bytes written are preserved in the summary, and the short write remains consistent with the content stored on the disk.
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
