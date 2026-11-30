// @author kongweiguang

//! BUG-09 regression tests and unified shell UI control invariants.

use std::sync::Arc;

use gmark_config::{
    AccessibilityOverride, ResolvedVisualPreferences, SystemVisualPreferences,
    VisualAccessibilityPreferences,
};
use gmark_ui::{
    controls::{
        Button, ButtonVariant, Dialog, DialogFooter, DialogHeader, Dropdown, DropdownItem, Popover,
        PopoverSurfaceKind, PopupMenu, PopupMenuItem, PopupMenuSeparator, Switch, TabItem, Tabs,
        button_style, dialog_panel, dialog_surface_style, dropdown_list, dropdown_list_style,
        dropdown_trigger_style, popover_surface_style, popup_menu_surface_style,
        should_render_inactive_tab_separator, switch_style, tab_strip_style,
        terminal_inactive_tab_separator, terminal_tab_shoulder_cutout, tooltip_surface_style,
        ui_tooltip,
    },
    theme::{Theme, ThemeAppearance, ThemeManager, ThemePalette, workbench::SurfaceKind},
    visual_preferences::{SystemVisualPreferencesProvider, VisualPreferencesManager},
};
use gpui::{Context, Fill, Render, Styled, TestAppContext, Window, div, prelude::*};

struct StaticSystemProvider(SystemVisualPreferences);

impl SystemVisualPreferencesProvider for StaticSystemProvider {
    fn read(&self) -> SystemVisualPreferences {
        self.0
    }
}

/// BUG-09 回归：高对比度与降透明下 dialog_panel、dropdown_list、Switch 及全部壳层控件统一走 material() 且清除旧 dialog_*。
#[test]
fn dialog_dropdown_and_switch_respect_material_and_workbench_tokens() {
    let theme = Theme::paper_dark();
    let wb = &theme.colors.workbench;

    let normal = ResolvedVisualPreferences::default();
    let reduced_transparency = ResolvedVisualPreferences {
        reduced_transparency: true,
        ..normal
    };
    let high_contrast = ResolvedVisualPreferences {
        high_contrast: true,
        ..normal
    };

    // 1. dialog_panel under normal vs high_contrast
    let mut normal_dialog = dialog_panel("test-dialog", 420.0, &theme, normal);
    let normal_dialog_style = normal_dialog.style();
    assert_eq!(
        normal_dialog_style.background,
        Some(Fill::from(wb.elevated_surface))
    );
    assert_eq!(normal_dialog_style.border_color, Some(wb.border_subtle));
    assert!(
        normal_dialog_style
            .box_shadow
            .as_ref()
            .is_some_and(|s| !s.is_empty())
    );

    let mut hc_dialog = dialog_panel("test-dialog-hc", 420.0, &theme, high_contrast);
    let hc_dialog_style = hc_dialog.style();
    let expected_elevated_hc = wb.material(SurfaceKind::Elevated, high_contrast);
    assert_eq!(
        hc_dialog_style.background,
        Some(Fill::from(expected_elevated_hc.background))
    );
    assert_eq!(hc_dialog_style.border_color, Some(wb.border_strong));
    assert!(
        hc_dialog_style
            .box_shadow
            .as_ref()
            .is_none_or(|shadows| shadows.is_empty()),
        "high_contrast dialog_panel must suppress drop shadow"
    );
    assert_eq!(
        dialog_surface_style(&theme, high_contrast)
            .material
            .shadow
            .a,
        0.0
    );

    // 2. dropdown_list under normal vs high_contrast
    let mut normal_dropdown = dropdown_list(&theme, normal);
    assert_eq!(normal_dropdown.style().border_color, Some(wb.border_subtle));
    assert!(
        normal_dropdown
            .style()
            .box_shadow
            .as_ref()
            .is_some_and(|s| !s.is_empty())
    );

    let mut hc_dropdown = dropdown_list(&theme, high_contrast);
    assert_eq!(
        hc_dropdown.style().background,
        Some(Fill::from(expected_elevated_hc.background))
    );
    assert_eq!(hc_dropdown.style().border_color, Some(wb.border_strong));
    assert!(
        hc_dropdown
            .style()
            .box_shadow
            .as_ref()
            .is_none_or(|shadows| shadows.is_empty()),
        "high_contrast dropdown_list must suppress drop shadow"
    );
    assert_eq!(
        dropdown_trigger_style(&theme, high_contrast)
            .material
            .border,
        wb.border_strong
    );
    assert_eq!(
        dropdown_list_style(&theme, high_contrast).material.shadow.a,
        0.0
    );

    // 3. Switch uses workbench tokens exclusively (never legacy c.dialog_*) and respects high_contrast.
    let switch_unchecked_hc = switch_style(&theme, false, false, high_contrast);
    assert_eq!(switch_unchecked_hc.thumb, wb.text_inverse);
    assert_eq!(switch_unchecked_hc.track_border, wb.border_strong);
    assert!(!switch_unchecked_hc.thumb_shadow);

    let switch_checked_hc = switch_style(&theme, true, false, high_contrast);
    assert_eq!(switch_checked_hc.track, wb.accent);
    assert_eq!(switch_checked_hc.track_border, wb.border_strong);

    let switch_disabled = switch_style(&theme, false, true, high_contrast);
    assert_eq!(switch_disabled.thumb, wb.text_secondary.opacity(0.6));
    assert_eq!(
        switch_disabled.track,
        wb.material(SurfaceKind::Solid, high_contrast).background
    );

    // 4. Glass Popover & PopupMenu collapse to solid elevated_surface under reduced_transparency / high_contrast.
    let glass_normal = popover_surface_style(&theme, PopoverSurfaceKind::Glass, normal);
    assert!(glass_normal.material.is_translucent);
    let glass_reduced =
        popover_surface_style(&theme, PopoverSurfaceKind::Glass, reduced_transparency);
    assert!(!glass_reduced.material.is_translucent);
    assert_eq!(glass_reduced.material.background, wb.elevated_surface);

    let menu_reduced = popup_menu_surface_style(&theme, reduced_transparency);
    assert!(!menu_reduced.material.is_translucent);
    assert_eq!(menu_reduced.material.background, wb.elevated_surface);

    let menu_hc = popup_menu_surface_style(&theme, high_contrast);
    assert_eq!(menu_hc.material.border, wb.border_strong);
    assert!(!menu_hc.show_shadow);

    let tooltip_hc = tooltip_surface_style(&theme, high_contrast);
    assert_eq!(tooltip_hc.material.border, wb.border_strong);
    assert!(!tooltip_hc.show_shadow);

    let secondary_btn_hc = button_style(&theme, ButtonVariant::Secondary, false, high_contrast);
    assert_eq!(secondary_btn_hc.border, wb.border_strong);
    assert_eq!(
        secondary_btn_hc.background,
        wb.material(SurfaceKind::Solid, high_contrast).background
    );
}

