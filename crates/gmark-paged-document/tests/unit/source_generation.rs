// @author kongweiguang

/// A sequential scanner must stay bound to the original file after path replacement.
#[test]
fn sequential_reader_preserves_open_file_generation() {
    use std::io::Read;

    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("source.txt");
    std::fs::write(&path, b"original").expect("write source");
    let source = super::super::FileSource::open(&path).expect("open source");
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
    let markdown = super::super::FileSource::open(&markdown_path).expect("open markdown");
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
    let csv = super::super::FileSource::open(&csv_path).expect("open csv");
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
    let source = super::super::FileSource::open(&path).expect("open json");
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
    let source = super::super::FileSource::open(&path).expect("open source");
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
    let current = super::super::FileSource::open(&path).expect("reopen source");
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
        let source = super::super::FileSource::open(&path).expect("open source");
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
        let current = super::super::FileSource::open(&path).expect("reopen source");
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
    let mut source = super::super::FileSource::open(&path).expect("open source");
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
        Err(super::super::PagedDocumentError::SourceChanged)
    ));
    assert!(matches!(
        source.read_range(1024 * 1024, 1024 * 1024 + 8),
        Err(super::super::PagedDocumentError::SourceChanged)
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
    let mut source = super::super::FileSource::open(&path).expect("open source");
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
        Err(super::super::PagedDocumentError::SourceChanged)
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
    let mut source = super::super::FileSource::open(&path).expect("open source");
    source.change_watch = None;
    assert!(matches!(
        source.read_range(0, 8),
        Err(super::super::PagedDocumentError::Io { source, .. }) if source.kind() == std::io::ErrorKind::Unsupported
    ));
    let error = source
        .reader()
        .read(&mut [0; 8])
        .expect_err("stream must also fail closed");
    assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
}

/// Filesystems without oplocks use page hashes captured under a temporary read-only share.
#[cfg(windows)]
#[test]
fn large_source_without_oplock_uses_verified_page_baseline() {
    use std::io::{Seek, SeekFrom, Write};

    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("fallback.txt");
    std::fs::write(&path, vec![b'a'; 5 * 1024 * 1024]).expect("write source");
    let mut source =
        super::super::FileSource::open_without_change_watch(&path).expect("open fallback");
    assert!(source.fallback.is_some());
    assert!(std::fs::OpenOptions::new().write(true).open(&path).is_err());
    assert_eq!(source.read_range(0, 8).expect("read baseline"), b"aaaaaaaa");
    let mut writer = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("fence released");
    writer.seek(SeekFrom::Start(1024 * 1024)).expect("seek");
    writer.write_all(b"Z").expect("rewrite");
    writer.flush().expect("flush");
    source.adopt_current_metadata_version();
    assert!(matches!(
        source.read_range(1024 * 1024, 1024 * 1024 + 8),
        Err(super::super::PagedDocumentError::SourceChanged)
    ));
    assert!(matches!(
        source.ensure_unmodified(),
        Err(super::super::PagedDocumentError::SourceChanged)
    ));
}

/// A writer already holding the file cannot be mistaken for a safe fallback baseline.
#[cfg(windows)]
#[test]
fn large_source_without_oplock_retries_after_writer_closes() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("busy-fallback.txt");
    std::fs::write(&path, vec![b'a'; 5 * 1024 * 1024]).expect("write source");
    let writer = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open writer");
    assert!(matches!(
        super::super::FileSource::open_without_change_watch(&path),
        Err(super::super::PagedDocumentError::Io { source, .. }) if source.kind() == std::io::ErrorKind::WouldBlock
    ));
    drop(writer);
    let source =
        super::super::FileSource::open_without_change_watch(&path).expect("retry fallback");
    assert_eq!(source.read_range(0, 8).expect("read baseline"), b"aaaaaaaa");
}

