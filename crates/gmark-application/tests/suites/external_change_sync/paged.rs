// @author kongweiguang

use super::*;

#[test]
fn paged_dirty_identical_text_never_clears_from_mutable_source() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("large-identical.txt");
    let baseline = "alpha\nbeta\ngamma\n";
    write_disk(&path, baseline)?;
    let handle = make_paged_handle(&path, baseline, DocumentFormat::PlainText)?;
    apply_edit(&handle, 0..5, "ALPHA")?;
    write_disk(&path, "ALPHA\nbeta\ngamma\n")?;
    assert!(!process(&handle, &path)?);
    // After the external in-place rewrite, the old Paged basic handle must be refused for reading, and the variable source should not contaminate the old revisions.
    assert!(matches!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .read_range(0..10),
        Err(PagedDocumentError::SourceChanged)
    ));
    assert!(document_dirty(&handle)?);
    assert!(matches!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        Some(
            ExternalConflictReason::UnsupportedBackend
                | ExternalConflictReason::BaselineUnavailable
        )
    ));
    Ok(())
}

#[test]
fn paged_in_place_rewrite_fails_instead_of_mixing_pages() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("large-pages.txt");
    let first = vec![b'a'; 400 * 1024];
    fs::write(&path, &first)?;
    let source = FileSource::open(&path).map_err(|e| test_error(e.to_string()))?;
    assert_eq!(
        source
            .read_range(0, 10)
            .map_err(|e| test_error(e.to_string()))?,
        vec![b'a'; 10]
    );
    let second = vec![b'b'; 400 * 1024];
    fs::write(&path, &second)?;
    assert!(matches!(
        source.read_range(0, 10),
        Err(PagedDocumentError::SourceChanged)
    ));
    assert!(matches!(
        source.read_range(300 * 1024, 300 * 1024 + 10),
        Err(PagedDocumentError::SourceChanged)
    ));

    // In-place modifications with the same length and mtime must also be rejected by the page-level summary mechanism. No mixed content between old and new pages will be returned.
    let path2 = dir.path().join("same-meta-pages.txt");
    fs::write(&path2, &first)?;
    let source2 = FileSource::open(&path2).map_err(|e| test_error(e.to_string()))?;
    assert_eq!(
        source2
            .read_range(0, 10)
            .map_err(|e| test_error(e.to_string()))?,
        vec![b'a'; 10]
    );
    let modified = fs::metadata(&path2)?.modified()?;
    fs::write(&path2, &second)?;
    fs::OpenOptions::new()
        .write(true)
        .open(&path2)?
        .set_modified(modified)?;
    assert!(matches!(
        source2.read_range(0, 10),
        Err(PagedDocumentError::SourceChanged)
    ));
    assert!(matches!(
        source2.read_range(300 * 1024, 300 * 1024 + 10),
        Err(PagedDocumentError::SourceChanged)
    ));
    Ok(())
}

#[test]
fn paged_timestamp_touch_keeps_dirty_without_conflict_and_updates_clean_identity() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("paged-stamp.txt");
    let baseline = "alpha\nbeta\ngamma\n";
    write_disk(&path, baseline)?;
    let clean = make_paged_handle(&path, baseline, DocumentFormat::PlainText)?;
    touch_timestamp(&path)?;
    assert!(!process(&clean, &path)?);
    assert_eq!(document_revision(&clean)?, 0);
    assert!(!document_dirty(&clean)?);

    let path2 = dir.path().join("paged-stamp-dirty.txt");
    write_disk(&path2, baseline)?;
    let dirty = make_paged_handle(&path2, baseline, DocumentFormat::PlainText)?;
    apply_edit(&dirty, 0..5, "ALPHA")?;
    touch_timestamp(&path2)?;
    assert!(!process(&dirty, &path2)?);
    assert_eq!(document_text(&dirty)?, "ALPHA\nbeta\ngamma\n");
    assert!(document_dirty(&dirty)?);
    assert_eq!(
        dirty
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        None
    );
    Ok(())
}

