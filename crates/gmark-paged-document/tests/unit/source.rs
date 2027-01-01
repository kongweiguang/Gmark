// @author kongweiguang

use super::PageCache;
use std::sync::Arc;

#[path = "source_generation.rs"]
mod generation;

fn page(value: u8) -> Arc<[u8]> {
    Arc::from([value])
}

#[test]
fn mature_lru_keeps_recent_hits_and_evicts_the_oldest_page() {
    let mut cache = PageCache::with_capacity(2);
    cache.insert(1, page(1));
    cache.insert(2, page(2));

    assert_eq!(cache.get(1).as_deref(), Some([1].as_slice()));
    cache.insert(3, page(3));

    assert!(cache.get(2).is_none());
    assert_eq!(cache.get(1).as_deref(), Some([1].as_slice()));
    assert_eq!(cache.get(3).as_deref(), Some([3].as_slice()));
    assert_eq!(cache.len(), 2);
}

#[cfg(windows)]
#[test]
/// Readers who have already opened the file and are allowed to delete it still need to follow the atomic replacement path. The saving semantics cannot be changed due to repeated attempts.
fn shared_source_allows_atomic_replacement_while_open() {
    use std::io::Write;

    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("source.txt");
    std::fs::write(&path, b"old").expect("write source");
    let source = super::super::FileSource::open(&path).expect("open source");
    let mut temporary = tempfile::NamedTempFile::new_in(directory.path()).expect("temp file");
    temporary.write_all(b"new").expect("write replacement");
    temporary.as_file().sync_all().expect("sync replacement");
    let temporary_path = temporary.into_temp_path();

    super::replace_existing_windows(
        &temporary_path,
        &path,
        None,
        &super::super::SearchCancellation::default(),
    )
    .expect("replace open source");
    assert_eq!(std::fs::read(&path).expect("read replacement"), b"new");
    drop(source);
}

#[cfg(windows)]
#[test]
/// After releasing the handle that is prohibited from being shared during the retreat period, the summary remains unchanged, allowing for the next atomic attempt.
fn windows_replace_retries_after_sharing_lock_is_released() {
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;

    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;

    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("source.txt");
    std::fs::write(&path, b"old").expect("write source");
    let mut temporary = tempfile::NamedTempFile::new_in(directory.path()).expect("temp file");
    temporary.write_all(b"new").expect("write replacement");
    temporary.as_file().sync_all().expect("sync replacement");
    let temporary_path = temporary.into_temp_path();
    let mut blocker = Some(
        OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&path)
            .expect("open deny-delete handle"),
    );
    let original_identity = super::super::FileSource::open(&path)
        .expect("open source identity")
        .identity()
        .expect("read source identity");
    let expected_digest = super::super::file_content_digest(&path).expect("digest source");
    let mut delays = Vec::new();

    super::replace_existing_windows_with_retry(
        &temporary_path,
        &path,
        &original_identity,
        Some(&expected_digest),
        &super::super::SearchCancellation::default(),
        super::replace_existing_windows_once,
        |delay| {
            delays.push(delay);
            drop(blocker.take());
        },
    )
    .expect("replace after releasing transient lock");

    assert_eq!(delays, [std::time::Duration::from_millis(20)]);
    assert_eq!(std::fs::read(&path).expect("read replacement"), b"new");
}

#[cfg(windows)]
#[test]
/// When the deletion and sharing of files are permanently prohibited, it is necessary to keep the original file names. The TempPath will then be used to clean up any unsubmitted temporary files.
fn windows_persist_gives_up_on_permanent_sharing_lock() {
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;

    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;

    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("source.txt");
    std::fs::write(&path, b"old").expect("write source");
    let mut temporary = tempfile::NamedTempFile::new_in(directory.path()).expect("temp file");
    temporary.write_all(b"new").expect("write replacement");
    temporary.as_file().sync_all().expect("sync replacement");
    let temporary_path = temporary.path().to_path_buf();
    let blocker = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&path)
        .expect("open deny-delete handle");

    let result = super::persist_temporary(
        temporary,
        &path,
        &super::super::SearchCancellation::default(),
    );

    let error = result.expect_err("permanent sharing lock should fail without replacing");
    assert!(matches!(
        &error,
        super::super::PagedDocumentError::Persist { .. }
    ));
    assert!(
        !error.target_may_have_changed(),
        "confirmed no-commit failure should keep the retry-save UI"
    );
    assert_eq!(std::fs::read(&path).expect("read original"), b"old");
    assert!(!temporary_path.exists(), "failed temp must be removed");
    drop(blocker);
}

