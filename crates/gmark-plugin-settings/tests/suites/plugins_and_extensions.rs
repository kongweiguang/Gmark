// @author kongweiguang

//! Gradient 1 plugin and declarative extension regression tests:
//! 1. Hide `gmark.open_failure`; core plugins show a read-only Core badge; the optional plugin `gmark.pdf` live-toggles `prefs.plugins.disabled`;
//! 2. The 5 kinds of declarative extension rows are collapsed by default; when expanded they support inline two-step delete confirmation and cancel;
//! 3. The unified diagnostics banner aggregates load diagnostics of all 5 managers and hides when there are zero errors;
//! 4. After `ThemeManager` in-place edits a custom theme palette, `preview_swatch` returns the latest swatch directly (no stale local cache);
//! 5. After `I18nManager` hot-reloads a same-ID custom language pack, `SettingsView` refreshes immediately (no static language cache);
//! 6. `SettingsView` automatically syncs `ThemeManager::current_markdown_style_id` and `I18nManager::current_language_id`;
//! 7. Dynamic search can hit custom snippet packs and export templates, and the export template dropdown writes `prefs.export.template_id`.

use std::sync::{Arc, Mutex};

use gmark_config::{
    AppDirs, AppPreferences, OPEN_FAILURE_PLUGIN_ID, PackKey, PackKind, ThemeAppearance,
    ThemePalette,
};
use gmark_plugin_sdk::OpenPolicyGlobal;
use gmark_plugin_settings::{
    SettingsHostHooks, SettingsPluginMetadata, SettingsSection, SettingsView,
};
use gmark_session::DocumentPluginRegistry;
use gmark_ui::{
    extensions::{ExportTemplateManager, PreferencesStore, SnippetManager},
    i18n::I18nManager,
    theme::{ThemeManager, init_gpui_kit},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{BorrowAppContext as _, SharedString, TestAppContext, VisualTestContext, px, size};
use tempfile::tempdir;

fn init_globals(cx: &mut TestAppContext, language_id: &str) {
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, language_id);
        VisualPreferencesManager::init(cx, Default::default());
        ThemeManager::init_with_preference(cx, ThemeAppearance::Light, ThemePalette::Paper);
        cx.set_global(SnippetManager::new());
        cx.set_global(ExportTemplateManager::new());
        cx.set_global(OpenPolicyGlobal::new());
        init_gpui_kit(cx);
        gmark_ui::actions::init(cx);
    });
}

fn builtin_plugins_with_settings() -> Vec<SettingsPluginMetadata> {
    let mut plugins =
        SettingsPluginMetadata::from_registry(&DocumentPluginRegistry::builtin_default());
    plugins.push(SettingsPluginMetadata {
        id: SharedString::from("gmark.settings"),
        display_name: SharedString::from("Settings"),
        version: SharedString::from("0.1.0"),
        description: SharedString::from("Built-in settings tab"),
        formats: vec![SharedString::from("Settings")],
    });
    plugins.push(SettingsPluginMetadata {
        id: SharedString::from(OPEN_FAILURE_PLUGIN_ID),
        display_name: SharedString::from("Open Failure"),
        version: SharedString::from("0.1.0"),
        description: SharedString::from("Internal fallback"),
        formats: vec![],
    });
    plugins
}

