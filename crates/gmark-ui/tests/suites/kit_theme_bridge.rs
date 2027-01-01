// @author kongweiguang

//! Regression tests for the unidirectional `gpui-kit 0.11.0` theme bridge and
//! `gpui-kit`-backed shell controls (`Button`, `Switch`, `Tooltip`, `PopupMenuSeparator`).

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use gmark_config::{
    AccessibilityOverride, ResolvedVisualPreferences, SystemVisualPreferences,
    VisualAccessibilityPreferences,
};
use gmark_ui::{
    controls::{
        Button, ButtonSize, ButtonVariant, PopupMenu, PopupMenuItem, PopupMenuSeparator, Switch,
        Tooltip, ui_tooltip,
    },
    theme::{
        Theme, ThemeAppearance, ThemeManager, ThemePalette, init_gpui_kit,
        sync_current_gpui_kit_theme, sync_gpui_kit_theme, workbench::SurfaceKind,
    },
    visual_preferences::{SystemVisualPreferencesProvider, VisualPreferencesManager},
};
use gpui::{
    Context, FocusHandle, Modifiers, Render, Styled, TestAppContext, Window, WindowAppearance, div,
    prelude::*, px,
};
use gpui_kit::component::Theme as KitTheme;

struct StaticSystemProvider(SystemVisualPreferences);

impl SystemVisualPreferencesProvider for StaticSystemProvider {
    fn read(&self) -> SystemVisualPreferences {
        self.0
    }
}

fn all_builtin_themes() -> [Theme; 10] {
    [
        Theme::paper_dark(),
        Theme::paper_light(),
        Theme::xcode_dark(),
        Theme::xcode_light(),
        Theme::fleet_dark(),
        Theme::fleet_light(),
        Theme::obsidian_dark(),
        Theme::obsidian_light(),
        Theme::claude_dark(),
        Theme::claude_light(),
    ]
}

/// Verified that all 10 built-in themes can be accurately synchronized in one-way mode to `gpui_kit::component::Theme` under normal conditions as well as when the contrast is high, transparency is reduced, or motion effects are disabled.
#[gpui::test]
async fn all_ten_builtin_themes_sync_semantics_and_high_contrast_to_gpui_kit(
    cx: &mut TestAppContext,
) {
    let normal = ResolvedVisualPreferences::default();
    let accessible = ResolvedVisualPreferences {
        reduced_motion: true,
        reduced_transparency: true,
        high_contrast: true,
    };

    cx.update(|cx| {
        for theme in all_builtin_themes() {
            let wb = &theme.colors.workbench;
            let expected_dark = wb.editor_surface.l < 0.5;

            for prefs in [normal, accessible] {
                sync_gpui_kit_theme(&theme, prefs, cx);
                let kit = KitTheme::global(cx);
                let solid = wb.material(SurfaceKind::Solid, prefs);
                let elevated = wb.material(SurfaceKind::Elevated, prefs);

                assert_eq!(
                    kit.mode.is_dark(),
                    expected_dark,
                    "{}: kit polarity mismatch",
                    theme.name
                );
                assert_eq!(kit.colors.background, wb.app_background);
                assert_eq!(kit.colors.foreground, wb.text_primary);
                assert_eq!(kit.colors.muted_foreground, wb.text_secondary);
                assert_eq!(kit.colors.popover, elevated.background);
                assert_eq!(kit.colors.popover_foreground, wb.text_primary);
                assert_eq!(kit.colors.sidebar, wb.navigation_surface);
                assert_eq!(kit.colors.border, solid.border);
                assert_eq!(kit.colors.input, solid.border);
                assert_eq!(kit.colors.primary, wb.accent);
                assert_eq!(kit.colors.primary_hover, wb.accent_hover);
                assert_eq!(kit.colors.primary_active, wb.accent_pressed);
                assert_eq!(kit.colors.primary_foreground, wb.text_inverse);
                assert_eq!(kit.colors.button_primary, wb.accent);
                assert_eq!(kit.colors.button_primary_foreground, wb.text_inverse);
                assert_eq!(kit.colors.button_secondary, solid.background);
                assert_eq!(kit.colors.button_secondary_foreground, wb.text_primary);
                assert_eq!(kit.colors.danger, wb.danger);
                assert_eq!(kit.colors.button_danger, wb.danger);
                assert_eq!(kit.colors.danger_foreground, wb.text_inverse);
                assert_eq!(kit.colors.warning, wb.warning);
                assert_eq!(kit.colors.success, wb.success);
                assert_eq!(kit.colors.info, wb.info);
                assert_eq!(kit.colors.switch, wb.control_pressed);
                assert_eq!(kit.colors.switch_thumb, wb.text_inverse);
                assert_eq!(kit.colors.ring, wb.focus_ring);
                assert_eq!(kit.colors.overlay, wb.overlay_scrim);

                // Ensure KitTheme::update reconciled legacy ThemeTokens in step with ThemeColor.
                assert_eq!(kit.tokens.primary.color, wb.accent);
                assert_eq!(kit.tokens.danger.color, wb.danger);
                assert_eq!(kit.tokens.popover.color, elevated.background);

                assert_eq!(kit.shadow, !prefs.high_contrast && elevated.shadow.a > 0.0);
                assert!(!kit.focus_ring);
                assert_eq!(cx.reduce_motion(), prefs.reduced_motion);
            }
        }
    });
}

