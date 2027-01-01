// @author kongweiguang

//! Root-package UI facade smoke and BUG-09 integration regression tests.
//! Full theme, i18n, motion, and shell control unit tests live in `crates/gmark-ui/tests/`.

use gmark_config::{AccessibilityOverride, VisualAccessibilityPreferences};
use gpui::{BorrowAppContext, Fill, Styled, TestAppContext};

use crate::platform::visual_preferences::{PlatformSystemVisualPreferencesProvider, init_platform};
use gmark_ui::{
    theme::Theme,
    visual_preferences::{SystemVisualPreferencesProvider, VisualPreferencesManager},
};

/// BUG-09 Root Package Integration Regression: Verified that `dialog_panel` and `Switch` have been integrated into `material()`, and the old `c.dialog_*` has been cleared.
#[test]
fn dialog_and_switch_respect_material_and_workbench_tokens() {
    let dialog_src = include_str!("../../crates/gmark-ui/src/controls/dialog.rs");
    assert!(
        !dialog_src.contains("c.dialog_"),
        "dialog_panel must not read legacy c.dialog_* color tokens"
    );
    assert!(
        dialog_src.contains("material("),
        "dialog_panel must resolve surface and shadow via workbench.material()"
    );

    for (name, src) in [
        (
            "settings ui",
            include_str!("../../crates/gmark-plugin-settings/src/ui.rs"),
        ),
        (
            "settings ui_controls",
            include_str!("../../crates/gmark-plugin-settings/src/ui_controls.rs"),
        ),
    ] {
        assert!(
            src.contains("material("),
            "{name} must resolve surface and borders via workbench.material()"
        );
        assert!(
            !src.contains("c.dialog_"),
            "{name} must not read legacy c.dialog_* color tokens"
        );
    }

    let switch_src = include_str!("../../crates/gmark-ui/src/controls/switch.rs");
    assert!(
        !switch_src.contains("c.dialog_"),
        "Switch must not read legacy c.dialog_* color tokens"
    );
}

#[gpui::test]
async fn dialog_helper_respects_runtime_high_contrast(cx: &mut TestAppContext) {
    let theme = Theme::paper_dark();
    let wb = &theme.colors.workbench;

    cx.update(|cx| {
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        let mut normal_dialog = gmark_ui::controls::dialog::dialog_panel(
            "root-dialog",
            420.0,
            &theme,
            VisualPreferencesManager::thread_current(),
        );
        assert_eq!(normal_dialog.style().border_color, Some(wb.border_subtle));
        assert!(
            normal_dialog
                .style()
                .box_shadow
                .as_ref()
                .is_some_and(|shadows| !shadows.is_empty())
        );

        cx.update_global::<VisualPreferencesManager, _>(|manager, _| {
            manager.set_preferences(VisualAccessibilityPreferences {
                high_contrast: AccessibilityOverride::Enabled,
                reduced_transparency: AccessibilityOverride::Enabled,
                reduced_motion: AccessibilityOverride::System,
            });
        });

        let mut hc_dialog = gmark_ui::controls::dialog::dialog_panel(
            "root-dialog-hc",
            420.0,
            &theme,
            VisualPreferencesManager::thread_current(),
        );
        assert_eq!(
            hc_dialog.style().background,
            Some(Fill::from(wb.elevated_surface))
        );
        assert_eq!(hc_dialog.style().border_color, Some(wb.border_strong));
        assert!(
            hc_dialog
                .style()
                .box_shadow
                .as_ref()
                .is_none_or(|shadows| shadows.is_empty()),
            "dialog_panel must suppress shadow when high_contrast is active"
        );
    });
}

/// Regression initiation: In production, it is necessary to inject `PlatformSystemVisualPreferencesProvider` to ensure that the real OS settings are properly applied without any issues.
#[gpui::test]
async fn startup_wires_platform_visual_preferences_provider(cx: &mut TestAppContext) {
    let startup_src = include_str!("../../src/app/bootstrap/runtime/startup.rs");
    assert!(
        startup_src.contains("visual_preferences::init_platform("),
        "startup.rs must initialize VisualPreferencesManager through init_platform()"
    );
    assert!(
        !startup_src.contains("VisualPreferencesManager::init("),
        "startup.rs must not call default VisualPreferencesManager::init() without platform provider"
    );

    let expected_system = crate::platform::visual_preferences::read_system_visual_preferences();
    assert_eq!(
        PlatformSystemVisualPreferencesProvider.read(),
        expected_system
    );

    cx.update(|cx| {
        let preferences = VisualAccessibilityPreferences::default();
        init_platform(cx, preferences);
        assert_eq!(
            VisualPreferencesManager::resolved_in(cx),
            preferences.resolve(expected_system)
        );
        cx.update_global::<VisualPreferencesManager, _>(|manager, _| {
            let _ = manager.refresh_system();
        });
        assert_eq!(
            VisualPreferencesManager::resolved_in(cx),
            preferences
                .resolve(crate::platform::visual_preferences::read_system_visual_preferences())
        );
    });
}
