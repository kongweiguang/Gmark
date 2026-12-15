// @author kongweiguang

use super::*;

/// 旧大文件纯追加保留既有增量接收路径；仅对干净的 UTF-8 Paged 文档尝试，
/// 追加索引或前缀验证失败时回退全新会话静默重载，不覆盖任何本地内容。
pub(super) fn accept_clean_paged_append(
    handle: &DocumentHandle,
    path: &Path,
    prober: &dyn DocumentProbePort,
    source: FileSource,
    snapshot: &WatchSnapshot,
    identity_paged: &gmark_paged_document::FileIdentity,
    disk_digest: Option<FileDigest>,
) -> Result<ProcessStep, String> {
    let identity = FileIdentity::from(identity_paged);
    let index = match LineIndex::build(&source) {
        Ok(index) => index,
        Err(_) => return reload_clean_document(handle, path, snapshot, identity_paged, prober),
    };
    match handle.accept_external_append(
        snapshot.revision,
        snapshot.identity.clone(),
        source,
        index,
        identity.clone(),
    ) {
        Ok(()) => {
            let Some(new_revision) = snapshot.revision.0.checked_add(1) else {
                return Ok(ProcessStep::Done(false));
            };
            let Some(disk_digest) = disk_digest else {
                // 大文件追加不计算全文摘要，基线保持 None，后续同长度事件保守冲突。
                return Ok(ProcessStep::Done(false));
            };
            match handle.record_external_baseline_digest(
                DocumentRevision(new_revision),
                identity,
                disk_digest,
            ) {
                Ok(()) => Ok(ProcessStep::Done(false)),
                Err(error) if is_stale_controller_error(&error) => Ok(ProcessStep::Retry),
                Err(_) => {
                    report_conflict(handle, ExternalConflictReason::Error)?;
                    Ok(ProcessStep::Done(false))
                }
            }
        }
        Err(error) if is_stale_controller_error(&error) => Ok(ProcessStep::Retry),
        Err(_) => reload_clean_document(handle, path, snapshot, identity_paged, prober),
    }
}

/// clean 文档静默刷新：复用既有 probe/build_host_session 路径，并在安装前双重校验磁盘与本地版本。
pub(super) fn reload_clean_document(
    handle: &DocumentHandle,
    path: &Path,
    snapshot: &WatchSnapshot,
    identity_paged: &gmark_paged_document::FileIdentity,
    prober: &dyn DocumentProbePort,
) -> Result<ProcessStep, String> {
    let policy = LoadingPolicy {
        max_resident_bytes: Some(snapshot.loading_limits.max_resident_bytes),
        force_safe_source: snapshot.backend == DocumentBackendKind::Paged,
    };
    let probe = match prober.probe_with_policy(path, policy) {
        Ok(probe) => probe,
        Err(_) => {
            report_conflict(handle, ExternalConflictReason::DiskUnavailable)?;
            return Ok(ProcessStep::Done(false));
        }
    };
    let prepared_source = match FileSource::open(path) {
        Ok(source) => source,
        Err(error) => {
            report_conflict(handle, disk_error_reason(&error))?;
            return Ok(ProcessStep::Done(false));
        }
    };
    let prepared = match prepare_utf8_source(prepared_source, probe.encoding.clone()) {
        Ok(prepared) => prepared,
        Err(_) => {
            report_conflict(handle, ExternalConflictReason::DiskUnavailable)?;
            return Ok(ProcessStep::Done(false));
        }
    };
    let session = match build_host_session(probe, prepared) {
        Ok(session) => session,
        Err(_) => {
            report_conflict(handle, ExternalConflictReason::DiskUnavailable)?;
            return Ok(ProcessStep::Done(false));
        }
    };
    if session.file_identity != FileIdentity::from(identity_paged) {
        return Ok(ProcessStep::Retry);
    }
    if !disk_identity_matches(path, identity_paged)? {
        return Ok(ProcessStep::Retry);
    }
    match handle.install_external_reload(snapshot.revision, snapshot.identity.clone(), session) {
        Ok(()) => Ok(ProcessStep::Done(false)),
        Err(error) if is_stale_controller_error(&error) => Ok(ProcessStep::Retry),
        Err(_) => {
            report_conflict(handle, ExternalConflictReason::Error)?;
            Ok(ProcessStep::Done(false))
        }
    }
}

/// 只有底层 IO 明确为 NotFound 才判断外删；权限拒绝、共享违例等一律视为暂时不可用。
pub(super) fn disk_error_reason(error: &PagedDocumentError) -> ExternalConflictReason {
    match error {
        PagedDocumentError::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound => {
            ExternalConflictReason::DiskDeleted
        }
        _ => ExternalConflictReason::DiskUnavailable,
    }
}

