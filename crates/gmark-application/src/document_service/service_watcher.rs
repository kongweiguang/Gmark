// @author kongweiguang

//! 共享文档监视器安装、Save As 换键迁移与状态查询。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use gmark_document_runtime::{DocumentHandle, DocumentRegistryKey, SaveStateNotification};
use gmark_paged_document::OpenProbe;

use super::service::DocumentService;
use super::types::{SharedDocumentHostOpen, SharedResidentOpen};
use super::watcher::{WatcherControl, WatcherEntry, WatcherRegistration};
use super::watcher_runtime::{
    WatcherTaskContext, clear_probe_entries, remove_watcher, run_watcher,
    watcher_registration_parts,
};

impl DocumentService {
    pub(super) fn start_watcher_for_host(&self, shared: &SharedDocumentHostOpen) {
        self.start_watcher_key(
            shared.key.clone(),
            shared.handle(),
            Some(shared.probe.clone()),
        );
    }

    /// 为新插入的共享控制器安装单个防抖监视器；最后一个租约释放后自动退出并回收。
    pub(super) fn start_watcher(&self, shared: &SharedResidentOpen) {
        self.start_watcher_key(shared.key.clone(), shared.handle(), None);
    }

    fn start_watcher_key(
        &self,
        key: DocumentRegistryKey,
        handle: DocumentHandle,
        probe: Option<OpenProbe>,
    ) {
        let path = match handle.lock() {
            Ok(controller) => controller.session().file_identity.canonical_path.clone(),
            Err(error) => {
                eprintln!("failed to inspect document watcher identity: {error}");
                return;
            }
        };
        if path.as_os_str().is_empty() {
            return;
        }

        let (guard, receiver) = match self.watcher_port.start_watch(path.clone()) {
            Ok(watch) => watch,
            Err(error) => {
                eprintln!("failed to watch '{}': {error}", path.display());
                clear_probe_entries(&Arc::downgrade(&self.probes), &key);
                return;
            }
        };

        let (save_sender, save_receiver) = futures::channel::mpsc::unbounded();
        let save_registration = match handle.register_save_state_callback(Arc::new(
            move |notification: SaveStateNotification| {
                let _ = save_sender.unbounded_send(notification);
            },
        )) {
            Ok(registration) => registration,
            Err(error) => {
                eprintln!("failed to register save-state watcher callback: {error}");
                drop(guard);
                return;
            }
        };
        let watchers = Arc::downgrade(&self.watchers);
        let probes = Arc::downgrade(&self.probes);
        let control = Arc::new(WatcherControl {
            guard: Mutex::new(Some(guard)),
            save_registration: Mutex::new(Some(save_registration)),
            pending_changed: std::sync::atomic::AtomicBool::new(false),
        });
        let token = Arc::new(());
        let registration = Arc::new(Mutex::new((
            key.clone(),
            Arc::clone(&token),
            Arc::downgrade(&control),
        )));
        {
            let mut watchers = match self.watchers.lock() {
                Ok(watchers) => watchers,
                Err(poisoned) => poisoned.into_inner(),
            };
            if let Some(existing) = watchers.get(&key)
                && existing.handle.lease_count() != 0
            {
                control.stop();
                return;
            }
            watchers.insert(
                key.clone(),
                WatcherEntry {
                    handle: handle.clone(),
                    registration: Arc::clone(&registration),
                    control: Arc::clone(&control),
                },
            );
        }

        let callback_watchers = watchers.clone();
        let callback_probes = probes.clone();
        let callback_registration = Arc::clone(&registration);
        if let Err(error) = handle.register_last_lease_callback(Arc::new(move || {
            let (callback_key, callback_token, callback_control) =
                watcher_registration_parts(&callback_registration);
            let removed = remove_watcher(&callback_watchers, &callback_key, &callback_token);
            if removed {
                clear_probe_entries(&callback_probes, &callback_key);
            }
            if let Some(control) = callback_control.upgrade() {
                control.stop();
            }
        })) {
            eprintln!("failed to register watcher cleanup callback: {error}");
            remove_watcher(&watchers, &key, &token);
            clear_probe_entries(&probes, &key);
            control.stop();
            return;
        }
        let prober = Arc::clone(&self.probe_port);
        let task_context = WatcherTaskContext {
            control,
            path,
            key,
            handle,
            probe,
            prober,
            token,
            watchers,
            probes,
        };
        thread::spawn(move || {
            futures::executor::block_on(run_watcher(task_context, receiver, save_receiver));
        });
    }