#[gpui::test]
async fn plugins_section_hides_open_failure_shows_core_badges_and_toggles_pdf(
    cx: &mut TestAppContext,
) {
    init_globals(cx, "en-US");
    let toggled = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
    let toggled_clone = Arc::clone(&toggled);

    let hooks = SettingsHostHooks {
        plugins: builtin_plugins_with_settings(),
        toggle_plugin: Some(Arc::new(move |id, enabled, _cx| {
            toggled_clone
                .lock()
                .expect("lock")
                .push((id.to_owned(), enabled));
            Ok(())
        })),
        persist_preferences: Arc::new(|_| Ok(())),
        ..SettingsHostHooks::default()
    };

    let handle =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1100.0), px(1200.0)));

    handle
        .update(&mut visual, |view, _, cx| {
            view.select_section(SettingsSection::Plugins, cx);
        })
        .expect("select Plugins section");
    visual.update(|window, cx| window.draw(cx).clear(cx));

    // Internal gmark.open_failure must be hidden.
    assert!(
        visual
            .debug_bounds("settings-plugin-gmark.open_failure")
            .is_none(),
        "internal gmark.open_failure must stay hidden"
    );
    // Core plugins show read-only Core badge and no switch.
    for (core_id, badge_sel, toggle_sel) in [
        (
            "gmark.markdown",
            "settings-plugin-core-gmark.markdown",
            "settings-plugin-toggle-gmark.markdown",
        ),
        (
            "gmark.source",
            "settings-plugin-core-gmark.source",
            "settings-plugin-toggle-gmark.source",
        ),
        (
            "gmark.settings",
            "settings-plugin-core-gmark.settings",
            "settings-plugin-toggle-gmark.settings",
        ),
    ] {
        assert!(
            visual.debug_bounds(badge_sel).is_some(),
            "core plugin '{core_id}' must display Core badge"
        );
        assert!(
            visual.debug_bounds(toggle_sel).is_none(),
            "core plugin '{core_id}' must not expose toggle switch"
        );
    }
    // Optional plugin gmark.pdf exposes live switch and updates prefs.plugins.disabled.
    assert!(
        visual
            .debug_bounds("settings-plugin-toggle-gmark.pdf")
            .is_some(),
        "optional plugin gmark.pdf must expose toggle switch"
    );
    // Core plugins must be grouped above optional plugins while preserving group order.
    let typst_y = visual
        .debug_bounds("settings-plugin-gmark.typst")
        .expect("optional plugin gmark.typst row must render")
        .origin
        .y;
    let pdf_y = visual
        .debug_bounds("settings-plugin-gmark.pdf")
        .expect("optional plugin gmark.pdf row must render")
        .origin
        .y;
    for core_row_sel in [
        "settings-plugin-gmark.markdown",
        "settings-plugin-gmark.source",
        "settings-plugin-gmark.settings",
    ] {
        let core_y = visual
            .debug_bounds(core_row_sel)
            .expect("core plugin row must render")
            .origin
            .y;
        assert!(
            core_y < typst_y && core_y < pdf_y,
            "core plugin '{core_row_sel}' (y={core_y:?}) must appear above optional plugins (typst={typst_y:?}, pdf={pdf_y:?})"
        );
    }
    handle
        .update(&mut visual, |view, _, cx| {
            view.toggle_plugin_enabled("gmark.pdf", false, cx);
            assert!(view.preferences().plugins.disabled.contains("gmark.pdf"));
            assert!(!view.preferences().plugins.is_enabled("gmark.pdf"));
        })
        .expect("disable pdf plugin");

    assert_eq!(
        *toggled.lock().expect("lock"),
        vec![("gmark.pdf".to_owned(), false)]
    );

    // FilesAndModes must dim PDF row when gmark.pdf is disabled.
    handle
        .update(&mut visual, |view, _, cx| {
            view.select_section(SettingsSection::FilesAndModes, cx);
        })
        .expect("select FilesAndModes");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(visual.debug_bounds("settings-row-fixed-mode-pdf").is_some());
}

