// @author kongweiguang

//! 设置页根因修复与视觉精修专项回归测试：
//! 1. `import_language_from_path_with_dirs` 同步回写 `SettingsView.preferences`，
//!    后续修改任意其他设置项不静默回滚，且自定义语言包的 `settings_tab` 文案即时生效；
//! 2. `search_index` 中 `label_code_folding` 正确指向 `desc_code_folding`，不再错指向 `desc_format_on_save`；
//! 3. 修改字体族、开关、字号等非主题目录变更不触发无谓 `themes_dir` 磁盘扫盘，
//!    且 `theme_manager_needs_update` 对非主题/排版变更返回 `false`；
//! 4. 「关于与更新」页使用高清位图渲染应用 Logo，绝不再用单色 `svg().text_color(...)`；
//! 5. 内置插件全中文化后在中文环境下支持中文关键词检索。

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

use gmark_application::DocumentPluginRegistry;
use gmark_config::{AppDirs, AppPreferences, ThemeAppearance, ThemePalette};
use gmark_plugin_settings::{
    SettingsHostHooks, SettingsPluginMetadata, SettingsSection, SettingsView,
    theme_manager_needs_update,
};
use gmark_ui::{
    i18n::I18nManager,
    theme::{ThemeManager, init_gpui_kit},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{SharedString, TestAppContext, VisualTestContext, WindowAppearance, px, size};
use tempfile::tempdir;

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
async fn importing_language_via_settings_view_syncs_preferences_and_does_not_rollback(
    cx: &mut TestAppContext,
) {
    init_globals(cx, "en-US");
    let dir = tempdir().expect("tempdir");
    let dirs = AppDirs::from_ui_check_root(dir.path());
    let lang_src = dir.path().join("ja-custom.json");
    std::fs::write(
        &lang_src,
        r#"{
            "id": "ja-custom",
            "name": "Japanese Custom",
            "fallback": "en-US",
            "strings": {
                "settings_tab": {
                    "tab_title": "カスタム設定",
                    "nav_general": "一般設定"
                }
            }
        }"#,
    )
    .expect("write custom language pack");

    let persisted = Arc::new(Mutex::new(Vec::<AppPreferences>::new()));
    let persisted_clone = Arc::clone(&persisted);
    let hooks = SettingsHostHooks {
        autosave_debounce: Duration::from_millis(20),
        persist_preferences: Arc::new(move |prefs| {
            persisted_clone.lock().expect("lock").push(prefs);
            Ok(())
        }),
        ..SettingsHostHooks::default()
    };

    let handle =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    cx.run_until_parked();

    handle
        .update(cx, |view, _window, cx| {
            let imported = view
                .import_language_from_path_with_dirs(&lang_src, &dirs, cx)
                .expect("import language should succeed");
            assert_eq!(imported, "ja-custom");
            assert_eq!(view.preferences().default_language_id, "ja-custom");
            assert_eq!(
                cx.global::<I18nManager>().current_language_id(),
                "ja-custom"
            );

            // 紧接着修改任意其他设置项：严禁把刚导入的语言回滚为旧值
            view.mutate_preferences(|p| p.spell_check = false, cx);
            assert_eq!(view.preferences().default_language_id, "ja-custom");
            assert_eq!(
                cx.global::<I18nManager>().current_language_id(),
                "ja-custom"
            );

            // 自定义语言包的 settings_tab 翻译应立即参与搜索索引
            view.set_search_query("一般設定", cx);
            let counts = view.matching_sections(cx);
            assert!(
                counts.get(&SettingsSection::General).copied().unwrap_or(0) > 0,
                "custom language pack settings_tab translations must be active"
            );
        })
        .expect("settings view should update");

    cx.background_executor
        .advance_clock(Duration::from_millis(40));
    cx.run_until_parked();

    let saved = persisted.lock().expect("lock");
    let last = saved.last().expect("preferences must be persisted");
    assert_eq!(last.default_language_id, "ja-custom");
    assert!(!last.spell_check);
}

