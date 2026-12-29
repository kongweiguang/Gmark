// @author kongweiguang

//! 设置页字体回退链 chips、实时预览、窄窗响应式换行与搜索关键词集成回归测试。

use std::sync::Arc;

use gmark_config::{AppPreferences, ThemeAppearance, ThemePalette};
use gmark_plugin_settings::{SettingsHostHooks, SettingsSection, SettingsView};
use gmark_ui::{
    i18n::I18nManager,
    theme::{ThemeManager, init_gpui_kit},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{TestAppContext, VisualTestContext, px, size};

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
async fn font_stack_chips_and_preview_render_inside_narrow_viewport(cx: &mut TestAppContext) {
    init_globals(cx);
    let prefs = AppPreferences {
        editor_font_family: "Liga SFMono Nerd Font, 'LXGW WenKai Mono Medium', monospace".into(),
        ..AppPreferences::default()
    };
    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        ..SettingsHostHooks::default()
    };
    let handle = cx.add_window(|window, cx| {
        let mut view = SettingsView::new(prefs, hooks, window, cx);
        view.select_section(SettingsSection::Editor, cx);
        view
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(680.0), px(620.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));

    let viewport = visual
        .debug_bounds("settings-content-scroll")
        .expect("content viewport");
    for selector in [
        "settings-row-font-family",
        "settings-font-stack-clear",
        "settings-font-stack-chips",
        "settings-font-chip-0",
        "settings-font-chip-1",
        "settings-font-chip-2",
        "settings-font-stack-add",
        "settings-font-preview",
    ] {
        let bounds = visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing selector: {selector}"));
        assert!(
            bounds.left() >= viewport.left() && bounds.right() <= viewport.right() + px(1.0),
            "{selector} escapes narrow viewport: {bounds:?} vs {viewport:?}"
        );
    }
}

#[gpui::test]
async fn search_fallback_keywords_display_font_family_row(cx: &mut TestAppContext) {
    init_globals(cx);
    let handle = cx.add_window(|window, cx| {
        SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1100.0), px(760.0)));

    for query in ["fallback", "回退", "字体链", "落霞孤鹜"] {
        handle
            .update(&mut visual, |view, _, cx| {
                view.set_search_query(query, cx);
                assert!(
                    view.matching_sections(cx)
                        .contains_key(&SettingsSection::Editor),
                    "expected Editor match for query: {query}"
                );
                view.select_section(SettingsSection::Editor, cx);
            })
            .expect("apply search query");
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            visual.debug_bounds("settings-row-font-family").is_some(),
            "font family row must stay visible for query: {query}"
        );
    }
}
