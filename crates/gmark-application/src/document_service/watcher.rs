// @author kongweiguang

//! 进程级监视器控制状态与单飞探测槽位结构。

use std::sync::{Arc, Mutex, Weak};

use gmark_document_runtime::{DocumentHandle, DocumentRegistryKey, SaveStateCallbackRegistration};
use gmark_paged_document::OpenProbe;

use crate::ports::FileWatchHandle;

pub(super) struct WatcherEntry {
    pub(super) handle: DocumentHandle,
    pub(super) registration: WatcherRegistration,
    pub(super) control: Arc<WatcherControl>,
}

pub(super) type WatcherRegistration =
    Arc<Mutex<(DocumentRegistryKey, Arc<()>, Weak<WatcherControl>)>>;

pub(super) struct WatcherControl {
    pub(super) guard: Mutex<Option<Box<dyn FileWatchHandle>>>,
    pub(super) save_registration: Mutex<Option<SaveStateCallbackRegistration>>,
    pub(super) pending_changed: std::sync::atomic::AtomicBool,
}

impl WatcherControl {
    /// 释放保存回调与监视器句柄，确保后台监视线程能够无阻塞退出而不遗留资源。
    pub(super) fn stop(&self) {
        let registration = match self.save_registration.lock() {
            Ok(mut registration) => registration.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        drop(registration);
        let guard = match self.guard.lock() {
            Ok(mut guard) => guard.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        drop(guard);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct ProbeKey {
    pub(super) key: DocumentRegistryKey,
    pub(super) max_resident_bytes: u64,
    pub(super) force_safe_source: bool,
}

pub(super) enum ProbeSlotState {
    Opening,
    Ready(OpenProbe),
    Failed(String),
    /// 原 owner 可能仍在收尾，但后续代次不得再复用其过期结果。
    Abandoned,
}

pub(super) struct ProbeSlot {
    pub(super) state: Mutex<ProbeSlotState>,
    pub(super) ready: std::sync::Condvar,
}
