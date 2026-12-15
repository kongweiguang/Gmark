// @author kongweiguang

use std::error::Error;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use gmark_document_core::{
    DocumentRevision, DocumentViewId, LoadingPolicy, RecoveryAction, RecoveryRecord, SourceEdit,
    TextEncoding, Transaction,
};
use gmark_document_runtime::{
    DocumentCommand, DocumentEvent, DocumentHandle, DocumentId, DocumentViewInstanceId,
    ExternalConflictReason, FileIdentity,
};
use gmark_paged_document::{PagedDocumentError, SearchCancellation};
use gmark_workbench::contracts::{
    ConflictExpected, ConflictHost, ConflictKind, ConflictWriteError,
};
use gmark_workbench::document_diff::{
    ConflictDiffPort, ConflictDiffRequest, ConflictSaveError, ConflictSaveRequest, DiffScenario,
};

use super::super::diff_host::{DiffHostState, RootDocumentDiffHost};
use super::super::{DocumentService, ResidentMarkdownSource};
use super::{
    CommitCreateNewError, RootConflictHost, StagedCreateFile, commit_staged_no_replace,
    decode_frozen_disk_identity, lexical_paths_match,
};

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

/// 用无文件监视器的应用文档服务构造根服务，避免后台 watcher 抢跑测试中的同步冲突动作。
fn test_service() -> DocumentService {
    let inner = gmark_application::DocumentService::with_ports(
        Arc::new(gmark_application::NoopFileWatcherPort),
        Arc::new(gmark_application::BoundedFileProbePort),
    );
    DocumentService {
        inner,
        diff_state: Arc::new(DiffHostState::default()),
    }
}

/// 以当前测试根服务装配安全端口与差异宿主，三者共享同一注册表与差异状态。
fn test_host(service: &DocumentService) -> (Arc<RootConflictHost>, Arc<dyn ConflictDiffPort>) {
    let diff_host = Arc::new(RootDocumentDiffHost::new(
        service.inner().clone(),
        Arc::clone(&service.diff_state),
    ));
    let host = Arc::new(RootConflictHost::new(service.inner().clone(), diff_host));
    let port = super::super::conflict_diff_port::installable_port(Arc::clone(&host));
    (host, port)
}

/// 通过根 DocumentService 打开磁盘上的真实 Markdown 文件，保留探测到的编码与身份。
fn open_markdown_file(
    service: &DocumentService,
    path: &Path,
    policy: LoadingPolicy,
) -> TestResult<super::super::SharedResidentOpen> {
    let opened = service.open_resident_file(path, policy, |normalized, policy| {
        let probe = crate::document_io::probe_document_with_policy(normalized, policy)?;
        let opened = crate::document_io::read_resident_text_from_probe(
            normalized,
            &probe,
            policy.effective_limits(),
        )?;
        Ok::<_, anyhow::Error>(ResidentMarkdownSource::from_opened(normalized, opened))
    })?;
    Ok(opened)
}

/// 以强制分页策略打开真实文件，用于验证 Paged 原始行尾映射与保存收敛。
fn open_paged_file(
    service: &DocumentService,
    path: &Path,
) -> TestResult<super::super::SharedDocumentHostOpen> {
    let policy = LoadingPolicy {
        max_resident_bytes: Some(1),
        force_safe_source: false,
    };
    let probe = crate::document_io::probe_document_with_policy(path, policy)?;
    let opened = service.open_paged(path, probe.clone(), policy, |normalized, _, _| {
        let source = gmark_paged_document::FileSource::open(normalized)?;
        gmark_paged_document::prepare_utf8_source(source, probe.encoding.clone())
    })?;
    Ok(opened)
}

/// 在共享控制器内以单个事务替换全文，模拟用户冲突前的本地编辑并保留 dirty。
fn replace_local_text(handle: &DocumentHandle, text: &str) -> TestResult {
    let mut controller = handle.lock()?;
    let revision = DocumentRevision(controller.session().revision());
    let len = controller.session().len();
    let view_id = DocumentViewInstanceId::new();
    let transaction_id = controller.next_transaction_id();
    controller.dispatch(DocumentCommand::ApplyTransaction {
        view_id,
        transaction_id,
        transaction: Transaction::new(revision, vec![SourceEdit::new(0..len, text.to_owned())]),
        selection_before: Default::default(),
        selection_after: Default::default(),
    })?;
    controller.close_view(view_id);
    Ok(())
}

