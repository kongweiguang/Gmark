// @author kongweiguang

//! 设置页共享串行自动落盘协调器（`AutosaveCoordinator`）。
//!
//! 将 `edit_generation` / `saved_generation` 与最新 `AppPreferences` 快照收敛到共享互斥状态，
//! 并使用独立的串行写锁保证：
//! - 正常防抖后台写盘与关闭/销毁时的同步 flush 永不并发竞态或乱序覆盖磁盘；
//! - 在 250ms 防抖等待窗口内或前一次写盘在途期间关闭设置标签页/窗口时，
//!   只要仍有未落盘的新编辑，必然将最新快照安全串行落盘且不泄漏后台任务。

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

/// 跨异步防抖任务与同步关闭收尾路径共享的单飞串行落盘协调器。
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

    /// 允许显式重试（如用户按 `Ctrl+S` 强制刷盘）清除上次失败标记。
    pub(crate) fn clear_failed_marker(&self) {
        self.lock_state().last_failed_generation = None;
    }

    /// 串行追写所有待落盘代次，直到 `saved_generation == edit_generation` 或遇到持久化错误。
    ///
    /// 可安全在后台线程或同步收尾路径调用：`write_lock` 保证任意时刻至多一个 `persist` 在执行，
    /// 若写盘期间又收到新编辑，本循环会自动追写最新快照而不乱序覆盖。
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
                    state.last_failed_generation = None;
                }
                Err(error) => {
                    let mut state = self.lock_state();
                    state.last_failed_generation = Some(target_generation);
                    return Err(error.to_string());
                }
            }
        }
    }

    /// 在设置标签页卸载（`detach_state`）或视图销毁（`Drop`）时执行兜底同步刷盘。
    ///
    /// 若仍有未尝试落盘的新编辑，则等待在途写盘完成并串行落盘最新快照；
    /// 若当前代次已成功落盘或已失败且无新编辑，则直接快速返回。
    pub(crate) fn flush_on_close(&self) {
        let should_flush = {
            let state = self.lock_state();
            state.saved_generation != state.edit_generation
                && state.last_failed_generation != Some(state.edit_generation)
        };
        if !should_flush {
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
