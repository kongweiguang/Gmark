// @author kongweiguang

use super::*;

/// When the directory is opened, an alias is assigned to the connection. If the connection is changed later, the old documents must not be used as the new target.
#[cfg(windows)]
#[test]
fn opened_junction_alias_binds_conflict_without_redirecting_writes() -> TestResult {
    use std::os::windows::process::CommandExt as _;

    let root = tempfile::tempdir()?;
    let original = root.path().join("original");
    let other = root.path().join("other");
    let alias = root.path().join("alias");
    fs::create_dir_all(&original)?;
    fs::create_dir_all(&other)?;
    fs::write(original.join("note.md"), b"base\n")?;
    fs::write(other.join("note.md"), b"other\n")?;
    let create_junction = |target: &Path| -> TestResult {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&alias)
            .arg(target)
            .creation_flags(0x08000000)
            .status()?;
        if !status.success() {
            return Err("cannot create junction for path binding test".into());
        }
        Ok(())
    };
    create_junction(&original)?;
    let alias_path = alias.join("note.md");
    let service = test_service();
    let opened = open_markdown_file(&service, &alias_path, LoadingPolicy::default())?;
    let handle = opened.handle();
    replace_local_text(&handle, "local\n")?;
    mark_disk_conflict(&handle, &alias_path, b"disk\n")?;
    let (host, port) = test_host(&service);
    assert!(
        host.conflict_state(opened.document_id, &alias_path)
            .is_some()
    );
    assert!(
        host.conflict_state(opened.document_id, &other.join("note.md"))
            .is_none()
    );
    assert!(host.observe(opened.document_id, &alias_path)?.is_some());
    let capture = port.capture(&ConflictDiffRequest::new(
        opened.document_id,
        alias_path.clone(),
    ))?;
    assert_eq!(capture.old.text.as_ref(), "local\n");
    assert_eq!(capture.new.text.as_ref(), "disk\n");

    fs::remove_file(&alias_path)?;
    handle.report_external_conflict(ExternalConflictReason::DiskDeleted)?;
    assert_eq!(
        host.observe(opened.document_id, &alias_path)?
            .map(|observation| observation.kind),
        Some(ConflictKind::Deleted)
    );
    fs::write(original.join("note.md"), b"disk\n")?;
    fs::remove_dir(&alias)?;
    create_junction(&other)?;
    assert!(host.observe(opened.document_id, &alias_path).is_err());
    assert!(
        port.capture(&ConflictDiffRequest::new(
            opened.document_id,
            alias_path.clone()
        ))
        .is_err()
    );
    assert_eq!(fs::read(other.join("note.md"))?, b"other\n");
    let document_id = opened.document_id;
    drop(handle);
    drop(opened);
    assert!(
        service
            .inner()
            .resolve_open_path_alias(&alias_path, document_id)
            .is_none()
    );
    Ok(())
}

#[test]
fn reload_disk_installs_disk_version_and_rejects_stale_binding() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("reload.md");
    fs::write(&path, b"base\r\n")?;
    let service = test_service();
    let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    let handle = opened.handle();
    replace_local_text(&handle, "local dirty\n")?;
    mark_disk_conflict(&handle, &path, b"\xef\xbb\xbfdisk\r\nversion\r\n")?;
    let (host, _port) = test_host(&service);
    let expected = modified_expected(&host, opened.document_id, &path)?;

    // Expired bindings: It is necessary to modify the document version before reloading it. The state must remain "Stale", and no changes should be made locally.
    replace_local_text(&handle, "local dirty 2\n")?;
    let before = controller_state(&handle)?;
    assert!(matches!(
        host.reload_disk(&expected),
        Err(ConflictWriteError::Stale)
    ));
    let after = controller_state(&handle)?;
    assert_eq!(after.0, before.0);
    assert_eq!(after.4, before.4);
    assert_eq!(fs::read(&path)?, b"\xef\xbb\xbfdisk\r\nversion\r\n");

    let expected = modified_expected(&host, opened.document_id, &path)?;
    host.reload_disk(&expected)?;
    let (revision, identity, dirty, conflict, text) = controller_state(&handle)?;
    assert_eq!(revision, DocumentRevision(3));
    assert!(!dirty);
    assert!(conflict.is_none());
    assert_eq!(text, "disk\nversion\n");
    assert_eq!(
        identity,
        FileIdentity::from(&gmark_paged_document::FileSource::open(&path)?.identity()?)
    );
    assert_eq!(fs::read(&path)?, b"\xef\xbb\xbfdisk\r\nversion\r\n");
    assert!(host.observe(opened.document_id, &path)?.is_none());

    // After the reload, the next normal save operation will still maintain the disk's BOM/CRLF encoding.
    let controller = handle.lock()?;
    assert!(matches!(
        controller.session().profile.encoding,
        TextEncoding::Utf8 { bom: true }
    ));
    Ok(())
}