/// 模拟外部写入并上报 Modified 冲突，冻结当前修订与磁盘身份供后续断言。
fn mark_disk_conflict(handle: &DocumentHandle, path: &Path, disk_bytes: &[u8]) -> TestResult {
    fs::write(path, disk_bytes)?;
    handle.report_external_conflict(ExternalConflictReason::DiskChanged)?;
    Ok(())
}

/// 当前控制器本地身份、修订、dirty 与冲突原因快照，用于断言失败不改原稿与成功收敛。
fn controller_state(
    handle: &DocumentHandle,
) -> TestResult<(
    DocumentRevision,
    FileIdentity,
    bool,
    Option<ExternalConflictReason>,
    String,
)> {
    let controller = handle.lock()?;
    let session = controller.session();
    let snapshot = session.snapshot();
    let len = snapshot.len();
    let bytes = if len == 0 {
        Vec::new()
    } else {
        snapshot.read_range(0..len)?
    };
    let text = String::from_utf8(bytes)?;
    Ok((
        DocumentRevision(session.revision()),
        session.file_identity.clone(),
        session.dirty,
        controller.external_conflict_reason(),
        text,
    ))
}

/// 取得当前冻结目标的 Modified 预期绑定（来自真实 observe）。
fn modified_expected(
    host: &RootConflictHost,
    document_id: DocumentId,
    path: &Path,
) -> TestResult<ConflictExpected> {
    let observation = host
        .observe(document_id, path)?
        .ok_or("expected active conflict observation")?;
    Ok(ConflictExpected {
        document_id,
        path: observation.path,
        document_revision: observation.document_revision,
        disk_identity: observation.disk_identity,
        kind: ConflictKind::Modified,
    })
}

/// 同长度、同文件 ID 并恢复 mtime 的原地改写，用于验证冻结摘要而不只是元数据。
fn rewrite_preserving_identity(path: &Path, bytes: &[u8]) -> TestResult<FileIdentity> {
    let metadata = fs::metadata(path)?;
    let modified = metadata.modified()?;
    {
        use std::io::Write as _;
        let mut file = fs::OpenOptions::new().write(true).open(path)?;
        file.set_len(0)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        file.set_modified(modified)?;
    }
    Ok(FileIdentity::from(
        &gmark_paged_document::FileSource::open(path)?.identity()?,
    ))
}

/// UTF-16LE BOM 字节编码，用于验证编码与 BOM/CRLF 原样保持。
fn utf16le(text: &str) -> Vec<u8> {
    let mut bytes = vec![0xff, 0xfe];
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

/// 冲突状态和捕获使用同一文档的规范身份，打开路径可以是文件系统别名。
#[test]
fn conflict_state_observe_and_capture_bind_revision_identity_and_digest() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("note.md");
    fs::write(&path, b"base\r\n")?;
    let service = test_service();
    let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    let handle = opened.handle();
    replace_local_text(&handle, "local\n")?;
    mark_disk_conflict(&handle, &path, b"disk\r\n")?;
    let (host, port) = test_host(&service);
    let document_id = opened.document_id;

    let state = host
        .conflict_state(document_id, &path)
        .ok_or("conflict state should be visible from memory")?;
    assert_eq!(state.kind, ConflictKind::Modified);

    let expected = modified_expected(&host, document_id, &path)?;
    assert!(lexical_paths_match(
        &expected.path,
        &opened_identity(&handle)?.canonical_path
    ));
    assert_eq!(expected.document_revision, state.document_revision);
    let disk_identity = expected.disk_identity.clone().expect("disk identity");
    assert!(disk_identity.platform_id.is_some());

    let request = ConflictDiffRequest::new(document_id, path.clone());
    let capture = port.capture(&request)?;
    assert_eq!(capture.scenario, DiffScenario::ExternalConflict);
    assert_eq!(capture.document_id, Some(document_id));
    assert_eq!(capture.old.text.as_ref(), "local\n");
    assert_eq!(capture.new.text.as_ref(), "disk\n");
    let target = capture.target.as_ref().expect("capture target");
    assert_eq!(target.document_id, document_id);
    assert_eq!(target.base_revision, expected.document_revision);
    assert_eq!(target.disk_identity, disk_identity);
    assert_eq!(capture.old.identity, Some(opened_identity(&handle)?));

    // 冲突解除：磁盘内容与本地一致时 observe 返回 None，不再提供操作。
    fs::write(&path, "local\r\n")?;
    assert!(host.observe(document_id, &path)?.is_none());
    Ok(())
}

