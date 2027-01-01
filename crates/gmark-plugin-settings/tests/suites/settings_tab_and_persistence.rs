// @author kongweiguang

//! `gmark-plugin-settings` external integration and regression tests:
//! Covers singleton reuse and session isolation, 8-section live search, instant-apply + CAS debounced single-flight autosave,
//! theme/style import-export, restore defaults, and real GPUI rendering without collapse.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

use anyhow::bail;
use gmark_application::DocumentPluginRegistry;
use gmark_config::{
    AppPreferences, AttachmentDisplayMode, ImageDisplayMode, ThemeAppearance, ThemePalette,
};
use gmark_document_core::FormatId;
use gmark_plugin_sdk::{CommandDispatchResult, DocumentCommand, PanePersistencePolicy};
use gmark_plugin_settings::{
    SETTINGS_SINGLETON_KEY, SettingsHostHooks, SettingsPluginMetadata, SettingsSection,
    SettingsView, create_settings_pane_item,
};
use gmark_ui::{
    i18n::I18nManager,
    theme::{ThemeManager, init_gpui_kit},
    visual_preferences::VisualPreferencesManager,
};
use gmark_workbench::{PaneSplitDirection, Workbench};
use gpui::{BorrowAppContext as _, TestAppContext, VisualTestContext, px, size};
use tempfile::tempdir;

fn init_test_globals(cx: &mut TestAppContext, language_id: &str) {
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, language_id);
        VisualPreferencesManager::init(cx, Default::default());
        ThemeManager::init_with_preference(cx, ThemeAppearance::Light, ThemePalette::Paper);
        init_gpui_kit(cx);
        gmark_ui::actions::init(cx);
    });
}

#[gpui::test]
async fn singleton_settings_tab_reuses_instance_and_skips_session_and_split(
    cx: &mut TestAppContext,
) {
    init_test_globals(cx, "zh-CN");
    let window = cx.add_window(|_window, cx| Workbench::new(cx));
    cx.run_until_parked();

    let (first_pane, first_tab) = window
        .update(cx, |wb, window, cx| {
            wb.open_or_focus_singleton_item(
                SETTINGS_SINGLETON_KEY,
                |window, cx| {
                    let hooks = SettingsHostHooks {
                        persist_preferences: Arc::new(|_| Ok(())),
                        ..SettingsHostHooks::default()
                    };
                    let (_view, item) =
                        create_settings_pane_item(AppPreferences::default(), hooks, window, cx)?;
                    Ok(item)
                },
                window,
                cx,
            )
            .expect("settings singleton tab should open")
        })
        .expect("window should update");

    // Triggering open with the same singleton key again must reuse the same tab without creating a duplicate
    let (second_pane, second_tab) = window
        .update(cx, |wb, window, cx| {
            wb.open_or_focus_singleton_item(
                SETTINGS_SINGLETON_KEY,
                |_window, _cx| bail!("factory must not be invoked when singleton already exists"),
                window,
                cx,
            )
            .expect("second open must focus existing singleton")
        })
        .expect("window should update");

    assert_eq!((first_pane, first_tab), (second_pane, second_tab));

    window
        .update(cx, |wb, window, cx| {
            let item = wb.focused_item().expect("settings tab should be focused");
            assert_eq!(item.format_id(), FormatId::SETTINGS);
            assert_eq!(item.title(cx).as_ref(), "设置");
            assert!(!item.is_dirty(cx));
            assert_eq!(
                item.persistence_policy(),
                PanePersistencePolicy::SingletonTool {
                    key: std::borrow::Cow::Borrowed(SETTINGS_SINGLETON_KEY),
                }
            );
            let caps = item.capabilities(cx);
            assert!(caps.searchable && !caps.can_split_same_document);
            assert_eq!(
                item.dispatch_command(DocumentCommand::Find, window, cx),
                CommandDispatchResult::Handled
            );

            // Singleton tool tabs forbid split duplication
            assert!(
                wb.split_focused(PaneSplitDirection::Right, true, None, window, cx)
                    .is_err(),
                "singleton settings tab must reject split fork"
            );

            // Session persistence automatically skips SingletonTool
            let session = wb.serialize_session(cx);
            assert!(
                session.panes.values().all(|pane| pane.tabs.is_empty()),
                "settings tab must not be persisted into workspace session"
            );

            // After closing, it is automatically skipped from the recently-closed tab stack
            let _ = wb.request_close_tab(first_pane, first_tab, window, cx);
            assert!(
                wb.closed_tabs().is_empty(),
                "closing settings tab must not push into closed_tabs history"
            );
        })
        .expect("window should update");
}