/// Verify that `init_gpui_kit` is an idempotent operation, and that `sync_current_gpui_kit_theme` is used to track theme and accessibility preference changes.
#[gpui::test]
async fn init_gpui_kit_is_idempotent_and_tracks_runtime_changes(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init_with_preference(cx, ThemeAppearance::Light, ThemePalette::Claude);
        VisualPreferencesManager::init_with_provider(
            cx,
            VisualAccessibilityPreferences::default(),
            Arc::new(StaticSystemProvider(SystemVisualPreferences::default())),
        );
        init_gpui_kit(cx);
        init_gpui_kit(cx);

        let light = Theme::claude_light();
        let kit = KitTheme::global(cx);
        assert!(!kit.mode.is_dark());
        assert_eq!(kit.colors.primary, light.colors.workbench.accent);
        assert_eq!(kit.colors.border, light.colors.workbench.border_subtle);
        assert!(kit.shadow);

        cx.update_global::<ThemeManager, _>(|manager, _| {
            assert!(manager.set_theme_preference(
                ThemeAppearance::Dark,
                ThemePalette::Obsidian,
                WindowAppearance::Dark,
            ));
        });
        cx.update_global::<VisualPreferencesManager, _>(|manager, _| {
            assert!(manager.set_preferences(VisualAccessibilityPreferences {
                high_contrast: AccessibilityOverride::Enabled,
                reduced_transparency: AccessibilityOverride::Enabled,
                reduced_motion: AccessibilityOverride::Enabled,
            }));
        });
        sync_current_gpui_kit_theme(cx);

        let dark = Theme::obsidian_dark();
        let kit = KitTheme::global(cx);
        assert!(kit.mode.is_dark());
        assert_eq!(kit.colors.primary, dark.colors.workbench.accent);
        assert_eq!(kit.colors.border, dark.colors.workbench.border_strong);
        assert!(!kit.shadow);
        assert!(cx.reduce_motion());
    });
}

struct KitControlsHarness {
    button_clicks: Arc<AtomicUsize>,
    disabled_button_clicks: Arc<AtomicUsize>,
    switch_clicks: Arc<AtomicUsize>,
    disabled_switch_clicks: Arc<AtomicUsize>,
    switch_checked: bool,
    switch_focus: FocusHandle,
    tooltip_view: gpui::AnyView,
}

impl Render for KitControlsHarness {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let button_clicks = self.button_clicks.clone();
        let disabled_button_clicks = self.disabled_button_clicks.clone();
        let switch_clicks = self.switch_clicks.clone();
        let disabled_switch_clicks = self.disabled_switch_clicks.clone();

        div()
            .p(px(16.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        Button::new("kit-btn-primary")
                            .debug_selector("kit-btn-primary")
                            .label("Save")
                            .variant(ButtonVariant::Primary)
                            .on_click(move |_, _, _| {
                                button_clicks.fetch_add(1, Ordering::SeqCst);
                            }),
                    )
                    .child(
                        Button::new("kit-btn-secondary")
                            .debug_selector("kit-btn-secondary")
                            .label("Cancel")
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Compact),
                    )
                    .child(
                        Button::new("kit-btn-ghost")
                            .debug_selector("kit-btn-ghost")
                            .label("More")
                            .variant(ButtonVariant::Ghost),
                    )
                    .child(
                        Button::new("kit-btn-danger-disabled")
                            .debug_selector("kit-btn-danger-disabled")
                            .label("Delete")
                            .variant(ButtonVariant::Danger)
                            .disabled(true)
                            .on_click(move |_, _, _| {
                                disabled_button_clicks.fetch_add(1, Ordering::SeqCst);
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        Switch::new("kit-switch-live")
                            .debug_selector("kit-switch-live")
                            .checked(self.switch_checked)
                            .focus_handle(self.switch_focus.clone())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.switch_checked = !this.switch_checked;
                                switch_clicks.fetch_add(1, Ordering::SeqCst);
                                cx.notify();
                            })),
                    )
                    .child(
                        Switch::new("kit-switch-disabled")
                            .debug_selector("kit-switch-disabled")
                            .checked(true)
                            .disabled(true)
                            .on_click(move |_, _, _| {
                                disabled_switch_clicks.fetch_add(1, Ordering::SeqCst);
                            }),
                    ),
            )
            .child(
                PopupMenu::new("kit-popup-menu")
                    .debug_selector("kit-popup-menu")
                    .child(PopupMenuItem::new("kit-menu-copy", "Copy"))
                    .child(PopupMenuSeparator)
                    .child(PopupMenuItem::new("kit-menu-del", "Delete").danger(true)),
            )
            .child(self.tooltip_view.clone())
    }
}

