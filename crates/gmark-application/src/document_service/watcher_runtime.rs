// @author kongweiguang

//! 监视器事件循环与外部文件变更分类逻辑。
//!
//! 常驻与分页控制器共享同一分类路径，并通过注入的 `DocumentProbePort` 完成
//! 外部无冲突重载探测，杜绝对基础设施具体实现的反向依赖。
//! 所有监听触发的变化只维护文档级状态与事件，不再直接请求旧式冲突模态弹窗。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use futures::StreamExt as _;
use gmark_document_core::{
    DocumentBackendKind, DocumentFormat, DocumentProfile, DocumentRevision, DocumentSnapshot,
    LoadingLimits, LoadingPolicy, TextEncoding,
};
use gmark_document_runtime::{
    ControllerError, DocumentBaselineSnapshot, DocumentCommand, DocumentHandle,
    DocumentRegistryKey, ExternalConflictReason, FileIdentity, MAX_AUTO_MERGE_BYTES,
    MAX_BASELINE_DIGEST_BYTES, SaveStateNotification, ThreeWayMergeOutcome, merge_three_way,
    normalize_external_text,
};
use gmark_paged_document::{
    FileDigest, FileSource, LineIndex, OpenProbe, PagedDocumentError, prepare_utf8_source,
};

use crate::ports::{DocumentProbePort, FileWatchSignal};

use super::runtime::build_host_session;
use super::watcher::{ProbeKey, ProbeSlot, WatcherControl, WatcherEntry, WatcherRegistration};

const PROCESS_ATTEMPTS: usize = 3;

/// 后台监视线程上下文，避免事件循环入口传递过多散落参数。
pub(super) struct WatcherTaskContext {
    pub(super) control: Arc<WatcherControl>,
    pub(super) path: PathBuf,
    pub(super) key: DocumentRegistryKey,
    pub(super) handle: DocumentHandle,
    pub(super) probe: Option<OpenProbe>,
    pub(super) prober: Arc<dyn DocumentProbePort>,
    pub(super) token: Arc<()>,
    pub(super) watchers: Weak<Mutex<BTreeMap<DocumentRegistryKey, WatcherEntry>>>,
    pub(super) probes: Weak<Mutex<BTreeMap<ProbeKey, Arc<ProbeSlot>>>>,
}

/// 后台监视器主循环；消费文件变更信号与保存状态通知，并在最后租约释放后清理状态。
pub(super) async fn run_watcher(
    ctx: WatcherTaskContext,
    receiver: futures::channel::mpsc::UnboundedReceiver<FileWatchSignal>,
    save_receiver: futures::channel::mpsc::UnboundedReceiver<SaveStateNotification>,
) {
    let WatcherTaskContext {
        control,
        path,
        key,
        handle,
        probe,
        prober,
        token,
        watchers,
        probes,
    } = ctx;
    let mut receiver = receiver.fuse();
    let mut save_receiver = save_receiver.fuse();
    let mut save_closed = false;
    let mut pending_changed = false;
    loop {
        if watchers.upgrade().is_none() {
            clear_probe_entries(&probes, &key);
            return;
        }
        if save_closed {
            match receiver.next().await {
                Some(FileWatchSignal::Changed) => {
                    pending_changed = handle_changed_signal(
                        &control,
                        &handle,
                        &path,
                        probe.as_ref(),
                        prober.as_ref(),
                    );
                }
                Some(FileWatchSignal::Error(detail)) => {
                    pending_changed = false;
                    control
                        .pending_changed
                        .store(false, std::sync::atomic::Ordering::Release);
                    eprintln!("file watcher error for '{}': {detail}", path.display());
                    let _ =
                        handle.report_external_conflict(ExternalConflictReason::DiskUnavailable);
                }
                None => {
                    let removed = remove_watcher(&watchers, &key, &token);
                    if removed {
                        clear_probe_entries(&probes, &key);
                    }
                    return;
                }
            }
            continue;
        }

        futures::select! {
            signal = receiver.next() => match signal {
                Some(FileWatchSignal::Changed) => {
                    pending_changed = handle_changed_signal(
                        &control,
                        &handle,
                        &path,
                        probe.as_ref(),
                        prober.as_ref(),
                    );
                }
                Some(FileWatchSignal::Error(detail)) => {
                    pending_changed = false;
                    control
                        .pending_changed
                        .store(false, std::sync::atomic::Ordering::Release);
                    eprintln!("file watcher error for '{}': {detail}", path.display());
                    let _ = handle.report_external_conflict(ExternalConflictReason::DiskUnavailable);
                }
                None => {
                    let removed = remove_watcher(&watchers, &key, &token);
                    if removed {
                        clear_probe_entries(&probes, &key);
                    }
                    return;
                }
            },
            notification = save_receiver.next() => match notification {
                Some(_) if pending_changed => {
                    pending_changed = handle_changed_signal(
                        &control,
                        &handle,
                        &path,
                        probe.as_ref(),
                        prober.as_ref(),
                    );
                }
                Some(_) => {}
                None => {
                    save_closed = true;
                }
            },
        }
    }
}