#[gpui::test]
async fn real_time_search_highlights_matching_sections_across_languages(cx: &mut TestAppContext) {
    init_test_globals(cx, "en-US");
    let plugins = SettingsPluginMetadata::from_registry(&DocumentPluginRegistry::builtin_default());
    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        plugins,
        ..SettingsHostHooks::default()
    };

    let window =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    cx.run_until_parked();

    window
        .update(cx, |view, _window, cx| {
            // Searching a dynamic theme pack name (Nord Dark) should hit the Appearance section and auto-switch
            view.set_search_query("nord", cx);
            let counts = view.matching_sections(cx);
            assert!(
                counts
                    .get(&SettingsSection::Appearance)
                    .copied()
                    .unwrap_or(0)
                    > 0,
                "searching 'nord' should match Appearance section"
            );
            assert_eq!(view.active_section(), SettingsSection::Appearance);

            // Searching media Chinese keywords should hit the MarkdownMedia section
            view.set_search_query("视频", cx);
            let counts = view.matching_sections(cx);
            assert!(
                counts
                    .get(&SettingsSection::MarkdownMedia)
                    .copied()
                    .unwrap_or(0)
                    > 0,
                "searching '视频' should match Markdown & Media section"
            );
            assert_eq!(view.active_section(), SettingsSection::MarkdownMedia);

            // Searching a registered plugin name should hit the Plugins section
            view.set_search_query("Structured", cx);
            let counts = view.matching_sections(cx);
            assert!(
                counts.get(&SettingsSection::Plugins).copied().unwrap_or(0) > 0,
                "searching 'Structured' should match Plugins section"
            );

            // Searching a shortcut should hit the Shortcuts section
            view.set_search_query("save_document", cx);
            let counts = view.matching_sections(cx);
            assert!(
                counts
                    .get(&SettingsSection::Shortcuts)
                    .copied()
                    .unwrap_or(0)
                    > 0,
                "searching 'save_document' should match Shortcuts section"
            );

            // A no-match query returns an empty map
            view.set_search_query("definitely-nonexistent-setting-xyz", cx);
            assert!(view.matching_sections(cx).is_empty());

            // After clearing search, the query returns to blank
            view.clear_search(cx);
            assert!(view.search_query().is_empty());
        })
        .expect("settings view should update");
}