#[gpui::test]
async fn search_index_maps_code_folding_to_desc_code_folding_and_keeps_format_on_save_distinct(
    cx: &mut TestAppContext,
) {
    init_globals(cx, "zh-CN");
    let source = include_str!("../../src/search_index.rs");
    assert!(
        source.contains(r#"label_key: "label_code_folding","#)
            && source.contains(r#"desc_key: "desc_code_folding","#),
        "label_code_folding must map to desc_code_folding"
    );
    assert!(
        !source.contains(
            "label_key: \"label_code_folding\",\n        desc_key: \"desc_format_on_save\""
        ),
        "label_code_folding must not map to desc_format_on_save"
    );

    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        ..SettingsHostHooks::default()
    };
    let handle =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    cx.run_until_parked();

    handle
        .update(cx, |view, _window, cx| {
            // 搜索仅存在于 desc_code_folding 的词组应命中编辑器分区
            view.set_search_query("结构节点折叠", cx);
            let fold_hits = view.matching_sections(cx);
            assert!(
                fold_hits
                    .get(&SettingsSection::Editor)
                    .copied()
                    .unwrap_or(0)
                    > 0,
                "searching desc_code_folding copy must hit Editor section"
            );

            // 搜索仅存在于 desc_format_on_save 的词组应命中编辑器分区
            view.set_search_query("JSONL", cx);
            let fmt_hits = view.matching_sections(cx);
            assert!(
                fmt_hits.get(&SettingsSection::Editor).copied().unwrap_or(0) > 0,
                "searching JSONL format-on-save copy must hit Editor section"
            );
        })
        .expect("settings view should update");
}

#[gpui::test]
async fn non_theme_edits_skip_theme_manager_updates_and_avoid_disk_swatch_rescan(
    cx: &mut TestAppContext,
) {
    init_globals(cx, "zh-CN");
    let dir = tempdir().expect("tempdir");
    let themes_dir = dir.path().join("themes");
    std::fs::create_dir_all(&themes_dir).expect("create themes_dir");

    let initial_prefs = AppPreferences::default();
    // 先将 ThemeManager 与初始偏好同步一次，确保基线一致
    cx.update(|cx| {
        gmark_plugin_settings::SettingsHostHooks::default()
            .apply_preferences
            .as_ref()(&initial_prefs, cx);
    });

    let theme_observer_hits = Arc::new(AtomicUsize::new(0));
    let observer_hits_clone = Arc::clone(&theme_observer_hits);
    let _observer = cx.update(|cx| {
        cx.observe_global::<ThemeManager>(move |_cx| {
            observer_hits_clone.fetch_add(1, Ordering::SeqCst);
        })
    });

    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        themes_dir: Some(themes_dir.clone()),
        ..SettingsHostHooks::default()
    };
    let handle = cx.add_window(|window, cx| SettingsView::new(initial_prefs, hooks, window, cx));
    cx.run_until_parked();

    handle
        .update(cx, |view, _window, cx| {
            let initial_gen = cx.global::<ThemeManager>().reload_generation();

            // 1. 连续修改字体族、拼写检查、隐藏文件等非主题偏好：不触发 ThemeManager 更新与重载
            for font in ["Inter", "JetBrains Mono", "PingFang SC", "Cascadia Code"] {
                let font_owned = font.to_owned();
                view.mutate_preferences(|p| p.editor_font_family = font_owned, cx);
            }
            view.mutate_preferences(|p| p.spell_check = !p.spell_check, cx);
            view.mutate_preferences(|p| p.show_hidden_files = !p.show_hidden_files, cx);

            assert_eq!(
                theme_observer_hits.load(Ordering::SeqCst),
                0,
                "non-theme preference edits must not fire ThemeManager global updates"
            );
            assert_eq!(
                cx.global::<ThemeManager>().reload_generation(),
                initial_gen,
                "non-theme preference edits must not bump ThemeManager reload_generation"
            );

            // 2. 断言纯函数 theme_manager_needs_update 对当前一致快照返回 false
            assert!(!theme_manager_needs_update(
                cx.global::<ThemeManager>(),
                view.preferences(),
                WindowAppearance::Light
            ));

            // 3. 修改字号确实需要更新 ThemeManager（active theme 变化会推进 reload_generation，但无本地磁盘扫盘）
            view.mutate_preferences(|p| p.editor_font_size = 19, cx);
            assert!(
                cx.global::<ThemeManager>().reload_generation() > initial_gen,
                "changing editor font size updates active ThemeManager snapshot"
            );
            assert_eq!(
                cx.global::<ThemeManager>().current().typography.text_size,
                19.0
            );
        })
        .expect("settings view should update");
    cx.run_until_parked();

    handle
        .update(cx, |_view, _window, cx| {
            assert!(
                !cx.global::<ThemeManager>().available_themes().is_empty(),
                "ThemeManager remains the single authoritative source of themes"
            );
        })
        .expect("verify authoritative theme manager");
}