/// 取得当前共享会话本地身份，供捕获绑定断言。
fn opened_identity(handle: &DocumentHandle) -> TestResult<FileIdentity> {
    Ok(handle.lock()?.session().file_identity.clone())
}

#[test]
fn save_resolved_preserves_utf8_bom_crlf_and_converges_document() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("bom.md");
    fs::write(&path, b"\xef\xbb\xbfalpha\r\nbeta\r\n")?;
    let service = test_service();
    let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    let handle = opened.handle();
    replace_local_text(&handle, "alpha\nlocal\n")?;
    mark_disk_conflict(&handle, &path, b"\xef\xbb\xbfalpha\r\nbeta changed\r\n")?;
    let (host, port) = test_host(&service);
    let request = ConflictDiffRequest::new(opened.document_id, path.clone());
    let capture = port.capture(&request)?;
    let target = capture.target.clone().expect("target");
    let old_identity = capture.old.identity.clone().expect("old identity");

    let outcome = port
        .save_resolved(ConflictSaveRequest {
            target,
            local_identity: old_identity,
            resolved_text: "alpha\nmerged\nnew line\n".to_owned(),
        })
        .map_err(|error| format!("save should succeed: {error}"))?;
    assert_eq!(outcome.saved_revision, DocumentRevision(2));
    assert_eq!(
        fs::read(&path)?,
        b"\xef\xbb\xbfalpha\r\nmerged\r\nnew line\r\n".as_slice()
    );
    let (revision, identity, dirty, conflict, text) = controller_state(&handle)?;
    assert_eq!(revision, DocumentRevision(2));
    assert!(!dirty);
    assert!(conflict.is_none());
    assert_eq!(text, "alpha\nmerged\nnew line\n");
    assert_eq!(
        identity,
        FileIdentity::from(&gmark_paged_document::FileSource::open(&path)?.identity()?)
    );
    assert!(host.observe(opened.document_id, &path)?.is_none());
    assert!(host.conflict_state(opened.document_id, &path).is_none());
    Ok(())
}

#[test]
fn save_resolved_preserves_utf16le_bom_and_crlf() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("utf16.md");
    fs::write(&path, utf16le("alpha\r\nbeta\r\n"))?;
    let service = test_service();
    let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    let handle = opened.handle();
    replace_local_text(&handle, "alpha\nlocal\n")?;
    mark_disk_conflict(&handle, &path, &utf16le("alpha\r\nbeta changed\r\n"))?;
    let (host, port) = test_host(&service);
    let request = ConflictDiffRequest::new(opened.document_id, path.clone());
    let capture = port.capture(&request)?;
    let target = capture.target.clone().expect("target");
    let old_identity = capture.old.identity.clone().expect("old identity");
    port.save_resolved(ConflictSaveRequest {
        target,
        local_identity: old_identity,
        resolved_text: "alpha\nmerged\n".to_owned(),
    })
    .map_err(|error| format!("save should succeed: {error}"))?;
    assert_eq!(fs::read(&path)?, utf16le("alpha\r\nmerged\r\n"));
    let (_, _, dirty, conflict, text) = controller_state(&handle)?;
    assert!(!dirty);
    assert!(conflict.is_none());
    assert_eq!(text, "alpha\nmerged\n");
    assert!(host.observe(opened.document_id, &path)?.is_none());
    Ok(())
}

