// @author kongweiguang

use super::{CURSOR_BLINK_INTERVAL, cursor_opacity_for_elapsed, should_run_cursor_blink};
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

#[test]
fn should_run_cursor_blink_truth_table() {
    // Only the fully-eligible combination ticks.
    assert!(should_run_cursor_blink(true, true, true, true, false));

    // Not editable.
    assert!(!should_run_cursor_blink(false, true, true, true, false));
    // Not focused.
    assert!(!should_run_cursor_blink(true, false, true, true, false));
    // Window inactive.
    assert!(!should_run_cursor_blink(true, true, false, true, false));
    // Non-empty selection hides the caret.
    assert!(!should_run_cursor_blink(true, true, true, false, false));
    // IME composition keeps the caret solid; ticking is wasted work.
    assert!(!should_run_cursor_blink(true, true, true, true, true));
    // IME composition with non-empty selection also does not tick.
    assert!(!should_run_cursor_blink(true, true, true, false, true));

    // Exhaustive 32-row truth table: the result is the conjunction of all
    // five conditions (with ime_composing inverted).
    for editable in [false, true] {
        for focused in [false, true] {
            for window_active in [false, true] {
                for caret_collapsed in [false, true] {
                    for ime_composing in [false, true] {
                        let expected = editable
                            && focused
                            && window_active
                            && caret_collapsed
                            && !ime_composing;
                        assert_eq!(
                            should_run_cursor_blink(
                                editable,
                                focused,
                                window_active,
                                caret_collapsed,
                                ime_composing,
                            ),
                            expected,
                            "editable={editable} focused={focused} window_active={window_active} \
                             caret_collapsed={caret_collapsed} ime_composing={ime_composing}",
                        );
                    }
                }
            }
        }
    }
}