#[gpui::test]
async fn about_section_renders_native_bitmap_logo_without_monochrome_svg_tint(
    cx: &mut TestAppContext,
) {
    init_globals(cx, "zh-CN");
    let about_src = include_str!("../../src/sections/about.rs");
    assert!(
        !about_src.contains("gmark-icon.svg"),
        "about section must not render multi-color app logo through monochrome svg()"
    );
    assert!(
        about_src.contains("gmark-icon-256.png") && about_src.contains("img("),
        "about section must render crisp high-DPI PNG app logo via gpui::img"
    );

    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        ..SettingsHostHooks::default()
    };
    let handle =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(960.0), px(680.0)));
    handle
        .update(&mut visual, |view, _window, cx| {
            view.select_section(SettingsSection::About, cx);
        })
        .expect("select about section");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    let logo_bounds = visual
        .debug_bounds("settings-about-app-logo")
        .expect("about section bitmap logo container should render");
    assert_eq!(logo_bounds.size.width, px(36.0));
    assert_eq!(logo_bounds.size.height, px(36.0));
}

#[gpui::test]
async fn builtin_plugins_are_localized_in_chinese_search_and_render(cx: &mut TestAppContext) {
    init_globals(cx, "zh-CN");
    let mut plugins =
        SettingsPluginMetadata::from_registry(&DocumentPluginRegistry::builtin_default());
    plugins.push(SettingsPluginMetadata {
        id: SharedString::from("gmark.settings"),
        display_name: SharedString::from("Settings Center"),
        version: SharedString::from("1.0.0"),
        description: SharedString::from("Built-in singleton workbench settings tab."),
        formats: vec![SharedString::from("Settings")],
    });
    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        plugins,
        ..SettingsHostHooks::default()
    };
    let handle =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    cx.run_until_parked();

    handle
        .update(cx, |view, _window, cx| {
            for kw in [
                "结构化数据",
                "媒体与矢量图",
                "纯文本与大文件源码",
                "设置中心",
            ] {
                view.set_search_query(kw, cx);
                let hits = view.matching_sections(cx);
                assert!(
                    hits.get(&SettingsSection::Plugins).copied().unwrap_or(0) > 0,
                    "searching Chinese plugin name '{kw}' must hit Plugins section"
                );
            }
        })
        .expect("settings view should update");
}