    /// Save As 提交成功后停止旧路径监视器，并将共享监视器原子切换到新规范路径键。
    pub(super) fn rekey_watcher_after_save_as(
        &self,
        source_key: &DocumentRegistryKey,
        target_key: &DocumentRegistryKey,
        target_path: &Path,
        handle: &DocumentHandle,
    ) {
        let old_entry = {
            let mut watchers = match self.watchers.lock() {
                Ok(watchers) => watchers,
                Err(poisoned) => poisoned.into_inner(),
            };
            watchers.remove(source_key)
        };
        let Some(old_entry) = old_entry else {
            return;
        };
        old_entry.control.stop();
        clear_probe_entries(&Arc::downgrade(&self.probes), source_key);
        self.start_rekeyed_watcher(
            target_key.clone(),
            target_path.to_path_buf(),
            handle.clone(),
            old_entry.registration,
        );
    }

    fn start_rekeyed_watcher(
        &self,
        key: DocumentRegistryKey,
        path: PathBuf,
        handle: DocumentHandle,
        registration: WatcherRegistration,
    ) {
        let (guard, receiver) = match self.watcher_port.start_watch(path.clone()) {
            Ok(watch) => watch,
            Err(error) => {
                eprintln!("failed to watch '{}': {error}", path.display());
                clear_probe_entries(&Arc::downgrade(&self.probes), &key);
                return;
            }
        };
        let (save_sender, save_receiver) = futures::channel::mpsc::unbounded();
        let save_registration = match handle.register_save_state_callback(Arc::new(
            move |notification: SaveStateNotification| {
                let _ = save_sender.unbounded_send(notification);
            },
        )) {
            Ok(registration) => registration,
            Err(error) => {
                eprintln!("failed to register save-state watcher callback: {error}");
                drop(guard);
                return;
            }
        };
        let control = Arc::new(WatcherControl {
            guard: Mutex::new(Some(guard)),
            save_registration: Mutex::new(Some(save_registration)),
            pending_changed: std::sync::atomic::AtomicBool::new(false),
        });
        let token = Arc::new(());
        {
            let mut state = match registration.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            *state = (key.clone(), Arc::clone(&token), Arc::downgrade(&control));
        }
        {
            let mut watchers = match self.watchers.lock() {
                Ok(watchers) => watchers,
                Err(poisoned) => poisoned.into_inner(),
            };
            if let Some(existing) = watchers.get(&key)
                && existing.handle.lease_count() != 0
            {
                control.stop();
                return;
            }
            watchers.insert(
                key.clone(),
                WatcherEntry {
                    handle: handle.clone(),
                    registration,
                    control: Arc::clone(&control),
                },
            );
        }
        let watchers = Arc::downgrade(&self.watchers);
        let probes = Arc::downgrade(&self.probes);
        let prober = Arc::clone(&self.probe_port);
        let task_context = WatcherTaskContext {
            control,
            path,
            key,
            handle,
            probe: None,
            prober,
            token,
            watchers,
            probes,
        };
        thread::spawn(move || {
            futures::executor::block_on(run_watcher(task_context, receiver, save_receiver));
        });
    }

    /// 返回当前活跃的文件监视器数量，用于可观测性与测试验证租约回收。
    pub fn watcher_count(&self) -> usize {
        match self.watchers.lock() {
            Ok(watchers) => watchers.len(),
            Err(poisoned) => poisoned.into_inner().len(),
        }
    }

    /// 返回当前挂起等待保存完成后再重判外部变更的监视器数量。
    pub fn pending_watcher_count(&self) -> usize {
        match self.watchers.lock() {
            Ok(watchers) => watchers
                .values()
                .filter(|entry| {
                    entry
                        .control
                        .pending_changed
                        .load(std::sync::atomic::Ordering::Acquire)
                })
                .count(),
            Err(poisoned) => poisoned
                .into_inner()
                .values()
                .filter(|entry| {
                    entry
                        .control
                        .pending_changed
                        .load(std::sync::atomic::Ordering::Acquire)
                })
                .count(),
        }
    }
}