#[test]
fn save_copy_preserves_format_and_leaves_original_conflict_untouched() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("copy-source.md");
    let destination = root.path().join("copy-target.md");
    fs::write(&path, utf16le("alpha\r\nbase\r\n"))?;
    let service = test_service();
    let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    let handle = opened.handle();
    replace_local_text(&handle, "alpha\nlocal\n")?;
    mark_disk_conflict(&handle, &path, &utf16le("alpha\r\ndisk\r\n"))?;
    let (host, _port) = test_host(&service);
    let expected = modified_expected(&host, opened.document_id, &path)?;
    let before = controller_state(&handle)?;

    host.save_copy(&expected, &destination)?;
    assert_eq!(fs::read(&destination)?, utf16le("alpha\r\nlocal\r\n"));
    assert_eq!(fs::read(&path)?, utf16le("alpha\r\ndisk\r\n"));
    let after = controller_state(&handle)?;
    assert_eq!(after.0, before.0);
    assert_eq!(after.2, before.2);
    assert_eq!(after.3, before.3);
    assert_eq!(after.4, before.4);

    assert!(matches!(
        host.save_copy(&expected, &path),
        Err(ConflictWriteError::Failed(_))
    ));

    // After the original document is modified, it becomes frozen and its binding becomes invalid. No more copies can be created from it.
    replace_local_text(&handle, "local newer\n")?;
    let stale_destination = root.path().join("stale-copy.md");
    assert!(matches!(
        host.save_copy(&expected, &stale_destination),
        Err(ConflictWriteError::Stale)
    ));
    assert!(!stale_destination.exists());
    Ok(())
}

#[test]
fn observe_does_not_treat_normalized_equal_bom_or_line_endings_as_resolved() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("strict.md");
    fs::write(&path, b"alpha\r\nbase\r\n")?;
    let service = test_service();
    let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    let handle = opened.handle();
    replace_local_text(&handle, "alpha\nlocal\n")?;
    let (host, _port) = test_host(&service);

    // The normalized text is the same, but the BOM code has been added. It's still necessary to keep any conflicts identified, to avoid misjudgments regarding their consistency.
    mark_disk_conflict(&handle, &path, b"\xef\xbb\xbfalpha\r\nlocal\r\n")?;
    let observation = host
        .observe(opened.document_id, &path)?
        .ok_or("BOM difference must remain a conflict")?;
    assert_eq!(observation.kind, ConflictKind::Modified);

    // The normalized text remains the same, but the line endings have been changed to LF format. Still, conflicts remain.
    fs::write(&path, b"alpha\nlocal\n")?;
    assert!(
        host.observe(opened.document_id, &path)?.is_some(),
        "line-ending difference must remain a conflict"
    );

    // Only those bytes that match exactly those stored locally are considered to be successfully resolved.
    fs::write(&path, b"alpha\r\nlocal\r\n")?;
    assert!(host.observe(opened.document_id, &path)?.is_none());
    Ok(())
}