#[test]
fn paged_clean_append_stays_incremental_and_marks_clean() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("paged-append.txt");
    write_disk(&path, "alpha\n")?;
    let handle = make_paged_handle(&path, "alpha\n", DocumentFormat::PlainText)?;
    write_disk(&path, "alpha\nbeta\n")?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, "alpha\nbeta\n");
    assert!(!document_dirty(&handle)?);
    assert_eq!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        None
    );
    Ok(())
}

#[test]
fn paged_save_precheck_refuses_same_identity_rewrite() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("paged-save-check.txt");
    write_disk(&path, "abc\n")?;
    let handle = make_paged_handle(&path, "abc\n", DocumentFormat::PlainText)?;
    apply_edit(&handle, 0..3, "ABC")?;
    let modified = fs::metadata(&path)?.modified()?;
    write_disk(&path, "xyz\n")?;
    fs::OpenOptions::new()
        .write(true)
        .open(&path)?
        .set_modified(modified)?;
    let snapshot = handle
        .lock()
        .map_err(|e| test_error(e.to_string()))?
        .request_save_snapshot()
        .map_err(|e| test_error(e.to_string()))?
        .ok_or_else(|| test_error("missing paged save snapshot"))?;
    assert!(matches!(
        snapshot
            .save_atomic_cancellable(&path, &gmark_paged_document::SearchCancellation::default()),
        Err(PagedDocumentError::SourceChanged)
    ));
    assert_eq!(fs::read(&path)?, b"xyz\n");
    Ok(())
}

#[test]
fn dirty_same_identity_rewrite_still_merges_non_overlapping_change() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("dirty-same-id.md");
    let baseline = "alpha\n\nbeta\n";
    write_disk(&path, baseline)?;
    let handle = make_handle(&path, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle, 0..5, "ALPHA")?;
    let modified = fs::metadata(&path)?.modified()?;
    write_disk(&path, "alpha\n\nBETA\n")?;
    fs::OpenOptions::new()
        .write(true)
        .open(&path)?
        .set_modified(modified)?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, "ALPHA\n\nBETA\n");
    assert!(document_dirty(&handle)?);
    Ok(())
}

#[test]
fn local_edit_adding_lines_is_not_misclassified_as_metadata_dirty() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("insert-line-merge.md");
    let baseline = "alpha\nbeta\n";
    write_disk(&path, baseline)?;
    let handle = make_handle(&path, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle, 0..5, "ALPHA\nnew")?;
    write_disk(&path, "alpha\nbeta\nBETA\n")?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, "ALPHA\nnew\nbeta\nBETA\n");
    assert!(document_dirty(&handle)?);
    Ok(())
}

#[test]
fn normal_newline_edits_merge_identically_resolve_and_keep_metadata_clean() -> TestResult {
    let dir = tempfile::tempdir()?;
    let baseline = "alpha\nbeta\ngamma\n";

    // Local real new line wrap + modification in another part of the disk: It cannot be misjudged as dirty metadata; it should be safely merged.
    let path = dir.path().join("newline-insert.md");
    write_disk(&path, baseline)?;
    let handle = make_handle(&path, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle, 0..0, "NEW\n")?;
    assert!(
        !handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .metadata_dirty()
    );
    write_disk(&path, "alpha\nbeta\nGAMMA\n")?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, "NEW\nalpha\nbeta\nGAMMA\n");
    assert!(document_dirty(&handle)?);
    assert!(
        !handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .metadata_dirty()
    );

    // Deleting an entire row locally, along with modifications to another part of the disk-still a safe way to merge the data.
    let path2 = dir.path().join("newline-delete.md");
    let delete_baseline = "alpha\nbeta\ngamma\ndelta\n";
    write_disk(&path2, delete_baseline)?;
    let handle2 = make_handle(&path2, delete_baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle2, 17..23, "")?;
    assert!(
        !handle2
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .metadata_dirty()
    );
    write_disk(&path2, "ALPHA\nbeta\ngamma\ndelta\n")?;
    assert!(!process(&handle2, &path2)?);
    assert_eq!(document_text(&handle2)?, "ALPHA\nbeta\ngamma\n");
    assert!(document_dirty(&handle2)?);

    // Both ends of the text are consistent (including any newly added line wraps): The conflict is automatically resolved, and the state returns to "clean".
    let path3 = dir.path().join("newline-identical.md");
    write_disk(&path3, baseline)?;
    let handle3 = make_handle(&path3, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle3, 0..0, "NEW\n")?;
    let (_, mut subscription) = handle3
        .subscribe_with_snapshot()
        .map_err(|error| test_error(error.to_string()))?;
    write_disk(&path3, "NEW\nalpha\nbeta\ngamma\n")?;
    assert!(!process(&handle3, &path3)?);
    assert_eq!(document_text(&handle3)?, "NEW\nalpha\nbeta\ngamma\n");
    assert!(!document_dirty(&handle3)?);
    let events = poll_events(&handle3, &mut subscription)?;
    assert!(events.iter().any(|event| matches!(
        event,
        DocumentEvent::ExternalSyncResolved {
            resolution: ExternalSyncResolution::IdenticalContent,
            dirty: false,
            ..
        }
    )));
    Ok(())
}

