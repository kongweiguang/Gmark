// @author kongweiguang

//! Root-package UI facade smoke and BUG-09 integration regression tests.
//! Full theme, i18n, motion, and shell control unit tests live in `crates/gmark-ui/tests/`.

use gmark_config::{AccessibilityOverride, VisualAccessibilityPreferences};
use gpui::{BorrowAppContext, Fill, Styled, TestAppContext};

use crate::ui::{
    theme::Theme,
    visual_preferences::{
        PlatformSystemVisualPreferencesProvider, SystemVisualPreferencesProvider,
        VisualPreferencesManager, init_platform,
    },
};

/// BUG-09 根包集成回归：验证 `dialog_panel`、`dropdown_list` 与 `numeric_stepper` 已接入 `material()` 并清零旧 `c.dialog_*`。
#[test]
fn dialog_dropdown_and_switch_respect_material_and_workbench_tokens() {
    let layout_src = include_str!("../../src/editor/render_facade_parts/layout.rs");
    let dialog_panel_fn = layout_src
        .split("fn dialog_panel(")
        .nth(1)
        .and_then(|rest| rest.split("\npub(").next())
        .expect("dialog_panel should exist in layout.rs");
    assert!(
        !dialog_panel_fn.contains(".border_color(c.workbench.border_subtle)"),
        "dialog_panel must resolve border via workbench.material()"
    );
    assert!(
        !dialog_panel_fn.contains(".shadow_lg()"),
        "dialog_panel must delegate shadow control to material()"
    );
    assert!(
        dialog_panel_fn.contains("gmark_ui::controls::dialog::dialog_panel"),
        "dialog_panel must delegate to gmark_ui::controls::dialog::dialog_panel"
    );

    let controls_src = include_str!("../../src/app/preferences/window/controls.rs");
    let dropdown_list_fn = controls_src
        .split("fn dropdown_list(")
        .nth(1)
        .and_then(|rest| rest.split("\n    pub(").next())
        .expect("dropdown_list should exist in preferences controls.rs");
    assert!(
        !dropdown_list_fn.contains(".border_color(workbench.border_subtle)"),
        "dropdown_list must resolve border via workbench.material()"
    );
    assert!(
        dropdown_list_fn.contains("gmark_ui::controls::dropdown::dropdown_list"),
        "dropdown_list must delegate to gmark_ui::controls::dropdown::dropdown_list"
    );
    assert!(
        !controls_src.contains("c.dialog_"),
        "preferences controls.rs must not read legacy c.dialog_* color tokens"
    );

    let switch_src = include_str!("../../crates/gmark-ui/src/controls/switch.rs");
    assert!(
        !switch_src.contains("c.dialog_"),
        "Switch must not read legacy c.dialog_* color tokens"
    );
}

#[gpui::test]
async fn dialog_and_dropdown_helpers_respect_runtime_high_contrast(cx: &mut TestAppContext) {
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

        let mut normal_list = gmark_ui::controls::dropdown::dropdown_list(
            &theme,
            VisualPreferencesManager::thread_current(),
        );
        assert_eq!(normal_list.style().border_color, Some(wb.border_subtle));
        assert!(
            normal_list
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

        let mut hc_list = gmark_ui::controls::dropdown::dropdown_list(
            &theme,
            VisualPreferencesManager::thread_current(),
        );
        assert_eq!(
            hc_list.style().background,
            Some(Fill::from(wb.elevated_surface))
        );
        assert_eq!(hc_list.style().border_color, Some(wb.border_strong));
        assert!(
            hc_list
                .style()
                .box_shadow
                .as_ref()
                .is_none_or(|shadows| shadows.is_empty()),
            "dropdown_list must suppress shadow when high_contrast is active"
        );
    });
}

/// 根包启动回归：生产启动必须注入 `PlatformSystemVisualPreferencesProvider`，确保真实 OS 无障碍设置生效。
#[gpui::test]
async fn startup_wires_platform_visual_preferences_provider(cx: &mut TestAppContext) {
    let startup_src = include_str!("../../src/app/bootstrap/runtime_parts/startup.rs");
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
            preferences.resolve(crate::platform::visual_preferences::read_system_visual_preferences())
        );
    });
}