fn handle_changed_signal(
    control: &WatcherControl,
    handle: &DocumentHandle,
    path: &Path,
    probe: Option<&OpenProbe>,
    prober: &dyn DocumentProbePort,
) -> bool {
    match process_external_change(handle, path, probe, prober) {
        Ok(deferred) => {
            control
                .pending_changed
                .store(deferred, std::sync::atomic::Ordering::Release);
            deferred
        }
        Err(error) => {
            control
                .pending_changed
                .store(false, std::sync::atomic::Ordering::Release);
            eprintln!(
                "failed to process external change for '{}': {error}",
                path.display()
            );
            let _ = handle.report_external_conflict(ExternalConflictReason::Error);
            false
        }
    }
}

#[derive(Clone)]
struct WatchSnapshot {
    revision: DocumentRevision,
    save_in_flight_revision: Option<DocumentRevision>,
    identity: FileIdentity,
    dirty: bool,
    backend: DocumentBackendKind,
    profile: DocumentProfile,
    loading_limits: LoadingLimits,
    baseline_trusted: bool,
    baseline: Option<DocumentBaselineSnapshot>,
    baseline_digest: Option<FileDigest>,
    metadata_dirty: bool,
    snapshot: Arc<dyn DocumentSnapshot>,
}

fn capture_watch_snapshot(handle: &DocumentHandle) -> Result<WatchSnapshot, String> {
    let controller = handle.lock().map_err(|error| error.to_string())?;
    let session = controller.session();
    Ok(WatchSnapshot {
        revision: DocumentRevision(session.revision()),
        save_in_flight_revision: controller.save_in_flight_revision(),
        identity: session.file_identity.clone(),
        dirty: session.dirty,
        backend: session.store.kind(),
        profile: session.profile.clone(),
        loading_limits: session.loading_limits,
        baseline_trusted: session.baseline_trusted(),
        baseline: session.baseline_content(),
        baseline_digest: session.baseline_digest(),
        metadata_dirty: session.metadata_dirty(),
        snapshot: session.snapshot(),
    })
}

/// 对外部文件变更进行统一分类：保存中延迟重判、无本地修改静默刷新、
/// 仅时间戳/同内容忽略、两端一致解除冲突、可靠基线安全三方合并、其余保守冲突。
pub fn process_external_change(
    handle: &DocumentHandle,
    path: &Path,
    _probe: Option<&OpenProbe>,
    prober: &dyn DocumentProbePort,
) -> Result<bool, String> {
    for _ in 0..PROCESS_ATTEMPTS {
        match process_external_change_once(handle, path, prober) {
            Ok(ProcessStep::Done(deferred)) => return Ok(deferred),
            Ok(ProcessStep::Retry) => continue,
            Err(error) => return Err(error),
        }
    }
    let _ = handle.report_external_conflict(ExternalConflictReason::Error);
    Ok(false)
}