/// 守卫 Windows Terminal 活动 Tab 连续表面、凹肩与非活动分隔线契约：分隔线仅出现在相邻非活动 Tab 之间。
#[test]
fn tabs_windows_terminal_shoulders_and_separators_follow_invariants() {
    let theme = Theme::paper_light();
    let style = tab_strip_style(&theme, ResolvedVisualPreferences::default());
    assert_ne!(style.strip_background, style.active_surface);
    assert_eq!(style.active_surface, theme.colors.workbench.editor_surface);

    // 4 tabs, active = 1:
    // index 0: first tab -> no left separator
    // index 1: active -> no left separator
    // index 2: right neighbor of active -> no left separator
    // index 3: adjacent to inactive tab 2 -> MUST have left separator
    assert!(!should_render_inactive_tab_separator(0, 1));
    assert!(!should_render_inactive_tab_separator(1, 1));
    assert!(!should_render_inactive_tab_separator(2, 1));
    assert!(should_render_inactive_tab_separator(3, 1));

    // Active = 0: separator before index 2 and 3, never before 0 or 1.
    assert!(!should_render_inactive_tab_separator(0, 0));
    assert!(!should_render_inactive_tab_separator(1, 0));
    assert!(should_render_inactive_tab_separator(2, 0));
    assert!(should_render_inactive_tab_separator(3, 0));

    let mut left_shoulder = terminal_tab_shoulder_cutout(
        style.active_surface,
        style.strip_background,
        true,
        "left-shoulder".into(),
    );
    assert_eq!(
        left_shoulder.style().background,
        Some(Fill::from(style.active_surface))
    );

    let mut sep = terminal_inactive_tab_separator(style.separator, -2.0, 30.0, "sep".into());
    assert_eq!(sep.style().background, Some(Fill::from(style.separator)));
}

struct ControlsShowcaseView;

impl Render for ControlsShowcaseView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .child(
                Tabs::new("showcase-tabs", 1)
                    .item(TabItem::new("tab-0", "README.md"))
                    .item(TabItem::new("tab-1", "DESIGN.md").dirty(true))
                    .item(TabItem::new("tab-2", "CHANGELOG.md"))
                    .item(TabItem::new("tab-3", "LICENSE")),
            )
            .child(
                Dialog::new("showcase-dialog")
                    .without_backdrop()
                    .child(DialogHeader::new("Confirm"))
                    .child(
                        DialogFooter::new()
                            .child(Button::new("btn-cancel").label("Cancel"))
                            .child(
                                Button::new("btn-save")
                                    .label("Save")
                                    .variant(ButtonVariant::Primary),
                            ),
                    ),
            )
            .child(
                Dropdown::new("showcase-dropdown", "Paper")
                    .open(true)
                    .item(DropdownItem::new("opt-paper", "Paper").selected(true))
                    .item(DropdownItem::new("opt-xcode", "Xcode").highlighted(true)),
            )
            .child(
                PopupMenu::new("showcase-menu")
                    .child(PopupMenuItem::new("menu-copy", "Copy").shortcut("Ctrl+C"))
                    .child(PopupMenuSeparator)
                    .child(PopupMenuItem::new("menu-del", "Delete").danger(true)),
            )
            .child(
                Popover::new("showcase-popover")
                    .surface(PopoverSurfaceKind::Glass)
                    .child("Popover body"),
            )
            .child(Switch::new("showcase-switch").checked(true))
    }
}

#[gpui::test]
async fn gpui_shell_controls_render_cleanly_under_high_contrast(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init_with_preference(cx, ThemeAppearance::Dark, ThemePalette::Paper);
        VisualPreferencesManager::init_with_provider(
            cx,
            VisualAccessibilityPreferences {
                high_contrast: AccessibilityOverride::Enabled,
                reduced_transparency: AccessibilityOverride::Enabled,
                reduced_motion: AccessibilityOverride::Enabled,
            },
            Arc::new(StaticSystemProvider(SystemVisualPreferences::default())),
        );
        let _tooltip = ui_tooltip("Save Document", cx);
    });

    let window = cx.add_window(|_window, _cx| ControlsShowcaseView);
    cx.run_until_parked();
    window
        .update(cx, |_view, _window, cx| {
            let resolved = VisualPreferencesManager::resolved_in(cx);
            assert!(resolved.high_contrast);
            assert!(resolved.reduced_transparency);
            assert!(resolved.reduced_motion);
        })
        .expect("controls showcase window should stay live");
}
