// @author kongweiguang

use super::SourceLine;
use crate::{
    actions,
    theme::{ThemeAppearance, ThemeManager, ThemePalette},
    visual_preferences::VisualPreferencesManager,
};
use gmark_config::VisualAccessibilityPreferences;
use gpui::{CompositionEnd, EntityInputHandler, Focusable, TestAppContext};
use std::time::{Duration, Instant};

/// Backdating the epoch makes reset behavior deterministic without sleeping in the test runner.
#[gpui::test]
async fn caret_activity_resets_epoch_and_ime_stays_solid(cx: &mut TestAppContext) {
    cx.update(|cx| {
        actions::init(cx);
        ThemeManager::init_with_preference(cx, ThemeAppearance::Dark, ThemePalette::Paper);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
    });
    let (view, cx) = cx.add_window_view(|_window, cx| SourceLine::new("abc".to_owned(), cx));
    view.update_in(cx, |line, window, cx| {
        window.activate_window();
        let focus = line.focus_handle(cx);
        focus.focus(window, cx);
    });
    cx.run_until_parked();

    view.update_in(cx, |line, window, cx| {
        assert!(line.has_cursor_blink_task());
        line.cursor_blink_epoch = Instant::now() - Duration::from_millis(750);
        assert_eq!(line.cursor_opacity(), 0.0);

        line.move_to_with_preferred_x(1, None, cx);
        assert_eq!(line.cursor_opacity(), 1.0);
        line.cursor_blink_epoch = Instant::now() - Duration::from_millis(750);
        line.replace_text_in_visible_range(1..1, "x", None, true, cx);
        assert_eq!(line.cursor_opacity(), 1.0);

        line.cursor_blink_epoch = Instant::now() - Duration::from_millis(750);
        line.composition_started(window, cx);
        line.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
        assert!(line.has_ime_composition());
        line.cursor_blink_epoch = Instant::now() - Duration::from_millis(750);
        assert_eq!(line.cursor_opacity(), 1.0);
        line.composition_ended(CompositionEnd::Cancelled, window, cx);
        assert_eq!(line.cursor_opacity(), 1.0);
        assert!(line.cursor_blink_epoch.elapsed() < Duration::from_millis(500));
    });
}