enum ProcessStep {
    Done(bool),
    Retry,
}

/// 执行一次完整分类；提交前重新核对磁盘身份，失配返回 Retry 让外层以新状态重判，
/// 防止旧异步探测覆盖 IO 期间产生的新编辑。
fn process_external_change_once(
    handle: &DocumentHandle,
    path: &Path,
    prober: &dyn DocumentProbePort,
) -> Result<ProcessStep, String> {
    let snapshot = capture_watch_snapshot(handle)?;
    if snapshot.save_in_flight_revision.is_some() {
        // 保存仍在进行时延迟分类，避免把自身原子重命名误判为外部冲突。
        return Ok(ProcessStep::Done(true));
    }
    let source = match FileSource::open(path) {
        Ok(source) => source,
        Err(error) => {
            report_conflict(handle, disk_error_reason(&error))?;
            return Ok(ProcessStep::Done(false));
        }
    };
    let identity_paged = match source.identity() {
        Ok(identity) => identity,
        Err(error) => {
            report_conflict(handle, disk_error_reason(&error))?;
            return Ok(ProcessStep::Done(false));
        }
    };
    let identity = FileIdentity::from(&identity_paged);
    // 保存已产生完整基线摘要时，按流核对当前句柄，识别自身保存通知并保护同身份改写。
    let disk_digest =
        if identity_paged.len <= MAX_BASELINE_DIGEST_BYTES || snapshot.baseline_digest.is_some() {
            match source.verified_digest() {
                Ok(digest) => Some(digest),
                Err(error) => {
                    report_conflict(handle, disk_error_reason(&error))?;
                    return Ok(ProcessStep::Done(false));
                }
            }
        } else {
            None
        };
    let baseline_matches_disk = matches!(
        (snapshot.baseline_digest, disk_digest),
        (Some(expected), Some(actual)) if expected == actual
    );

    if snapshot.backend == DocumentBackendKind::Paged {
        if snapshot.dirty {
            if baseline_matches_disk {
                // 磁盘原始字节仍等于基线：时间戳/同字节事件只同步身份，保留 dirty。
                return adopt_identity_or_retry(handle, &snapshot, path, &identity_paged, None);
            }
            let reason = if snapshot.metadata_dirty {
                ExternalConflictReason::LocalMetadataChange
            } else {
                ExternalConflictReason::UnsupportedBackend
            };
            report_conflict(handle, reason)?;
            return Ok(ProcessStep::Done(false));
        }
        if baseline_matches_disk {
            return adopt_identity_or_retry(handle, &snapshot, path, &identity_paged, None);
        }
        if matches!(snapshot.profile.encoding, TextEncoding::Utf8 { .. })
            && identity.platform_id == snapshot.identity.platform_id
            && identity_paged.len > snapshot.identity.len
        {
            return accept_clean_paged_append(
                handle,
                path,
                prober,
                source,
                &snapshot,
                &identity_paged,
                disk_digest,
            );
        }
        if identity_paged.len > MAX_BASELINE_DIGEST_BYTES
            && identity_paged.len == snapshot.identity.len
            && identity.platform_id == snapshot.identity.platform_id
        {
            // 大分页文件不能为每次时间戳事件全量摘要；任何同长度事件都保守交冲突，
            // 不静默重载、不清 dirty，也不把变化的基础文件当未变。
            report_conflict(handle, ExternalConflictReason::TooLarge)?;
            return Ok(ProcessStep::Done(false));
        }
        return reload_clean_document(handle, path, &snapshot, &identity_paged, prober);
    }

    if baseline_matches_disk {
        // 原始字节未变（含仅时间戳或身份元数据相同的同内容重写），不刷新正文,
        // 保留本地内容 dirty/元数据 dirty，只同步磁盘身份基线并解除旧冲突状态。
        return adopt_identity_or_retry(handle, &snapshot, path, &identity_paged, None);
    }

    if !snapshot.dirty && identity_paged.len <= MAX_AUTO_MERGE_BYTES as u64 {
        // 新磁盘代次可能更改编码，重新探测后再解码，不能沿用旧编码预读。
        return reload_clean_document(handle, path, &snapshot, &identity_paged, prober);
    }

    let local_len = snapshot.snapshot.len();
    if local_len > MAX_AUTO_MERGE_BYTES as u64 || identity_paged.len > MAX_AUTO_MERGE_BYTES as u64 {
        // 大文档不在监听路径做无界规范化/转码/全文比较；clean 仅在同长度事件上
        // 保守冲突，dirty 保留本地内容并给出明确的保守原因。
        if !snapshot.dirty {
            if identity_paged.len == snapshot.identity.len
                && identity.platform_id == snapshot.identity.platform_id
            {
                report_conflict(handle, ExternalConflictReason::TooLarge)?;
                return Ok(ProcessStep::Done(false));
            }
            return reload_clean_document(handle, path, &snapshot, &identity_paged, prober);
        }
        if snapshot.metadata_dirty {
            report_conflict(handle, ExternalConflictReason::LocalMetadataChange)?;
            return Ok(ProcessStep::Done(false));
        }
        let reason = if !matches!(
            snapshot.profile.format,
            DocumentFormat::Markdown | DocumentFormat::PlainText
        ) {
            ExternalConflictReason::UnsupportedFormat
        } else if !matches!(snapshot.profile.encoding, TextEncoding::Utf8 { .. }) {
            ExternalConflictReason::UnsupportedEncoding
        } else if !snapshot.baseline_trusted || snapshot.baseline.is_none() {
            ExternalConflictReason::BaselineUnavailable
        } else {
            ExternalConflictReason::TooLarge
        };
        report_conflict(handle, reason)?;
        return Ok(ProcessStep::Done(false));
    }
    let Some(disk_digest) = disk_digest else {
        report_conflict(handle, ExternalConflictReason::TooLarge)?;
        return Ok(ProcessStep::Done(false));
    };

    // 保留原始未切片源句柄，以便 `external_format_compatible` 检测磁盘 BOM 变化。
    let raw_source = source.clone();
    let disk_prepared = match prepare_utf8_source(source, snapshot.profile.encoding.clone()) {
        Ok(prepared) => prepared,
        Err(_) => {
            report_conflict(handle, ExternalConflictReason::DiskUnavailable)?;
            return Ok(ProcessStep::Done(false));
        }
    };
    let disk_source = disk_prepared.source().clone();
    let disk_len = disk_source.logical_len();
    let small_compare = local_len <= MAX_AUTO_MERGE_BYTES as u64
        && disk_len <= MAX_AUTO_MERGE_BYTES as u64
        && identity_paged.len <= MAX_AUTO_MERGE_BYTES as u64;
    let disk_norm = if small_compare {
        Some(read_normalized_source(&disk_source)?)
    } else {
        None
    };
    let local_norm = if small_compare {
        Some(read_normalized_snapshot(snapshot.snapshot.as_ref())?)
    } else {
        None
    };
    let content_equal = match (&disk_norm, &local_norm) {
        (Some(disk), Some(local)) => disk == local,
        _ => false,
    };
    if !disk_identity_matches(path, &identity_paged)? {
        return Ok(ProcessStep::Retry);
    }

    if !snapshot.dirty {
        // 干净文档的磁盘原始字节已变化：静默重载以同步内容与格式/BOM。
        return reload_clean_document(handle, path, &snapshot, &identity_paged, prober);
    }

    if snapshot.metadata_dirty {
        // 本地存在未保存编码/换行修改；任何非等价原始外变都保留本地 dirty 交冲突，
        // 不能按归一文本相同去清零元数据修改。
        report_conflict(handle, ExternalConflictReason::LocalMetadataChange)?;
        return Ok(ProcessStep::Done(false));
    }

    if !small_compare {
        let reason = if !matches!(
            snapshot.profile.format,
            DocumentFormat::Markdown | DocumentFormat::PlainText
        ) {
            ExternalConflictReason::UnsupportedFormat
        } else if !matches!(snapshot.profile.encoding, TextEncoding::Utf8 { .. }) {
            ExternalConflictReason::UnsupportedEncoding
        } else if !snapshot.baseline_trusted || snapshot.baseline.is_none() {
            ExternalConflictReason::BaselineUnavailable
        } else {
            ExternalConflictReason::TooLarge
        };
        report_conflict(handle, reason)?;
        return Ok(ProcessStep::Done(false));
    }

    let disk_norm = disk_norm.unwrap_or_default();
    let local_norm = local_norm.unwrap_or_default();
    if content_equal {
        let local_digest = handle
            .serialized_content_digest()
            .map_err(|error| error.to_string())?;
        if local_digest == Some(disk_digest) {
            match handle.resolve_external_identical_content(
                snapshot.revision,
                snapshot.identity.clone(),
                identity_paged.clone(),
                disk_digest,
            ) {
                Ok(()) => return Ok(ProcessStep::Done(false)),
                Err(error) if is_stale_controller_error(&error) => {
                    return Ok(ProcessStep::Retry);
                }
                Err(_) => {
                    report_conflict(handle, ExternalConflictReason::LocalMetadataChange)?;
                    return Ok(ProcessStep::Done(false));
                }
            }
        }
        // 归一文本相同但实际编码/BOM/换行字节不同，保守冲突而不伪造已保存。
        report_conflict(handle, ExternalConflictReason::LocalMetadataChange)?;
        return Ok(ProcessStep::Done(false));
    }

    let Some(baseline) = snapshot
        .baseline
        .as_ref()
        .filter(|_| snapshot.baseline_trusted)
    else {
        report_conflict(handle, ExternalConflictReason::BaselineUnavailable)?;
        return Ok(ProcessStep::Done(false));
    };
    // 格式属于受保护的磁盘修改，不能通过规范化文本或剥离 BOM 后的切片抹掉 BOM/换行变化。
    let raw_len = raw_source.logical_len();
    let disk_bytes = raw_source
        .read_range(0, raw_len)
        .map_err(|error| error.to_string())?;
    let disk_text = std::str::from_utf8(&disk_bytes).map_err(|error| error.to_string())?;
    {
        let controller = handle.lock().map_err(|error| error.to_string())?;
        if DocumentRevision(controller.session().revision()) != snapshot.revision {
            return Ok(ProcessStep::Retry);
        }
        if !controller.session().external_format_compatible(disk_text) {
            drop(controller);
            report_conflict(handle, ExternalConflictReason::LocalMetadataChange)?;
            return Ok(ProcessStep::Done(false));
        }
    }
    let baseline_norm = normalize_external_text(&baseline.to_text());
    if baseline_norm == disk_norm {
        // 仅磁盘格式/行尾字节变化而逻辑内容未变：保留本地 dirty，并刷新磁盘内容摘要。
        return adopt_identity_or_retry(
            handle,
            &snapshot,
            path,
            &identity_paged,
            Some(disk_digest),
        );
    }
    if !matches!(
        snapshot.profile.format,
        DocumentFormat::Markdown | DocumentFormat::PlainText
    ) {
        report_conflict(handle, ExternalConflictReason::UnsupportedFormat)?;
        return Ok(ProcessStep::Done(false));
    }
    if !matches!(snapshot.profile.encoding, TextEncoding::Utf8 { .. }) {
        report_conflict(handle, ExternalConflictReason::UnsupportedEncoding)?;
        return Ok(ProcessStep::Done(false));
    }
    if local_norm == baseline_norm {
        // 本地正文与基线相同却处于 dirty（例如恢复/仅元数据路径），不自动覆盖。
        report_conflict(handle, ExternalConflictReason::LocalMetadataChange)?;
        return Ok(ProcessStep::Done(false));
    }
    match merge_three_way(&baseline_norm, &local_norm, &disk_norm) {
        ThreeWayMergeOutcome::Conflict(reason) => {
            report_conflict(handle, reason)?;
            Ok(ProcessStep::Done(false))
        }
        ThreeWayMergeOutcome::Merged(merged) => {
            if !disk_identity_matches(path, &identity_paged)? {
                return Ok(ProcessStep::Retry);
            }
            match handle.apply_external_auto_merge(
                snapshot.revision,
                snapshot.identity.clone(),
                identity_paged,
                disk_norm,
                disk_digest,
                merged,
            ) {
                Ok(()) => Ok(ProcessStep::Done(false)),
                Err(error) if is_stale_controller_error(&error) => Ok(ProcessStep::Retry),
                Err(_) => {
                    report_conflict(handle, ExternalConflictReason::Error)?;
                    Ok(ProcessStep::Done(false))
                }
            }
        }
    }
}

