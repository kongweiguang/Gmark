// @author kongweiguang

//! 导出偏好设置、Typst 默认视图模式与 Typst 插件本地化回归测试。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use gmark_config::{
    AppPreferences, ExportEnginePreference, ExportPreferences, ThemeAppearance, ThemePalette,
};
use gmark_plugin_settings::{
    SettingsHostHooks, SettingsPluginMetadata, SettingsSection, SettingsView,
};
use gmark_ui::{
    i18n::I18nManager,
    theme::{ThemeManager, init_gpui_kit},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{SharedString, TestAppContext, VisualTestContext, px, size};

fn init_globals(cx: &mut TestAppContext, language_id: &str) {
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, language_id);
        VisualPreferencesManager::init(cx, Default::default());
        ThemeManager::init_with_preference(cx, ThemeAppearance::Light, ThemePalette::Paper);
        init_gpui_kit(cx);
        gmark_ui::actions::init(cx);
    });
}

#[gpui::test]
async fn export_settings_render_search_apply_and_persist(cx: &mut TestAppContext) {
    init_globals(cx, "zh-CN");
    let applied = Arc::new(Mutex::new(Vec::<ExportPreferences>::new()));
    let persisted = Arc::new(Mutex::new(Vec::<ExportPreferences>::new()));
    let applied_clone = Arc::clone(&applied);
    let persisted_clone = Arc::clone(&persisted);

    let hooks = SettingsHostHooks {
        autosave_debounce: Duration::from_millis(20),
        apply_preferences: Arc::new(move |prefs, _cx| {
            applied_clone
                .lock()
                .expect("lock applied")
                .push(prefs.export);
        }),
        persist_preferences: Arc::new(move |prefs| {
            persisted_clone
                .lock()
                .expect("lock persisted")
                .push(prefs.export);
            Ok(())
        }),
        ..SettingsHostHooks::default()
    };

    let mut initial_prefs = AppPreferences::default();
    initial_prefs.default_language_id = "zh-CN".to_owned();
    let handle =
        cx.add_window(|window, cx| SettingsView::new(initial_prefs, hooks, window, cx));
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1100.0), px(1200.0)));

    handle
        .update(&mut visual, |view, _, cx| {
            view.select_section(SettingsSection::MarkdownMedia, cx);
        })
        .expect("select markdown section");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    for selector in [
        "row-settings-export-follow-theme",
        "settings-export-follow-theme",
        "settings-row-export-engine",
        "settings-export-engine-typst",
        "settings-export-engine-browser",
    ] {
        assert!(
            visual.debug_bounds(selector).is_some(),
            "export control '{selector}' must render in MarkdownMedia section"
        );
    }

    // 搜索关键词命中 MarkdownMedia 且对应控件实际渲染出来。
    for (query, expected_selector) in [
        ("导出配色", "row-settings-export-follow-theme"),
        ("export theme", "row-settings-export-follow-theme"),
        ("导出引擎", "settings-row-export-engine"),
        ("browser", "settings-export-engine-browser"),
    ] {
        handle
            .update(&mut visual, |view, _, cx| {
                view.set_search_query(query, cx);
                let hits = view.matching_sections(cx);
                assert!(
                    hits.get(&SettingsSection::MarkdownMedia)
                        .copied()
                        .unwrap_or(0)
                        > 0,
                    "searching '{query}' must hit MarkdownMedia section"
                );
                view.select_section(SettingsSection::MarkdownMedia, cx);
            })
            .expect("apply search query");
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            visual.debug_bounds(expected_selector).is_some(),
            "search '{query}' must render '{expected_selector}'"
        );
    }

    // 修改导出偏好后立即同步并合并防抖落盘。
    handle
        .update(&mut visual, |view, _, cx| {
            view.clear_search(cx);
            view.mutate_preferences(
                |prefs| {
                    prefs.export.follow_editor_theme = true;
                    prefs.export.engine = ExportEnginePreference::Browser;
                },
                cx,
            );
            assert!(view.preferences().export.follow_editor_theme);
            assert_eq!(
                view.preferences().export.engine,
                ExportEnginePreference::Browser
            );
        })
        .expect("mutate export preferences");

    assert_eq!(
        *applied.lock().expect("lock applied"),
        vec![ExportPreferences {
            follow_editor_theme: true,
            engine: ExportEnginePreference::Browser,
        }]
    );

    visual
        .background_executor
        .advance_clock(Duration::from_millis(40));
    visual.run_until_parked();

    assert_eq!(
        *persisted.lock().expect("lock persisted"),
        vec![ExportPreferences {
            follow_editor_theme: true,
            engine: ExportEnginePreference::Browser,
        }]
    );
}

