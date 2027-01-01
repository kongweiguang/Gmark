// @author kongweiguang

//! Pure keyboard focus regressions between the search box and settings controls.
use gmark_config::{AppPreferences, ThemeAppearance, ThemePalette};
use gmark_plugin_settings::{SettingsHostHooks, SettingsView};
use gmark_ui::{
    i18n::I18nManager,
    theme::{ThemeManager, init_gpui_kit},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{TestAppContext, VisualTestContext, px, size};

/// After the search box forwards Tab, the user can open controls and return to search without a mouse.
#[gpui::test]
async fn tab_from_search_and_back_reaches_dropdown(cx: &mut TestAppContext) {
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "en-US");
        VisualPreferencesManager::init(cx, Default::default());
        ThemeManager::init_with_preference(cx, ThemeAppearance::Light, ThemePalette::Paper);
        init_gpui_kit(cx);
        gmark_ui::actions::init(cx);
    });
    let handle = cx.add_window(|window, cx| {
        SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1000.0), px(700.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    handle
        .update(&mut visual, |view, window, cx| {
            view.focus_search_input(window, cx)
        })
        .expect("focus search");
    visual.simulate_keystrokes("tab");
    visual.simulate_keystrokes("space");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    handle
        .update(&mut visual, |view, _, _| {
            assert_eq!(view.open_select_id(), Some("settings-language-select"))
        })
        .expect("tab reaches language");
    visual.simulate_keystrokes("escape shift-tab");
    visual.simulate_input("abc");
    visual.run_until_parked();
    handle
        .update(&mut visual, |view, _, _| {
            assert_eq!(view.search_query(), "abc")
        })
        .expect("back tab reaches search");
}

/// When the status bar is disabled, child items keep their original values; editing is allowed again only after re-enabling.
#[gpui::test]
async fn status_children_preserve_values_while_parent_is_disabled(cx: &mut TestAppContext) {
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "en-US");
        VisualPreferencesManager::init(cx, Default::default());
        ThemeManager::init_with_preference(cx, ThemeAppearance::Light, ThemePalette::Paper);
        init_gpui_kit(cx);
        gmark_ui::actions::init(cx);
    });
    let handle = cx.add_window(|window, cx| {
        let mut view = SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        );
        view.select_section(gmark_plugin_settings::SettingsSection::Workbench, cx);
        view
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1100.0), px(1200.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let parent = visual
        .debug_bounds("settings-status-bar-enabled")
        .expect("parent toggle");
    let selectors = [
        "settings-status-sidebar-toggle",
        "settings-status-mode-switch",
        "settings-status-word-count",
        "settings-status-cursor",
    ];
    let before = handle
        .update(&mut visual, |view, _, _| {
            view.preferences().status_bar.clone()
        })
        .expect("original preferences");
    visual.simulate_click(parent.center(), gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    for selector in selectors {
        let toggle = visual.debug_bounds(selector).expect("child toggle");
        visual.simulate_click(toggle.center(), gpui::Modifiers::none());
    }
    handle
        .update(&mut visual, |view, _, _| {
            let status = &view.preferences().status_bar;
            assert!(!status.enabled);
            assert_eq!(status.show_sidebar_toggle, before.show_sidebar_toggle);
            assert_eq!(status.show_mode_switch, before.show_mode_switch);
            assert_eq!(status.show_word_count, before.show_word_count);
            assert_eq!(status.show_cursor_position, before.show_cursor_position);
        })
        .expect("disabled children preserved");
    visual.simulate_click(parent.center(), gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let child = visual
        .debug_bounds("settings-status-word-count")
        .expect("word count toggle");
    visual.simulate_click(child.center(), gpui::Modifiers::none());
    handle
        .update(&mut visual, |view, _, _| {
            assert!(view.preferences().status_bar.enabled);
            assert_ne!(
                view.preferences().status_bar.show_word_count,
                before.show_word_count
            );
        })
        .expect("enabled child can be changed");
}
