// @author kongweiguang

//! Regression tests for the settings page font fallback chain chips, live preview, narrow-window responsive wrapping, and search keyword integration.

use std::sync::Arc;

use gmark_config::{AppPreferences, ThemeAppearance, ThemePalette};
use gmark_plugin_settings::{SettingsHostHooks, SettingsSection, SettingsView};
use gmark_ui::{
    i18n::I18nManager,
    theme::{ThemeManager, init_gpui_kit},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{Modifiers, SharedString, TestAppContext, VisualTestContext, px, size};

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

#[gpui::test]
async fn font_picker_virtualizes_over_120_fonts_inside_narrow_viewport(cx: &mut TestAppContext) {
    init_globals(cx);
    let injected_fonts: Vec<SharedString> = (0..180)
        .map(|idx| SharedString::from(format!("MockFont_{idx:03}")))
        .collect();
    let handle = cx.add_window(|window, cx| {
        let mut view = SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        );
        view.set_installed_fonts_for_test(injected_fonts);
        view.select_section(SettingsSection::Editor, cx);
        view
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(680.0), px(620.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));

    let add_bounds = visual
        .debug_bounds("settings-font-stack-add")
        .expect("add font trigger");
    visual.simulate_click(add_bounds.center(), Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));

    let viewport = visual
        .debug_bounds("settings-content-scroll")
        .expect("content viewport");
    for selector in [
        "settings-font-picker-panel",
        "settings-font-picker-scroll",
        "settings-font-picker-list-viewport",
    ] {
        let bounds = visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing selector: {selector}"));
        assert!(
            bounds.left() >= viewport.left() && bounds.right() <= viewport.right() + px(1.0),
            "{selector} escapes narrow viewport: {bounds:?} vs {viewport:?}"
        );
    }
    assert!(
        visual
            .debug_bounds("settings-font-picker-truncated-hint")
            .is_none(),
        "virtualized font picker must not render the 120-item truncation hint"
    );
}

#[gpui::test]
async fn cursive_chip_shows_missing_warning_while_monospace_does_not(cx: &mut TestAppContext) {
    init_globals(cx);
    let prefs = AppPreferences {
        editor_font_family: "cursive, monospace".into(),
        ..AppPreferences::default()
    };
    let handle = cx.add_window(|window, cx| {
        let mut view = SettingsView::new(prefs, SettingsHostHooks::default(), window, cx);
        view.select_section(SettingsSection::Editor, cx);
        view
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(900.0), px(620.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));

    assert!(
        visual.debug_bounds("settings-font-missing-0").is_some(),
        "cursive is not mapped to a platform default font and should show the warning icon"
    );
    assert!(
        visual.debug_bounds("settings-font-missing-1").is_none(),
        "monospace is a mapped generic keyword and must not show the warning icon"
    );
}
