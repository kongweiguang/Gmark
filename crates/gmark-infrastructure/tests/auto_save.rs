// @author kongweiguang

use std::time::Duration;

use gmark_config::AutoSavePreference;
use gmark_infrastructure::auto_save::{
    AUTO_SAVE_IDLE_DELAY, AutoSaveScheduleInput, AutoSaveTriggerInput, can_schedule_auto_save,
    can_trigger_auto_save,
};

fn base_schedule_input() -> AutoSaveScheduleInput {
    AutoSaveScheduleInput {
        preference: AutoSavePreference::AfterDelay,
        has_file_path: true,
        recovered_session: false,
        external_file_conflict: false,
        has_source_commit_error: false,
    }
}

fn base_trigger_input() -> AutoSaveTriggerInput {
    AutoSaveTriggerInput {
        preference: AutoSavePreference::AfterDelay,
        is_document_dirty: true,
        has_file_path: true,
        recovered_session: false,
        external_file_conflict: false,
        pending_save: false,
        pending_save_as: false,
        save_in_flight: false,
        has_active_ime_composition: false,
        has_source_commit_error: false,
    }
}

#[test]
fn idle_delay_matches_one_second_contract() {
    assert_eq!(AUTO_SAVE_IDLE_DELAY, Duration::from_secs(1));
}

#[test]
fn schedule_requires_after_delay_existing_file_and_healthy_state() {
    assert!(can_schedule_auto_save(base_schedule_input()));

    let mut off = base_schedule_input();
    off.preference = AutoSavePreference::Off;
    assert!(!can_schedule_auto_save(off));

    let mut untitled = base_schedule_input();
    untitled.has_file_path = false;
    assert!(!can_schedule_auto_save(untitled));

    let mut recovered = base_schedule_input();
    recovered.recovered_session = true;
    assert!(!can_schedule_auto_save(recovered));

    let mut conflict = base_schedule_input();
    conflict.external_file_conflict = true;
    assert!(!can_schedule_auto_save(conflict));

    let mut commit_error = base_schedule_input();
    commit_error.has_source_commit_error = true;
    assert!(!can_schedule_auto_save(commit_error));
}

#[test]
fn trigger_rechecks_dirty_save_in_flight_and_ime_composition() {
    assert!(can_trigger_auto_save(base_trigger_input()));

    type TriggerMutation = (&'static str, fn(&mut AutoSaveTriggerInput));
    let cases: [TriggerMutation; 9] = [
        ("off preference", |i| i.preference = AutoSavePreference::Off),
        ("clean document", |i| i.is_document_dirty = false),
        ("untitled", |i| i.has_file_path = false),
        ("recovered session", |i| i.recovered_session = true),
        ("external conflict", |i| i.external_file_conflict = true),
        ("pending save", |i| i.pending_save = true),
        ("pending save as", |i| i.pending_save_as = true),
        ("save in flight", |i| i.save_in_flight = true),
        ("active IME composition", |i| {
            i.has_active_ime_composition = true
        }),
    ];

    for (label, mutate) in cases {
        let mut input = base_trigger_input();
        mutate(&mut input);
        assert!(
            !can_trigger_auto_save(input),
            "auto-save must not trigger when {label}"
        );
    }

    let mut commit_error = base_trigger_input();
    commit_error.has_source_commit_error = true;
    assert!(!can_trigger_auto_save(commit_error));
}