#[test]
fn save_copy_refuses_existing_destination_without_overwriting_it() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("copy-existing-source.md");
    let destination = root.path().join("existing.md");
    fs::write(&path, b"base\r\n")?;
    fs::write(&destination, b"other document\r\n")?;
    let service = test_service();
    let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    let handle = opened.handle();
    replace_local_text(&handle, "local\n")?;
    mark_disk_conflict(&handle, &path, b"disk\r\n")?;
    let (host, _port) = test_host(&service);
    let expected = modified_expected(&host, opened.document_id, &path)?;
    assert!(matches!(
        host.save_copy(&expected, &destination),
        Err(ConflictWriteError::Failed(_))
    ));
    assert_eq!(fs::read(&destination)?, b"other document\r\n");
    assert_eq!(fs::read(&path)?, b"disk\r\n");
    let (_, _, dirty, conflict, _) = controller_state(&handle)?;
    assert!(dirty);
    assert!(conflict.is_some());
    Ok(())
}

#[test]
fn observe_refresh_cannot_refresh_old_overwrite_or_reload_binding() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("refresh.md");
    fs::write(&path, b"base\n")?;
    let service = test_service();
    let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    let handle = opened.handle();
    replace_local_text(&handle, "local\n")?;
    mark_disk_conflict(&handle, &path, b"disk-aaaa\n")?;
    let (host, _port) = test_host(&service);
    let old_expected = modified_expected(&host, opened.document_id, &path)?;
    let (old_actual, _) =
        decode_frozen_disk_identity(&old_expected.disk_identity.clone().expect("disk"))
            .expect("old frozen identity");

    // Rewrite the metadata in place before attempting to observe it again: The new observation must be a new summary. The old one will still be rejected.
    let current = rewrite_preserving_identity(&path, b"disk-bbbb\n")?;
    assert_eq!(current, old_actual, "same metadata preserves raw identity");
    let fresh = host
        .observe(opened.document_id, &path)?
        .ok_or("fresh observation")?;
    assert_ne!(fresh.disk_identity, old_expected.disk_identity);
    assert!(matches!(
        host.overwrite(&old_expected),
        Err(ConflictWriteError::Stale)
    ));
    assert!(matches!(
        host.reload_disk(&old_expected),
        Err(ConflictWriteError::Stale)
    ));
    assert_eq!(fs::read(&path)?, b"disk-bbbb\n");
    let local_identity = controller_state(&handle)?.1;
    assert!(matches!(
        host.save_resolved(&old_expected, &local_identity, "resolved\n"),
        Err(ConflictWriteError::Stale)
    ));
    assert_eq!(fs::read(&path)?, b"disk-bbbb\n");

    // The new Expected Overwrite has been successfully completed, proving that the newly confirmed data has not been misjudged as expired.
    let new_expected = modified_expected(&host, opened.document_id, &path)?;
    assert_ne!(new_expected.disk_identity, old_expected.disk_identity);
    host.overwrite(&new_expected)?;
    assert_eq!(fs::read(&path)?, b"local\n");
    let (_, _, dirty, conflict, _) = controller_state(&handle)?;
    assert!(!dirty);
    assert!(conflict.is_none());
    Ok(())
}

