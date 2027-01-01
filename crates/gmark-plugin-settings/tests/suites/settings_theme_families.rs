// @author kongweiguang

//! Regression tests for settings page appearance theme family merging, clicks not rewriting `theme_appearance`, and single-polarity/legacy config compatibility.

use std::sync::Arc;

use gmark_config::{AppPreferences, ThemeAppearance, ThemePalette};
use gmark_plugin_settings::{
    SettingsHostHooks, SettingsSection, SettingsView, theme_manager_needs_update,
};
use gmark_ui::{
    i18n::I18nManager,
    theme::{ThemeManager, ThemePackAppearance, init_gpui_kit},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{BorrowAppContext as _, TestAppContext, VisualTestContext, WindowAppearance, px, size};

fn init_globals(cx: &mut TestAppContext) {
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        VisualPreferencesManager::init(cx, Default::default());
        ThemeManager::init_with_preference(cx, ThemeAppearance::Light, ThemePalette::Paper);
        init_gpui_kit(cx);
        gmark_ui::actions::init(cx);
    });
}

#[gpui::test]
async fn selecting_theme_family_preserves_appearance_and_renders_one_card_per_family(
    cx: &mut TestAppContext,
) {
    init_globals(cx);
    let initial = AppPreferences {
        theme_appearance: ThemeAppearance::Light,
        theme_palette: ThemePalette::Paper,
        ..AppPreferences::default()
    };
    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        ..SettingsHostHooks::default()
    };
    let handle = cx.add_window(|window, cx| {
        let mut view = SettingsView::new(initial, hooks, window, cx);
        view.select_section(SettingsSection::Appearance, cx);
        view
    });
    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    vcx.simulate_resize(size(px(1100.0), px(760.0)));
    vcx.update(|w, cx| w.draw(cx).clear(cx));

    // Each built-in family renders exactly 1 card, with GMark absolutely first and carrying a default light badge
    for fam in [
        "gmark",
        "paper",
        "xcode",
        "fleet",
        "obsidian",
        "claude",
        "solarized",
        "nord",
    ] {
        let selector: &'static str =
            Box::leak(format!("settings-theme-card-{fam}").into_boxed_str());
        assert!(
            vcx.debug_bounds(selector).is_some(),
            "expected merged family card {selector}"
        );
    }
    assert!(
        vcx.debug_bounds("settings-theme-badge-default").is_some(),
        "GMark card must render restrained Default badge"
    );
    assert!(
        vcx.debug_bounds("settings-theme-card-gmark-light")
            .is_none()
    );
    assert!(vcx.debug_bounds("settings-theme-card-gmark-dark").is_none());
    assert!(
        vcx.debug_bounds("settings-theme-card-paper-light")
            .is_none()
    );
    assert!(vcx.debug_bounds("settings-theme-card-paper-dark").is_none());
    assert!(
        vcx.debug_bounds("settings-theme-card-solarized-dark")
            .is_none()
    );

    let gmark_bounds = vcx
        .debug_bounds("settings-theme-card-gmark")
        .expect("gmark card bounds");
    let paper_bounds = vcx
        .debug_bounds("settings-theme-card-paper")
        .expect("paper card bounds");
    assert!(
        gmark_bounds.origin.x < paper_bounds.origin.x
            && (gmark_bounds.origin.y - paper_bounds.origin.y).abs() < px(2.0),
        "GMark card must sit first on row 1 ahead of Paper"
    );

    // Selecting the single-polarity Nord family in Light mode: never rewrites theme_appearance, and safely stays on nord-dark
    handle
        .update(cx, |view, _w, cx| {
            let nord = view
                .available_theme_families(cx)
                .into_iter()
                .find(|f| f.id == "nord")
                .expect("nord family");
            view.select_theme_family(&nord, cx);
            assert_eq!(view.preferences().theme_appearance, ThemeAppearance::Light);
            assert_eq!(view.preferences().custom_theme_id.as_deref(), Some("nord"));
            assert_eq!(cx.global::<ThemeManager>().current_theme_id(), "nord-dark");
            assert_eq!(
                cx.global::<ThemeManager>().resolved_appearance(),
                ThemePackAppearance::Light
            );
            assert!(!theme_manager_needs_update(
                cx.global::<ThemeManager>(),
                view.preferences(),
                WindowAppearance::Light
            ));

            // Switching to the dual-polarity Solarized family: still keeps Light, resolving to solarized-light
            let solarized = view
                .available_theme_families(cx)
                .into_iter()
                .find(|f| f.id == "solarized")
                .expect("solarized family");
            view.select_theme_family(&solarized, cx);
            assert_eq!(view.preferences().theme_appearance, ThemeAppearance::Light);
            assert_eq!(
                cx.global::<ThemeManager>().current_theme_id(),
                "solarized-light"
            );

            // Only switching polarity to Dark: Solarized automatically switches to solarized-dark
            view.mutate_preferences(|p| p.theme_appearance = ThemeAppearance::Dark, cx);
            assert_eq!(
                cx.global::<ThemeManager>().current_theme_id(),
                "solarized-dark"
            );

            // Switching back to the native GMark family (in position 1): still keeps Dark, resolving to gmark-dark
            let families = view.available_theme_families(cx);
            assert_eq!(families[0].id, "gmark");
            view.select_theme_family(&families[0], cx);
            assert_eq!(view.preferences().theme_appearance, ThemeAppearance::Dark);
            assert_eq!(view.preferences().theme_palette, ThemePalette::GMark);
            assert_eq!(view.preferences().custom_theme_id, None);
            assert_eq!(cx.global::<ThemeManager>().current_theme_id(), "gmark-dark");

            // Switching back to the native Xcode family: still keeps Dark, clearing custom_theme_id
            let xcode = families
                .into_iter()
                .find(|f| f.id == "xcode")
                .expect("xcode family");
            view.select_theme_family(&xcode, cx);
            assert_eq!(view.preferences().theme_appearance, ThemeAppearance::Dark);
            assert_eq!(view.preferences().theme_palette, ThemePalette::Xcode);
            assert_eq!(view.preferences().custom_theme_id, None);
            assert_eq!(cx.global::<ThemeManager>().current_theme_id(), "xcode-dark");
        })
        .expect("update settings view");
}