#[test]
fn crlf_newline_edit_merges_and_identical_keeps_exact_original_bytes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let baseline = "\u{feff}alpha\r\nbeta\r\ngamma\r\ndelta\r\n";
    let path = dir.path().join("crlf-newline-merge.md");
    fs::write(&path, baseline.as_bytes())?;
    let handle = make_handle(&path, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle, 0..0, "NEW\n")?;
    assert!(
        !handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .metadata_dirty()
    );
    let disk = "\u{feff}alpha\r\nbeta\r\ngamma\r\nDELTA\r\n";
    fs::write(&path, disk.as_bytes())?;
    assert!(!process(&handle, &path)?);
    assert_eq!(document_text(&handle)?, "NEW\nalpha\nbeta\ngamma\nDELTA\n");
    assert_eq!(
        handle
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .serialized_bytes()
            .map_err(|e| test_error(e.to_string()))?,
        "\u{feff}NEW\r\nalpha\r\nbeta\r\ngamma\r\nDELTA\r\n".as_bytes()
    );

    // The rule is automatically disabled when both ends have the same logic and the CRLF/BOM characters are exactly identical. The original byte sequence is retained intact.
    let path2 = dir.path().join("crlf-newline-identical.md");
    fs::write(&path2, baseline.as_bytes())?;
    let handle2 = make_handle(&path2, baseline, DocumentFormat::Markdown)?;
    apply_edit(&handle2, 0..0, "NEW\n")?;
    let disk2 = "\u{feff}NEW\r\nalpha\r\nbeta\r\ngamma\r\ndelta\r\n";
    fs::write(&path2, disk2.as_bytes())?;
    assert!(!process(&handle2, &path2)?);
    assert!(!document_dirty(&handle2)?);
    assert_eq!(document_text(&handle2)?, "NEW\nalpha\nbeta\ngamma\ndelta\n");
    assert_eq!(
        handle2
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .serialized_bytes()
            .map_err(|e| test_error(e.to_string()))?,
        disk2.as_bytes()
    );
    Ok(())
}

#[test]
fn large_paged_open_and_timestamp_event_stay_bounded_without_false_clean() -> TestResult {
    let dir = tempfile::tempdir()?;
    let baseline = format!("alpha\n{}", "x".repeat(4 * 1024 * 1024));
    let path = dir.path().join("large-open.txt");
    write_disk(&path, &baseline)?;
    let clean = make_paged_handle(&path, &baseline, DocumentFormat::PlainText)?;
    assert!(
        clean
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .baseline_digest()
            .is_none(),
        "large open must not compute an unbounded baseline digest"
    );
    let (_, mut subscription) = clean
        .subscribe_with_snapshot()
        .map_err(|error| test_error(error.to_string()))?;
    touch_timestamp(&path)?;
    assert!(!process(&clean, &path)?);
    assert_eq!(document_revision(&clean)?, 0);
    assert!(!document_dirty(&clean)?);
    assert!(matches!(
        clean
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        Some(ExternalConflictReason::TooLarge)
    ));
    assert!(
        poll_events(&clean, &mut subscription)?
            .iter()
            .all(|event| !matches!(
                event,
                DocumentEvent::ExternalSyncResolved {
                    resolution: ExternalSyncResolution::Reloaded
                        | ExternalSyncResolution::IdenticalContent,
                    ..
                }
            ))
    );

    let path2 = dir.path().join("large-dirty.txt");
    write_disk(&path2, &baseline)?;
    let dirty = make_paged_handle(&path2, &baseline, DocumentFormat::PlainText)?;
    assert!(
        dirty
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .session()
            .baseline_digest()
            .is_none()
    );
    apply_edit(&dirty, 0..5, "ALPHA")?;
    touch_timestamp(&path2)?;
    assert!(!process(&dirty, &path2)?);
    assert!(
        document_dirty(&dirty)?,
        "large dirty doc must not be falsely cleaned"
    );
    assert_eq!(document_revision(&dirty)?, 1);
    assert!(matches!(
        dirty
            .lock()
            .map_err(|e| test_error(e.to_string()))?
            .external_conflict_reason(),
        Some(ExternalConflictReason::UnsupportedBackend | ExternalConflictReason::TooLarge)
    ));
    Ok(())
}