#[gpui::test]
async fn settings_handle_focus_handle_is_reentrant_during_toggle_plugin_callback(
    cx: &mut TestAppContext,
) {
    use gmark_plugin_sdk::PaneItemHandle as _;
    use gmark_plugin_settings::SettingsPaneItemHandle;

    init_globals(cx, "zh-CN");
    let handle_slot: Arc<Mutex<Option<SettingsPaneItemHandle>>> = Arc::new(Mutex::new(None));
    let observed_callback = Arc::new(AtomicUsize::new(0));
    let slot_for_hook = Arc::clone(&handle_slot);
    let observed_for_hook = Arc::clone(&observed_callback);
    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        apply_preferences: Arc::new(move |_prefs, cx| {
            // 复现真实崩溃场景：SettingsView 正处于 update 写锁内，回调读取其 PaneItemHandle::focus_handle。
            let handle = slot_for_hook
                .lock()
                .expect("lock handle slot")
                .clone()
                .expect("settings handle populated");
            let _ = handle.focus_handle(cx);
            observed_for_hook.fetch_add(1, Ordering::SeqCst);
        }),
        ..SettingsHostHooks::default()
    };

    let window =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    let entity = window.entity(cx).expect("settings view entity");
    let pane_handle = cx.update(|cx| SettingsPaneItemHandle::new(entity.clone(), cx));
    *handle_slot.lock().expect("store handle") = Some(pane_handle);

    window
        .update(cx, |view, _window, cx| {
            view.toggle_plugin_enabled("gmark.pdf", false, cx);
        })
        .expect("toggle_plugin_enabled must not double-lease SettingsView");
    cx.run_until_parked();

    assert_eq!(observed_callback.load(Ordering::SeqCst), 1);
}

/// 验证默认自动换行双语文案对称存在，且搜索 `"自动分行"` / `"soft wrap"` 命中 `editor.soft_wrap` 并渲染开关。
#[gpui::test]
async fn soft_wrap_setting_has_bilingual_copy_and_matches_search_queries(cx: &mut TestAppContext) {
    use gmark_i18n::{BUILTIN_LANGUAGE_EN_US_ID, BUILTIN_LANGUAGE_ZH_CN_ID, I18nCatalog};

    let en = I18nCatalog::new_with_language_id(BUILTIN_LANGUAGE_EN_US_ID).strings_clone();
    let zh = I18nCatalog::new_with_language_id(BUILTIN_LANGUAGE_ZH_CN_ID).strings_clone();
    assert_eq!(
        en.get("settings_tab.label_soft_wrap"),
        Some("Default Soft Wrap")
    );
    assert_eq!(
        en.get("settings_tab.desc_soft_wrap"),
        Some(
            "Wrap long lines automatically in source and split editors by default. Individual tabs can still be toggled anytime."
        )
    );
    assert_eq!(zh.get("settings_tab.label_soft_wrap"), Some("默认自动换行"));
    assert_eq!(
        zh.get("settings_tab.desc_soft_wrap"),
        Some("在源码与分屏编辑器中默认自动折行显示超长行；单个标签页仍可随时独立切换。")
    );

    let source = include_str!("../../src/search_index.rs");
    assert!(
        source.contains(r#"item_id: "editor.soft_wrap""#)
            && source.contains(r#"label_key: "label_soft_wrap""#)
            && source.contains(r#"desc_key: "desc_soft_wrap""#),
        "search_index.rs must register editor.soft_wrap with label_soft_wrap/desc_soft_wrap"
    );

    init_globals(cx, "zh-CN");
    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        ..SettingsHostHooks::default()
    };
    let handle =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1100.0), px(900.0)));

    for query in ["自动分行", "soft wrap"] {
        handle
            .update(&mut visual, |view, _window, cx| {
                view.set_search_query(query, cx);
                let hits = view.matching_sections(cx);
                assert!(
                    hits.get(&SettingsSection::Editor).copied().unwrap_or(0) > 0,
                    "searching '{query}' must hit Editor section for editor.soft_wrap"
                );
                view.select_section(SettingsSection::Editor, cx);
            })
            .expect("apply soft wrap search query");
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            visual.debug_bounds("settings-soft-wrap").is_some(),
            "searching '{query}' must render settings-soft-wrap switch"
        );
    }

    let toggle = visual
        .debug_bounds("settings-soft-wrap")
        .expect("settings-soft-wrap switch bounds");
    visual.simulate_click(toggle.center(), gpui::Modifiers::none());
    handle
        .update(&mut visual, |view, _window, _cx| {
            assert!(view.preferences().soft_wrap);
        })
        .expect("soft_wrap toggle should update preferences");
}