#[gpui::test]
async fn external_theme_manager_switch_syncs_settings_view_and_prevents_rollback(
    cx: &mut TestAppContext,
) {
    init_globals(cx);
    cx.update(|cx| {
        cx.update_global::<ThemeManager, _>(|manager, _| {
            manager
                .set_theme_by_id("solarized", ThemeAppearance::Light)
                .expect("init solarized light");
        });
    });

    let initial = AppPreferences {
        theme_appearance: ThemeAppearance::Light,
        theme_palette: ThemePalette::Paper,
        custom_theme_id: Some("solarized".to_owned()),
        ..AppPreferences::default()
    };
    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        ..SettingsHostHooks::default()
    };
    let handle = cx.add_window(|window, cx| {
        let mut view = SettingsView::new(initial, hooks, window, cx);
        view.select_section(SettingsSection::Appearance, cx);
        view
    });
    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    vcx.simulate_resize(size(px(1100.0), px(760.0)));
    vcx.update(|w, cx| w.draw(cx).clear(cx));

    // Simulate the top-bar menu "View -> Appearance > Dark" directly updating the global ThemeManager (while keeping the Solarized family).
    vcx.update(|_w, cx| {
        cx.update_global::<ThemeManager, _>(|manager, _| {
            manager
                .set_theme_by_id("solarized", ThemeAppearance::Dark)
                .expect("switch solarized dark");
        });
    });
    vcx.update(|w, cx| w.draw(cx).clear(cx));

    // The already-open settings page must sync theme_appearance and custom_theme_id instantly, and editing other settings must not roll back the whole-window theme.
    handle
        .update(cx, |view, _w, cx| {
            assert_eq!(view.preferences().theme_appearance, ThemeAppearance::Dark);
            assert_eq!(
                view.preferences().custom_theme_id.as_deref(),
                Some("solarized")
            );

            view.mutate_preferences(|prefs| prefs.editor_font_size = 18, cx);
            let manager = cx.global::<ThemeManager>();
            assert_eq!(manager.selected_appearance(), ThemeAppearance::Dark);
            assert_eq!(manager.current_theme_id(), "solarized-dark");
            assert_eq!(manager.custom_theme_id(), Some("solarized"));
        })
        .expect("verify synced settings view");
}