#[cfg(windows)]
#[test]
/// If the target identity changes after a first transient error, it is necessary to stop the process before attempting to perform another ReplaceFile operation. The external content should be retained in its original state.
fn windows_replace_retry_refuses_a_changed_destination() {
    use std::io::Write;

    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("source.txt");
    std::fs::write(&path, b"old").expect("write source");
    let mut temporary = tempfile::NamedTempFile::new_in(directory.path()).expect("temp file");
    temporary.write_all(b"new").expect("write replacement");
    temporary.as_file().sync_all().expect("sync replacement");
    let original_identity = super::super::FileSource::open(&path)
        .expect("open source identity")
        .identity()
        .expect("read source identity");
    let mut attempts = 0;
    let mut delays = Vec::new();

    let result = super::replace_existing_windows_with_retry(
        temporary.path(),
        &path,
        &original_identity,
        None,
        &super::super::SearchCancellation::default(),
        |_, destination| {
            attempts += 1;
            std::fs::write(destination, b"external")?;
            Err(std::io::Error::from_raw_os_error(1175))
        },
        |delay| delays.push(delay),
    );

    let error = super::windows_persist_error(
        &path,
        result.expect_err("changed destination must refuse retry"),
    );
    assert!(matches!(
        error,
        super::super::PagedDocumentError::SourceChanged
    ));
    assert_eq!(attempts, 1);
    assert_eq!(delays, [std::time::Duration::from_millis(20)]);
    assert_eq!(
        std::fs::read(&path).expect("read external change"),
        b"external"
    );
}

#[cfg(windows)]
#[test]
/// When replacing the system call returns an uncertain error, even if cancellation occurs simultaneously, the conflict refresh signal must be retained.
fn windows_replace_preserves_uncertain_error_after_cancellation() {
    use std::io::Write;

    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("source.txt");
    std::fs::write(&path, b"old").expect("write source");
    let mut temporary = tempfile::NamedTempFile::new_in(directory.path()).expect("temp file");
    temporary.write_all(b"new").expect("write replacement");
    temporary.as_file().sync_all().expect("sync replacement");
    let original_identity = super::super::FileSource::open(&path)
        .expect("open source identity")
        .identity()
        .expect("read source identity");
    let cancellation = super::super::SearchCancellation::default();
    let mut attempts = 0;

    let result = super::replace_existing_windows_with_retry(
        temporary.path(),
        &path,
        &original_identity,
        None,
        &cancellation,
        |_, _| {
            attempts += 1;
            cancellation.cancel();
            Err(std::io::Error::from_raw_os_error(1176))
        },
        |_| panic!("uncertain errors must not enter the retry wait"),
    );

    let error = super::windows_persist_error(
        &path,
        result.expect_err("uncertain replacement error must be preserved"),
    );
    assert_eq!(attempts, 1);
    match &error {
        super::super::PagedDocumentError::Persist { source, .. } => {
            assert_eq!(source.raw_os_error(), Some(1176));
        }
        error => panic!("expected persist error, received {error:?}"),
    }
    assert!(error.target_may_have_changed());
}