#[gpui::test]
async fn typst_default_mode_and_plugin_display_render_and_search_cleanly(cx: &mut TestAppContext) {
    init_globals(cx, "zh-CN");
    let typst_plugin = SettingsPluginMetadata {
        id: SharedString::from("gmark.typst"),
        display_name: SharedString::from("Typst"),
        version: SharedString::from("0.1.0"),
        description: SharedString::from("Fallback description"),
        formats: vec![SharedString::from("Typst")],
    };
    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        plugins: vec![typst_plugin],
        ..SettingsHostHooks::default()
    };

    let mut initial_prefs = AppPreferences::default();
    initial_prefs.default_language_id = "zh-CN".to_owned();
    let handle =
        cx.add_window(|window, cx| SettingsView::new(initial_prefs, hooks, window, cx));
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1100.0), px(900.0)));

    // 1. FilesAndModes 中的 Typst 默认模式下拉仅包含 split / source / preview，不包含 live。
    handle
        .update(&mut visual, |view, _, cx| {
            view.select_section(SettingsSection::FilesAndModes, cx);
            view.toggle_select("settings-format-mode-typst", cx);
        })
        .expect("open typst default mode dropdown");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    for selector in [
        "settings-format-mode-typst-opt-split",
        "settings-format-mode-typst-opt-source",
        "settings-format-mode-typst-opt-preview",
    ] {
        assert!(
            visual.debug_bounds(selector).is_some(),
            "Typst dropdown option '{selector}' must render"
        );
    }
    assert!(
        visual
            .debug_bounds("settings-format-mode-typst-opt-live")
            .is_none(),
        "Typst dropdown must not offer 'live' mode"
    );

    // 验证 set_format_default_mode 支持 "typst" / "typ" 并对 "live" 安全回退至 "split"。
    handle
        .update(&mut visual, |view, _, cx| {
            view.set_format_default_mode("typst", "preview", cx);
            assert_eq!(view.preferences().default_view_modes.typst, "preview");
            view.set_format_default_mode("typ", "live", cx);
            assert_eq!(view.preferences().default_view_modes.typst, "split");
        })
        .expect("verify set_format_default_mode for typst");

    // 2. 搜索 Typst 同时命中 FilesAndModes、Plugins 与 MarkdownMedia（导出引擎）。
    handle
        .update(&mut visual, |view, _, cx| {
            view.set_search_query("Typst", cx);
            let hits = view.matching_sections(cx);
            assert!(
                hits.get(&SettingsSection::FilesAndModes)
                    .copied()
                    .unwrap_or(0)
                    > 0
            );
            assert!(
                hits.get(&SettingsSection::MarkdownMedia)
                    .copied()
                    .unwrap_or(0)
                    > 0
            );
            assert!(hits.get(&SettingsSection::Plugins).copied().unwrap_or(0) > 0);

            // 验证中文插件名“Typst 排版”可被搜索命中。
            view.set_search_query("Typst 排版", cx);
            let zh_hits = view.matching_sections(cx);
            assert!(zh_hits.get(&SettingsSection::Plugins).copied().unwrap_or(0) > 0);

            view.clear_search(cx);
            view.select_section(SettingsSection::Plugins, cx);
        })
        .expect("search typst across sections");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    // 3. 切换英文后同样可渲染插件分区且搜索英文描述命中。
    visual.update(|_window, cx| {
        I18nManager::init_with_language_id(cx, "en-US");
    });
    handle
        .update(&mut visual, |view, _, cx| {
            view.set_search_query("live vector preview", cx);
            let en_hits = view.matching_sections(cx);
            assert!(
                en_hits.get(&SettingsSection::Plugins).copied().unwrap_or(0) > 0,
                "English plugin_desc_typst must match Plugins section"
            );
        })
        .expect("verify English typst plugin description");
}