#[gpui::test]
async fn immediate_apply_and_cas_debounced_single_flight_persistence(cx: &mut TestAppContext) {
    init_test_globals(cx, "en-US");
    let persist_calls = Arc::new(AtomicUsize::new(0));
    let persisted_snapshots = Arc::new(Mutex::new(Vec::<AppPreferences>::new()));
    let fail_next = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let calls_clone = Arc::clone(&persist_calls);
    let snaps_clone = Arc::clone(&persisted_snapshots);
    let fail_clone = Arc::clone(&fail_next);

    let hooks = SettingsHostHooks {
        autosave_debounce: Duration::from_millis(20),
        persist_preferences: Arc::new(move |prefs| {
            calls_clone.fetch_add(1, Ordering::SeqCst);
            if fail_clone.swap(false, Ordering::SeqCst) {
                bail!("simulated disk full");
            }
            if let Ok(mut guard) = snaps_clone.lock() {
                guard.push(prefs);
            }
            Ok(())
        }),
        ..SettingsHostHooks::default()
    };

    let window =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    cx.run_until_parked();

    // Three rapid consecutive edits: each applies immediately to the runtime ThemeManager; after debounce only the final state persists
    window
        .update(cx, |view, _window, cx| {
            view.mutate_preferences(|p| p.editor_font_size = 18, cx);
            assert_eq!(
                cx.global::<ThemeManager>().current().typography.text_size,
                18.0
            );

            view.mutate_preferences(|p| p.editor_font_size = 20, cx);
            assert_eq!(
                cx.global::<ThemeManager>().current().typography.text_size,
                20.0
            );

            view.mutate_preferences(
                |p| {
                    p.media_display.image_mode = ImageDisplayMode::Card;
                    p.media_display.video_audio_mode = AttachmentDisplayMode::Link;
                },
                cx,
            );
            assert_eq!(view.edit_generation(), 3);
            assert_eq!(view.saved_generation(), 0);
        })
        .expect("settings view should update");

    cx.background_executor
        .advance_clock(Duration::from_millis(40));
    cx.run_until_parked();

    assert_eq!(
        persist_calls.load(Ordering::SeqCst),
        1,
        "rapid edits within debounce window must coalesce into a single persist call"
    );
    {
        let snaps = persisted_snapshots.lock().expect("lock snapshots");
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].editor_font_size, 20);
        assert_eq!(snaps[0].media_display.image_mode, ImageDisplayMode::Card);
        assert_eq!(
            snaps[0].media_display.video_audio_mode,
            AttachmentDisplayMode::Link
        );
    }

    // Simulate a persist failure: the error should surface in save_error, then auto-clear after a subsequent new edit succeeds
    fail_next.store(true, Ordering::SeqCst);
    window
        .update(cx, |view, _window, cx| {
            view.mutate_preferences(|p| p.spell_check = false, cx);
        })
        .expect("settings view should update");
    cx.background_executor
        .advance_clock(Duration::from_millis(40));
    cx.run_until_parked();

    window
        .update(cx, |view, _window, _cx| {
            assert!(
                view.save_error()
                    .is_some_and(|err| err.contains("simulated disk full")),
                "save failure must be surfaced to UI"
            );
        })
        .expect("settings view should update");

    window
        .update(cx, |view, _window, cx| {
            view.mutate_preferences(|p| p.code_folding = false, cx);
        })
        .expect("settings view should update");
    cx.background_executor
        .advance_clock(Duration::from_millis(40));
    cx.run_until_parked();

    window
        .update(cx, |view, _window, _cx| {
            assert_eq!(view.save_error(), None);
            assert_eq!(view.saved_generation(), view.edit_generation());
        })
        .expect("settings view should update");
}

#[gpui::test]
async fn theme_and_style_import_export_and_reset_defaults_roundtrip(cx: &mut TestAppContext) {
    init_test_globals(cx, "en-US");
    let dir = tempdir().expect("tempdir should exist");
    let themes_dir = dir.path().join("themes");
    let styles_dir = dir.path().join("styles");
    let exported_theme = dir.path().join("exported-theme.json");
    let exported_style = dir.path().join("exported-style.json");
    let custom_theme_src = dir.path().join("ocean-dark.json");
    let custom_style_src = dir.path().join("zen-style.json");

    std::fs::write(
        &custom_theme_src,
        r##"{
            "schema_version": 1,
            "id": "ocean-dark",
            "name": "Ocean Dark",
            "author": "kongweiguang",
            "appearance": "dark",
            "extends": "paper-dark",
            "colors": {
                "workbench": {
                    "accent": "#00B4D8"
                }
            }
        }"##,
    )
    .expect("write custom theme");

    std::fs::write(
        &custom_style_src,
        r#"{
            "schema_version": 1,
            "id": "zen-style",
            "name": "Zen Style",
            "author": "kongweiguang",
            "extends": "default",
            "layout": {
                "block_gap": 18.0
            }
        }"#,
    )
    .expect("write custom style");

    let hooks = SettingsHostHooks {
        autosave_debounce: Duration::ZERO,
        persist_preferences: Arc::new(|_| Ok(())),
        themes_dir: Some(themes_dir.clone()),
        ..SettingsHostHooks::default()
    };

    let window =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    cx.run_until_parked();

    window
        .update(cx, |view, _window, cx| {
            // Export the current theme and style
            view.export_active_theme_to_path(&exported_theme, cx)
                .expect("export theme should succeed");
            view.export_active_style_to_path(&exported_style, cx)
                .expect("export style should succeed");
            assert!(exported_theme.is_file());
            assert!(exported_style.is_file());

            // Import custom theme and style, switching to them immediately
            let theme_summary = view
                .import_theme_from_path(&custom_theme_src, &themes_dir, cx)
                .expect("import theme should succeed");
            assert_eq!(theme_summary.id, "ocean-dark");
            assert_eq!(cx.global::<ThemeManager>().current_theme_id(), "ocean-dark");
            assert_eq!(
                view.preferences().custom_theme_id.as_deref(),
                Some("ocean-dark")
            );

            let style_summary = view
                .import_style_from_path(&custom_style_src, &styles_dir, cx)
                .expect("import style should succeed");
            assert_eq!(style_summary.id, "zen-style");
            assert_eq!(
                cx.global::<ThemeManager>().current_markdown_style_id(),
                "zen-style"
            );
            assert_eq!(view.preferences().markdown_style_id, "zen-style");

            // Restoring default settings should reset all fields and sync runtime state
            view.reset_to_defaults(cx);
            assert_eq!(*view.preferences(), AppPreferences::default());
            assert_eq!(
                cx.global::<ThemeManager>().current_markdown_style_id(),
                "default"
            );
        })
        .expect("settings view should update");
}

