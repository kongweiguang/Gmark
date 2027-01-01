// @author kongweiguang

//! Regression tests for export preferences, Typst default view mode, and Typst plugin localization.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use gmark_config::{
    AppPreferences, ExportEnginePreference, ExportPreferences, ThemeAppearance, ThemePalette,
    TypstCompileMode, TypstPaperSize, TypstPreferences, TypstPreviewAppearance,
    TypstPreviewFitPreference, TypstSandboxMode,
};
use gmark_i18n::{BUILTIN_LANGUAGE_EN_US_ID, BUILTIN_LANGUAGE_ZH_CN_ID, I18nCatalog};
use gmark_plugin_settings::{
    SettingsHostHooks, SettingsNavGroup, SettingsPluginMetadata, SettingsSection, SettingsView,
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
                .push(prefs.export.clone());
        }),
        persist_preferences: Arc::new(move |prefs| {
            persisted_clone
                .lock()
                .expect("lock persisted")
                .push(prefs.export.clone());
            Ok(())
        }),
        ..SettingsHostHooks::default()
    };

    let initial_prefs = AppPreferences {
        default_language_id: "zh-CN".to_owned(),
        ..AppPreferences::default()
    };
    let handle = cx.add_window(|window, cx| SettingsView::new(initial_prefs, hooks, window, cx));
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

    // The search keyword hits MarkdownMedia and the corresponding control actually renders.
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

    // Editing export preferences syncs immediately and coalesces into the debounced persist.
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
            template_id: None,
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
            template_id: None,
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

    let initial_prefs = AppPreferences {
        default_language_id: "zh-CN".to_owned(),
        ..AppPreferences::default()
    };
    let handle = cx.add_window(|window, cx| SettingsView::new(initial_prefs, hooks, window, cx));
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1100.0), px(900.0)));

    // 1. The Typst default mode dropdown in FilesAndModes contains only split / source / preview, never live.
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

    // Verify set_format_default_mode supports "typst" / "typ" and safely falls back to "split" for "live".
    handle
        .update(&mut visual, |view, _, cx| {
            view.set_format_default_mode("typst", "preview", cx);
            assert_eq!(view.preferences().default_view_modes.typst, "preview");
            view.set_format_default_mode("typ", "live", cx);
            assert_eq!(view.preferences().default_view_modes.typst, "split");
        })
        .expect("verify set_format_default_mode for typst");

    // 2. Searching Typst hits FilesAndModes, Plugins, and MarkdownMedia (export engine) simultaneously.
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

            // Verify the localized Chinese plugin display name can be hit by search.
            view.set_search_query("Typst 排版", cx);
            let zh_hits = view.matching_sections(cx);
            assert!(zh_hits.get(&SettingsSection::Plugins).copied().unwrap_or(0) > 0);

            view.clear_search(cx);
            view.select_section(SettingsSection::Plugins, cx);
        })
        .expect("search typst across sections");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    // 3. After switching to English, the plugins section still renders and English description search hits.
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