/// Verify that `Button`/`Switch`/`Tooltip`/`PopupMenuSeparator` can be laid out properly, interact with the interface, and switch themes in a real GPUI window.
#[gpui::test]
async fn kit_backed_controls_render_and_interact_in_real_gpui_window(cx: &mut TestAppContext) {
    let button_clicks = Arc::new(AtomicUsize::new(0));
    let disabled_button_clicks = Arc::new(AtomicUsize::new(0));
    let switch_clicks = Arc::new(AtomicUsize::new(0));
    let disabled_switch_clicks = Arc::new(AtomicUsize::new(0));

    cx.update(|cx| {
        ThemeManager::init_with_preference(cx, ThemeAppearance::Dark, ThemePalette::Paper);
        VisualPreferencesManager::init_with_provider(
            cx,
            VisualAccessibilityPreferences::default(),
            Arc::new(StaticSystemProvider(SystemVisualPreferences::default())),
        );
        init_gpui_kit(cx);
        let _direct_tooltip = Tooltip::new("Direct Tooltip");
    });

    let (_, visual_cx) = cx.add_window_view({
        let button_clicks = button_clicks.clone();
        let disabled_button_clicks = disabled_button_clicks.clone();
        let switch_clicks = switch_clicks.clone();
        let disabled_switch_clicks = disabled_switch_clicks.clone();
        move |_window, cx| KitControlsHarness {
            button_clicks,
            disabled_button_clicks,
            switch_clicks,
            disabled_switch_clicks,
            switch_checked: false,
            switch_focus: cx.focus_handle(),
            tooltip_view: ui_tooltip("Save Document", cx),
        }
    });

    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let primary_bounds = visual_cx
        .debug_bounds("kit-btn-primary")
        .expect("kit-backed primary Button should lay out with bounds");
    let disabled_btn_bounds = visual_cx
        .debug_bounds("kit-btn-danger-disabled")
        .expect("kit-backed disabled danger Button should lay out with bounds");
    let switch_bounds = visual_cx
        .debug_bounds("kit-switch-live")
        .expect("kit-backed Switch should lay out with bounds");
    let disabled_switch_bounds = visual_cx
        .debug_bounds("kit-switch-disabled")
        .expect("kit-backed disabled Switch should lay out with bounds");
    let tooltip_bounds = visual_cx
        .debug_bounds("ui-tooltip")
        .expect("kit-backed Tooltip should lay out with bounds");

    assert!(primary_bounds.size.width > px(0.0) && primary_bounds.size.height > px(0.0));
    assert!(switch_bounds.size.width > px(0.0) && switch_bounds.size.height > px(0.0));
    assert!(tooltip_bounds.size.width > px(0.0) && tooltip_bounds.size.height > px(0.0));

    visual_cx.simulate_click(primary_bounds.center(), Modifiers::default());
    visual_cx.simulate_click(disabled_btn_bounds.center(), Modifiers::default());
    visual_cx.simulate_click(switch_bounds.center(), Modifiers::default());
    visual_cx.simulate_click(disabled_switch_bounds.center(), Modifiers::default());
    visual_cx.run_until_parked();

    assert_eq!(button_clicks.load(Ordering::SeqCst), 1);
    assert_eq!(disabled_button_clicks.load(Ordering::SeqCst), 0);
    assert_eq!(switch_clicks.load(Ordering::SeqCst), 1);
    assert_eq!(disabled_switch_clicks.load(Ordering::SeqCst), 0);

    // Switch theme and high-contrast live and verify clean redraw.
    visual_cx.update(|window, cx| {
        cx.update_global::<ThemeManager, _>(|manager, _| {
            let _ = manager.set_theme_preference(
                ThemeAppearance::Light,
                ThemePalette::Xcode,
                WindowAppearance::Light,
            );
        });
        cx.update_global::<VisualPreferencesManager, _>(|manager, _| {
            let _ = manager.set_preferences(VisualAccessibilityPreferences {
                high_contrast: AccessibilityOverride::Enabled,
                reduced_transparency: AccessibilityOverride::Enabled,
                reduced_motion: AccessibilityOverride::Enabled,
            });
        });
        sync_current_gpui_kit_theme(cx);
        window.refresh();
        let _ = window.draw(cx);
        assert!(!KitTheme::global(cx).mode.is_dark());
        assert!(!KitTheme::global(cx).shadow);
    });
}
