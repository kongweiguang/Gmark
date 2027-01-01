// @author kongweiguang

use super::*;

/// Replace all temporary files in the same directory that have been flushed using fsync with the target files.
///
/// In Windows, the general rename/persist mechanism may return AccessDenied when the target is
/// still being edited by another snapshot. Currently, the existing target has been upgraded to a
/// safer ReplaceFileW encapsulation. When saving as a new target, it reverts back to MoveFileExW.
/// The cancel token overwrites the bounded retry wait, and before giving up, TempPath will still
/// clean up any uncommitted temporary files. The caller without an abstract retains the original
/// semantics.
#[cfg(windows)]
pub(crate) fn persist_temporary(
    temporary: tempfile::NamedTempFile,
    path: &Path,
    cancellation: &crate::SearchCancellation,
) -> Result<(), PagedDocumentError> {
    persist_temporary_with_digest(temporary, path, None, cancellation)
}

/// Pass the validated digest to Windows for retrying, to avoid overwriting by the same identity during the retrial period.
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

/// Reserve the uncertain errors of ReplaceFile, and send the canceled and externally rewritten data that has been confirmed by private markers to the corresponding process.
#[cfg(windows)]
pub(super) fn windows_persist_error(path: &Path, source: std::io::Error) -> PagedDocumentError {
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

/// The existing target has been successfully replaced using the ReplaceFileW atomic operation, and
/// bounded retries are performed for the temporary lock. Before each retry, the original target is
/// rechecked, the file is saved in a temporary location, and an optional summary is generated. For
/// paths that cannot be passed through the Winsafe string interface, the Save As atomic fallback
/// method can still be used.
#[cfg(windows)]
pub(super) fn replace_existing_windows(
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
    let original_marker = windows_file_change_marker(destination_path);
    replace_existing_windows_with_retry_marker(
        source_path,
        destination_path,
        &original_identity,
        original_marker,
        expected_digest,
        cancellation,
        replace_existing_windows_once,
        std::thread::sleep,
    )
}

#[cfg(windows)]
pub(super) const WINDOWS_REPLACE_RETRY_DELAYS: [std::time::Duration; 3] = [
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

/// When the identity query fails, the underlying OS error is retained, which helps to distinguish between shared conflicts and other reasons that cannot be resolved through retrying.
#[cfg(windows)]
fn windows_file_identity(path: &Path) -> std::io::Result<FileIdentity> {
    FileSource::open(path)
        .and_then(|source| source.identity())
        .map_err(|error| match error {
            PagedDocumentError::Io { source, .. } => source,
            error => std::io::Error::other(error),
        })
}

/// Retrieves the time taken to read the file's kernel structure. If possible, a O(1) check is performed during retries to ensure that no in-place modifications have occurred, thereby avoiding the need for repeated SHA-256 hashing of the entire file.
#[cfg(windows)]
fn windows_file_change_marker(path: &Path) -> Option<i128> {
    FileSource::open(path).ok()?.current_change_marker()
}

/// Compatible with the original 7 test entries. Delegated to implementations that support change_marker (if no marker is used, it will be returned for review in the summary).
#[cfg(all(test, windows))]
pub(super) fn replace_existing_windows_with_retry(
    source: &Path,
    destination: &Path,
    original_identity: &FileIdentity,
    expected_digest: Option<&FileDigest>,
    cancellation: &crate::SearchCancellation,
    replace: impl FnMut(&Path, &Path) -> std::io::Result<()>,
    wait: impl FnMut(std::time::Duration),
) -> std::io::Result<()> {
    replace_existing_windows_with_retry_marker(
        source,
        destination,
        original_identity,
        None,
        expected_digest,
        cancellation,
        replace,
        wait,
    )
}

/// Only retry for Win32 errors that can still be attempted safely. The number of retries and the
/// total delay time are fixed, and cancellation is checked before attempting. Skip full hashing if
/// the kernel change time remains unchanged; otherwise, perform a summary review.
#[cfg(windows)]
pub(super) fn replace_existing_windows_with_retry_marker(
    source: &Path,
    destination: &Path,
    original_identity: &FileIdentity,
    original_marker: Option<i128>,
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
                        original_marker,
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
                    original_marker,
                    expected_digest,
                )?;
                retries += 1;
            }
        }
    }
}

/// After each avoidance, it is necessary to verify the target's identity, temporarily store files, and record the time and summary of changes. This helps prevent overwriting from occurring due to the same identity being rewritten.
#[cfg(windows)]
fn verify_windows_replace_retry_state(
    source: &Path,
    destination: &Path,
    original_identity: &FileIdentity,
    original_marker: Option<i128>,
    expected_digest: Option<&FileDigest>,
) -> std::io::Result<()> {
    let opened = match FileSource::open(destination) {
        Ok(opened) => opened,
        Err(PagedDocumentError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::NotFound =>
        {
            return Err(windows_replace_source_changed());
        }
        Err(PagedDocumentError::Io { source, .. }) => return Err(source),
        Err(error) => return Err(std::io::Error::other(error)),
    };
    let current_identity = opened.identity().map_err(|error| match error {
        PagedDocumentError::Io { source, .. } => source,
        error => std::io::Error::other(error),
    })?;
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
    let marker_unchanged =
        original_marker.is_some() && opened.current_change_marker() == original_marker;
    if !marker_unchanged {
        verify_windows_replace_digest(destination, expected_digest)?;
    }
    Ok(())
}

/// Only when there is a baseline summary, will the target be read. If there are any changes in the content or the target disappears, a conflict process will be initiated. Other I/O errors remain unchanged.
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

/// Only cases where there is a conflict between sharing/locking operations and the inability to delete the old target using ReplaceFile are considered retryable. Other errors may have exceeded the boundaries of replacement.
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

/// Isolate the real atoms from the API, and reuse the UTF-16 encoding defined by `gmark-file-platform` in `ReplaceFileW`.
#[cfg(windows)]
pub(super) fn replace_existing_windows_once(
    source: &Path,
    destination: &Path,
) -> std::io::Result<()> {
    gmark_file_platform::replace_file_atomic_once(source, destination)
}

/// Use "Interrupted" to represent attempts at canceling replacements; map the persistence boundary back to domain cancellation errors and clean up temporary files.
#[cfg(windows)]
fn windows_replace_cancelled() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::Interrupted, AtomicReplacementCancelled)
}

/// Mark identity changes with private reasons, causing the persistence boundary to return SourceChanged and enter the existing conflict resolution process.
#[cfg(windows)]
fn windows_replace_source_changed() -> std::io::Error {
    std::io::Error::other(AtomicReplacementSourceChanged)
}
