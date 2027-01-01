// @author kongweiguang

//! Regression tests for the settings page three-platform shortcut switcher, typography quick preset capsules, fill-window toggle, and Feishu heading type scale.

use std::sync::Arc;

use gmark_config::{AppPreferences, ThemeAppearance, ThemePalette};
use gmark_plugin_settings::{SettingsHostHooks, SettingsSection, SettingsView};
use gmark_ui::{
    actions::ShortcutPlatform,
    controls::centered_column_width,
    i18n::I18nManager,
    theme::{MarkdownStyleRegistry, ThemeManager, init_gpui_kit},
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
async fn shortcuts_platform_switcher_updates_display_and_search_matching(cx: &mut TestAppContext) {
    init_globals(cx);
    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        ..SettingsHostHooks::default()
    };
    let handle = cx.add_window(|window, cx| {
        let mut view = SettingsView::new(AppPreferences::default(), hooks, window, cx);
        view.select_section(SettingsSection::Shortcuts, cx);
        view
    });
    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    vcx.simulate_resize(size(px(1100.0), px(760.0)));
    vcx.update(|w, cx| w.draw(cx).clear(cx));

    assert!(
        vcx.debug_bounds("settings-shortcuts-platform-windows")
            .is_some()
    );
    assert!(
        vcx.debug_bounds("settings-shortcuts-platform-macos")
            .is_some()
    );
    assert!(
        vcx.debug_bounds("settings-shortcuts-platform-linux")
            .is_some()
    );

    handle
        .update(cx, |view, _w, cx| {
            assert_eq!(view.shortcut_platform(), ShortcutPlatform::current());

            // Switch to macOS: searchable by Apple HIG symbols ⌘Q and ⌥⌘1
            view.set_shortcut_platform(ShortcutPlatform::Mac, cx);
            view.set_search_query("⌥⌘1", cx);
            let mac_hits = view.matching_sections(cx);
            assert!(
                mac_hits
                    .get(&SettingsSection::Shortcuts)
                    .copied()
                    .unwrap_or(0)
                    > 0,
                "macOS platform must match ⌥⌘1 for ToggleWorkspace"
            );

            // Switch to Linux: searchable QuitApplication by Ctrl+Q
            view.set_shortcut_platform(ShortcutPlatform::Linux, cx);
            view.set_search_query("Ctrl+Q", cx);
            let linux_hits = view.matching_sections(cx);
            assert!(
                linux_hits
                    .get(&SettingsSection::Shortcuts)
                    .copied()
                    .unwrap_or(0)
                    > 0,
                "Linux platform must match Ctrl+Q for QuitApplication"
            );

            // Switch to Windows: QuitApplication is unbound by default, Ctrl+Q no longer hits
            view.set_shortcut_platform(ShortcutPlatform::Windows, cx);
            let win_hits = view.matching_sections(cx);
            assert_eq!(
                win_hits
                    .get(&SettingsSection::Shortcuts)
                    .copied()
                    .unwrap_or(0),
                0,
                "Windows platform has no default Ctrl+Q binding"
            );
        })
        .expect("update shortcuts platform");
}

#[gpui::test]
async fn editor_typography_presets_and_unlimited_width_propagate_to_layout(
    cx: &mut TestAppContext,
) {
    init_globals(cx);
    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        ..SettingsHostHooks::default()
    };
    let handle = cx.add_window(|window, cx| {
        let mut view = SettingsView::new(AppPreferences::default(), hooks, window, cx);
        view.select_section(SettingsSection::Editor, cx);
        view
    });
    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    vcx.simulate_resize(size(px(1100.0), px(760.0)));
    vcx.update(|w, cx| w.draw(cx).clear(cx));

    for selector in [
        "settings-font-size-preset-14",
        "settings-font-size-preset-22",
        "settings-line-height-preset-140",
        "settings-line-height-preset-200",
        "settings-content-width-preset-720",
        "settings-content-width-preset-full",
    ] {
        assert!(
            vcx.debug_bounds(selector).is_some(),
            "expected editor typography control {selector}"
        );
    }

    handle
        .update(cx, |view, _w, cx| {
            view.mutate_preferences(
                |p| {
                    p.editor_font_size = 40;
                    p.editor_line_height_percent = 300;
                    p.editor_content_width = 2400;
                    p.editor_content_width_unlimited = true;
                },
                cx,
            );
            let theme = cx.global::<ThemeManager>().current_arc();
            assert_eq!(theme.typography.text_size, 40.0);
            assert!((theme.typography.text_line_height - 3.0).abs() < 1e-4);
            assert_eq!(theme.dimensions.centered_max_width, 2400.0);
            assert!(theme.dimensions.content_width_unlimited);
            // With fill-window enabled, the content column width strictly equals viewport - 2 * editor_padding
            let full = centered_column_width(2560.0, &theme.dimensions);
            assert!((full - (2560.0 - theme.dimensions.editor_padding * 2.0)).abs() < 0.5);
        })
        .expect("update typography");

    // Verify the Feishu benchmark H1-H6 default type scale tokens
    let tokens = MarkdownStyleRegistry::with_builtins()
        .resolve_tokens("default")
        .expect("default style");
    assert_eq!(tokens.typography.text_size, 16.0);
    assert_eq!(tokens.typography.text_line_height, 1.625);
    assert_eq!(tokens.typography.h1.size, 26.0);
    assert_eq!(tokens.typography.h1.line_height, 1.35);
    assert_eq!(tokens.typography.h1.margin_top, 26.0);
    assert_eq!(tokens.typography.h1.margin_bottom, 10.0);
    assert!(!tokens.typography.h1.bottom_border);
    assert_eq!(tokens.typography.h2.size, 22.0);
    assert_eq!(tokens.typography.h2.line_height, 1.38);
    assert!(!tokens.typography.h2.bottom_border);
    assert_eq!(tokens.typography.h3.size, 20.0);
    assert_eq!(tokens.typography.h4.size, 18.0);
    assert_eq!(tokens.typography.h5.size, 16.0);
    assert_eq!(tokens.typography.h6.size, 15.0);
}