/// Rewrite the bytes outside of the fixed sampling range, and restore the mtime value. This simulates the effect of external modifications that retain conventional information.
fn rewrite_unsampled_byte(path: &Path, offset: u64) -> TestResult {
    use std::io::{Seek, SeekFrom, Write};

    let modified = fs::metadata(path)?.modified()?;
    let mut file = fs::OpenOptions::new().write(true).open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(b"Z")?;
    file.flush()?;
    file.set_modified(modified)?;
    Ok(())
}

/// Both cached pages and uncached pages must belong to the same generation. It is not possible to use fixed sampling to prove that the remaining bytes remain unchanged.
#[test]
fn paged_unsampled_rewrite_rejects_cached_and_uncached_reads() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("unsampled-read.txt");
    fs::write(&path, vec![b'a'; 5 * 1024 * 1024])?;
    let source = FileSource::open(&path)?;
    assert_eq!(source.read_range(0, 8)?, b"aaaaaaaa");
    rewrite_unsampled_byte(&path, 1024 * 1024)?;
    assert!(matches!(
        source.read_range(0, 8),
        Err(PagedDocumentError::SourceChanged)
    ));
    assert!(matches!(
        source.read_range(1024 * 1024, 1024 * 1024 + 8),
        Err(PagedDocumentError::SourceChanged)
    ));
    Ok(())
}

/// Even when the external handle is still open, it cannot return mixed generations. Whether the write operation is closed should not determine the security of reading.
#[cfg(windows)]
#[test]
fn paged_unsampled_write_with_open_writer_rejects_reads() -> TestResult {
    use std::io::{Seek, SeekFrom, Write};

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("unsampled-open-writer.txt");
    fs::write(&path, vec![b'a'; 5 * 1024 * 1024])?;
    let source = FileSource::open(&path)?;
    assert_eq!(source.read_range(0, 8)?, b"aaaaaaaa");
    let mut writer = fs::OpenOptions::new().write(true).open(&path)?;
    writer.seek(SeekFrom::Start(1024 * 1024))?;
    writer.write_all(b"Z")?;
    writer.flush()?;
    assert!(matches!(
        source.read_range(1024 * 1024, 1024 * 1024 + 8),
        Err(PagedDocumentError::SourceChanged)
    ));
    drop(writer);
    Ok(())
}

/// After the entire text is processed and added to the buffer, regular saving still requires maintaining the original disk state when the file is opened.
#[test]
fn paged_unsampled_rewrite_after_full_replacement_rejects_save() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("unsampled-full-replace.txt");
    let baseline = "a".repeat(5 * 1024 * 1024);
    fs::write(&path, &baseline)?;
    let handle = make_paged_handle(&path, &baseline, DocumentFormat::PlainText)?;
    apply_edit(&handle, 0..baseline.len() as u64, "local replacement\n")?;
    let snapshot = handle
        .lock()
        .map_err(|e| test_error(e.to_string()))?
        .request_save_snapshot()
        .map_err(|e| test_error(e.to_string()))?
        .ok_or_else(|| test_error("missing paged save snapshot"))?;
    rewrite_unsampled_byte(&path, 1024 * 1024)?;
    let disk_before = fs::read(&path)?;
    assert!(matches!(
        snapshot
            .save_atomic_cancellable(&path, &gmark_paged_document::SearchCancellation::default()),
        Err(PagedDocumentError::SourceChanged)
    ));
    assert_eq!(fs::read(&path)?, disk_before);
    Ok(())
}

