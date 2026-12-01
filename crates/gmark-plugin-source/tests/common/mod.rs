// @author kongweiguang

//! Shared GPUI test harness initialization for `gmark-plugin-source` integration tests.

use gmark_config::VisualAccessibilityPreferences;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::TestAppContext;

/// Initializes `ThemeManager`, `VisualPreferencesManager`, and default keybindings in `TestAppContext`.
pub fn init_test_app(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
}