#[test]
fn reopened_capture_rejects_old_save_binding_and_accepts_new_one() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("capture-digest.md");
    fs::write(&path, b"base\n")?;
    let service = test_service();
    let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    let handle = opened.handle();
    replace_local_text(&handle, "local\n")?;
    mark_disk_conflict(&handle, &path, b"disk-aaaa\n")?;
    let (host, port) = test_host(&service);
    let request = ConflictDiffRequest::new(opened.document_id, path.clone());
    let old_capture = port.capture(&request)?;
    let old_target = old_capture.target.clone().expect("old target");
    let old_local = old_capture.old.identity.clone().expect("old local");
    let (old_frozen_actual, _) =
        decode_frozen_disk_identity(&old_target.disk_identity).expect("decode old");

    let current = rewrite_preserving_identity(&path, b"disk-bbbb\n")?;
    assert_eq!(current, old_frozen_actual);
    let fresh_observation = host
        .observe(opened.document_id, &path)?
        .ok_or("fresh observation")?;
    assert_ne!(
        fresh_observation.disk_identity.as_ref(),
        Some(&old_target.disk_identity)
    );
    let error = port
        .save_resolved(ConflictSaveRequest {
            target: old_target.clone(),
            local_identity: old_local.clone(),
            resolved_text: "resolved-old\n".to_owned(),
        })
        .expect_err("old capture must be rejected after disk rewrite");
    assert!(matches!(error, ConflictSaveError::Stale { .. }));
    assert_eq!(fs::read(&path)?, b"disk-bbbb\n");

    let new_capture = port.capture(&request)?;
    assert_ne!(new_capture.target, old_capture.target);
    let outcome = port
        .save_resolved(ConflictSaveRequest {
            target: new_capture.target.clone().expect("new target"),
            local_identity: new_capture.old.identity.clone().expect("new local"),
            resolved_text: "resolved-new\n".to_owned(),
        })
        .map_err(|error| format!("new binding should save: {error}"))?;
    assert_eq!(outcome.saved_revision, DocumentRevision(2));
    assert_eq!(fs::read(&path)?, b"resolved-new\n");
    assert!(host.observe(opened.document_id, &path)?.is_none());
    Ok(())
}

#[test]
fn foreign_document_path_binding_is_rejected() -> TestResult {
    let root = tempfile::tempdir()?;
    let first_path = root.path().join("first.md");
    let second_path = root.path().join("second.md");
    fs::write(&first_path, b"first\r\n")?;
    fs::write(&second_path, b"second\r\n")?;
    let service = test_service();
    let first = open_markdown_file(&service, &first_path, LoadingPolicy::default())?;
    let second = open_markdown_file(&service, &second_path, LoadingPolicy::default())?;
    let first_handle = first.handle();
    replace_local_text(&first_handle, "local\n")?;
    mark_disk_conflict(&first_handle, &first_path, b"disk\r\n")?;
    let (host, _port) = test_host(&service);
    let expected = modified_expected(&host, first.document_id, &first_path)?;
    let mut cross_bound = expected.clone();
    cross_bound.path = second_path.clone();
    assert!(matches!(
        host.overwrite(&cross_bound),
        Err(ConflictWriteError::Stale)
    ));
    assert_eq!(fs::read(&second_path)?, b"second\r\n");
    assert_eq!(
        controller_state(&second.handle())?.3,
        None,
        "other document conflict state must stay untouched"
    );
    Ok(())
}

#[test]
fn large_file_inspect_disk_streams_digest_instead_of_skipping() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("large.bin");
    let len = super::super::MAX_DIFF_BYTES + 1;
    {
        let file = fs::File::create(&path)?;
        file.set_len(len)?;
    }
    let inspected = match super::super::inspect_disk(&path) {
        Ok(disk) => disk,
        Err(_) => return Err("large disk inspection failed".into()),
    };
    assert!(inspected.decoded_text.is_none());
    assert_eq!(
        inspected.raw_digest,
        gmark_paged_document::file_content_digest(&path)?
    );
    Ok(())
}

#[test]
fn atomic_write_pre_replace_digest_guard_rejects_staging_period_rewrite() -> TestResult {
    use std::io::Write as _;
    let root = tempfile::tempdir()?;
    let path = root.path().join("staging-race.md");
    fs::write(&path, b"alpha\r\n")?;
    let expected_identity = gmark_paged_document::FileSource::open(&path)?.identity()?;
    let expected_digest = gmark_paged_document::file_content_digest(&path)?;
    let cancellation = SearchCancellation::default();
    let result = gmark_paged_document::atomic_write_stream_with_digest(
        &path,
        Some(&expected_identity),
        Some(&expected_digest),
        &cancellation,
        |output, _| {
            // During the temporary storage period, the target data will be rewritten in place, while the metadata remains unchanged. Before the replacement process begins, a check on the summary must be performed to ensure that the submission cannot be accepted.
            let metadata = fs::metadata(&path)
                .map_err(|error| PagedDocumentError::InvalidTransaction(error.to_string()))?;
            let modified = metadata
                .modified()
                .map_err(|error| PagedDocumentError::InvalidTransaction(error.to_string()))?;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .map_err(|error| PagedDocumentError::InvalidTransaction(error.to_string()))?;
            file.set_len(0)
                .and_then(|_| file.write_all(b"EVIL\r\n"))
                .and_then(|_| file.sync_all())
                .and_then(|_| file.set_modified(modified))
                .map_err(|error| PagedDocumentError::InvalidTransaction(error.to_string()))?;
            output
                .write_all(b"replacement\r\n")
                .map_err(|error| PagedDocumentError::InvalidTransaction(error.to_string()))
        },
    );
    assert!(matches!(result, Err(PagedDocumentError::SourceChanged)));
    assert_eq!(fs::read(&path)?, b"EVIL\r\n");
    Ok(())
}

