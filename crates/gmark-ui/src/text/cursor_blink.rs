// @author kongweiguang

//! Shared two-phase caret timing for source lines and Markdown blocks.

use std::time::Duration;

/// The duration of each visible or hidden caret phase.
pub const CURSOR_BLINK_INTERVAL: Duration = Duration::from_millis(500);

/// Returns the caret alpha for an elapsed duration using a repeating 500ms visible/hidden cycle.
///
/// Keeping this calculation pure lets every text surface share exactly the same phase boundaries
/// without sharing a timer or making rendering depend on wall-clock sampling frequency.
#[must_use]
pub fn cursor_opacity_for_elapsed(elapsed: Duration) -> f32 {
    let phase = elapsed.as_millis() / CURSOR_BLINK_INTERVAL.as_millis();
    if phase.is_multiple_of(2) { 1.0 } else { 0.0 }
}

/// Returns whether a text host should own a periodic caret-blink timer.
///
/// Only editable, focused, window-active surfaces with a visible collapsed caret
/// (or active code-language inline input) should tick; non-empty selections and
/// active IME preedit compositions do not blink.
#[must_use]
pub const fn should_run_cursor_blink(
    editable: bool,
    focused: bool,
    window_active: bool,
    caret_collapsed: bool,
    ime_composing: bool,
) -> bool {
    editable && focused && window_active && caret_collapsed && !ime_composing
}

#[cfg(test)]
#[path = "../../tests/unit/cursor_blink.rs"]
mod tests;
