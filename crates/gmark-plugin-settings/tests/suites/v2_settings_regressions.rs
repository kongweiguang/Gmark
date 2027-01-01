// @author kongweiguang

//! v2 settings page root-cause fixes and performance regression tests:
//! 1. BUG-025: new edits arriving while a failed write is in flight must keep retrying and never be stranded;
//! 2. BUG-025: the `Drop` close-out flush is handed off to a background executor, never synchronously blocking the UI thread;
//! 3. BUG-040: `focus_plugin_section(Some(id))` really triggers scroll-into-view and an auto-fading temporary highlight;
//! 4. `ui_select`: closed dropdowns do not measure all options per frame; expanded dropdowns reuse the cache to avoid repeated `shape_line`;
//! 5. Opening the font picker enumerates system fonts asynchronously without blocking the UI thread.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};
use std::time::Duration;

use gmark_application::DocumentPluginRegistry;
use gmark_config::{AppPreferences, ThemeAppearance, ThemePalette};
use gmark_plugin_settings::{
    SettingsHostHooks, SettingsPluginMetadata, SettingsSection, SettingsView,
};
use gmark_ui::{
    i18n::I18nManager,
    theme::{ThemeManager, init_gpui_kit},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{SharedString, TestAppContext, VisualTestContext, px, size};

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
async fn bug025_edit_arriving_during_failing_write_is_never_stranded(cx: &mut TestAppContext) {
    init_globals(cx);
    let calls = Arc::new(AtomicUsize::new(0));
    let saved = Arc::new(Mutex::new(Vec::<u8>::new()));
    let calls_cb = Arc::clone(&calls);
    let saved_cb = Arc::clone(&saved);
    let hooks = SettingsHostHooks {
        autosave_debounce: Duration::from_millis(10),
        persist_preferences: Arc::new(move |prefs| {
            let n = calls_cb.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                anyhow::bail!("transient disk failure");
            }
            saved_cb
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(prefs.editor_font_size);
            Ok(())
        }),
        ..SettingsHostHooks::default()
    };

    let handle =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    cx.run_until_parked();

    handle
        .update(cx, |view, _, cx| {
            view.mutate_preferences(|p| p.editor_font_size = 20, cx);
        })
        .expect("first edit");

    cx.background_executor
        .advance_clock(Duration::from_millis(20));
    cx.run_until_parked();

    handle
        .update(cx, |view, _, cx| {
            assert!(
                view.save_error()
                    .is_some_and(|e| e.contains("transient disk failure")),
                "first failed write should surface save error"
            );
            view.mutate_preferences(|p| p.editor_font_size = 26, cx);
        })
        .expect("second edit after failed write");

    cx.background_executor
        .advance_clock(Duration::from_millis(20));
    cx.run_until_parked();

    let saved_sizes = saved.lock().unwrap_or_else(|p| p.into_inner()).clone();
    assert_eq!(
        saved_sizes.last().copied(),
        Some(26),
        "edit arriving after failing write must be retried and persisted"
    );
    assert!(calls.load(Ordering::SeqCst) >= 2);
    handle
        .update(cx, |view, _, _| {
            assert!(
                view.save_error().is_none(),
                "error from stale generation must be cleared once newer edit persists"
            );
            assert_eq!(view.saved_generation(), view.edit_generation());
        })
        .expect("verify cleared error and caught-up generation");
}

#[gpui::test]
async fn bug025_drop_does_not_block_ui_thread_synchronously(cx: &mut TestAppContext) {
    init_globals(cx);
    let saved = Arc::new(Mutex::new(Vec::<u8>::new()));
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));

    let saved_cb = Arc::clone(&saved);
    let release_cb = Arc::clone(&release_rx);
    let hooks = SettingsHostHooks {
        autosave_debounce: Duration::from_millis(250),
        persist_preferences: Arc::new(move |prefs| {
            let _ = entered_tx.send(());
            let _ = release_cb
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .recv_timeout(Duration::from_secs(2));
            saved_cb
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(prefs.editor_font_size);
            Ok(())
        }),
        ..SettingsHostHooks::default()
    };

    let handle =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));
    cx.run_until_parked();

    handle
        .update(cx, |view, window, cx| {
            view.mutate_preferences(|p| p.editor_font_size = 25, cx);
            // Even if persist blocks on a channel during Drop, remove_window on the UI thread must return immediately.
            window.remove_window();
        })
        .expect("remove_window must not deadlock on sync disk write");

    // After releasing the background flush callback, wait for the background task to finish and verify persistence succeeded.
    let _ = release_tx.send(());
    let _ = entered_rx.recv_timeout(Duration::from_secs(2));
    cx.run_until_parked();

    assert_eq!(
        saved.lock().unwrap_or_else(|p| p.into_inner()).as_slice(),
        &[25]
    );
}