/// 统一上报监听冲突；重复同分类由 Controller 去重，不产生旧式模态事件。
pub(super) fn report_conflict(
    handle: &DocumentHandle,
    reason: ExternalConflictReason,
) -> Result<(), String> {
    handle
        .report_external_conflict(reason)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// 判断失败是否只是观察基线过期，可安全重试而不是直接降级为冲突。
pub(super) fn is_stale_controller_error(error: &ControllerError) -> bool {
    matches!(
        error,
        ControllerError::ExternalRevisionMismatch { .. }
            | ControllerError::ExternalIdentityMismatch { .. }
            | ControllerError::DocumentDirty
    )
}

/// 在锁外复核磁盘身份，任何读取失败都视为不再匹配并触发重试。
pub(super) fn disk_identity_matches(
    path: &Path,
    expected: &gmark_paged_document::FileIdentity,
) -> Result<bool, String> {
    match FileSource::open(path).and_then(|source| source.identity()) {
        Ok(current) => Ok(current == *expected),
        Err(_) => Ok(false),
    }
}

/// 仅在合并/比较预算内物化规范化磁盘文本；调用方已校验小文件上限。
pub(super) fn read_normalized_source(source: &FileSource) -> Result<String, String> {
    let len = source.identity().map_err(|error| error.to_string())?.len;
    let bytes = source
        .read_range(0, len)
        .map_err(|error| error.to_string())?;
    let text =
        String::from_utf8(bytes).map_err(|_| "external file is not valid UTF-8".to_owned())?;
    Ok(normalize_external_text(&text))
}

/// 仅在预算内物化当前文档规范化文本；Paged 或无摘要大文件不会经过此路径。
pub(super) fn read_normalized_snapshot(snapshot: &dyn DocumentSnapshot) -> Result<String, String> {
    let len = snapshot.len();
    let bytes = snapshot
        .read_range(0..len)
        .map_err(|error| error.to_string())?;
    let text = String::from_utf8(bytes).map_err(|_| "document is not valid UTF-8".to_owned())?;
    Ok(normalize_external_text(&text))
}

/// 采样磁盘当前文件身份并在发生漂移时向共享控制器广播 `ExternalConflict`。
/// 旧式显式入口保持原事件语义；监听后台统一使用 `DocumentCommand::ReportExternalConflict`。
pub fn dispatch_external_conflict(handle: &DocumentHandle, path: &Path) {
    let expected = match handle.lock() {
        Ok(controller) => controller.session().file_identity.clone(),
        Err(error) => {
            eprintln!("failed to inspect external file identity: {error}");
            return;
        }
    };
    let current = gmark_paged_document::FileSource::open(path)
        .and_then(|source| source.identity())
        .map(|identity| FileIdentity::from(&identity));
    let identity = match current {
        Ok(identity) if identity == expected => return,
        Ok(identity) => identity,
        Err(_) => expected,
    };
    let Ok(mut controller) = handle.lock() else {
        return;
    };
    let _ = controller.dispatch(DocumentCommand::ExternalConflict { identity });
}

/// 仅当槽位内登记的 token 与当前监视线程一致时才移除表项，防止旧监视器误删新监视器。
pub(in super::super) fn remove_watcher(
    watchers: &Weak<Mutex<BTreeMap<DocumentRegistryKey, WatcherEntry>>>,
    key: &DocumentRegistryKey,
    token: &Arc<()>,
) -> bool {
    let Some(watchers) = watchers.upgrade() else {
        return false;
    };
    let mut entries = match watchers.lock() {
        Ok(entries) => entries,
        Err(poisoned) => poisoned.into_inner(),
    };
    if entries.get(key).is_some_and(|entry| {
        let current_token = watcher_registration_parts(&entry.registration).1;
        Arc::ptr_eq(&current_token, token)
    }) {
        entries.remove(key);
        true
    } else {
        false
    }
}

/// 提取监视器注册三元组，保持内部锁封装不向调用方泄漏。
pub(in super::super) fn watcher_registration_parts(
    registration: &WatcherRegistration,
) -> (DocumentRegistryKey, Arc<()>, Weak<WatcherControl>) {
    let state = match registration.lock() {
        Ok(state) => state,
        Err(poisoned) => poisoned.into_inner(),
    };
    (state.0.clone(), Arc::clone(&state.1), state.2.clone())
}

/// 在监视器结束或打开失败时清理对应路径键的全部单飞探测缓存。
pub(in super::super) fn clear_probe_entries(
    probes: &Weak<Mutex<BTreeMap<ProbeKey, Arc<ProbeSlot>>>>,
    key: &DocumentRegistryKey,
) {
    let Some(probes) = probes.upgrade() else {
        return;
    };
    let mut entries = match probes.lock() {
        Ok(entries) => entries,
        Err(poisoned) => poisoned.into_inner(),
    };
    entries.retain(|probe_key, _| &probe_key.key != key);
}
