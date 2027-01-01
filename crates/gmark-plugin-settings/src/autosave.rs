// @author kongweiguang

//! Shared serial autosave-to-disk coordinator for the settings page (`AutosaveCoordinator`).
//!
//! Converges `edit_generation` / `saved_generation` and the latest `AppPreferences` snapshot into shared mutex state,
//! and uses a separate serial write lock to guarantee:
//! - normal debounced background writes and close/dispose flushes never race concurrently or overwrite disk out of order;
//! - if a new edit arrives while a write is failing, the newer generation is never stranded (retry continues immediately with the latest snapshot);
//! - close-out flushing only runs when an untried newer generation exists, avoiding pointless background tasks or I/O.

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

/// Single-flight serial persistence coordinator shared across async debounce tasks and the close-out path.
pub(crate) struct AutosaveCoordinator {
    persist: PersistPreferencesCallback,
    /// Strictly the outer lock: protects only the disk-write critical section; never acquired while holding the `state` lock, preventing deadlock.
    write_lock: Mutex<()>,
    /// Strictly the inner lock: performs only brief in-memory state reads/writes; never held across I/O.
    state: Mutex<AutosaveSharedState>,
}

impl AutosaveCoordinator {
    /// Constructs the coordinator with an initial preferences snapshot and the persistence callback.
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

    /// Records a new preferences change, incrementing `edit_generation` and updating the latest pending snapshot.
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

    /// Returns whether a newer generation exists that has not been persisted nor marked as failed.
    #[must_use]
    pub(crate) fn has_unattempted_edit(&self) -> bool {
        let state = self.lock_state();
        state.saved_generation != state.edit_generation
            && state.last_failed_generation != Some(state.edit_generation)
    }

    /// Allows an explicit retry (e.g. user pressing `Ctrl+S` to force a flush) to clear the last failure marker.
    pub(crate) fn clear_failed_marker(&self) {
        self.lock_state().last_failed_generation = None;
    }

    /// Serially writes all pending generations until `saved_generation == edit_generation` or the latest generation fails.
    ///
    /// Safe to call from a background thread or the synchronous close-out path: `write_lock` guarantees at most one `persist` runs at a time.
    /// If a new edit arrives while a failed write is in flight (`edit_generation != target_generation`),
    /// this loop skips the stale failure marker and retries immediately with the latest snapshot, ensuring newer edits are never stranded.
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
                        // A newer edit arrived while the failure was in flight: drop the stale error and immediately write the latest generation.
                        continue;
                    }
                    state.last_failed_generation = Some(target_generation);
                    return Err(error.to_string());
                }
            }
        }
    }

    /// At close-out, writes any untried new edits; returns fast when already saved or failed with no new edits.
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