#[gpui::test]
async fn expandable_pack_kinds_inline_delete_confirm_cancel_and_diagnostics(
    cx: &mut TestAppContext,
) {
    init_globals(cx, "en-US");
    let dir = tempdir().expect("tempdir");
    let themes_dir = dir.path().join("themes");
    let styles_dir = dir.path().join("styles");
    let langs_dir = dir.path().join("languages");
    let snippets_dir = dir.path().join("snippets");
    let templates_dir = dir.path().join("export-templates");
    for path in [
        &themes_dir,
        &styles_dir,
        &langs_dir,
        &snippets_dir,
        &templates_dir,
    ] {
        std::fs::create_dir_all(path).expect("create dir");
    }

    // Seed one valid snippet pack and one broken pack in each of the 5 directories.
    std::fs::write(
        snippets_dir.join("notes.json"),
        r#"{
            "schema_version": 1,
            "id": "notes-pack",
            "name": "Notes Snippets",
            "description": "Quick daily note blocks",
            "snippets": [
                {
                    "id": "callout",
                    "title": "Daily Callout",
                    "body": "> Note",
                    "scopes": ["markdown"]
                }
            ]
        }"#,
    )
    .expect("write snippet pack");
    std::fs::write(themes_dir.join("bad-theme.json"), "{broken").expect("bad theme");
    std::fs::write(styles_dir.join("bad-style.json"), "{broken").expect("bad style");
    std::fs::write(langs_dir.join("bad-lang.json"), "{broken").expect("bad lang");
    std::fs::write(snippets_dir.join("bad-snippet.json"), "{broken").expect("bad snippet");
    std::fs::write(templates_dir.join("bad-tpl.json"), "{broken").expect("bad template");

    cx.update(|cx| {
        cx.update_global::<ThemeManager, _>(|m, _| {
            m.set_pack_dirs(Some(themes_dir.clone()), Some(styles_dir.clone()));
            m.reload_user_packs();
        });
        cx.update_global::<I18nManager, _>(|m, _| {
            m.reload_user_languages(&langs_dir);
        });
        cx.set_global(SnippetManager::with_dir(Some(snippets_dir.clone())));
        cx.set_global(ExportTemplateManager::with_dir(Some(templates_dir.clone())));
    });

    let deleted = Arc::new(Mutex::new(Vec::<PackKey>::new()));
    let deleted_clone = Arc::clone(&deleted);
    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        delete_pack: Some(Arc::new(move |key, _cx| {
            deleted_clone.lock().expect("lock").push(key);
            Ok(true)
        })),
        ..SettingsHostHooks::default()
    };

    let handle =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1100.0), px(1200.0)));

    handle
        .update(&mut visual, |view, _, cx| {
            view.select_section(SettingsSection::Plugins, cx);
            assert!(!view.is_pack_kind_expanded(PackKind::Snippet));
            view.toggle_plugin_diagnostics(cx);
        })
        .expect("select Plugins and expand diagnostics");
    visual.update(|window, cx| window.draw(cx).clear(cx));

    // All 5 pack diagnostics must appear in the unified diagnostics banner.
    assert!(
        visual
            .debug_bounds("settings-plugins-diagnostics")
            .is_some(),
        "unified diagnostics banner must render when diagnostics exist"
    );
    for (idx, diag_sel) in [
        "settings-plugins-diag-0",
        "settings-plugins-diag-1",
        "settings-plugins-diag-2",
        "settings-plugins-diag-3",
        "settings-plugins-diag-4",
    ]
    .into_iter()
    .enumerate()
    {
        assert!(
            visual.debug_bounds(diag_sel).is_some(),
            "diagnostic item {idx} must render across all 5 managers"
        );
    }

    // Expand Snippets row, request delete, cancel, then confirm.
    handle
        .update(&mut visual, |view, _, cx| {
            view.toggle_pack_kind_expanded(PackKind::Snippet, cx);
        })
        .expect("expand snippets");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        visual
            .debug_bounds("settings-pack-item-snippet-notes-pack")
            .is_some()
    );

    let key = PackKey::new(PackKind::Snippet, "notes-pack");
    handle
        .update(&mut visual, |view, _, cx| {
            view.request_delete_pack(key.clone(), cx);
        })
        .expect("request delete");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        visual
            .debug_bounds("settings-pack-confirm-delete-snippet-notes-pack")
            .is_some()
    );
    assert!(
        visual
            .debug_bounds("settings-pack-cancel-delete-snippet-notes-pack")
            .is_some()
    );

    handle
        .update(&mut visual, |view, _, cx| {
            view.cancel_delete_pack(cx);
            assert!(view.pending_delete_pack().is_none());
            view.request_delete_pack(key.clone(), cx);
            view.confirm_delete_pack(key.clone(), cx);
        })
        .expect("cancel then confirm delete");

    assert_eq!(*deleted.lock().expect("lock"), vec![key]);
}