#[test]
fn write_snapshot_baseline_digest_guard_rejects_same_metadata_rewrite() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("snapshot-guard.md");
    fs::write(&path, b"alpha\r\n")?;
    let service = test_service();
    let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    let handle = opened.handle();
    let snapshot = handle.lock()?.session().save_snapshot();
    assert!(snapshot.baseline_digest.is_some());

    let current = rewrite_preserving_identity(&path, b"ALPHA\r\n")?;
    let frozen = FileIdentity::from(&gmark_paged_document::FileSource::open(&path)?.identity()?);
    assert_eq!(current, frozen);
    let error = snapshot
        .save_atomic_cancellable(&path, &SearchCancellation::default())
        .expect_err("atomic writer must reject frozen digest mismatch");
    assert!(matches!(error, PagedDocumentError::SourceChanged));
    assert_eq!(fs::read(&path)?, b"ALPHA\r\n");
    Ok(())
}

#[test]
fn shared_document_two_windows_converge_after_resolution() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("shared-window.md");
    fs::write(&path, b"base\n")?;
    let service = test_service();
    let first = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    let second = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    assert_eq!(first.document_id, second.document_id);
    let first_handle = first.handle();
    let second_handle = second.handle();
    replace_local_text(&first_handle, "local\n")?;
    mark_disk_conflict(&first_handle, &path, b"disk\n")?;
    let (_host, port) = test_host(&service);
    let request = ConflictDiffRequest::new(first.document_id, path.clone());
    let capture = port.capture(&request)?;
    port.save_resolved(ConflictSaveRequest {
        target: capture.target.clone().expect("target"),
        local_identity: capture.old.identity.clone().expect("local identity"),
        resolved_text: "resolved\n".to_owned(),
    })
    .map_err(|error| format!("shared save failed: {error}"))?;
    for handle in [&first_handle, &second_handle] {
        let (_, _, dirty, conflict, text) = controller_state(handle)?;
        assert!(!dirty);
        assert!(conflict.is_none());
        assert_eq!(text, "resolved\n");
    }
    Ok(())
}

#[test]
fn save_resolved_clears_source_recovery_journal_before_return() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("recovery.md");
    fs::write(&path, b"base\r\n")?;
    let service = test_service();
    let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    let handle = opened.handle();
    let recovery = Arc::new(gmark_plugin_source::SharedRecoveryState::new());
    let _ = handle
        .install_shared_extension(Arc::clone(&recovery))
        .map_err(|error| error.to_string())?;
    let initial = handle.lock()?.session().save_snapshot();
    recovery
        .ensure_started(root.path(), Some(&path), &initial)
        .map_err(|error| error.to_string())?;
    replace_local_text(&handle, "local\n")?;
    let dirty_snapshot = handle.lock()?.session().save_snapshot();
    let record = RecoveryRecord {
        action: RecoveryAction::Transaction(Transaction::new(
            DocumentRevision(1),
            vec![SourceEdit::new(0..0, "local")],
        )),
        selection: Some(Default::default()),
        view_id: DocumentViewId::source(),
    };
    recovery
        .enqueue(gmark_plugin_source::RecoveryJob::Record {
            revision: DocumentRevision(1),
            snapshot: dirty_snapshot,
            record,
        })
        .map_err(|error| error.to_string())?;
    recovery
        .flush_and_confirm(Duration::from_secs(2))
        .map_err(|error| error.to_string())?;
    assert!(recovery.has_active_journal());
    let before = recovery.checkpoint_count();
    mark_disk_conflict(&handle, &path, b"disk\r\n")?;
    let (_host, port) = test_host(&service);
    let request = ConflictDiffRequest::new(opened.document_id, path.clone());
    let capture = port.capture(&request)?;
    port.save_resolved(ConflictSaveRequest {
        target: capture.target.clone().expect("target"),
        local_identity: capture.old.identity.clone().expect("local identity"),
        resolved_text: "resolved\n".to_owned(),
    })
    .map_err(|error| format!("save should succeed: {error}"))?;
    assert!(
        recovery.checkpoint_count() > before,
        "successful resolution must sync checkpoint recovery before returning"
    );
    assert!(recovery.last_error().is_none());
    let _ = recovery.shutdown_and_join();
    Ok(())
}

