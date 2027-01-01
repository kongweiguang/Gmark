// @author kongweiguang

//! Phase E rework targeted regression tests:
//! 1. Directly closing the window hosting `SettingsView` (the `Drop` path) flushes without data loss inside the debounce wait window;
//! 2. After importing a theme/style via `SettingsView`, further edits of other settings do not silently roll back, and polarity stays in sync;
//! 3. After an external `ThemeManager::reload_user_packs()` hot reload, `SettingsView` swatch caches refresh automatically and reflect style fallback.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use gmark_config::{AppPreferences, ThemeAppearance, ThemePalette};
use gmark_plugin_settings::{SettingsHostHooks, SettingsSection, SettingsView};
use gmark_ui::{
    i18n::I18nManager,
    theme::{Theme, ThemeManager, init_gpui_kit},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{BorrowAppContext as _, TestAppContext, VisualTestContext, px, size};
use tempfile::tempdir;

fn init_globals(cx: &mut TestAppContext) {
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "en-US");
        VisualPreferencesManager::init(cx, Default::default());
        ThemeManager::init_with_preference(cx, ThemeAppearance::Light, ThemePalette::Paper);
        init_gpui_kit(cx);
        gmark_ui::actions::init(cx);
    });
}

#[gpui::test]
async fn dropping_settings_window_within_debounce_window_flushes_on_drop(cx: &mut TestAppContext) {
    init_globals(cx);
    let persisted = Arc::new(Mutex::new(Vec::<AppPreferences>::new()));
    let persisted_clone = Arc::clone(&persisted);

    let hooks = SettingsHostHooks {
        autosave_debounce: Duration::from_millis(250),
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
        .update(cx, |view, window, cx| {
            view.mutate_preferences(|p| p.editor_font_size = 24, cx);
            assert_eq!(view.saved_generation(), 0);
            // Closing the window directly triggers SettingsView::drop, bypassing Workbench::detach_state
            window.remove_window();
        })
        .expect("window should update");
    cx.run_until_parked();

    let saved = persisted.lock().expect("lock");
    assert_eq!(saved.len(), 1, "Drop must flush latest snapshot once");
    assert_eq!(saved[0].editor_font_size, 24);
}

#[gpui::test]
async fn importing_packs_via_settings_view_does_not_roll_back_on_subsequent_edits(
    cx: &mut TestAppContext,
) {
    init_globals(cx);
    let dir = tempdir().expect("tempdir");
    let themes_dir = dir.path().join("themes");
    let styles_dir = dir.path().join("styles");
    let theme_src = dir.path().join("cobalt-dark.json");
    let style_src = dir.path().join("minimal-style.json");

    std::fs::write(
        &theme_src,
        r##"{
            "schema_version": 1,
            "id": "cobalt-dark",
            "name": "Cobalt Dark",
            "author": "kongweiguang",
            "appearance": "dark",
            "extends": "paper-dark",
            "colors": {
                "workbench": {
                    "accent": "#22C55E"
                }
            }
        }"##,
    )
    .expect("write theme");
    std::fs::write(
        &style_src,
        r#"{
            "schema_version": 1,
            "id": "minimal-style",
            "name": "Minimal Style",
            "author": "kongweiguang",
            "extends": "default",
            "layout": {
                "block_gap": 14.0
            }
        }"#,
    )
    .expect("write style");

    let persisted = Arc::new(Mutex::new(Vec::<AppPreferences>::new()));
    let persisted_clone = Arc::clone(&persisted);
    let hooks = SettingsHostHooks {
        autosave_debounce: Duration::from_millis(20),
        persist_preferences: Arc::new(move |prefs| {
            persisted_clone.lock().expect("lock").push(prefs);
            Ok(())
        }),
        themes_dir: Some(themes_dir.clone()),
        ..SettingsHostHooks::default()
    };

    let handle =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    cx.run_until_parked();

    handle
        .update(cx, |view, _window, cx| {
            view.import_theme_from_path(&theme_src, &themes_dir, cx)
                .expect("import theme");
            view.import_style_from_path(&style_src, &styles_dir, cx)
                .expect("import style");
            // Immediately editing other preferences afterwards: must not roll back the just-imported theme, appearance polarity, and style
            view.mutate_preferences(|p| p.editor_font_size = 19, cx);
            assert_eq!(
                view.preferences().custom_theme_id.as_deref(),
                Some("cobalt-dark")
            );
            assert_eq!(view.preferences().theme_appearance, ThemeAppearance::Dark);
            assert_eq!(view.preferences().markdown_style_id, "minimal-style");
        })
        .expect("window should update");

    cx.background_executor
        .advance_clock(Duration::from_millis(40));
    cx.run_until_parked();

    let saved = persisted.lock().expect("lock");
    let last = saved.last().expect("preferences must be persisted");
    assert_eq!(last.custom_theme_id.as_deref(), Some("cobalt-dark"));
    assert_eq!(last.theme_appearance, ThemeAppearance::Dark);
    assert_eq!(last.markdown_style_id, "minimal-style");
    assert_eq!(last.editor_font_size, 19);
}