/// The replacement of large files without any changes can be saved normally. Gate systems should not reject requests based solely on size.
#[test]
fn paged_full_replacement_of_unchanged_large_file_saves() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("large-replace-clean.txt");
    let baseline = "a".repeat(5 * 1024 * 1024);
    fs::write(&path, &baseline)?;
    let handle = make_paged_handle(&path, &baseline, DocumentFormat::PlainText)?;
    apply_edit(&handle, 0..baseline.len() as u64, "local\n")?;
    let snapshot = handle
        .lock()
        .map_err(|e| test_error(e.to_string()))?
        .request_save_snapshot()
        .map_err(|e| test_error(e.to_string()))?
        .ok_or_else(|| test_error("missing save snapshot"))?;
    snapshot
        .save_atomic_cancellable(&path, &gmark_paged_document::SearchCancellation::default())?;
    assert_eq!(fs::read(&path)?, b"local\n");
    Ok(())
}

/// The frozen disk summary for the same identity conflict has been confirmed. Writing to the selected text is allowed, while the original line wrap bytes are retained.
#[test]
fn paged_confirmed_same_identity_rewrite_can_save() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("large-confirmed.txt");
    let baseline = "a".repeat(5 * 1024 * 1024);
    fs::write(&path, &baseline)?;
    let handle = make_paged_handle(&path, &baseline, DocumentFormat::PlainText)?;
    apply_edit(&handle, 0..baseline.len() as u64, "local\n")?;
    let mut snapshot = handle
        .lock()
        .map_err(|e| test_error(e.to_string()))?
        .request_save_snapshot()
        .map_err(|e| test_error(e.to_string()))?
        .ok_or_else(|| test_error("missing save snapshot"))?;
    rewrite_unsampled_byte(&path, 1024 * 1024)?;
    snapshot.baseline_digest = Some(gmark_paged_document::file_content_digest(&path)?);
    snapshot
        .save_atomic_cancellable(&path, &gmark_paged_document::SearchCancellation::default())?;
    assert_eq!(fs::read(&path)?, b"local\n");
    Ok(())
}

/// Rewrite the old prefixes that have not been sampled, and then add them back. It cannot be simply considered as a mere addition due to the increase in size and fixed sampling rates.
#[test]
fn paged_append_with_unsampled_prefix_rewrite_is_rejected() -> TestResult {
    use std::io::Write;

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("large-append-rewrite.txt");
    fs::write(&path, vec![b'a'; 5 * 1024 * 1024])?;
    let source = FileSource::open(&path)?;
    let index = LineIndex::build(&source)?;
    let prepared = prepare_utf8_source(source, TextEncoding::Utf8 { bom: false })?;
    let mut document = PagedDocument::from_prepared(prepared, index)?;
    rewrite_unsampled_byte(&path, 1024 * 1024)?;
    fs::OpenOptions::new()
        .append(true)
        .open(&path)?
        .write_all(b"tail")?;
    let new_source = FileSource::open(&path)?;
    let new_index = LineIndex::build(&new_source)?;
    assert!(matches!(
        document.accept_external_append(new_source, new_index),
        Err(PagedDocumentError::SourceChanged)
    ));
    Ok(())
}

/// It can still continue to receive credentials with complete old prefixes, without turning strict generation validation into unconditional rejection.
#[test]
fn paged_large_clean_append_is_accepted() -> TestResult {
    use std::io::Write;

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("large-clean-append.txt");
    let baseline = "a".repeat(5 * 1024 * 1024);
    fs::write(&path, &baseline)?;
    let handle = make_paged_handle(&path, &baseline, DocumentFormat::PlainText)?;
    fs::OpenOptions::new()
        .append(true)
        .open(&path)?
        .write_all(b"tail")?;
    assert!(!process(&handle, &path)?);
    assert!(!document_dirty(&handle)?);
    let controller = handle.lock().map_err(|e| test_error(e.to_string()))?;
    assert_eq!(
        controller
            .session()
            .read_range(baseline.len() as u64..baseline.len() as u64 + 4)?,
        b"tail"
    );
    Ok(())
}
