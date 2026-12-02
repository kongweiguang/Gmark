// @author kongweiguang

//! 监视器事件循环与外部文件变更分类逻辑。
//!
//! 常驻与分页控制器共享同一分类路径，并通过注入的 `DocumentProbePort` 完成
//! 外部无冲突重载探测，杜绝对基础设施具体实现的反向依赖。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use futures::StreamExt as _;
use gmark_document_core::{
    DocumentBackendKind, DocumentProfile, DocumentRevision, LoadingLimits, LoadingPolicy,
    TextEncoding,
};
use gmark_document_runtime::{
    DocumentCommand, DocumentHandle, DocumentRegistryKey, FileIdentity, SaveStateNotification,
};
use gmark_paged_document::{LineIndex, OpenProbe};

use crate::ports::{DocumentProbePort, FileWatchSignal};

use super::runtime::build_host_session;
use super::watcher::{ProbeKey, ProbeSlot, WatcherControl, WatcherEntry, WatcherRegistration};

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
                    dispatch_external_conflict(&handle, &path);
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
                    dispatch_external_conflict(&handle, &path);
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
            dispatch_external_conflict(handle, path);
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
    })
}

/// 对外部文件变更进行统一分类：保存中延迟重判、干净 UTF-8 追加走增量接收、
/// 脏文档广播外部冲突、干净替换通过探测端口热重载。
pub fn process_external_change(
    handle: &DocumentHandle,
    path: &Path,
    _probe: Option<&OpenProbe>,
    prober: &dyn DocumentProbePort,
) -> Result<bool, String> {
    let snapshot = capture_watch_snapshot(handle)?;
    if snapshot.save_in_flight_revision.is_some() {
        // 保存仍在进行时延迟分类，避免把自身原子重命名误判为外部冲突。
        return Ok(true);
    }
    let source = gmark_paged_document::FileSource::open(path)
        .map_err(|error| super::runtime::format_error_chain(&error))?;
    let identity = FileIdentity::from(
        &source
            .identity()
            .map_err(|error| super::runtime::format_error_chain(&error))?,
    );

    if identity == snapshot.identity {
        return Ok(false);
    }
    let change = classify_external_change(&snapshot.identity, &identity);
    if matches!(
        change,
        gmark_paged_document::ExternalChange::Appended { .. }
    ) && !snapshot.dirty
        && matches!(snapshot.profile.encoding, TextEncoding::Utf8 { .. })
    {
        let index = LineIndex::build(&source)
            .map_err(|error| super::runtime::format_error_chain(&error))?;
        return handle
            .accept_external_append(
                snapshot.revision,
                snapshot.identity,
                source,
                index,
                identity,
            )
            .map(|_| false)
            .map_err(|error| format!("failed to accept external append: {error}"));
    }

    if snapshot.dirty {
        dispatch_external_conflict_identity(handle, identity);
        return Ok(false);
    }

    let policy = LoadingPolicy {
        max_resident_bytes: Some(snapshot.loading_limits.max_resident_bytes),
        force_safe_source: snapshot.backend == DocumentBackendKind::Paged,
    };
    let probe = prober
        .probe_with_policy(path, policy)
        .map_err(|error| format!("{error:#}"))?;
    let prepared_source = gmark_paged_document::FileSource::open(path)
        .map_err(|error| super::runtime::format_error_chain(&error))?;
    let prepared =
        gmark_paged_document::prepare_utf8_source(prepared_source, probe.encoding.clone())
            .map_err(|error| super::runtime::format_error_chain(&error))?;
    let session = build_host_session(probe, prepared).map_err(|error| error.to_string())?;
    handle
        .reload_prepared_document(snapshot.revision, snapshot.identity, session)
        .map(|_| false)
        .map_err(|error| format!("failed to reload externally changed document: {error}"))
}

fn classify_external_change(
    expected: &FileIdentity,
    current: &FileIdentity,
) -> gmark_paged_document::ExternalChange {
    if current.platform_id != expected.platform_id {
        return gmark_paged_document::ExternalChange::Replaced;
    }
    if current.len > expected.len {
        return gmark_paged_document::ExternalChange::Appended {
            from: expected.len,
            to: current.len,
        };
    }
    if current.len < expected.len {
        return gmark_paged_document::ExternalChange::Truncated { len: current.len };
    }
    if current.modified_nanos != expected.modified_nanos {
        gmark_paged_document::ExternalChange::Modified
    } else {
        gmark_paged_document::ExternalChange::Unchanged
    }
}

/// 采样磁盘当前文件身份并在发生漂移时向共享控制器广播 `ExternalConflict`。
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
    dispatch_external_conflict_identity(handle, identity);
}

fn dispatch_external_conflict_identity(handle: &DocumentHandle, identity: FileIdentity) {
    let Ok(mut controller) = handle.lock() else {
        return;
    };
    let _ = controller.dispatch(DocumentCommand::ExternalConflict { identity });
}

/// 仅当槽位内登记的 token 与当前监视线程一致时才移除表项，防止旧监视器误删新监视器。
pub(super) fn remove_watcher(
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
pub(super) fn watcher_registration_parts(
    registration: &WatcherRegistration,
) -> (DocumentRegistryKey, Arc<()>, Weak<WatcherControl>) {
    let state = match registration.lock() {
        Ok(state) => state,
        Err(poisoned) => poisoned.into_inner(),
    };
    (state.0.clone(), Arc::clone(&state.1), state.2.clone())
}

/// 在监视器结束或打开失败时清理对应路径键的全部单飞探测缓存。
pub(super) fn clear_probe_entries(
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