/// Pack download authorization must apply instantly via the settings row and be findable through search, avoiding the impression that the setting was not saved.
#[gpui::test]
async fn typst_section_renders_searches_syncs_default_mode_and_persists(cx: &mut TestAppContext) {
    init_globals(cx, "zh-CN");
    assert_eq!(
        SettingsSection::Typst.nav_group(),
        SettingsNavGroup::DocumentsAndFormats
    );
    assert_eq!(SettingsSection::Typst.icon_path(), "icon/ui/type.svg");

    let applied = Arc::new(Mutex::new(Vec::<(TypstPreferences, String)>::new()));
    let persisted = Arc::new(Mutex::new(Vec::<(TypstPreferences, String)>::new()));
    let applied_clone = Arc::clone(&applied);
    let persisted_clone = Arc::clone(&persisted);

    let hooks = SettingsHostHooks {
        autosave_debounce: Duration::from_millis(20),
        apply_preferences: Arc::new(move |prefs, _cx| {
            applied_clone
                .lock()
                .expect("lock applied")
                .push((prefs.typst, prefs.default_view_modes.typst.clone()));
        }),
        persist_preferences: Arc::new(move |prefs| {
            persisted_clone
                .lock()
                .expect("lock persisted")
                .push((prefs.typst, prefs.default_view_modes.typst.clone()));
            Ok(())
        }),
        ..SettingsHostHooks::default()
    };

    let initial_prefs = AppPreferences {
        default_language_id: "zh-CN".to_owned(),
        ..AppPreferences::default()
    };
    let handle = cx.add_window(|window, cx| SettingsView::new(initial_prefs, hooks, window, cx));
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1100.0), px(1000.0)));

    // 1. Switching to the dedicated Typst settings section: the default open mode is consolidated in "Files & Open Modes",
    //    and the Typst section renders only its 5 dedicated rows (paper/preview zoom/paper appearance/compile frequency/sandbox), never duplicating the open mode.
    handle
        .update(&mut visual, |view, _, cx| {
            view.select_section(SettingsSection::Typst, cx);
        })
        .expect("select Typst section");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    assert!(
        visual
            .debug_bounds("settings-row-typst-default-mode")
            .is_none(),
        "Typst section must not duplicate Default Open Mode from Files & Opening Modes"
    );

    for selector in [
        "settings-nav-typst",
        "settings-row-typst-paper-size",
        "settings-typst-paper-size-a4",
        "settings-typst-paper-size-letter",
        "settings-typst-paper-size-a5",
        "settings-row-typst-preview-fit",
        "settings-typst-preview-fit-fit-width",
        "settings-typst-preview-fit-fit-page",
        "settings-typst-preview-fit-actual-size",
        "settings-row-typst-preview-appearance",
        "settings-typst-preview-appearance-follow-theme",
        "settings-typst-preview-appearance-original-paper",
        "settings-row-typst-compile-mode",
        "settings-typst-compile-mode-realtime",
        "settings-typst-compile-mode-balanced",
        "settings-typst-compile-mode-on-save",
        "settings-row-typst-sandbox-mode",
        "settings-typst-sandbox-mode-workspace",
        "settings-typst-sandbox-mode-current-file-only",
        "settings-typst-package-downloads",
    ] {
        assert!(
            visual.debug_bounds(selector).is_some(),
            "Typst control '{selector}' must render in Typst section"
        );
    }

    // Regression: searching the two Chinese aliases and "default open mode" hits only FilesAndModes and actually renders the Typst open-mode row,
    // never duplicating hits in the Typst section, and never showing a hit group with blank content.
    for query in ["默认打开方式", "默认打开模式", "default open mode"] {
        handle
            .update(&mut visual, |view, _, cx| {
                view.set_search_query(query, cx);
                let hits = view.matching_sections(cx);
                assert!(
                    hits.get(&SettingsSection::FilesAndModes)
                        .copied()
                        .unwrap_or(0)
                        > 0,
                    "searching '{query}' must hit FilesAndModes"
                );
                assert_eq!(
                    hits.get(&SettingsSection::Typst).copied().unwrap_or(0),
                    0,
                    "searching '{query}' must not duplicate-hit Typst section"
                );
                view.select_section(SettingsSection::FilesAndModes, cx);
            })
            .expect("verify single-entry opening mode search");
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            visual
                .debug_bounds("settings-row-default-mode-typst")
                .is_some(),
            "searching '{query}' must render settings-row-default-mode-typst in FilesAndModes"
        );
    }
    handle
        .update(&mut visual, |view, _, cx| {
            view.clear_search(cx);
            view.select_section(SettingsSection::Typst, cx);
        })
        .expect("restore Typst section after single-entry search check");

    // 2. Verify Chinese and English keyword searches hit the Typst section and render the corresponding rows.
    for (query, expected_selector) in [
        ("纸张", "settings-row-typst-paper-size"),
        ("A5", "settings-typst-paper-size-a5"),
        ("适应整页", "settings-row-typst-preview-fit"),
        ("护眼", "settings-row-typst-preview-appearance"),
        (
            "follow theme",
            "settings-typst-preview-appearance-follow-theme",
        ),
        ("120ms", "settings-row-typst-compile-mode"),
        ("沙箱", "settings-row-typst-sandbox-mode"),
        ("sandbox", "settings-typst-sandbox-mode-workspace"),
        ("下载缺失的包", "settings-typst-package-downloads"),
        ("download packages", "settings-typst-package-downloads"),
        (
            "allow_package_downloads",
            "settings-typst-package-downloads",
        ),
    ] {
        handle
            .update(&mut visual, |view, _, cx| {
                view.set_search_query(query, cx);
                let hits = view.matching_sections(cx);
                assert!(
                    hits.get(&SettingsSection::Typst).copied().unwrap_or(0) > 0,
                    "searching '{query}' must hit Typst section"
                );
                view.select_section(SettingsSection::Typst, cx);
            })
            .expect("apply typst search query");
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            visual.debug_bounds(expected_selector).is_some(),
            "searching '{query}' must render '{expected_selector}'"
        );
    }

    let toggle = visual
        .debug_bounds("settings-typst-package-downloads")
        .expect("package toggle");
    visual.simulate_click(toggle.center(), gpui::Modifiers::none());
    handle
        .update(&mut visual, |view, _, _| {
            assert!(view.preferences().typst.allow_package_downloads)
        })
        .expect("package toggle applied");

    // 3. Verify editing the default open mode and TypstPreferences applies instantly, stays in sync with FilesAndModes, and persists debounced.
    handle
        .update(&mut visual, |view, _, cx| {
            view.clear_search(cx);
            view.set_format_default_mode("typst", "source", cx);
            assert_eq!(view.preferences().default_view_modes.typst, "source");
            view.mutate_preferences(
                |prefs| {
                    prefs.typst.paper_size = TypstPaperSize::Letter;
                    prefs.typst.preview_fit_mode = TypstPreviewFitPreference::FitPage;
                    prefs.typst.compile_mode = TypstCompileMode::OnSave;
                    prefs.typst.sandbox_mode = TypstSandboxMode::CurrentFileOnly;
                    prefs.typst.preview_appearance = TypstPreviewAppearance::OriginalPaper;
                },
                cx,
            );
        })
        .expect("mutate typst preferences");

    let expected_typst = TypstPreferences {
        paper_size: TypstPaperSize::Letter,
        preview_fit_mode: TypstPreviewFitPreference::FitPage,
        compile_mode: TypstCompileMode::OnSave,
        sandbox_mode: TypstSandboxMode::CurrentFileOnly,
        preview_appearance: TypstPreviewAppearance::OriginalPaper,
        allow_package_downloads: true,
    };
    assert_eq!(applied.lock().expect("lock applied").len(), 3);
    assert_eq!(
        applied.lock().expect("lock applied").last(),
        Some(&(expected_typst, "source".to_owned()))
    );

    visual
        .background_executor
        .advance_clock(Duration::from_millis(40));
    visual.run_until_parked();

    assert_eq!(
        *persisted.lock().expect("lock persisted"),
        vec![(expected_typst, "source".to_owned())]
    );

    // 4. Verify Wave 2 typst_export i18n strings exist symmetrically in Chinese and English.
    let en = I18nCatalog::new_with_language_id(BUILTIN_LANGUAGE_EN_US_ID).strings_clone();
    let zh = I18nCatalog::new_with_language_id(BUILTIN_LANGUAGE_ZH_CN_ID).strings_clone();
    assert_eq!(
        en.get("typst_export.menu_export_markdown"),
        Some("Export Markdown (.md)")
    );
    assert_eq!(
        zh.get("typst_export.menu_export_markdown"),
        Some("导出 Markdown (.md)")
    );
    assert_eq!(
        en.get("typst_export.action_recompile_typst"),
        Some("Recompile Typst")
    );
    assert_eq!(
        zh.get("typst_export.action_recompile_typst"),
        Some("重新编译 Typst")
    );
    assert_eq!(
        en.get("settings_tab.label_typst_preview_appearance"),
        Some("Preview Paper Appearance")
    );
    assert_eq!(
        zh.get("settings_tab.label_typst_preview_appearance"),
        Some("预览纸面外观")
    );
    assert_eq!(
        en.get("typst_export.action_jump_to_preview"),
        Some("Jump to Typst Preview")
    );
    assert_eq!(
        zh.get("typst_export.action_jump_to_preview"),
        Some("定位到 Typst 预览位置")
    );

    // 5. Regression: after search "typst" hits the "General" section, switching to it must render the default new-file-format row, never blank.
    handle
        .update(&mut visual, |view, _, cx| {
            view.set_search_query("typst", cx);
            let hits = view.matching_sections(cx);
            assert!(
                hits.get(&SettingsSection::General).copied().unwrap_or(0) > 0,
                "searching 'typst' must hit General section"
            );
            view.select_section(SettingsSection::General, cx);
        })
        .expect("select General section under typst search");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        visual
            .debug_bounds("settings-row-default-new-file-format")
            .is_some(),
        "General section must render default_new_file_format row when filtered by 'typst'"
    );
}