#[gpui::test]
async fn external_pack_hot_reload_syncs_swatches_and_deleted_style_fallback(
    cx: &mut TestAppContext,
) {
    init_globals(cx);
    let dir = tempdir().expect("tempdir");
    let themes_dir = dir.path().join("themes");
    let styles_dir = dir.path().join("styles");
    std::fs::create_dir_all(&themes_dir).expect("create themes_dir");
    std::fs::create_dir_all(&styles_dir).expect("create styles_dir");

    let style_file = styles_dir.join("ephemeral-style.json");
    std::fs::write(
        &style_file,
        r#"{
            "schema_version": 1,
            "id": "ephemeral-style",
            "name": "Ephemeral Style",
            "extends": "default"
        }"#,
    )
    .expect("write style");

    cx.update(|cx| {
        cx.update_global::<ThemeManager, _>(|m, _cx| {
            m.set_pack_dirs(Some(themes_dir.clone()), Some(styles_dir.clone()));
            let _ = m.set_markdown_style_by_id("ephemeral-style");
        });
    });

    let initial_prefs = AppPreferences {
        markdown_style_id: "ephemeral-style".to_owned(),
        ..AppPreferences::default()
    };

    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        themes_dir: Some(themes_dir.clone()),
        ..SettingsHostHooks::default()
    };

    let handle = cx.add_window(|window, cx| SettingsView::new(initial_prefs, hooks, window, cx));
    cx.run_until_parked();

    // Simulate external file_watch dropping in a new theme pack + deleting the current external style pack, calling only ThemeManager::reload_user_packs()
    let dropped_theme = themes_dir.join("emerald-dark.json");
    std::fs::write(
        &dropped_theme,
        r##"{
            "schema_version": 1,
            "id": "emerald-dark",
            "name": "Emerald Dark",
            "appearance": "dark",
            "extends": "paper-dark",
            "colors": {
                "workbench": {
                    "accent": "#10B981"
                }
            }
        }"##,
    )
    .expect("drop theme");
    std::fs::remove_file(&style_file).expect("delete style");

    cx.update(|cx| {
        cx.update_global::<ThemeManager, _>(|m, _cx| {
            m.reload_user_packs();
        });
    });
    cx.run_until_parked();

    // 1. The new theme swatch should hot-refresh automatically, no longer falling back to the Paper Dark default accent
    handle
        .update(cx, |view, _window, cx| {
            let emerald = view
                .available_themes(cx)
                .into_iter()
                .find(|t| t.id == "emerald-dark")
                .expect("dropped theme should appear");
            let swatch = view.preview_swatch(&emerald, cx);
            assert_ne!(
                swatch.accent,
                Theme::paper_dark().colors.workbench.accent,
                "hot-reloaded theme swatch must reflect custom accent instead of Paper fallback"
            );
            assert_eq!(
                cx.global::<ThemeManager>().current_markdown_style_id(),
                "default"
            );
            view.select_section(SettingsSection::MarkdownMedia, cx);
        })
        .expect("window should update");

    // 2. Render the Markdown style section, confirming the fallback default card renders normally without crashing
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(960.0), px(680.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("settings-md-style-default").is_some(),
        "fallback default style card should render"
    );
}