#[test]
fn save_resolved_paged_preserves_raw_crlf_and_converges() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("paged.md");
    fs::write(&path, b"alpha\r\nbeta\r\n")?;
    let service = test_service();
    let opened = open_paged_file(&service, &path)?;
    let handle = opened.handle();
    replace_local_text(&handle, "alpha\r\nlocal\r\n")?;
    mark_disk_conflict(&handle, &path, b"alpha\r\nbeta changed\r\n")?;
    let (host, port) = test_host(&service);
    let request = ConflictDiffRequest::new(opened.document_id, path.clone());
    let capture = port.capture(&request)?;
    assert_eq!(capture.old.text.as_ref(), "alpha\nlocal\n");
    assert_eq!(capture.new.text.as_ref(), "alpha\nbeta changed\n");
    let target = capture.target.clone().expect("target");
    let old_identity = capture.old.identity.clone().expect("old identity");
    port.save_resolved(ConflictSaveRequest {
        target,
        local_identity: old_identity,
        resolved_text: "alpha\nmerged\n".to_owned(),
    })
    .map_err(|error| format!("paged save should succeed: {error}"))?;
    assert_eq!(fs::read(&path)?, b"alpha\r\nmerged\r\n".as_slice());
    let (_, _, dirty, conflict, text) = controller_state(&handle)?;
    assert!(!dirty);
    assert!(conflict.is_none());
    assert_eq!(text, "alpha\r\nmerged\r\n");
    assert!(host.observe(opened.document_id, &path)?.is_none());
    Ok(())
}

#[test]
fn save_resolved_rejects_stale_revision_disk_and_spoofed_metadata() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("stale.md");
    fs::write(&path, b"base\n")?;
    let service = test_service();
    let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    let handle = opened.handle();
    replace_local_text(&handle, "local\n")?;
    mark_disk_conflict(&handle, &path, b"disk\n")?;
    let (_host, port) = test_host(&service);
    let request = ConflictDiffRequest::new(opened.document_id, path.clone());
    let capture = port.capture(&request)?;
    let target = capture.target.clone().expect("target");
    let old_identity = capture.old.identity.clone().expect("old identity");

    // 本地修订再变 -> Stale 且不写盘。
    replace_local_text(&handle, "local newer\n")?;
    let error = port
        .save_resolved(ConflictSaveRequest {
            target: target.clone(),
            local_identity: old_identity.clone(),
            resolved_text: "resolved\n".to_owned(),
        })
        .expect_err("stale local revision must reject");
    assert!(matches!(error, ConflictSaveError::Stale { .. }));
    assert_eq!(fs::read(&path)?, b"disk\n");

    // 重新捕获绑定新修订，再改磁盘 -> Stale，保留磁盘新内容不被覆盖。
    mark_disk_conflict(&handle, &path, b"disk2\n")?;
    let capture = port.capture(&request)?;
    let target2 = capture.target.clone().expect("target2");
    let old_identity2 = capture.old.identity.clone().expect("old identity2");
    fs::write(&path, b"disk changed again\n")?;
    let error = port
        .save_resolved(ConflictSaveRequest {
            target: target2.clone(),
            local_identity: old_identity2.clone(),
            resolved_text: "resolved\n".to_owned(),
        })
        .expect_err("changed disk identity must reject");
    assert!(matches!(error, ConflictSaveError::Stale { .. }));
    assert_eq!(fs::read(&path)?, b"disk changed again\n");

    // 同长度、同文件 ID、恢复 mtime 的原地改写必须被内容摘要识别。
    mark_disk_conflict(&handle, &path, b"disk-aaaa\n")?;
    replace_local_text(&handle, "local\n")?;
    let capture = port.capture(&request)?;
    let target3 = capture.target.clone().expect("target3");
    let old_identity3 = capture.old.identity.clone().expect("old identity3");
    let metadata = fs::metadata(&path)?;
    let modified = metadata.modified()?;
    {
        use std::io::Write as _;
        let mut file = fs::OpenOptions::new().write(true).open(&path)?;
        file.set_len(0)?;
        file.write_all(b"disk-bbbb\n")?;
        file.sync_all()?;
        file.set_modified(modified)?;
    }
    let (frozen_actual, _) =
        decode_frozen_disk_identity(&target3.disk_identity).expect("frozen identity");
    let new_identity =
        FileIdentity::from(&gmark_paged_document::FileSource::open(&path)?.identity()?);
    assert_eq!(
        new_identity, frozen_actual,
        "test precondition: in-place rewrite preserves FileIdentity"
    );
    let error = port
        .save_resolved(ConflictSaveRequest {
            target: target3,
            local_identity: old_identity3,
            resolved_text: "resolved\n".to_owned(),
        })
        .expect_err("spoofed metadata content change must reject via digest");
    assert!(matches!(error, ConflictSaveError::Stale { .. }));
    assert_eq!(fs::read(&path)?, b"disk-bbbb\n");
    Ok(())
}