/// Page-verified fallback reads keep the original prefix usable after a pure append.
#[cfg(windows)]
#[test]
fn fallback_source_keeps_verified_prefix_after_append() {
    use std::io::Write;

    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("fallback-append.txt");
    std::fs::write(&path, vec![b'a'; 5 * 1024 * 1024]).expect("write source");
    let source = super::super::FileSource::open_without_change_watch(&path).expect("open fallback");
    assert_eq!(source.read_range(0, 8).expect("initial read"), b"aaaaaaaa");
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("open writer")
        .write_all(b"tail")
        .expect("append");
    assert_eq!(
        source.read_range(0, 8).expect("read original prefix"),
        b"aaaaaaaa"
    );
}

/// Bounded probing must not hash a whole fallback file or keep its share after the source drops.
#[cfg(windows)]
#[test]
fn fallback_probe_is_bounded_and_releases_its_fence() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("fallback-probe.txt");
    std::fs::write(&path, vec![b'a'; 5 * 1024 * 1024]).expect("write source");
    let source = super::super::FileSource::open_without_change_watch(&path).expect("open fallback");
    assert_eq!(source.probe_range(0, 8).expect("probe"), b"aaaaaaaa");
    assert!(std::fs::OpenOptions::new().write(true).open(&path).is_err());
    drop(source);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("fence released");
}

/// Cancelling a pending fallback scan releases the fence and makes the old source unusable.
#[cfg(windows)]
#[test]
fn cancelled_fallback_scan_releases_its_fence() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("cancel-fallback.txt");
    std::fs::write(&path, vec![b'a'; 5 * 1024 * 1024]).expect("write source");
    let source = super::super::FileSource::open_without_change_watch(&path).expect("open fallback");
    let cancellation = crate::SearchCancellation::default();
    cancellation.cancel();
    assert!(matches!(
        source.prepare_verified_read(&cancellation),
        Err(super::super::PagedDocumentError::Cancelled)
    ));
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("fence released");
    assert!(matches!(
        source.read_range(0, 8),
        Err(super::super::PagedDocumentError::SourceChanged)
    ));
}

/// A failed baseline scan must release the share and prevent reuse of incomplete hashes.
#[cfg(windows)]
#[test]
fn failed_fallback_scan_releases_its_fence() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("failed-fallback.txt");
    std::fs::write(&path, vec![b'a'; 5 * 1024 * 1024]).expect("write source");
    let mut source =
        super::super::FileSource::open_without_change_watch(&path).expect("open fallback");
    // Force a short read while the fence is held, simulating an unavailable backing store.
    source.opened_len += 1;
    assert!(source.read_range(0, 8).is_err());
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("fence released");
    assert!(matches!(
        source.read_range(0, 8),
        Err(super::super::PagedDocumentError::SourceChanged)
    ));
}

/// Concurrent source clones must share one baseline and release the write fence after scanning.
#[cfg(windows)]
#[test]
fn concurrent_fallback_readers_share_the_baseline() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("concurrent-fallback.txt");
    std::fs::write(&path, vec![b'a'; 5 * 1024 * 1024]).expect("write source");
    let source = super::super::FileSource::open_without_change_watch(&path).expect("open fallback");
    let second = source.clone();
    let reader = std::thread::spawn(move || second.read_range(0, 8));
    assert_eq!(source.read_range(0, 8).expect("first read"), b"aaaaaaaa");
    assert_eq!(
        reader.join().expect("reader thread").expect("second read"),
        b"aaaaaaaa"
    );
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("fence released");
}

/// Independent readers and clones must all see the same write even when metadata is unchanged.
#[cfg(windows)]
#[test]
fn large_source_notifies_all_open_readers() {
    use std::io::{Seek, SeekFrom, Write};

    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("multiple-readers.txt");
    std::fs::write(&path, vec![b'a'; 5 * 1024 * 1024]).expect("write source");
    let mut first = super::super::FileSource::open(&path).expect("open first");
    let first_clone = first.clone();
    let mut second = super::super::FileSource::open(&path).expect("open second");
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
            Err(super::super::PagedDocumentError::SourceChanged)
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
    let mut source = super::super::FileSource::open(&path).expect("open source");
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
