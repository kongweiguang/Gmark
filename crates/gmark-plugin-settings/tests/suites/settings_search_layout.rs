// @author kongweiguang

//! Real rendering regressions for search aliases and narrow window viewports.
use gmark_config::{AppPreferences, ThemeAppearance, ThemePalette};
use gmark_plugin_settings::{SettingsHostHooks, SettingsSection, SettingsView};
use gmark_ui::{
    i18n::I18nManager,
    theme::{ThemeManager, init_gpui_kit},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{TestAppContext, VisualTestContext, px, size};
use std::sync::Arc;

/// Tests use a fixed language and theme, avoiding dependence on the user's current settings.
fn init_globals(cx: &mut TestAppContext, language_id: &str) {
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, language_id);
        VisualPreferencesManager::init(cx, Default::default());
        ThemeManager::init_with_preference(cx, ThemeAppearance::Light, ThemePalette::Paper);
        init_gpui_kit(cx);
        gmark_ui::actions::init(cx);
    });
}

/// Searched format aliases and navigation titles must show real settings rows on the hit page.
#[gpui::test]
async fn search_aliases_and_section_titles_show_matching_rows(cx: &mut TestAppContext) {
    init_globals(cx, "zh-CN");
    let handle = cx.add_window(|window, cx| {
        SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1100.0), px(1100.0)));
    for (query, section, selector) in [
        (
            "JSON",
            SettingsSection::Editor,
            "row-settings-format-on-save",
        ),
        (
            "JSONL",
            SettingsSection::Editor,
            "row-settings-format-on-save",
        ),
        (
            "结构化数据",
            SettingsSection::FilesAndModes,
            "settings-format-mode-json",
        ),
        (
            "SVG 文件与打开方式",
            SettingsSection::FilesAndModes,
            "settings-format-mode-svg",
        ),
        (
            "JSONL preview",
            SettingsSection::FilesAndModes,
            "settings-format-mode-jsonl",
        ),
        (
            "文件与打开方式",
            SettingsSection::FilesAndModes,
            "settings-format-mode-json",
        ),
        (
            "文档与格式",
            SettingsSection::FilesAndModes,
            "settings-format-mode-svg",
        ),
    ] {
        handle
            .update(&mut visual, |view, _, cx| {
                view.set_search_query(query, cx);
                assert!(
                    view.matching_sections(cx).contains_key(&section),
                    "missing index: {query}"
                );
                view.select_section(section, cx);
            })
            .expect("select search result");
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            visual.debug_bounds(selector).is_some(),
            "missing row: {query}"
        );
    }
}

/// When the real host provides import buttons, the full row must still be completely contained by the content viewport in narrow windows.
#[gpui::test]
async fn general_controls_stay_inside_compact_viewport(cx: &mut TestAppContext) {
    init_globals(cx, "zh-CN");
    let hooks = SettingsHostHooks {
        import_language: Some(Arc::new(|_, _, _| {})),
        ..SettingsHostHooks::default()
    };
    let handle =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    for width in [600.0, 730.0] {
        visual.simulate_resize(size(px(width), px(900.0)));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        let viewport = visual
            .debug_bounds("settings-content-scroll")
            .expect("content viewport");
        assert!(viewport.right() <= px(width));
        for selector in [
            "settings-row-language",
            "settings-language-select",
            "settings-import-language",
            "settings-row-startup",
            "settings-autosave-switch",
        ] {
            let bounds = visual.debug_bounds(selector).expect("general control");
            assert!(
                bounds.left() >= viewport.left() && bounds.right() <= viewport.right(),
                "{selector} escapes viewport: {bounds:?} {viewport:?}"
            );
        }
    }
}
