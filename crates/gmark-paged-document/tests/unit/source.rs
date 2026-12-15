// @author kongweiguang

use super::PageCache;
use std::sync::Arc;

/// A sequential scanner must stay bound to the original file after path replacement.
#[test]
fn sequential_reader_preserves_open_file_generation() {
    use std::io::Read;

    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("source.txt");
    std::fs::write(&path, b"original").expect("write source");
    let source = super::FileSource::open(&path).expect("open source");
    std::fs::rename(&path, directory.path().join("old.txt")).expect("move original");
    std::fs::write(&path, b"replaced").expect("write replacement");
    let mut reader = source.reader();
    let mut text = String::new();
    reader.read_to_string(&mut text).expect("read original");
    assert_eq!(text, "original");
}

/// Index offsets and displayed table rows must continue to refer to the same opened file.
#[test]
fn table_indexes_preserve_open_file_generation() {
    let directory = tempfile::tempdir().expect("tempdir");
    let markdown_path = directory.path().join("table.md");
    std::fs::write(&markdown_path, "| A | B |\n|---|---|\n| old | row |\n")
        .expect("write markdown");
    let markdown = super::FileSource::open(&markdown_path).expect("open markdown");
    let lines = crate::LineIndex::build(&markdown).expect("build lines");
    let table = crate::MarkdownTableIndex::detect(&markdown, lines)
        .expect("detect table")
        .expect("table");
    std::fs::rename(&markdown_path, directory.path().join("old.md")).expect("move markdown");
    std::fs::write(&markdown_path, "| A | B |\n|---|---|\n| new | row |\n")
        .expect("replace markdown");
    assert_eq!(
        table.read_rows(0, 1).expect("read markdown row")[0].cells,
        ["old", "row"]
    );

    let csv_path = directory.path().join("table.csv");
    std::fs::write(&csv_path, "A,B\nold,row\n").expect("write csv");
    let csv = super::FileSource::open(&csv_path).expect("open csv");
    let table = crate::DelimitedIndex::build(&csv, crate::DelimitedIndexOptions::default())
        .expect("build csv");
    std::fs::rename(&csv_path, directory.path().join("old.csv")).expect("move csv");
    std::fs::write(&csv_path, "A,B\nnew,row\n").expect("replace csv");
    assert_eq!(
        table.read_records(0, 1).expect("read csv row")[0].fields,
        ["old", "row"]
    );
}