/// 仅在磁盘身份复核一致后同步基线身份；若磁盘逻辑内容等价但原始格式字节已变，
/// 同时记录新摘要，避免下一次时间戳事件再次误判为内容变化。
fn adopt_identity_or_retry(
    handle: &DocumentHandle,
    snapshot: &WatchSnapshot,
    path: &Path,
    identity_paged: &gmark_paged_document::FileIdentity,
    new_digest: Option<FileDigest>,
) -> Result<ProcessStep, String> {
    if !disk_identity_matches(path, identity_paged)? {
        return Ok(ProcessStep::Retry);
    }
    match handle.adopt_external_baseline_identity_and_digest(
        snapshot.revision,
        snapshot.identity.clone(),
        identity_paged.clone(),
        new_digest,
    ) {
        Ok(()) => Ok(ProcessStep::Done(false)),
        Err(error) if is_stale_controller_error(&error) => Ok(ProcessStep::Retry),
        Err(_) => {
            report_conflict(handle, ExternalConflictReason::Error)?;
            Ok(ProcessStep::Done(false))
        }
    }
}

// === Clean reload & conflict helpers ===

/// 旧大文件纯追加保留既有增量接收路径；仅对干净的 UTF-8 Paged 文档尝试，
/// 追加索引或前缀验证失败时回退全新会话静默重载，不覆盖任何本地内容。
fn accept_clean_paged_append(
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
fn reload_clean_document(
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
fn report_conflict(
    handle: &DocumentHandle,
    reason: ExternalConflictReason,
) -> Result<(), String> {
    handle
        .report_external_conflict(reason)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// 判断失败是否只是观察基线过期，可安全重试而不是直接降级为冲突。
fn is_stale_controller_error(error: &ControllerError) -> bool {
    matches!(
        error,
        ControllerError::ExternalRevisionMismatch { .. }
            | ControllerError::ExternalIdentityMismatch { .. }
            | ControllerError::DocumentDirty
    )
}

/// 在锁外复核磁盘身份，任何读取失败都视为不再匹配并触发重试。
fn disk_identity_matches(
    path: &Path,
    expected: &gmark_paged_document::FileIdentity,
) -> Result<bool, String> {
    match FileSource::open(path).and_then(|source| source.identity()) {
        Ok(current) => Ok(current == *expected),
        Err(_) => Ok(false),
    }
}

/// 仅在合并/比较预算内物化规范化磁盘文本；调用方已校验小文件上限。
fn read_normalized_source(source: &FileSource) -> Result<String, String> {
    let len = source.logical_len();
    let bytes = source
        .read_range(0, len)
        .map_err(|error| error.to_string())?;
    let text =
        String::from_utf8(bytes).map_err(|_| "external file is not valid UTF-8".to_owned())?;
    Ok(normalize_external_text(&text))
}

/// 仅在预算内物化当前文档规范化文本；Paged 或无摘要大文件不会经过此路径。
fn read_normalized_snapshot(snapshot: &dyn DocumentSnapshot) -> Result<String, String> {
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
