// @author kongweiguang

use std::sync::{Arc, atomic::Ordering};

use gmark_workbench::Workbench;
use gpui::{WindowHandle, WindowId};

use super::StartupRestoreState;

#[test]
fn startup_external_open_marks_state_and_takes_placeholder_once() {
    let placeholder = WindowHandle::<Workbench>::new(WindowId::from(0x5eed_u64));
    let placeholder_id = placeholder.window_id();
    let mut state = StartupRestoreState {
        placeholder: Some(placeholder),
        ..Default::default()
    };

    let taken = state
        .take_external_open_placeholder()
        .expect("first external open takes the placeholder");
    assert_eq!(taken.window_id(), placeholder_id);
    assert!(state.external_opened);
    assert!(state.external_open_flag.load(Ordering::Acquire));
    assert!(state.placeholder.is_none());
    let shared_flag = Arc::clone(&state.external_open_flag);

    assert!(
        state.take_external_open_placeholder().is_none(),
        "a repeated external open must not take another placeholder"
    );
    assert!(state.external_opened);
    assert!(shared_flag.load(Ordering::Acquire));
}

#[test]
fn startup_external_open_without_placeholder_still_suppresses_restore() {
    let mut state = StartupRestoreState::default();
    assert!(state.take_external_open_placeholder().is_none());
    assert!(state.external_opened);
    assert!(state.external_open_flag.load(Ordering::Acquire));
}