#[cfg(windows)]
#[test]
fn unreadable_disk_is_not_misclassified_as_deleted_or_recreated() -> TestResult {
    use std::os::windows::fs::OpenOptionsExt as _;
    let root = tempfile::tempdir()?;
    let path = root.path().join("locked.md");
    fs::write(&path, b"base\r\n")?;
    let service = test_service();
    let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    let handle = opened.handle();
    replace_local_text(&handle, "local\n")?;
    mark_disk_conflict(&handle, &path, b"disk\r\n")?;
    let (host, _port) = test_host(&service);
    let expected = modified_expected(&host, opened.document_id, &path)?;

    let locked = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)?;
    assert!(
        host.observe(opened.document_id, &path).is_err(),
        "sharing violation must be reported as unreadable, not deleted"
    );
    assert!(matches!(
        host.overwrite(&expected),
        Err(ConflictWriteError::Failed(_))
    ));
    drop(locked);
    assert_eq!(fs::read(&path)?, b"disk\r\n");
    let (_, _, dirty, conflict, _) = controller_state(&handle)?;
    assert!(dirty);
    assert!(conflict.is_some());
    Ok(())
}

#[cfg(windows)]
#[test]
fn retargeted_junction_cannot_redirect_old_binding_to_other_file() -> TestResult {
    let root = tempfile::tempdir()?;
    let live = root.path().join("live");
    let other = root.path().join("other");
    fs::create_dir_all(&live)?;
    fs::create_dir_all(&other)?;
    let path = live.join("note.md");
    fs::write(&path, b"alpha\r\n")?;
    let other_file = other.join("note.md");
    fs::write(&other_file, b"beta\r\n")?;
    let service = test_service();
    let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    let handle = opened.handle();
    replace_local_text(&handle, "local\n")?;
    mark_disk_conflict(&handle, &path, b"disk\r\n")?;
    let (host, port) = test_host(&service);
    let expected = modified_expected(&host, opened.document_id, &path)?;

    let moved = root.path().join("live-moved");
    fs::rename(&live, &moved)?;
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&live)
        .arg(&other)
        .status()?;
    if !status.success() {
        return Ok(());
    }
    assert!(
        host.observe(opened.document_id, &path).is_err(),
        "junction retarget must not be cached as the document disk identity"
    );
    assert!(matches!(
        host.overwrite(&expected),
        Err(ConflictWriteError::Stale | ConflictWriteError::Failed(_))
    ));
    assert!(
        port.capture(&ConflictDiffRequest::new(opened.document_id, path.clone()))
            .is_err(),
        "capture must not bind another file behind a retargeted junction"
    );
    assert_eq!(fs::read(&other_file)?, b"beta\r\n");
    Ok(())
}

