// @author kongweiguang

use super::*;

#[test]
fn paged_large_same_metadata_rewrite_rejects_reads_and_save() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("large-same-meta.txt");
    let baseline = format!("HEAD\n{}", "a".repeat(4 * 1024 * 1024));
    let rewritten = format!("EVIL\n{}", "b".repeat(4 * 1024 * 1024));
    fs::write(&path, &baseline)?;
    let handle = make_paged_handle(&path, &baseline, DocumentFormat::PlainText)?;
    assert!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .baseline_digest()
            .is_none()
    );
    apply_edit(&handle, 0..4, "LOCAL")?;
    let modified = fs::metadata(&path)?.modified()?;
    fs::write(&path, &rewritten)?;
    fs::OpenOptions::new()
        .write(true)
        .open(&path)?
        .set_modified(modified)?;
    assert!(matches!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .read_range(0..10),
        Err(PagedDocumentError::SourceChanged)
    ));
    let snapshot = handle
        .lock()
        .map_err(|e| test_error(e.to_string()))?
        .request_save_snapshot()
        .map_err(|e| test_error(e.to_string()))?
        .ok_or_else(|| test_error("missing large paged save snapshot"))?;
    assert!(matches!(
        snapshot
            .save_atomic_cancellable(&path, &gmark_paged_document::SearchCancellation::default()),
        Err(PagedDocumentError::SourceChanged)
    ));
    assert_eq!(fs::read(&path)?, rewritten.as_bytes());
    Ok(())
}

#[test]
fn non_notfound_open_failure_is_unavailable_not_deleted() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("unreadable-target.md");
    write_disk(&path, "keep\n")?;
    let handle = make_handle(&path, "keep\n", DocumentFormat::Markdown)?;
    fs::remove_file(&path)?;
    fs::create_dir(&path)?;
    assert!(!process(&handle, &path)?);
    assert_eq!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        Some(ExternalConflictReason::DiskUnavailable)
    );
    Ok(())
}

#[test]
fn external_conflict_clears_on_identical_disk_and_on_reverted_baseline() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("resolve-conflict.md");
    let baseline = "alpha\nbeta\n";
    write_disk(&path, baseline)?;
    let handle = make_handle(&path, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle, 0..5, "ALPHA")?;
    write_disk(&path, "DISK\nbeta\n")?;
    assert!(!process(&handle, &path)?);
    assert!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason()
            .is_some()
    );
    write_disk(&path, "ALPHA\nbeta\n")?;
    assert!(!process(&handle, &path)?);
    assert!(!document_dirty(&handle)?);
    assert_eq!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        None
    );

    let path2 = dir.path().join("revert-conflict.md");
    write_disk(&path2, baseline)?;
    let handle2 = make_handle(&path2, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle2, 0..5, "ALPHA")?;
    write_disk(&path2, "DISK\nbeta\n")?;
    assert!(!process(&handle2, &path2)?);
    write_disk(&path2, baseline)?;
    assert!(!process(&handle2, &path2)?);
    assert!(document_dirty(&handle2)?);
    assert_eq!(
        handle2
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        None
    );
    Ok(())
}

/// When only the lines or BOM are changed externally, the original disk bytes should be retained. The old format cannot be used as the new baseline.
#[test]
fn external_format_changes_keep_dirty_document_conflicted() -> TestResult {
    let dir = tempfile::tempdir()?;
    for (name, disk) in [
        ("newline", "alpha\r\nbeta\r\ngamma\r\n"),
        ("bom", "\u{feff}alpha\nbeta\ngamma\n"),
        ("content-and-newline", "alpha\r\nbeta\r\nGAMMA\r\n"),
    ] {
        let path = dir.path().join(format!("{name}.md"));
        let baseline = "alpha\nbeta\ngamma\n";
        write_disk(&path, baseline)?;
        let handle = make_handle(&path, baseline, DocumentFormat::Markdown)?;
        apply_edit(&handle, 0..5, "ALPHA")?;
        write_disk(&path, disk)?;
        assert!(!process(&handle, &path)?);
        assert!(
            handle
                .lock()
                .map_err(|e| test_error(e.to_string()))?
                .external_conflict_reason()
                .is_some(),
            "{name}"
        );
        assert_eq!(fs::read(&path)?, disk.as_bytes());
    }
    Ok(())
}

/// After converting clean documents to the new encoding format, it is necessary to re-determine the encoding method. This helps prevent issues where old decoders may refuse to process the updated files.
#[test]
fn clean_external_encoding_change_reprobes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("encoding.md");
    write_disk(&path, "old\n")?;
    let handle = make_handle(&path, "old\n", DocumentFormat::Markdown)?;
    let mut bytes = vec![0xff, 0xfe];
    for unit in "new\n".encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    fs::write(&path, bytes)?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, "new\n");
    assert!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason()
            .is_none()
    );
    Ok(())
}

/// When constructing a session, the text and path are already split. The summary must be associated with the text instead of being blindly trusted on the new disk.
#[test]
fn resident_session_baseline_digest_binds_loaded_text() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("initial-race.md");
    write_disk(&path, "abc\n")?;
    let handle = make_handle(&path, "xyz\n", DocumentFormat::Markdown)?;
    apply_edit(&handle, 0..3, "XYZ")?;
    let snapshot = handle
        .lock()
        .map_err(|e| test_error(e.to_string()))?
        .request_save_snapshot()
        .map_err(|e| test_error(e.to_string()))?
        .ok_or_else(|| test_error("missing save snapshot"))?;
    assert!(matches!(
        snapshot
            .save_atomic_cancellable(&path, &gmark_paged_document::SearchCancellation::default()),
        Err(PagedDocumentError::SourceChanged)
    ));
    assert_eq!(fs::read(&path)?, b"abc\n");
    Ok(())
}

/// After the actual saving is completed, inject the watch event to prevent large files from being blocked during the next save due to atomic replacement.
#[test]
fn large_save_notifications_preserve_subsequent_edits() -> TestResult {
    let dir = tempfile::tempdir()?;
    let baseline = "a".repeat(5 * 1024 * 1024);
    for paged in [false, true] {
        let path = dir.path().join(format!("saved-{paged}.txt"));
        fs::write(&path, &baseline)?;
        let handle = if paged {
            make_paged_handle(&path, &baseline, DocumentFormat::PlainText)?
        } else {
            make_handle(&path, &baseline, DocumentFormat::PlainText)?
        };
        apply_edit(&handle, 0..1, "b")?;
        let snapshot = handle
            .request_save_snapshot()?
            .ok_or_else(|| test_error("missing save"))?;
        let identity = snapshot
            .save_atomic_cancellable(&path, &gmark_paged_document::SearchCancellation::default())?;
        handle.complete_save(snapshot.revision, identity)?;
        assert!(!process(&handle, &path)?);
        assert!(handle.lock()?.external_conflict_reason().is_none());
        apply_edit(&handle, 1..2, "c")?;
        assert!(!process(&handle, &path)?);
        assert!(handle.lock()?.external_conflict_reason().is_none());
        let next = handle
            .request_save_snapshot()?
            .ok_or_else(|| test_error("blocked second save"))?;
        let identity = next
            .save_atomic_cancellable(&path, &gmark_paged_document::SearchCancellation::default())?;
        handle.complete_save(next.revision, identity)?;
        assert!(fs::read(&path)?.starts_with(b"bc"));
    }
    Ok(())
}
