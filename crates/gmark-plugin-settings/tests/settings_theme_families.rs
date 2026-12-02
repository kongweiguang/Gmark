// @author kongweiguang

//! 设置页外观主题家族合并、点击不改写 `theme_appearance` 与单极性/旧配置兼容回归测试。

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
use gpui::{TestAppContext, VisualTestContext, WindowAppearance, px, size};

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

    // 每个内置家族仅渲染 1 张卡片，不再平铺 13 张独立 -light/-dark 卡片
    for fam in ["paper", "xcode", "fleet", "obsidian", "claude", "solarized", "nord"] {
        let selector: &'static str =
            Box::leak(format!("settings-theme-card-{fam}").into_boxed_str());
        assert!(
            vcx.debug_bounds(selector).is_some(),
            "expected merged family card {selector}"
        );
    }
    assert!(vcx.debug_bounds("settings-theme-card-paper-light").is_none());
    assert!(vcx.debug_bounds("settings-theme-card-paper-dark").is_none());
    assert!(vcx.debug_bounds("settings-theme-card-solarized-dark").is_none());

    // 在 Light 模式下选择单极性 Nord 家族：绝不改写 theme_appearance，且安全停留在 nord-dark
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

            // 切至双极性 Solarized 家族：仍保持 Light，解析到 solarized-light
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

            // 仅切换明暗极性为 Dark：Solarized 自动切换到 solarized-dark
            view.mutate_preferences(|p| p.theme_appearance = ThemeAppearance::Dark, cx);
            assert_eq!(
                cx.global::<ThemeManager>().current_theme_id(),
                "solarized-dark"
            );

            // 切回原生 Xcode 家族：仍保持 Dark，清空 custom_theme_id
            let xcode = view
                .available_theme_families(cx)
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
