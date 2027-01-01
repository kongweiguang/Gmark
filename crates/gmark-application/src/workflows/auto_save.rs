// @author kongweiguang

//! Automatic save delay constant and pure qualification-based rules.

use std::time::Duration;

use gmark_config::AutoSavePreference;

/// Dirty documents that meet the criteria will trigger automatic saving at the default interval after they are no longer being edited.
pub const AUTO_SAVE_IDLE_DELAY: Duration = Duration::from_secs(1);

/// Decides whether to mount the state snapshot required by the debounce timer for automatic saving.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoSaveScheduleInput {
    pub preference: AutoSavePreference,
    pub has_file_path: bool,
    pub recovered_session: bool,
    pub external_file_conflict: bool,
    pub has_source_commit_error: bool,
}

/// Enter the snapshot for the second review before the automatic save timer expires.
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

/// An automatic save mechanism for qualification determination; used by both the workbench and the shell for unified reuse.
#[derive(Clone, Copy, Debug, Default)]
pub struct AutoSaveEligibility;

impl AutoSaveEligibility {
    /// Determine whether automatic save debounce timing can be initiated after a single edit.
    pub fn can_schedule(input: AutoSaveScheduleInput) -> bool {
        can_schedule_auto_save(input)
    }

    /// When the timer expires, confirm again whether the conditions for secure persistence to disk are still met (to avoid conflicts and concurrency in the IME combination).
    pub fn can_trigger(input: AutoSaveTriggerInput) -> bool {
        can_trigger_auto_save(input)
    }
}

/// Determines whether automatic save-saving intervals are allowed during document editing.
pub fn can_schedule_auto_save(input: AutoSaveScheduleInput) -> bool {
    input.preference == AutoSavePreference::AfterDelay
        && input.has_file_path
        && !input.recovered_session
        && !input.external_file_conflict
        && !input.has_source_commit_error
}

/// Automatically saves the qualification before the timer expires, preventing external conflicts, restoring states, or silent writes during IME operations.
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