#[gpui::test]
async fn settings_view_renders_all_eight_sections_without_input_collapse(cx: &mut TestAppContext) {
    init_test_globals(cx, "zh-CN");
    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        plugins: SettingsPluginMetadata::from_registry(&DocumentPluginRegistry::builtin_default()),
        ..SettingsHostHooks::default()
    };

    let handle =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(960.0), px(680.0)));

    for section in SettingsSection::all() {
        handle
            .update(&mut visual, |view, _window, cx| {
                view.select_section(section, cx);
            })
            .expect("section switch should succeed");
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.run_until_parked();

        let root_bounds = visual
            .debug_bounds("gmark-settings-root")
            .expect("settings root should render");
        let search_bounds = visual
            .debug_bounds("settings-search-box")
            .expect("search box should render");
        assert!(
            search_bounds.size.width > px(100.0),
            "search box must not collapse in section {section:?}: {search_bounds:?}"
        );
        assert!(root_bounds.size.width >= px(900.0));
    }

    // Verify empty window does not crash: switch back to the dark theme and render once more
    visual.update(|_window, cx| {
        cx.update_global::<ThemeManager, _>(|m, _cx| {
            let _ = m.set_theme_by_id("nord-dark", ThemeAppearance::Dark);
        });
    });
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
}

#[gpui::test]
async fn closing_settings_tab_within_debounce_window_flushes_latest_preferences(
    cx: &mut TestAppContext,
) {
    init_test_globals(cx, "zh-CN");
    let persisted = Arc::new(Mutex::new(Vec::<AppPreferences>::new()));
    let persisted_clone = Arc::clone(&persisted);
    let window = cx.add_window(|_window, cx| Workbench::new(cx));
    cx.run_until_parked();

    let (pane_id, tab_id, settings_entity) = window
        .update(cx, |wb, window, cx| {
            let mut captured = None;
            let (pane_id, tab_id) = wb
                .open_or_focus_singleton_item(
                    SETTINGS_SINGLETON_KEY,
                    |window, cx| {
                        let hooks = SettingsHostHooks {
                            autosave_debounce: Duration::from_millis(250),
                            persist_preferences: Arc::new(move |prefs| {
                                persisted_clone.lock().expect("lock").push(prefs);
                                Ok(())
                            }),
                            ..SettingsHostHooks::default()
                        };
                        let (view, item) = create_settings_pane_item(
                            AppPreferences::default(),
                            hooks,
                            window,
                            cx,
                        )?;
                        captured = Some(view);
                        Ok(item)
                    },
                    window,
                    cx,
                )
                .expect("settings tab should open");
            (pane_id, tab_id, captured.expect("view should be created"))
        })
        .expect("window should update");

    window
        .update(cx, |wb, window, cx| {
            settings_entity.update(cx, |view, cx| {
                view.mutate_preferences(|p| p.editor_font_size = 22, cx);
                view.mutate_preferences(|p| p.spell_check = false, cx);
                assert_eq!(view.saved_generation(), 0);
            });
            let _ = wb.request_close_tab(pane_id, tab_id, window, cx);
        })
        .expect("window should close settings tab");
    drop(settings_entity);
    cx.update(|_| {});
    cx.run_until_parked();

    let saved = persisted.lock().expect("lock");
    assert_eq!(saved.len(), 1, "closing within debounce must flush once");
    assert_eq!(saved[0].editor_font_size, 22);
    assert!(!saved[0].spell_check);
}