#[cfg(windows)]
#[test]
/// Even if 1175 continues to appear, only the first attempt and three bounded retries will be performed.
fn windows_replace_retry_has_a_fixed_attempt_budget() {
    use std::io::Write;

    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("source.txt");
    std::fs::write(&path, b"old").expect("write source");
    let mut temporary = tempfile::NamedTempFile::new_in(directory.path()).expect("temp file");
    temporary.write_all(b"new").expect("write replacement");
    temporary.as_file().sync_all().expect("sync replacement");
    let original_identity = super::super::FileSource::open(&path)
        .expect("open source identity")
        .identity()
        .expect("read source identity");
    let mut attempts = 0;
    let mut delays = Vec::new();

    let result = super::replace_existing_windows_with_retry(
        temporary.path(),
        &path,
        &original_identity,
        None,
        &super::super::SearchCancellation::default(),
        |_, _| {
            attempts += 1;
            Err(std::io::Error::from_raw_os_error(1175))
        },
        |delay| delays.push(delay),
    );

    let error = super::windows_persist_error(&path, result.expect_err("retry budget exhausted"));
    assert!(!error.target_may_have_changed());
    let source = match &error {
        super::super::PagedDocumentError::Persist { source, .. } => source,
        error => panic!("expected confirmed non-commit error, received {error:?}"),
    };
    let cause = source.get_ref().expect("non-commit marker");
    let original = std::error::Error::source(cause)
        .expect("original ReplaceFile error")
        .downcast_ref::<std::io::Error>()
        .expect("original I/O error");
    assert_eq!(original.raw_os_error(), Some(1175));
    assert_eq!(attempts, 4);
    assert_eq!(
        delays,
        [
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(40),
            std::time::Duration::from_millis(80),
        ]
    );
    assert_eq!(std::fs::read(&path).expect("read original"), b"old");
}

#[cfg(windows)]
#[test]
/// During the retreat, the cancel operation must prevent the second replacement. The original target should be retained, and the temporary storage path should be cleaned up properly.
fn windows_replace_cancellation_keeps_original_and_cleans_temporary() {
    use std::io::Write;

    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("source.txt");
    std::fs::write(&path, b"old").expect("write source");
    let mut temporary = tempfile::NamedTempFile::new_in(directory.path()).expect("temp file");
    temporary.write_all(b"new").expect("write replacement");
    temporary.as_file().sync_all().expect("sync replacement");
    let temporary_path = temporary.into_temp_path();
    let staged_path = temporary_path.to_path_buf();
    let original_identity = super::super::FileSource::open(&path)
        .expect("open source identity")
        .identity()
        .expect("read source identity");
    let cancellation = super::super::SearchCancellation::default();
    let mut attempts = 0;

    let result = super::replace_existing_windows_with_retry(
        &temporary_path,
        &path,
        &original_identity,
        None,
        &cancellation,
        |_, _| {
            attempts += 1;
            Err(std::io::Error::from_raw_os_error(1175))
        },
        |_| cancellation.cancel(),
    );

    let source = result.expect_err("cancelled retry");
    assert_eq!(source.kind(), std::io::ErrorKind::Interrupted);
    assert!(matches!(
        super::windows_persist_error(&path, source),
        super::super::PagedDocumentError::Cancelled
    ));
    assert_eq!(attempts, 1);
    assert_eq!(std::fs::read(&path).expect("read original"), b"old");
    drop(temporary_path);
    assert!(!staged_path.exists(), "cancelled temp must be removed");
}

#[cfg(windows)]
#[test]
/// When the cancel operation is performed before replacement, the cancel result of the domain should be returned. Additionally, no temporary files should remain on the disk.
fn windows_persist_cancelled_before_replace_keeps_original_and_cleans_temporary() {
    use std::io::Write;

    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("source.txt");
    std::fs::write(&path, b"old").expect("write source");
    let mut temporary = tempfile::NamedTempFile::new_in(directory.path()).expect("temp file");
    temporary.write_all(b"new").expect("write replacement");
    temporary.as_file().sync_all().expect("sync replacement");
    let temporary_path = temporary.path().to_path_buf();
    let cancellation = super::super::SearchCancellation::default();
    cancellation.cancel();

    let result = super::persist_temporary(temporary, &path, &cancellation);

    assert!(matches!(
        result,
        Err(super::super::PagedDocumentError::Cancelled)
    ));
    assert_eq!(std::fs::read(&path).expect("read original"), b"old");
    assert!(!temporary_path.exists(), "cancelled temp must be removed");
}