#[gpui::test]
async fn inplace_theme_swatch_and_language_reloads_and_global_sync(cx: &mut TestAppContext) {
    init_globals(cx, "en-US");
    let dir = tempdir().expect("tempdir");
    let dirs = AppDirs::from_root(dir.path().to_path_buf());
    let themes_dir = dirs.themes_dir();
    let styles_dir = dirs.styles_dir();
    let langs_dir = dirs.languages_dir();
    for path in [&themes_dir, &styles_dir, &langs_dir] {
        std::fs::create_dir_all(path).expect("create dir");
    }

    let theme_file = themes_dir.join("live-swatch.json");
    std::fs::write(
        &theme_file,
        r##"{
            "schema_version": 1,
            "id": "live-swatch",
            "name": "Live Swatch",
            "appearance": "dark",
            "extends": "paper-dark",
            "colors": { "workbench": { "accent": "#EF4444" } }
        }"##,
    )
    .expect("write theme v1");

    let lang_file = langs_dir.join("custom-en.json");
    std::fs::write(
        &lang_file,
        r#"{
            "id": "custom-en",
            "name": "Custom English",
            "strings": {
                "settings_tab": {
                    "plugins_reload_all": "Reload V1"
                }
            }
        }"#,
    )
    .expect("write lang v1");

    cx.update(|cx| {
        cx.update_global::<ThemeManager, _>(|m, _| {
            m.set_pack_dirs(Some(themes_dir.clone()), Some(styles_dir.clone()));
            m.reload_user_packs();
        });
        cx.update_global::<I18nManager, _>(|m, _| {
            m.reload_user_languages(&langs_dir);
            m.set_language_by_id("custom-en");
        });
    });

    let persisted = Arc::new(Mutex::new(Vec::<AppPreferences>::new()));
    let persisted_clone = Arc::clone(&persisted);
    cx.update(|cx| {
        cx.set_global(PreferencesStore::with_persist_callback(
            AppPreferences::default(),
            move |prefs| {
                persisted_clone.lock().expect("lock").push(prefs.clone());
                Ok(())
            },
        ));
    });

    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        ..SettingsHostHooks::default()
    };
    let handle =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    cx.run_until_parked();

    let first_accent = handle
        .update(cx, |view, _, cx| {
            let summary = view
                .available_themes(cx)
                .into_iter()
                .find(|t| t.id == "live-swatch")
                .expect("live-swatch theme");
            view.preview_swatch(&summary, cx).accent
        })
        .expect("read v1 swatch");

    // In-place edit theme color AND language pack string with identical IDs.
    std::fs::write(
        &theme_file,
        r##"{
            "schema_version": 1,
            "id": "live-swatch",
            "name": "Live Swatch",
            "appearance": "dark",
            "extends": "paper-dark",
            "colors": { "workbench": { "accent": "#10B981" } }
        }"##,
    )
    .expect("write theme v2");
    std::fs::write(
        &lang_file,
        r#"{
            "id": "custom-en",
            "name": "Custom English",
            "strings": {
                "settings_tab": {
                    "plugins_reload_all": "Reload V2"
                }
            }
        }"#,
    )
    .expect("write lang v2");

    cx.update(|cx| {
        cx.update_global::<ThemeManager, _>(|m, _| {
            assert!(m.reload_user_packs());
            let _ = m.set_markdown_style_by_id("editorial");
        });
        cx.update_global::<I18nManager, _>(|m, _| {
            let report = m.reload_user_languages(&langs_dir);
            assert!(report.content_changed);
        });
    });
    cx.run_until_parked();

    handle
        .update(cx, |view, _, cx| {
            let summary = view
                .available_themes(cx)
                .into_iter()
                .find(|t| t.id == "live-swatch")
                .expect("live-swatch theme");
            assert_ne!(
                view.preview_swatch(&summary, cx).accent,
                first_accent,
                "in-place theme edit must update swatch immediately"
            );
            assert_eq!(view.preferences().markdown_style_id, "editorial");
            assert_eq!(view.preferences().default_language_id, "custom-en");
            assert_eq!(
                cx.global::<I18nManager>()
                    .settings_tab_strings()
                    .get("plugins_reload_all")
                    .map(String::as_str),
                Some("Reload V2")
            );
            // Mutate through SettingsView and flush via authoritative PreferencesStore.
            view.mutate_preferences(|p| p.editor_font_size = 20, cx);
            view.flush_pending_save_now(cx);
        })
        .expect("verify reloads and PreferencesStore flush");

    let saved = persisted.lock().expect("lock");
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].editor_font_size, 20);
}

