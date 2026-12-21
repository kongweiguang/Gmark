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
    if phase % 2 == 0 { 1.0 } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::{CURSOR_BLINK_INTERVAL, cursor_opacity_for_elapsed};
    use std::time::Duration;

    #[test]
    fn cursor_opacity_uses_shared_two_phase_boundaries() {
        assert_eq!(CURSOR_BLINK_INTERVAL, Duration::from_millis(500));
        for (millis, expected) in [
            (0, 1.0),
            (499, 1.0),
            (500, 0.0),
            (999, 0.0),
            (1000, 1.0),
            (1499, 1.0),
            (1500, 0.0),
            (2000, 1.0),
        ] {
            assert_eq!(
                cursor_opacity_for_elapsed(Duration::from_millis(millis)),
                expected,
                "unexpected opacity at {millis}ms"
            );
        }
    }
}