#[cfg(windows)]
#[test]
/// On every backoff step and when the retry budget is exhausted, detect in-place rewrites with the same length, mtime, and FileId to avoid overwriting external content.
fn windows_replace_retry_refuses_same_identity_content_rewrite() {
    use std::io::Write;

    // Each time it fails, an overwrite is triggered. There are three retries, followed by a review when the budget runs out.
    for rewrite_on_attempt in 1..=4 {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("source.txt");
        std::fs::write(&path, b"abc").expect("write source");
        let mut temporary = tempfile::NamedTempFile::new_in(directory.path()).expect("temp file");
        temporary.write_all(b"new").expect("write replacement");
        temporary.as_file().sync_all().expect("sync replacement");
        let original_identity = super::super::FileSource::open(&path)
            .expect("open source identity")
            .identity()
            .expect("read source identity");
        assert!(
            original_identity.os_file_id.is_some(),
            "test requires FileId"
        );
        let expected_digest = super::super::file_content_digest(&path).expect("digest source");
        let original_modified = std::fs::metadata(&path)
            .expect("source metadata")
            .modified()
            .expect("source mtime");
        let mut attempts = 0;
        let mut delays = Vec::new();

        let result = super::replace_existing_windows_with_retry(
            temporary.path(),
            &path,
            &original_identity,
            Some(&expected_digest),
            &super::super::SearchCancellation::default(),
            |source, destination| {
                attempts += 1;
                if attempts == rewrite_on_attempt {
                    std::fs::write(destination, b"xyz")?;
                    std::fs::OpenOptions::new()
                        .write(true)
                        .open(destination)?
                        .set_modified(original_modified)?;
                }
                if attempts <= rewrite_on_attempt {
                    Err(std::io::Error::from_raw_os_error(1175))
                } else {
                    super::replace_existing_windows_once(source, destination)
                }
            },
            |delay| delays.push(delay),
        );

        let error = super::windows_persist_error(
            &path,
            result.expect_err("content change with same identity must refuse retry"),
        );
        assert!(matches!(
            error,
            super::super::PagedDocumentError::SourceChanged
        ));
        assert_eq!(attempts, rewrite_on_attempt);
        assert_eq!(
            delays,
            super::WINDOWS_REPLACE_RETRY_DELAYS[..rewrite_on_attempt.min(3)]
        );
        assert_eq!(
            super::super::FileSource::open(&path)
                .expect("open rewritten identity")
                .identity()
                .expect("read rewritten identity"),
            original_identity,
            "test must exercise the digest check rather than identity mismatch"
        );
        assert_eq!(std::fs::read(&path).expect("read external rewrite"), b"xyz");
        assert!(temporary.path().is_file(), "replacement must remain staged");
    }
}

#[test]
fn small_verified_file_source_hits_lru_cache_and_clears_on_adopt_metadata() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("cached-small.txt");
    std::fs::write(&path, vec![b'a'; 512 * 1024]).expect("write small file");

    let mut source = super::super::FileSource::open(&path).expect("open source");
    assert_eq!(source.cache_stats().resident_pages, 0);
    assert_eq!(source.read_range(0, 16).expect("first read"), [b'a'; 16]);
    assert_eq!(source.cache_stats().resident_pages, 1);
    // Repeated read must reuse the resident LRU entry rather than adding duplicates.
    assert_eq!(source.read_range(0, 16).expect("cached read"), [b'a'; 16]);
    assert_eq!(source.cache_stats().resident_pages, 1);
    // Adopting a metadata update clears cached pages so subsequent reads re-verify hashes.
    source.adopt_current_metadata_version();
    assert_eq!(source.cache_stats().resident_pages, 0);
}