#[test]
fn save_resolved_encoding_failure_keeps_document_and_disk_then_retries() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("legacy.md");
    fs::write(&path, b"alpha\r\n")?;
    let service = test_service();
    let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    let handle = opened.handle();
    {
        let mut controller = handle.lock()?;
        let view_id = DocumentViewInstanceId::new();
        let transaction_id = controller.next_transaction_id();
        controller.dispatch(DocumentCommand::SetEncoding {
            view_id,
            transaction_id,
            encoding: TextEncoding::Legacy("windows-1252".to_owned()),
        })?;
        controller.close_view(view_id);
    }
    replace_local_text(&handle, "local\n")?;
    mark_disk_conflict(&handle, &path, b"disk\r\n")?;
    let (host, port) = test_host(&service);
    let request = ConflictDiffRequest::new(opened.document_id, path.clone());
    let capture = port.capture(&request)?;
    let target = capture.target.clone().expect("target");
    let old_identity = capture.old.identity.clone().expect("old identity");
    let before = controller_state(&handle)?;

    let error = port
        .save_resolved(ConflictSaveRequest {
            target: target.clone(),
            local_identity: old_identity.clone(),
            resolved_text: "local 😀\n".to_owned(),
        })
        .expect_err("unrepresentable emoji must fail");
    assert!(matches!(error, ConflictSaveError::Failed { .. }));
    let after = controller_state(&handle)?;
    assert_eq!(after.0, before.0);
    assert_eq!(after.2, before.2);
    assert_eq!(after.3, before.3);
    assert_eq!(after.4, before.4);
    {
        let controller = handle.lock()?;
        assert!(controller.save_in_flight_revision().is_none());
        assert!(controller.save_pending_revision().is_none());
    }
    assert_eq!(fs::read(&path)?, b"disk\r\n");

    // 同一冻结绑定可重试；成功保留 windows-1252 与 CRLF。
    port.save_resolved(ConflictSaveRequest {
        target,
        local_identity: old_identity,
        resolved_text: "local ok\n".to_owned(),
    })
    .map_err(|error| format!("retry should succeed: {error}"))?;
    assert_eq!(fs::read(&path)?, b"local ok\r\n");
    assert!(host.observe(opened.document_id, &path)?.is_none());
    Ok(())
}