/// JSON checkpoints must resolve against the file generation that produced them.
#[test]
fn json_index_preserves_open_file_generation() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("data.json");
    std::fs::write(&path, r#"{"long":[1,2],"b":3}"#).expect("write json");
    let source = super::FileSource::open(&path).expect("open json");
    let options = crate::JsonIndexOptions::default();
    let index = crate::JsonIndex::build(&source, options).expect("build json index");
    let original_range = index.item_range(0).expect("original range");
    std::fs::rename(&path, directory.path().join("old.json")).expect("move json");
    std::fs::write(&path, r#"{"x":0,"y":[1,2]}"#).expect("replace json");
    assert_eq!(index.item_range(0).expect("stable range"), original_range);
    let child = index
        .child_index(0, options)
        .expect("child index")
        .expect("array child");
    assert_eq!(child.item_count(), 2);
}

/// A cached line index cannot treat unchanged metadata and sampled bytes as a full-content match.
#[test]
fn cached_line_index_rejects_unsampled_same_metadata_rewrite() {
    use std::io::{Seek, SeekFrom, Write};

    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("cached-lines.txt");
    let cache = directory.path().join("cache");
    std::fs::write(&path, vec![b'a'; 5 * 1024 * 1024]).expect("write source");
    let source = super::FileSource::open(&path).expect("open source");
    let first = crate::LineIndex::build_cached(&source, &cache).expect("build cached index");
    assert_eq!(first.line_count(), 1);
    let modified = std::fs::metadata(&path)
        .expect("metadata")
        .modified()
        .expect("mtime");
    let mut writer = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open writer");
    writer.seek(SeekFrom::Start(1024 * 1024)).expect("seek");
    writer.write_all(b"\n").expect("replace byte");
    writer.flush().expect("flush");
    writer.set_modified(modified).expect("restore mtime");
    drop(writer);
    let current = super::FileSource::open(&path).expect("reopen source");
    let rebuilt = crate::LineIndex::build_cached(&current, &cache).expect("load current index");
    assert_eq!(rebuilt.line_count(), 2);
}

/// JSON and CSV caches must be invalidated by an unsampled change with a restored mtime.
#[test]
fn cached_structured_indexes_reject_unsampled_same_metadata_rewrite() {
    use std::io::{Seek, SeekFrom, Write};

    let directory = tempfile::tempdir().expect("tempdir");
    let cache = directory.path().join("cache");
    for (name, is_json) in [("data.json", true), ("data.csv", false)] {
        let path = directory.path().join(name);
        let mut data = vec![b' '; 512 * 1024];
        if is_json {
            data[0] = b'[';
            let end = data.len();
            data[end - 2..].copy_from_slice(b"0]");
        } else {
            data[..4].copy_from_slice(b"A,B\n");
            let end = data.len();
            data[end - 1] = b'\n';
        }
        std::fs::write(&path, data).expect("write source");
        let source = super::FileSource::open(&path).expect("open source");
        if is_json {
            let index =
                crate::JsonIndex::build_cached(&source, crate::JsonIndexOptions::default(), &cache)
                    .expect("cache json");
            assert_eq!(index.item_count(), 1);
        } else {
            let index = crate::DelimitedIndex::build_cached(
                &source,
                crate::DelimitedIndexOptions::default(),
                &cache,
            )
            .expect("cache csv");
            assert_eq!(index.record_count(), 1);
        }
        let modified = std::fs::metadata(&path)
            .expect("metadata")
            .modified()
            .expect("mtime");
        let mut writer = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open writer");
        writer.seek(SeekFrom::Start(128 * 1024)).expect("seek");
        writer
            .write_all(if is_json { b"0," } else { b"\n " })
            .expect("rewrite");
        writer.flush().expect("flush");
        writer.set_modified(modified).expect("restore mtime");
        drop(writer);
        let current = super::FileSource::open(&path).expect("reopen source");
        if is_json {
            let index = crate::JsonIndex::build_cached(
                &current,
                crate::JsonIndexOptions::default(),
                &cache,
            )
            .expect("rebuild json");
            assert_eq!(index.item_count(), 2);
        } else {
            let index = crate::DelimitedIndex::build_cached(
                &current,
                crate::DelimitedIndexOptions::default(),
                &cache,
            )
            .expect("rebuild csv");
            assert_eq!(index.record_count(), 2);
        }
    }
}

/// Even identical metadata must not hide an in-place write on an open writer.
#[cfg(windows)]
#[test]
fn large_source_rejects_write_when_metadata_cannot_distinguish_generations() {
    use std::io::{Seek, SeekFrom, Write};

    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("same-metadata.txt");
    std::fs::write(&path, vec![b'a'; 5 * 1024 * 1024]).expect("write source");
    let mut source = super::FileSource::open(&path).expect("open source");
    assert_eq!(source.read_range(0, 8).expect("cache page"), b"aaaaaaaa");
    let mut writer = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open writer");
    writer.seek(SeekFrom::Start(1024 * 1024)).expect("seek");
    writer.write_all(b"Z").expect("rewrite");
    writer.flush().expect("flush");

    // Simulate filesystems that report the same length, mtime and change time.
    source.adopt_current_metadata_version();
    assert!(matches!(
        source.read_range(0, 8),
        Err(super::PagedDocumentError::SourceChanged)
    ));
    assert!(matches!(
        source.read_range(1024 * 1024, 1024 * 1024 + 8),
        Err(super::PagedDocumentError::SourceChanged)
    ));
}

/// A writer already open at source creation must still invalidate subsequent reads.
#[cfg(windows)]
#[test]
fn large_source_tracks_writes_from_preexisting_handle() {
    use std::io::{Seek, SeekFrom, Write};

    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("open-writer.txt");
    std::fs::write(&path, vec![b'a'; 5 * 1024 * 1024]).expect("write source");
    let mut writer = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open writer");
    let mut source = super::FileSource::open(&path).expect("open source");
    assert_eq!(
        source.read_range(0, 8).expect("read before write"),
        b"aaaaaaaa"
    );
    writer.seek(SeekFrom::Start(1024 * 1024)).expect("seek");
    writer.write_all(b"Z").expect("rewrite");
    writer.flush().expect("flush");
    source.adopt_current_metadata_version();
    assert!(matches!(
        source.read_range(0, 8),
        Err(super::PagedDocumentError::SourceChanged)
    ));
}

/// A missing filesystem change watch must never turn into an unverified large-file read.
#[cfg(windows)]
#[test]
fn large_source_without_change_watch_fails_closed() {
    use std::io::Read;

    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("no-watch.txt");
    std::fs::write(&path, vec![b'a'; 5 * 1024 * 1024]).expect("write source");
    let mut source = super::FileSource::open(&path).expect("open source");
    source.change_watch = None;
    assert!(matches!(
        source.read_range(0, 8),
        Err(super::PagedDocumentError::Io { source, .. }) if source.kind() == std::io::ErrorKind::Unsupported
    ));
    let error = source
        .reader()
        .read(&mut [0; 8])
        .expect_err("stream must also fail closed");
    assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
}

/// Independent readers and clones must all see the same write even when metadata is unchanged.
#[cfg(windows)]
#[test]
fn large_source_notifies_all_open_readers() {
    use std::io::{Seek, SeekFrom, Write};

    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("multiple-readers.txt");
    std::fs::write(&path, vec![b'a'; 5 * 1024 * 1024]).expect("write source");
    let mut first = super::FileSource::open(&path).expect("open first");
    let first_clone = first.clone();
    let mut second = super::FileSource::open(&path).expect("open second");
    assert_eq!(first.read_range(0, 8).expect("first read"), b"aaaaaaaa");
    assert_eq!(second.read_range(0, 8).expect("second read"), b"aaaaaaaa");
    let mut writer = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open writer");
    writer.seek(SeekFrom::Start(1024 * 1024)).expect("seek");
    writer.write_all(b"Z").expect("rewrite");
    writer.flush().expect("flush");
    first.adopt_current_metadata_version();
    second.adopt_current_metadata_version();
    for source in [&first, &first_clone, &second] {
        assert!(matches!(
            source.read_range(0, 8),
            Err(super::PagedDocumentError::SourceChanged)
        ));
    }
}

/// A metadata-only update acknowledged by the controller keeps unchanged text readable.
#[cfg(windows)]
#[test]
fn large_source_can_adopt_a_metadata_only_update() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("touch.txt");
    std::fs::write(&path, vec![b'a'; 5 * 1024 * 1024]).expect("write source");
    let mut source = super::FileSource::open(&path).expect("open source");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open metadata handle");
    file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(2))
        .expect("set time");
    drop(file);
    source.adopt_current_metadata_version();
    assert_eq!(
        source.read_range(0, 8).expect("read unchanged content"),
        b"aaaaaaaa"
    );
}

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
/// 已打开且允许 delete sharing 的 reader 仍必须走原子替换路径，不能因重试改变保存语义。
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
/// 退避期间释放禁止 delete sharing 的句柄后，摘要未变应允许下一次原子尝试。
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
/// 持续禁止 delete sharing 时必须保留原文，并由 TempPath 清理未提交的暂存文件。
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
/// 首次瞬态错误后若目标身份变化，必须在下一次 ReplaceFile 前停止，保留外部内容。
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
/// 替换系统调用返回不确定错误时，即使取消同时到达也必须保留冲突刷新信号。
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
/// 即使 1175 持续出现，也只能执行初次尝试加三次有界重试。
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
/// 退避中取消必须阻止第二次替换，保留原目标并让暂存路径正常清理。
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
/// 替换前已取消时应返回领域取消结果，且不得让暂存文件遗留在磁盘。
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
/// 每次退避及预算耗尽时都要识别同长度、同 mtime、同 FileId 的原位改写，避免覆盖外部内容。
fn windows_replace_retry_refuses_same_identity_content_rewrite() {
    use std::io::Write;

    // 在每次失败后分别触发改写，覆盖三次退避复核及最后的预算耗尽复核。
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
