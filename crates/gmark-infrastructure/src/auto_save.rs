// @author kongweiguang

//! Pure auto-save delay and eligibility rules shared by editor shells.
//!
//! Keeping these checks GPUI-free ensures timer scheduling and pre-save rechecks
//! stay deterministic and directly testable without spinning up a window runtime.

use std::time::Duration;

use gmark_config::AutoSavePreference;

/// Idle interval before an eligible dirty file schedules an automatic save.
pub const AUTO_SAVE_IDLE_DELAY: Duration = Duration::from_secs(1);

/// Snapshot of state consulted when deciding whether to arm an auto-save timer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoSaveScheduleInput {
    pub preference: AutoSavePreference,
    pub has_file_path: bool,
    pub recovered_session: bool,
    pub external_file_conflict: bool,
    pub has_source_commit_error: bool,
}

/// Snapshot of state rechecked right before an armed auto-save timer fires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoSaveTriggerInput {
    pub preference: AutoSavePreference,
    pub is_document_dirty: bool,
    pub has_file_path: bool,
    pub recovered_session: bool,
    pub external_file_conflict: bool,
    pub pending_save: bool,
    pub pending_save_as: bool,
    pub save_in_flight: bool,
    pub has_active_ime_composition: bool,
    pub has_source_commit_error: bool,
}

/// Returns whether a document edit may arm the debounced auto-save timer.
pub fn can_schedule_auto_save(input: AutoSaveScheduleInput) -> bool {
    input.preference == AutoSavePreference::AfterDelay
        && input.has_file_path
        && !input.recovered_session
        && !input.external_file_conflict
        && !input.has_source_commit_error
}

/// Rechecks eligibility when the idle timer elapses.
///
/// External watcher events, recovery prompts, manual saves, or active IME
/// composition can all invalidate auto-save while the timer is waiting.
pub fn can_trigger_auto_save(input: AutoSaveTriggerInput) -> bool {
    input.preference == AutoSavePreference::AfterDelay
        && input.is_document_dirty
        && input.has_file_path
        && !input.recovered_session
        && !input.external_file_conflict
        && !input.pending_save
        && !input.pending_save_as
        && !input.save_in_flight
        && !input.has_active_ime_composition
        && !input.has_source_commit_error
}