#[test]
fn overwrite_modified_clears_conflict_and_recreate_uses_create_new() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("recreate.md");
    fs::write(&path, b"\xef\xbb\xbfalpha\r\n")?;
    let service = test_service();
    let opened = open_markdown_file(&service, &path, LoadingPolicy::default())?;
    let handle = opened.handle();
    replace_local_text(&handle, "local\n")?;
    mark_disk_conflict(&handle, &path, b"\xef\xbb\xbfdisk\r\n")?;
    let (host, _port) = test_host(&service);

    let expected = modified_expected(&host, opened.document_id, &path)?;
    host.overwrite(&expected)?;
    assert_eq!(fs::read(&path)?, b"\xef\xbb\xbflocal\r\n".as_slice());
    let (_, _, dirty, conflict, text) = controller_state(&handle)?;
    assert!(!dirty);
    assert!(conflict.is_none());
    assert_eq!(text, "local\n");

    // 外删：记录删除冲突，capture 失败、save_resolved 拒绝，observe 返回 Deleted。
    fs::remove_file(&path)?;
    handle.report_external_conflict(ExternalConflictReason::DiskDeleted)?;
    let deleted = host
        .observe(opened.document_id, &path)?
        .ok_or("deleted observation")?;
    assert_eq!(deleted.kind, ConflictKind::Deleted);
    assert!(deleted.disk_identity.is_none());
    assert!(host.capture(opened.document_id, &path).is_err());
    let diff_error = test_host(&service)
        .1
        .capture(&ConflictDiffRequest::new(opened.document_id, path.clone()));
    assert!(diff_error.is_err());
    let expected_deleted = ConflictExpected {
        document_id: opened.document_id,
        path: deleted.path.clone(),
        document_revision: deleted.document_revision,
        disk_identity: None,
        kind: ConflictKind::Deleted,
    };
    assert!(matches!(
        host.save_resolved(
            &expected_deleted,
            &controller_state(&handle)?.1,
            "resolved\n"
        ),
        Err(ConflictWriteError::Stale)
    ));

    // 同名文件在冻结后出现：拒绝重建且新文件内容不被覆盖。
    fs::write(&path, b"\xef\xbb\xbfnew same name\r\n")?;
    assert!(matches!(
        host.overwrite(&expected_deleted),
        Err(ConflictWriteError::Stale)
    ));
    assert_eq!(fs::read(&path)?, b"\xef\xbb\xbfnew same name\r\n");

    // 删除后重新观察并重建：保留 BOM/CRLF，置净清冲突。
    fs::remove_file(&path)?;
    handle.report_external_conflict(ExternalConflictReason::DiskDeleted)?;
    let deleted = host
        .observe(opened.document_id, &path)?
        .ok_or("deleted observation again")?;
    let expected_deleted = ConflictExpected {
        document_id: opened.document_id,
        path: deleted.path.clone(),
        document_revision: deleted.document_revision,
        disk_identity: None,
        kind: ConflictKind::Deleted,
    };
    host.overwrite(&expected_deleted)?;
    assert_eq!(fs::read(&path)?, b"\xef\xbb\xbflocal\r\n".as_slice());
    let (_, _, dirty, conflict, _) = controller_state(&handle)?;
    assert!(!dirty);
    assert!(conflict.is_none());
    Ok(())
}

#[test]
fn recreate_commit_helper_never_overwrites_or_deletes_existing_target() -> TestResult {
    let root = tempfile::tempdir()?;
    let target = root.path().join("target.md");
    fs::write(&target, b"existing bytes")?;
    let stage_dir = tempfile::Builder::new()
        .prefix("stage-")
        .tempdir_in(root.path())?;
    let payload = stage_dir.path().join("payload");
    fs::write(&payload, b"new bytes")?;
    let payload_identity = gmark_paged_document::FileSource::open(&payload)?.identity()?;
    let staged = StagedCreateFile {
        _stage_dir: stage_dir,
        payload,
        payload_identity: payload_identity.clone(),
    };
    assert!(matches!(
        commit_staged_no_replace(&staged, &target),
        Err(CommitCreateNewError::Exists)
    ));
    assert_eq!(fs::read(&target)?, b"existing bytes");

    // 提交失败（缺暂存文件）只能清理自己的暂存，绝不能删除或改写已有用户文件。
    let missing_dir = tempfile::Builder::new()
        .prefix("missing-")
        .tempdir_in(root.path())?;
    let missing_stage = StagedCreateFile {
        payload: missing_dir.path().join("missing"),
        _stage_dir: missing_dir,
        payload_identity,
    };
    assert!(matches!(
        commit_staged_no_replace(&missing_stage, &target),
        Err(CommitCreateNewError::Failed(_))
    ));
    assert_eq!(fs::read(&target)?, b"existing bytes");
    Ok(())
}

#[path = "conflict_host/save_conflicts.rs"]
mod save_conflicts;