#[gpui::test]
async fn two_settings_views_and_mru_patch_do_not_clobber_each_other(cx: &mut TestAppContext) {
    use gmark_ui::extensions::PreferencesStore;

    init_globals(cx);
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

    let hooks_a = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        ..SettingsHostHooks::default()
    };
    let hooks_b = hooks_a.clone();
    let win_a = cx
        .add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks_a, window, cx));
    let win_b = cx
        .add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks_b, window, cx));
    cx.run_until_parked();

    // Tab A disables gmark.pdf; Tab B changes editor_font_size; external command updates MRU.
    win_a
        .update(cx, |view, _, cx| {
            view.toggle_plugin_enabled("gmark.pdf", false, cx);
        })
        .expect("tab A toggles plugin");
    win_b
        .update(cx, |view, _, cx| {
            view.mutate_preferences(|p| p.editor_font_size = 22, cx);
        })
        .expect("tab B updates font size");
    cx.update(|cx| {
        cx.update_global::<PreferencesStore, _>(|store, _| {
            store.update_recent_editing_commands(vec!["editor.bold".to_owned()]);
        });
    });
    cx.run_until_parked();

    // Both views and authoritative store must contain all three field-level deltas.
    for (label, win) in [("tab A", &win_a), ("tab B", &win_b)] {
        win.update(cx, |view, _, _| {
            assert!(
                view.preferences().plugins.disabled.contains("gmark.pdf"),
                "{label} must retain disabled gmark.pdf"
            );
            assert_eq!(
                view.preferences().editor_font_size,
                22,
                "{label} must retain editor_font_size = 22"
            );
            assert_eq!(
                view.preferences().recent_editing_commands,
                vec!["editor.bold".to_owned()],
                "{label} must retain recent_editing_commands"
            );
        })
        .expect("verify synced state");
    }

    // Closing Tab A within debounce window must flush through PreferencesStore flush handle.
    win_a
        .update(cx, |_view, window, _cx| {
            window.remove_window();
        })
        .expect("close tab A");
    cx.run_until_parked();

    let saved = persisted.lock().expect("lock");
    let last = saved.last().expect("close flush must persist");
    assert!(last.plugins.disabled.contains("gmark.pdf"));
    assert_eq!(last.editor_font_size, 22);
    assert_eq!(last.recent_editing_commands, vec!["editor.bold".to_owned()]);
}

#[gpui::test]
async fn missing_export_template_and_disabled_dropdown_and_focus_plugin_section(
    cx: &mut TestAppContext,
) {
    use gmark_ui::extensions::{ExportTemplateManager, SnippetManager};

    init_globals(cx);
    cx.update(|cx| {
        cx.set_global(SnippetManager::new());
        cx.set_global(ExportTemplateManager::new());
    });

    let mut initial = AppPreferences::default();
    initial.export.template_id = Some("deleted-tpl".to_owned());
    initial.plugins.set_enabled("gmark.typst", false);
    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        ..SettingsHostHooks::default()
    };

    let handle = cx.add_window(|window, cx| SettingsView::new(initial, hooks, window, cx));
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1100.0), px(1200.0)));

    // 1. Missing export.template_id must render fallback option in dropdown instead of blank box.
    handle
        .update(&mut visual, |view, _, cx| {
            view.select_section(SettingsSection::MarkdownMedia, cx);
            view.toggle_select("settings-export-template", cx);
        })
        .expect("open export template dropdown");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        visual
            .debug_bounds("settings-export-template-opt-missing-deleted-tpl")
            .is_some(),
        "missing export.template_id must render explicit fallback option"
    );

    // 2. Disabled dropdown_select in FilesAndModes must block mouse interaction.
    handle
        .update(&mut visual, |view, _, cx| {
            view.close_select(cx);
            view.select_section(SettingsSection::FilesAndModes, cx);
        })
        .expect("select FilesAndModes");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let typst_bounds = visual
        .debug_bounds("settings-format-mode-typst")
        .expect("typst mode dropdown should render");
    visual.simulate_mouse_down(
        typst_bounds.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        visual
            .debug_bounds("settings-format-mode-typst-panel")
            .is_none(),
        "disabled dropdown_select must not open panel on click"
    );

    // 3. focus_plugin_section switches to Plugins and clears search query.
    handle
        .update(&mut visual, |view, _, cx| {
            view.set_search_query("typst", cx);
            view.focus_plugin_section(Some("gmark.typst"), cx);
            assert_eq!(view.active_section(), SettingsSection::Plugins);
            assert!(view.search_query().is_empty());
        })
        .expect("focus_plugin_section");
}

#[gpui::test]
async fn preferences_store_save_error_surfaces_and_retry_recovers(cx: &mut TestAppContext) {
    use gmark_ui::extensions::PreferencesStore;
    use std::sync::atomic::{AtomicBool, Ordering};

    init_globals(cx);
    let fail = Arc::new(AtomicBool::new(true));
    let fail_clone = Arc::clone(&fail);
    cx.update(|cx| {
        cx.set_global(PreferencesStore::with_persist_callback(
            AppPreferences::default(),
            move |_prefs| {
                if fail_clone.load(Ordering::SeqCst) {
                    anyhow::bail!("disk full");
                }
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

    handle
        .update(cx, |view, _, cx| {
            view.mutate_preferences(|p| p.editor_font_size = 21, cx);
            view.flush_pending_save_now(cx);
            assert!(
                view.save_error().is_some_and(|e| e.contains("disk full")),
                "save error must surface from PreferencesStore"
            );
            fail.store(false, Ordering::SeqCst);
            view.flush_pending_save_now(cx);
            assert!(
                view.save_error().is_none(),
                "retry flush must clear save error once persistence recovers"
            );
        })
        .expect("save error and retry");
}