#[test]
fn late_recovery_cleanup_after_new_edit_skips_and_keeps_new_record() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("late-cleanup.md");
    fs::write(&path, b"base\r\n")?;
    let service = test_service();
    let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    let handle = opened.handle();
    let recovery = Arc::new(gmark_plugin_source::SharedRecoveryState::new());
    let _ = handle
        .install_shared_extension(Arc::clone(&recovery))
        .map_err(|error| error.to_string())?;
    let initial = handle.lock()?.session().save_snapshot();
    recovery
        .ensure_started(root.path(), Some(&path), &initial)
        .map_err(|error| error.to_string())?;
    replace_local_text(&handle, "local\n")?;
    let dirty_snapshot = handle.lock()?.session().save_snapshot();
    recovery
        .enqueue(gmark_plugin_source::RecoveryJob::Record {
            revision: DocumentRevision(1),
            snapshot: dirty_snapshot,
            record: RecoveryRecord {
                action: RecoveryAction::Undo,
                selection: Some(Default::default()),
                view_id: DocumentViewId::source(),
            },
        })
        .map_err(|error| error.to_string())?;
    recovery
        .flush_and_confirm(Duration::from_secs(2))
        .map_err(|error| error.to_string())?;
    mark_disk_conflict(&handle, &path, b"disk\r\n")?;
    let (host, port) = test_host(&service);
    let request = ConflictDiffRequest::new(opened.document_id, path.clone());
    let capture = port.capture(&request)?;
    let saved_revision = port
        .save_resolved(ConflictSaveRequest {
            target: capture.target.clone().expect("target"),
            local_identity: capture.old.identity.clone().expect("local"),
            resolved_text: "resolved\n".to_owned(),
        })
        .map_err(|error| format!("save should succeed: {error}"))?
        .saved_revision;

    // After the document is edited and moved to the next revision stage, any outdated versions that were saved later must be skipped over, rather than creating new barriers between them.
    replace_local_text(&handle, "newer\n")?;
    let checkpoints_before = recovery.checkpoint_count();
    host.clear_recovery_after_commit(&handle, &path, saved_revision);
    assert_eq!(
        recovery.checkpoint_count(),
        checkpoints_before,
        "late cleanup must skip when a newer local revision exists"
    );
    let newer_snapshot = handle.lock()?.session().save_snapshot();
    recovery
        .enqueue(gmark_plugin_source::RecoveryJob::Record {
            revision: newer_snapshot.revision,
            snapshot: newer_snapshot,
            record: RecoveryRecord {
                action: RecoveryAction::Undo,
                selection: Some(Default::default()),
                view_id: DocumentViewId::source(),
            },
        })
        .map_err(|error| error.to_string())?;
    recovery
        .flush_and_confirm(Duration::from_secs(2))
        .map_err(|error| error.to_string())?;
    let journal_path = recovery
        .journal_path()
        .ok_or("new revision recovery journal should exist")?;
    let replayed = gmark_document_runtime::replay_resident_recovery_journal(&journal_path)
        .map_err(|error| error.to_string())?;
    assert_eq!(replayed.source, "newer\n");
    let _ = recovery.shutdown_and_join();
    Ok(())
}

#[test]
fn saved_event_reports_actual_revision_and_identity() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("events.md");
    fs::write(&path, b"base\n")?;
    let service = test_service();
    let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    let handle = opened.handle();
    replace_local_text(&handle, "local\n")?;
    mark_disk_conflict(&handle, &path, b"disk\n")?;
    let (_, mut events) = handle.subscribe_with_snapshot()?;
    let (_, port) = test_host(&service);
    let request = ConflictDiffRequest::new(opened.document_id, path.clone());
    let capture = port.capture(&request)?;
    port.save_resolved(ConflictSaveRequest {
        target: capture.target.clone().expect("target"),
        local_identity: capture.old.identity.clone().expect("old identity"),
        resolved_text: "resolved\n".to_owned(),
    })
    .map_err(|error| format!("save should succeed: {error}"))?;
    let drained = events.poll()?;
    assert!(drained.iter().any(|event| matches!(
        event,
        DocumentEvent::Saved { revision, dirty, .. }
            if *revision == DocumentRevision(2) && !dirty
    )));
    {
        let controller = handle.lock()?;
        assert!(controller.save_in_flight_revision().is_none());
        assert!(controller.save_pending_revision().is_none());
    }
    Ok(())
}