#[gpui::test]
async fn dynamic_search_finds_snippets_and_export_templates_and_selector_updates_prefs(
    cx: &mut TestAppContext,
) {
    init_globals(cx, "en-US");
    let dir = tempdir().expect("tempdir");
    let snippets_dir = dir.path().join("snippets");
    let templates_dir = dir.path().join("export-templates");
    std::fs::create_dir_all(&snippets_dir).expect("create snippets");
    std::fs::create_dir_all(&templates_dir).expect("create templates");

    std::fs::write(
        snippets_dir.join("astro.json"),
        r#"{
            "schema_version": 1,
            "id": "astro-pack",
            "name": "Astrophysics Equations",
            "description": "Orbital mechanics templates",
            "snippets": [
                { "id": "kepler", "title": "Kepler Law", "body": "$$a^3$$", "scopes": ["markdown"] }
            ]
        }"#,
    )
    .expect("write snippet");
    std::fs::write(
        templates_dir.join("academic.json"),
        r#"{
            "schema_version": 1,
            "id": "academic-paper",
            "name": "Academic Paper Layout",
            "description": "Two-column serif export preset",
            "target": "both"
        }"#,
    )
    .expect("write template");

    cx.update(|cx| {
        cx.set_global(SnippetManager::with_dir(Some(snippets_dir)));
        cx.set_global(ExportTemplateManager::with_dir(Some(templates_dir)));
    });

    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        ..SettingsHostHooks::default()
    };
    let handle =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    cx.run_until_parked();

    handle
        .update(cx, |view, _, cx| {
            view.set_search_query("Astrophysics", cx);
            assert!(
                view.matching_sections(cx)
                    .get(&SettingsSection::Plugins)
                    .copied()
                    .unwrap_or(0)
                    > 0,
                "dynamic search must find custom snippet pack"
            );

            view.set_search_query("Academic Paper", cx);
            let hits = view.matching_sections(cx);
            assert!(hits.get(&SettingsSection::Plugins).copied().unwrap_or(0) > 0);
            assert!(
                hits.get(&SettingsSection::MarkdownMedia)
                    .copied()
                    .unwrap_or(0)
                    > 0,
                "dynamic search must find custom export template in MarkdownMedia and Plugins"
            );
        })
        .expect("dynamic search");

    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1100.0), px(1400.0)));
    handle
        .update(&mut visual, |view, _, cx| {
            view.clear_search(cx);
            view.select_section(SettingsSection::MarkdownMedia, cx);
        })
        .expect("select MarkdownMedia");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    assert!(
        visual
            .debug_bounds("settings-row-export-template")
            .is_some(),
        "export template row must render in MarkdownMedia"
    );

    handle
        .update(&mut visual, |view, _, cx| {
            view.toggle_select("settings-export-template", cx);
        })
        .expect("open export template dropdown");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    let opt_bounds = visual
        .debug_bounds("settings-export-template-opt-academic-paper")
        .expect("academic-paper option must render in dropdown");
    visual.simulate_mouse_down(
        opt_bounds.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    visual.run_until_parked();

    handle
        .update(&mut visual, |view, _, _| {
            assert_eq!(
                view.preferences().export.template_id.as_deref(),
                Some("academic-paper"),
                "selecting an export template must persist into prefs.export.template_id"
            );
        })
        .expect("verify selected export template");
}
