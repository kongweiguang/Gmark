// @author kongweiguang

//! 单飞探测协调与 30 秒有界等待代次隔离逻辑。

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gmark_document_core::LoadingPolicy;
use gmark_paged_document::OpenProbe;

use super::runtime::{file_key, normalize_open_error_message, normalize_path};
use super::service::{DocumentService, OPEN_WAIT_DEADLINE};
use super::types::DocumentServiceError;
use super::watcher::{ProbeKey, ProbeSlot, ProbeSlotState};

impl DocumentService {
    /// 使用注入的 `DocumentProbePort` 执行单飞探测，避免调用方重复拼接探测回调。
    pub fn probe_file_with_port(
        &self,
        path: impl AsRef<Path>,
        policy: LoadingPolicy,
    ) -> Result<OpenProbe, DocumentServiceError> {
        let prober = Arc::clone(&self.probe_port);
        self.probe_file(path, policy, move |normalized, loading| {
            prober.probe_with_policy(normalized, loading)
        })
    }

    /// 在常驻正文读取前对同一路径和策略执行单飞探测；IO 只在 `Opening` 所有者锁外运行。
    pub fn probe_file<F, E>(
        &self,
        path: impl AsRef<Path>,
        policy: LoadingPolicy,
        loader: F,
    ) -> Result<OpenProbe, DocumentServiceError>
    where
        F: FnOnce(&Path, LoadingPolicy) -> Result<OpenProbe, E>,
        E: std::fmt::Display,
    {
        self.probe_file_with_deadline(path, policy, OPEN_WAIT_DEADLINE, loader)
    }

    /// 以有界等待复用同一路径的 probe；等待方超时后将当前代次标记为 `Abandoned` 并移出表项，
    /// 隔离迟到 owner 的结果，避免污染下一代重试。
    pub fn probe_file_with_deadline<F, E>(
        &self,
        path: impl AsRef<Path>,
        policy: LoadingPolicy,
        deadline: Duration,
        loader: F,
    ) -> Result<OpenProbe, DocumentServiceError>
    where
        F: FnOnce(&Path, LoadingPolicy) -> Result<OpenProbe, E>,
        E: std::fmt::Display,
    {
        let normalized_path = normalize_path(path.as_ref())?;
        let probe_key = ProbeKey {
            key: file_key(&normalized_path),
            max_resident_bytes: policy.effective_limits().max_resident_bytes,
            force_safe_source: policy.force_safe_source,
        };
        let loader_path = normalized_path.clone();
        let (slot, inserted) = {
            let mut probes = match self.probes.lock() {
                Ok(probes) => probes,
                Err(poisoned) => poisoned.into_inner(),
            };
            if let Some(slot) = probes.get(&probe_key) {
                (Arc::clone(slot), false)
            } else {
                let slot = Arc::new(ProbeSlot {
                    state: Mutex::new(ProbeSlotState::Opening),
                    ready: std::sync::Condvar::new(),
                });
                probes.insert(probe_key.clone(), Arc::clone(&slot));
                (slot, true)
            }
        };

        if inserted {
            let result = loader(&loader_path, policy).map_err(|error| {
                DocumentServiceError::OpenFailed(normalize_open_error_message(&error))
            });
            let mut state = match slot.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            if matches!(&*state, ProbeSlotState::Abandoned) {
                drop(state);
                self.remove_probe_slot(&probe_key, &slot);
                return result;
            }
            match result {
                Ok(probe) => {
                    *state = ProbeSlotState::Ready(probe.clone());
                    slot.ready.notify_all();
                    Ok(probe)
                }
                Err(error) => {
                    // 原因：`result` 已经包装为 `DocumentServiceError::OpenFailed`，此处直接复用内层原因，
                    // 不再调用 `error.to_string()` 后二次套壳导致双层 `"document open failed:"`。
                    let message = match error {
                        DocumentServiceError::OpenFailed(inner) => inner,
                        other => other.to_string(),
                    };
                    *state = ProbeSlotState::Failed(message.clone());
                    slot.ready.notify_all();
                    drop(state);
                    self.remove_probe_slot(&probe_key, &slot);
                    Err(DocumentServiceError::OpenFailed(message))
                }
            }
        } else {
            let started = Instant::now();
            let mut state = match slot.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            loop {
                match &*state {
                    ProbeSlotState::Ready(probe) => return Ok(probe.clone()),
                    ProbeSlotState::Failed(message) => {
                        return Err(DocumentServiceError::OpenFailed(message.clone()));
                    }
                    ProbeSlotState::Opening => {
                        let Some(remaining) = deadline.checked_sub(started.elapsed()) else {
                            drop(state);
                            self.abandon_probe_slot(&probe_key, &slot);
                            return Err(DocumentServiceError::OpenFailed(
                                "timed out waiting for document probe".to_owned(),
                            ));
                        };
                        let (next_state, wait_result) =
                            match slot.ready.wait_timeout(state, remaining) {
                                Ok(result) => result,
                                Err(poisoned) => poisoned.into_inner(),
                            };
                        state = next_state;
                        if wait_result.timed_out() && matches!(&*state, ProbeSlotState::Opening) {
                            drop(state);
                            self.abandon_probe_slot(&probe_key, &slot);
                            return Err(DocumentServiceError::OpenFailed(
                                "timed out waiting for document probe".to_owned(),
                            ));
                        }
                    }
                    ProbeSlotState::Abandoned => {
                        return Err(DocumentServiceError::OpenFailed(
                            "timed out waiting for document probe".to_owned(),
                        ));
                    }
                }
            }
        }
    }

    /// 先标记超时槽位不可复用再移除表项，隔离仍在运行的旧 owner。
    fn abandon_probe_slot(&self, probe_key: &ProbeKey, slot: &Arc<ProbeSlot>) {
        let mut state = match slot.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        if matches!(&*state, ProbeSlotState::Opening) {
            *state = ProbeSlotState::Abandoned;
            slot.ready.notify_all();
        }
        drop(state);
        self.remove_probe_slot(probe_key, slot);
    }

    /// 仅移除指针完全匹配的探测代次，避免旧 owner 误删同路径的新一代槽位。
    fn remove_probe_slot(&self, probe_key: &ProbeKey, slot: &Arc<ProbeSlot>) {
        let mut probes = match self.probes.lock() {
            Ok(probes) => probes,
            Err(poisoned) => poisoned.into_inner(),
        };
        if probes
            .get(probe_key)
            .is_some_and(|candidate| Arc::ptr_eq(candidate, slot))
        {
            probes.remove(probe_key);
        }
    }
}
