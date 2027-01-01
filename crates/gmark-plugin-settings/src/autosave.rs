// @author kongweiguang

//! 设置页共享串行自动落盘协调器（`AutosaveCoordinator`）。
//!
//! 将 `edit_generation` / `saved_generation` 与最新 `AppPreferences` 快照收敛到共享互斥状态，
//! 并使用独立的串行写锁保证：
//! - 正常防抖后台写盘与关闭/销毁时的刷新永不并发竞态或乱序覆盖磁盘；
//! - 写盘失败期间若有新编辑抵达，绝不把新代次搁浅（立即以最新快照继续追写重试）；
//! - 仅在存在尚未尝试的新代次时才执行关闭收尾刷盘，避免无谓的后台任务或 I/O。

use std::sync::Mutex;

use gmark_config::AppPreferences;

use crate::hooks::PersistPreferencesCallback;

#[derive(Debug)]
struct AutosaveSharedState {
    edit_generation: u64,
    saved_generation: u64,
    last_failed_generation: Option<u64>,
    latest_preferences: AppPreferences,
}

/// 跨异步防抖任务与关闭收尾路径共享的单飞串行落盘协调器。
pub(crate) struct AutosaveCoordinator {
    persist: PersistPreferencesCallback,
    /// 严格外层锁：仅保护磁盘写盘临界区，绝不在持有 `state` 锁时获取，杜绝死锁。
    write_lock: Mutex<()>,
    /// 严格内层锁：仅做短暂内存状态读写，绝不跨越 I/O 持有。
    state: Mutex<AutosaveSharedState>,
}

impl AutosaveCoordinator {
    /// 以初始偏好快照和持久化回调构造协调器。
    #[must_use]
    pub(crate) fn new(
        initial_preferences: AppPreferences,
        persist: PersistPreferencesCallback,
    ) -> Self {
        Self {
            persist,
            write_lock: Mutex::new(()),
            state: Mutex::new(AutosaveSharedState {
                edit_generation: 0,
                saved_generation: 0,
                last_failed_generation: None,
                latest_preferences: initial_preferences,
            }),
        }
    }

    /// 记录一次新的偏好变更，递增 `edit_generation` 并更新待写盘最新快照。
    pub(crate) fn record_edit(&self, preferences: AppPreferences) -> u64 {
        let mut state = self.lock_state();
        state.edit_generation = state.edit_generation.wrapping_add(1);
        state.latest_preferences = preferences;
        state.last_failed_generation = None;
        state.edit_generation
    }

    #[must_use]
    pub(crate) fn edit_generation(&self) -> u64 {
        self.lock_state().edit_generation
    }

    #[must_use]
    pub(crate) fn saved_generation(&self) -> u64 {
        self.lock_state().saved_generation
    }

    /// 判断当前是否仍存在尚未落盘且未被标记为失败的较新代次。
    #[must_use]
    pub(crate) fn has_unattempted_edit(&self) -> bool {
        let state = self.lock_state();
        state.saved_generation != state.edit_generation
            && state.last_failed_generation != Some(state.edit_generation)
    }

    /// 允许显式重试（如用户按 `Ctrl+S` 强制刷盘）清除上次失败标记。
    pub(crate) fn clear_failed_marker(&self) {
        self.lock_state().last_failed_generation = None;
    }

    /// 串行追写所有待落盘代次，直到 `saved_generation == edit_generation` 或当前最新代次失败。
    ///
    /// 可安全在后台线程或同步收尾路径调用：`write_lock` 保证任意时刻至多一个 `persist` 在执行。
    /// 若某次失败的写盘在途期间又收到新编辑（`edit_generation != target_generation`），
    /// 本循环会跳过旧失败标记并立即以最新快照重试，确保较新编辑永不搁浅。
    pub(crate) fn drain_pending_writes(&self) -> Result<u64, String> {
        {
            let state = self.lock_state();
            if state.saved_generation == state.edit_generation {
                return Ok(state.saved_generation);
            }
        }

        let _write_guard = self
            .write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        loop {
            let (target_generation, snapshot) = {
                let state = self.lock_state();
                if state.saved_generation == state.edit_generation {
                    return Ok(state.saved_generation);
                }
                (state.edit_generation, state.latest_preferences.clone())
            };

            match (self.persist)(snapshot) {
                Ok(()) => {
                    let mut state = self.lock_state();
                    state.saved_generation = target_generation;
                    if state.last_failed_generation == Some(target_generation) {
                        state.last_failed_generation = None;
                    }
                }
                Err(error) => {
                    let mut state = self.lock_state();
                    if state.edit_generation != target_generation {
                        // 在途失败期间已有新编辑抵达：丢弃过期错误并立即追写最新代次。
                        continue;
                    }
                    state.last_failed_generation = Some(target_generation);
                    return Err(error.to_string());
                }
            }
        }
    }

    /// 在关闭收尾时追写尚未尝试落盘的新编辑；已成功或已失败且无新编辑时快速返回。
    pub(crate) fn flush_on_close(&self) {
        if !self.has_unattempted_edit() {
            return;
        }
        if let Err(error) = self.drain_pending_writes() {
            eprintln!("failed to flush pending settings preferences on close: {error}");
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, AutosaveSharedState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
#[path = "../tests/unit/autosave.rs"]
mod tests;