#[gpui::test]
async fn bug040_focus_plugin_section_highlights_scrolls_and_clears(cx: &mut TestAppContext) {
    init_globals(cx);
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
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(900.0), px(260.0)));

    handle
        .update(&mut visual, |view, _, cx| {
            view.set_search_query("typst", cx);
            view.focus_plugin_section(Some("gmark.typst"), cx);
            assert_eq!(view.active_section(), SettingsSection::Plugins);
            assert!(view.search_query().is_empty());
            assert_eq!(view.highlighted_plugin_id(), Some("gmark.typst"));
            assert_eq!(
                view.pending_plugin_scroll_id().as_deref(),
                Some("gmark.typst")
            );
        })
        .expect("focus gmark.typst");

    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        visual
            .debug_bounds("settings-plugin-highlight-gmark.typst")
            .is_some(),
        "matching plugin row must render highlight indicator"
    );
    handle
        .update(&mut visual, |view, _, _| {
            assert!(
                view.pending_plugin_scroll_id().is_none(),
                "scroll request must be consumed during render/prepaint"
            );
        })
        .expect("pending scroll consumed");

    // The temporary highlight auto-fades after 2s.
    visual
        .background_executor
        .advance_clock(Duration::from_secs(3));
    visual.run_until_parked();
    handle
        .update(&mut visual, |view, _, _| {
            assert_eq!(view.highlighted_plugin_id(), None);
        })
        .expect("highlight auto-cleared");

    // Nonexistent or internally hidden plugins must not get highlighted.
    handle
        .update(&mut visual, |view, _, cx| {
            view.focus_plugin_section(Some("gmark.open_failure"), cx);
            assert_eq!(view.highlighted_plugin_id(), None);
            view.focus_plugin_section(Some("gmark.nonexistent"), cx);
            assert_eq!(view.highlighted_plugin_id(), None);
        })
        .expect("ignore hidden and unknown plugin ids");
}

#[gpui::test]
async fn closed_dropdown_never_shapes_options_and_open_dropdown_memoizes(cx: &mut TestAppContext) {
    init_globals(cx);
    let handle = cx.add_window(|window, cx| {
        let mut view = SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        );
        view.select_section(SettingsSection::FilesAndModes, cx);
        view
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1000.0), px(900.0)));

    // First frame in closed state: option shaping count must be 0.
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let (active_after_1, option_after_1) = handle
        .update(&mut visual, |view, _, _| view.select_shape_counts())
        .expect("shape counts 1");
    assert_eq!(
        option_after_1, 0,
        "closed dropdowns must not shape all options"
    );
    assert!(active_after_1 > 0);

    // Consecutive closed-state repaints across frames: zero new active / option shaping.
    for _ in 0..3 {
        visual.update(|window, cx| window.draw(cx).clear(cx));
    }
    let (active_after_closed, option_after_closed) = handle
        .update(&mut visual, |view, _, _| view.select_shape_counts())
        .expect("shape counts 2");
    assert_eq!(active_after_closed, active_after_1);
    assert_eq!(option_after_closed, 0);

    // Opening a dropdown: only the first expansion measures its options; later frames hit the cache without re-measuring.
    handle
        .update(&mut visual, |view, _, cx| {
            view.toggle_select("settings-format-mode-markdown", cx);
        })
        .expect("open dropdown");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let (_, option_after_open_1) = handle
        .update(&mut visual, |view, _, _| view.select_shape_counts())
        .expect("shape counts 3");
    assert_eq!(option_after_open_1, 4);

    for _ in 0..3 {
        visual.update(|window, cx| window.draw(cx).clear(cx));
    }
    let (_, option_after_open_repeat) = handle
        .update(&mut visual, |view, _, _| view.select_shape_counts())
        .expect("shape counts 4");
    assert_eq!(
        option_after_open_repeat, option_after_open_1,
        "subsequent frames of open dropdown must reuse memoized width"
    );
}

#[gpui::test]
async fn font_picker_loads_installed_fonts_asynchronously(cx: &mut TestAppContext) {
    init_globals(cx);
    let handle = cx.add_window(|window, cx| {
        let mut view = SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        );
        view.select_section(SettingsSection::Editor, cx);
        view
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(1000.0), px(760.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));

    let add_bounds = visual
        .debug_bounds("settings-font-stack-add")
        .expect("add font button");
    visual.simulate_click(add_bounds.center(), gpui::Modifiers::none());
    visual.run_until_parked();

    handle
        .update(&mut visual, |view, _, _| {
            assert!(
                !view.is_loading_installed_fonts(),
                "async font enumeration must finish loading cleanly"
            );
            assert!(
                view.has_installed_fonts_cache(),
                "async font enumeration must populate installed_fonts_cache"
            );
        })
        .expect("verify async font cache populated");
}
