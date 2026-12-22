// @author kongweiguang

//! Tests for Wave 2 Agent 2D: ThemeManager generation/swatches/default-style priority/export
//! typography, I18nManager live reload & settings_tab strings, SnippetManager &
//! ExportTemplateManager CRUD/security, OpenPolicyGlobal, and PreferencesStore CAS isolation.

use std::collections::BTreeSet;
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use anyhow::{Result, bail};
use gmark_application::OpenPolicySnapshot;
use gmark_config::{
    AppDirs, AppPreferences, MAX_EDITOR_FONT_SIZE, MAX_PACK_BYTES, MIN_EDITOR_FONT_SIZE,
    SnippetScope, read_app_preferences_with_dirs,
};
use gmark_ui::extensions::{
    ExportTemplateManager, OpenPolicyGlobal, PreferencesStore, SnippetManager,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::{
    ColorValue, Theme, ThemeAppearance, ThemeManager,
    export::{export_theme_with_fonts, resolve_export_theme_with_fonts},
};
use tempfile::TempDir;

#[test]
fn theme_manager_generation_swatches_and_delete_fallback() -> Result<()> {
    let temp = TempDir::new()?;
    let themes_dir = temp.path().join("themes");
    let styles_dir = temp.path().join("styles");
    fs::create_dir_all(&themes_dir)?;
    fs::create_dir_all(&styles_dir)?;

    let theme_path = themes_dir.join("ember-dark.json");
    fs::write(
        &theme_path,
        r##"{
            "schema_version": 1,
            "id": "ember-dark",
            "name": "Ember Dark",
            "appearance": "dark",
            "extends": "gmark-dark",
            "colors": {
                "workbench": {
                    "editor_surface": "#111827",
                    "accent": "#F97316"
                },
                "editor": {
                    "background": "#111827"
                }
            }
        }"##,
    )?;

    let mut manager =
        ThemeManager::with_pack_dirs(Some(themes_dir.clone()), Some(styles_dir.clone()));
    let summary_before = manager
        .available_themes()
        .into_iter()
        .find(|s| s.id == "ember-dark")
        .expect("ember-dark should load");
    let swatch_before = manager.preview_swatch_for(&summary_before);
    assert_eq!(
        ColorValue::from_hsla(swatch_before.accent).to_hex_string(),
        "#F97316"
    );

    // In-place edit to a non-active theme still bumps reload_generation and updates swatch!
    let gen_before = manager.reload_generation();
    fs::write(
        &theme_path,
        r##"{
            "schema_version": 1,
            "id": "ember-dark",
            "name": "Ember Dark",
            "appearance": "dark",
            "extends": "gmark-dark",
            "colors": {
                "workbench": {
                    "editor_surface": "#1E1B4B",
                    "accent": "#38BDF8"
                },
                "editor": {
                    "background": "#1E1B4B"
                }
            }
        }"##,
    )?;
    assert!(manager.reload_user_packs());
    assert!(manager.reload_generation() > gen_before);
    let swatch_after = manager.preview_swatch_for(&summary_before);
    assert_eq!(
        ColorValue::from_hsla(swatch_after.accent).to_hex_string(),
        "#38BDF8"
    );
    assert_ne!(swatch_before.background, swatch_after.background);

    // Activate ember-dark, then delete it -> cleanly falls back to built-in gmark-dark/gmark-light.
    assert!(manager.set_theme_by_id("ember-dark", ThemeAppearance::Dark)?);
    assert_eq!(manager.current_theme_id(), "ember-dark");
    let gen_before_delete = manager.reload_generation();
    assert!(manager.delete_theme_pack("ember-dark", &themes_dir)?);
    assert!(manager.reload_generation() > gen_before_delete);
    assert_eq!(manager.current_theme_id(), "gmark-dark");
    assert_eq!(manager.custom_theme_id(), None);
    assert!(!manager.delete_theme_pack("ember-dark", &themes_dir)?);
    Ok(())
}

#[test]
fn theme_default_style_override_priority_and_export_typography() -> Result<()> {
    let temp = TempDir::new()?;
    let themes_dir = temp.path().join("themes");
    let styles_dir = temp.path().join("styles");
    fs::create_dir_all(&themes_dir)?;
    fs::create_dir_all(&styles_dir)?;

    // Theme with embedded markdown_style.
    fs::write(
        themes_dir.join("journal-light.json"),
        r##"{
            "schema_version": 1,
            "id": "journal-light",
            "name": "Journal Light",
            "appearance": "light",
            "extends": "paper-light",
            "markdown_style": {
                "typography": {
                    "text_size": 18.0,
                    "code_font_family": "JetBrains Mono"
                },
                "layout": {
                    "content_max_width": 860.0
                }
            }
        }"##,
    )?;

    let mut manager =
        ThemeManager::with_pack_dirs(Some(themes_dir.clone()), Some(styles_dir.clone()));

    // 1. No user styles/default.json -> theme's embedded markdown_style survives!
    assert!(manager.set_theme_by_id("journal-light", ThemeAppearance::Light)?);
    assert_eq!(manager.current().markdown_style.typography.text_size, 18.0);
    assert_eq!(
        manager.current().markdown_style.layout.content_max_width,
        860.0
    );

    // 2. Switching to editorial overrides embedded style, and switching back to built-in default restores it.
    assert!(manager.set_markdown_style_by_id("editorial")?);
    assert_eq!(
        manager.current().markdown_style.layout.content_max_width,
        820.0
    );
    assert!(manager.set_markdown_style_by_id("default")?);
    assert_eq!(manager.current().markdown_style.typography.text_size, 18.0);
    assert_eq!(
        manager.current().markdown_style.layout.content_max_width,
        860.0
    );

    // 3. User-supplied styles/default.json overrides theme's embedded markdown_style,
    //    while explicit user content_width override still wins on top!
    fs::write(
        styles_dir.join("default.json"),
        r##"{
            "schema_version": 1,
            "id": "default",
            "name": "User Default",
            "typography": {
                "text_size": 20.0,
                "text_line_height": 1.85,
                "code_font_family": "Fira Code"
            },
            "layout": {
                "content_max_width": 940.0
            }
        }"##,
    )?;
    assert!(manager.reload_user_packs());
    assert_eq!(manager.current().markdown_style.typography.text_size, 20.0);
    assert_eq!(
        manager.current().markdown_style.layout.content_max_width,
        940.0
    );
    manager.set_editor_content_width(1120);
    let _ = manager.reload_user_packs();
    assert_eq!(manager.current().markdown_style.typography.text_size, 20.0);
    assert_eq!(
        manager.current().markdown_style.layout.content_max_width,
        1120.0
    );

    // Deleting user default.json falls back cleanly to built-in default (restoring embedded theme style).
    assert!(manager.delete_style_pack("default", &styles_dir)?);
    assert_eq!(manager.current().markdown_style.typography.text_size, 18.0);
    assert_eq!(manager.current().dimensions.centered_max_width, 1120.0);

    // 4. export_typography reads from theme.markdown_style (including code_font_family -> mono_font_family).
    let mut theme = Theme::paper_light();
    theme.markdown_style.typography.text_size = 21.0;
    theme.markdown_style.typography.text_line_height = 1.9;
    theme.markdown_style.typography.h1.size = 34.0;
    theme.markdown_style.typography.code_size = 17.0;
    theme.markdown_style.typography.body_font_family = Some("Inter".to_owned());
    theme.markdown_style.typography.code_font_family = Some("JetBrains Mono".to_owned());
    theme.markdown_style.blocks.callout_radius = 14.0;

    let exported = export_theme_with_fonts(&theme, None, None);
    assert_eq!(exported.typography.text_size, 21.0);
    assert_eq!(exported.typography.text_line_height, 1.9);
    assert_eq!(exported.typography.heading_sizes[0], 34.0);
    assert_eq!(exported.typography.code_size, 17.0);
    assert_eq!(exported.typography.font_family.as_deref(), Some("Inter"));
    assert_eq!(
        exported.typography.mono_font_family.as_deref(),
        Some("JetBrains Mono")
    );
    assert_eq!(exported.dimensions.callout_radius, 14.0);

    let explicit = resolve_export_theme_with_fonts(
        &theme,
        false,
        Some("Georgia".to_owned()),
        Some("Cascadia Code".to_owned()),
    );
    assert_eq!(explicit.typography.font_family.as_deref(), Some("Georgia"));
    assert_eq!(
        explicit.typography.mono_font_family.as_deref(),
        Some("Cascadia Code")
    );
    Ok(())
}

#[test]
fn i18n_manager_reloads_same_id_content_and_exposes_settings_tab_strings() -> Result<()> {
    let temp = TempDir::new()?;
    let dirs = AppDirs::from_root(temp.path());
    let languages_dir = dirs.languages_dir();
    fs::create_dir_all(&languages_dir)?;

    let source = temp.path().join("ja-JP.json");
    fs::write(
        &source,
        r#"{
            "id": "ja-JP",
            "name": "日本語",
            "strings": {
                "menu_file": "ファイル A",
                "settings_tab": {
                    "title": "設定 A"
                }
            }
        }"#,
    )?;

    let mut manager = I18nManager::default();
    let initial_gen = manager.reload_generation();
    let imported_id = manager.import_language_config_with_dirs(&source, &dirs)?;
    assert_eq!(imported_id, "ja-JP");
    assert!(manager.reload_generation() > initial_gen);
    assert_eq!(manager.strings().menu_file, "ファイル A");
    assert_eq!(
        manager
            .settings_tab_strings()
            .get("title")
            .map(String::as_str),
        Some("設定 A")
    );
    assert_eq!(manager.custom_language_summaries().len(), 1);

    // Edit same language ID in place on disk and reload -> refreshes strings & bumps generation!
    let gen_before_reload = manager.reload_generation();
    fs::write(
        languages_dir.join("ja-JP.json"),
        r#"{
            "id": "ja-JP",
            "name": "日本語",
            "strings": {
                "menu_file": "ファイル B",
                "settings_tab": {
                    "title": "設定 B"
                }
            }
        }"#,
    )?;
    let report = manager.reload_user_languages(&languages_dir);
    assert!(report.content_changed);
    assert!(manager.reload_generation() > gen_before_reload);
    assert_eq!(manager.strings().menu_file, "ファイル B");
    assert_eq!(
        manager
            .settings_tab_strings()
            .get("title")
            .map(String::as_str),
        Some("設定 B")
    );
    assert!(
        manager
            .export_active_language_json()?
            .contains("ファイル B")
    );

    // Invalid neighboring pack records diagnostic without clobbering active valid pack.
    fs::write(languages_dir.join("broken.json"), "{ not valid json")?;
    let diag_report = manager.reload_user_languages(&languages_dir);
    assert!(!diag_report.diagnostics.is_empty());
    assert_eq!(manager.language_diagnostics().len(), 1);
    assert_eq!(manager.strings().menu_file, "ファイル B");

    // Delete active custom language -> cleanly removes file and falls back to default language.
    assert!(manager.delete_language_pack("ja-JP", &languages_dir)?);
    assert_eq!(manager.current_language_id(), "en-US");
    assert!(manager.custom_language_summaries().is_empty());
    Ok(())
}

#[test]
fn snippet_manager_crud_and_diagnostics() -> Result<()> {
    let temp = TempDir::new()?;
    let snippets_dir = temp.path().join("snippets");
    let staging = temp.path().join("staging");
    fs::create_dir_all(&staging)?;

    let pack_src = staging.join("team.json");
    fs::write(
        &pack_src,
        r##"{
            "schema_version": 1,
            "id": "team-docs",
            "name": "Team Docs",
            "snippets": [
                {
                    "id": "adr",
                    "title": "ADR Template",
                    "scopes": ["markdown"],
                    "body": "# ADR\n\n## Context\n"
                }
            ]
        }"##,
    )?;

    let mut manager = SnippetManager::new();
    let gen0 = manager.reload_generation();
    let summary = manager.import_pack_file(&pack_src, &snippets_dir)?;
    assert_eq!(summary.id, "team-docs");
    assert!(manager.reload_generation() > gen0);
    assert_eq!(
        manager
            .entries_for_scope(SnippetScope::Markdown, None)
            .len(),
        1
    );
    assert!(manager.get("team-docs.adr").is_some());
    assert!(
        manager
            .export_pack_json("team-docs")?
            .contains("ADR Template")
    );

    // Oversized file yields diagnostic while preserving valid pack.
    let big = staging.join("oversized.json");
    fs::write(&big, "x".repeat(MAX_PACK_BYTES + 16))?;
    assert!(manager.import_pack_file(&big, &snippets_dir).is_err());
    fs::write(
        snippets_dir.join("oversized.json"),
        "x".repeat(MAX_PACK_BYTES + 16),
    )?;
    let report = manager.reload_from_dir(&snippets_dir);
    assert!(!report.diagnostics.is_empty());
    assert!(manager.get("team-docs.adr").is_some());

    // Delete removes pack and updates generation.
    let gen_before_del = manager.reload_generation();
    assert!(manager.delete_pack("team-docs", &snippets_dir)?);
    assert!(manager.reload_generation() > gen_before_del);
    assert!(manager.summaries().is_empty());
    Ok(())
}

#[test]
fn export_template_manager_crud_security_and_snapshot_preservation() -> Result<()> {
    let temp = TempDir::new()?;
    let templates_dir = temp.path().join("export-templates");
    let staging = temp.path().join("staging");
    fs::create_dir_all(&staging)?;

    let json_src = staging.join("report.json");
    fs::write(
        &json_src,
        r##"{
            "schema_version": 1,
            "id": "exec-report",
            "name": "Executive Report",
            "target": "both",
            "html": {
                "page_max_width_px": 960.0,
                "body_font_size_px": 15.0,
                "show_page_numbers": true
            },
            "typst": {
                "paper_size": "a4",
                "heading_numbering": "1.1",
                "accent_color": "#1D4ED8"
            }
        }"##,
    )?;

    let mut manager = ExportTemplateManager::new();
    let summary = manager.import_pack_file(&json_src, &templates_dir)?;
    assert_eq!(summary.id, "exec-report");
    assert!(manager.resolve(Some("exec-report")).is_some());
    assert!(
        manager
            .export_pack_json("exec-report")?
            .contains("Executive Report")
    );

    // Duplicate ID diagnostic: second file in lexicographic order is rejected cleanly.
    fs::write(
        templates_dir.join("zzz-dup.toml"),
        r#"
schema_version = 1
id = "exec-report"
name = "Duplicate"
"#,
    )?;
    // Oversized file rejected cleanly.
    fs::write(
        templates_dir.join("huge.json"),
        "a".repeat(MAX_PACK_BYTES + 10),
    )?;
    let report = manager.reload_from_dir(&templates_dir);
    assert!(!report.preserved_previous);
    assert_eq!(manager.summaries().len(), 1);
    assert!(
        manager
            .diagnostics()
            .iter()
            .any(|d| d.message.contains("duplicate export template id"))
    );
    assert!(
        manager
            .diagnostics()
            .iter()
            .any(|d| d.message.contains("exceeds maximum size"))
    );

    // Non-directory path triggers dir IO error and preserves previous loaded snapshot!
    let not_a_dir = temp.path().join("not-a-dir-file");
    fs::write(&not_a_dir, "hello")?;
    let preserved = manager.reload_from_dir(&not_a_dir);
    assert!(preserved.preserved_previous);
    assert!(manager.resolve(Some("exec-report")).is_some());

    // Restore valid dir and verify delete removes the primary pack; remove duplicate file too so ID clears.
    assert!(manager.delete_pack("exec-report", &templates_dir)?);
    assert!(manager.resolve(Some("exec-report")).is_some());
    fs::remove_file(templates_dir.join("zzz-dup.toml"))?;
    let _ = manager.reload_from_dir(&templates_dir);
    assert!(manager.resolve(Some("exec-report")).is_none());
    Ok(())
}

#[test]
fn open_policy_global_rejects_stale_revisions() {
    let policy = OpenPolicyGlobal::new();
    let mut disabled = BTreeSet::new();
    disabled.insert("gmark.plugin.pdf".to_owned());

    assert!(policy.apply_snapshot(OpenPolicySnapshot {
        revision: 2,
        disabled_plugins: disabled.clone(),
        ..OpenPolicySnapshot::default()
    }));
    assert_eq!(policy.revision(), 2);
    assert!(!policy.is_plugin_enabled("gmark.plugin.pdf"));
    assert!(policy.is_plugin_enabled("gmark.plugin.markdown"));

    // Older revision must be ignored.
    assert!(!policy.apply_snapshot(OpenPolicySnapshot {
        revision: 1,
        disabled_plugins: BTreeSet::new(),
        ..OpenPolicySnapshot::default()
    }));
    assert_eq!(policy.revision(), 2);
    assert!(!policy.is_plugin_enabled("gmark.plugin.pdf"));
    assert_eq!(policy.disabled_plugins(), disabled);
}

#[test]
fn open_policy_global_set_snapshot_if_changed_bumps_only_on_diff() {
    let mut policy = OpenPolicyGlobal::new();
    let mut disabled = BTreeSet::new();
    disabled.insert("gmark.plugin.typst".to_owned());

    // Identical policy content (even with different revision) is a no-op.
    assert!(!policy.set_snapshot_if_changed(OpenPolicySnapshot::default()));
    assert_eq!(policy.revision(), 0);

    // Changing policy content stores it and bumps revision monotonically.
    assert!(policy.set_snapshot_if_changed(OpenPolicySnapshot {
        revision: 0,
        disabled_plugins: disabled.clone(),
        ..OpenPolicySnapshot::default()
    }));
    assert_eq!(policy.revision(), 1);
    assert!(!policy.is_plugin_enabled("gmark.plugin.typst"));

    // Repeating same content with any revision does not bump revision again.
    assert!(!policy.set_snapshot_if_changed(OpenPolicySnapshot {
        revision: 99,
        disabled_plugins: disabled,
        ..OpenPolicySnapshot::default()
    }));
    assert_eq!(policy.revision(), 1);
}

#[test]
fn preferences_store_concurrent_settings_and_recent_commands_never_clobber() -> Result<()> {
    let temp = TempDir::new()?;
    let dirs = AppDirs::from_root(temp.path());
    let mut store = PreferencesStore::new(AppPreferences::default(), Some(dirs.clone()));

    let observed = Arc::new(Mutex::new(Vec::<u64>::new()));
    let observed_clone = Arc::clone(&observed);
    store.add_listener(move |_, rev| {
        observed_clone.lock().expect("lock").push(rev);
    });

    // Simulate concurrent Settings mutation and command MRU patch before flush.
    let rev1 = store.mutate(|prefs| {
        prefs.editor_font_size = 19;
        prefs.show_hidden_files = false;
    });
    let (flushed_rev, _snap) = store.begin_flush().expect("should begin flush");
    assert_eq!(flushed_rev, rev1);

    // While rev1 is in flight, update recent_editing_commands and another setting!
    let rev2 = store.update_recent_editing_commands(vec![
        "bold".to_owned(),
        "italic".to_owned(),
        "bold".to_owned(),
        "  ".to_owned(),
        "code".to_owned(),
        "link".to_owned(),
        "heading".to_owned(),
        "extra".to_owned(),
    ]);
    assert!(rev2 > rev1);

    // Completing rev1 must keep dirty = true because rev2 arrived during the write!
    store.complete_flush(flushed_rev, true);
    assert!(store.is_dirty());
    assert_eq!(store.persisted_revision(), rev1);

    // Flush now writes the latest combined state without losing either change.
    store.flush_now()?;
    assert!(!store.is_dirty());
    assert_eq!(store.persisted_revision(), rev2);

    let reloaded = read_app_preferences_with_dirs(&dirs)?;
    assert_eq!(reloaded.editor_font_size, 19);
    assert!(!reloaded.show_hidden_files);
    assert_eq!(
        reloaded.recent_editing_commands,
        vec!["bold", "italic", "code", "link", "heading"]
    );
    assert_eq!(*observed.lock().expect("lock"), vec![rev1, rev2]);
    Ok(())
}

#[test]
fn preferences_store_barrier_race_prevents_stale_write_overwrite() -> Result<()> {
    let written_fonts = Arc::new(Mutex::new(Vec::<u8>::new()));
    let written_fonts_cb = Arc::clone(&written_fonts);
    let first_write_started = Arc::new(AtomicBool::new(false));
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));

    let mut store = PreferencesStore::with_persist_callback(AppPreferences::default(), move |p| {
        if !first_write_started.swap(true, Ordering::SeqCst) {
            let _ = started_tx.send(());
            let rx = release_rx.lock().unwrap_or_else(|e| e.into_inner());
            let _ = rx.recv_timeout(Duration::from_secs(5));
        }
        written_fonts_cb
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(p.editor_font_size);
        Ok(())
    });

    let rev1 = store.mutate(|p| {
        p.editor_font_size = 18;
    });
    let bg_snap1 = store.snapshot();
    let bg_handle = store.flush_handle();
    let bg_thread = thread::spawn(move || bg_handle.flush_snapshot(rev1, bg_snap1));

    // Wait until rev=1 is actively inside the persist callback holding the write lock.
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("rev=1 write should start");

    // Mutating rev=2 on the store MUST NOT block on rev=1's in-flight disk write.
    let rev2 = store.mutate(|p| {
        p.editor_font_size = 24;
    });
    assert!(rev2 > rev1);

    // Prepare a stale rev=1 candidate that has not entered the write lock yet.
    let stale_snap1 = AppPreferences {
        editor_font_size: 14,
        ..AppPreferences::default()
    };
    let stale_handle = store.flush_handle();

    // Release rev=1 so rev=2 can acquire the serialized write lock immediately after.
    let _ = release_tx.send(());
    assert!(bg_thread.join().expect("bg thread join")?);

    // Synchronous flush of rev=2 runs strictly after rev=1.
    store.flush_now()?;
    assert_eq!(store.persisted_revision(), rev2);
    assert!(!store.is_dirty());
    assert_eq!(store.last_save_error(), None);

    // Now a delayed background attempt carrying stale rev=1 MUST be skipped entirely.
    assert!(!stale_handle.flush_snapshot(rev1, stale_snap1)?);

    let history = written_fonts.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(*history, vec![18, 24]);
    Ok(())
}

#[test]
fn preferences_store_failure_keeps_dirty_and_retry_clears_error() -> Result<()> {
    let should_fail = Arc::new(AtomicBool::new(true));
    let should_fail_cb = Arc::clone(&should_fail);
    let saved = Arc::new(Mutex::new(None::<AppPreferences>));
    let saved_cb = Arc::clone(&saved);

    let mut store = PreferencesStore::with_persist_callback(AppPreferences::default(), move |p| {
        if should_fail_cb.load(Ordering::SeqCst) {
            bail!("disk full simulated");
        }
        *saved_cb.lock().unwrap_or_else(|e| e.into_inner()) = Some(p.clone());
        Ok(())
    });

    let rev = store.mutate(|p| {
        p.editor_font_size = 22;
    });
    let err = store.flush_now().expect_err("first flush should fail");
    assert!(err.to_string().contains("disk full simulated"));
    assert!(store.is_dirty());
    assert_eq!(store.persisted_revision(), 0);
    assert!(
        store
            .last_save_error()
            .is_some_and(|msg| msg.contains("disk full simulated"))
    );

    // Retry after storage recovers clears both dirty and last_save_error.
    should_fail.store(false, Ordering::SeqCst);
    store.retry_flush_now()?;
    assert!(!store.is_dirty());
    assert_eq!(store.persisted_revision(), rev);
    assert_eq!(store.last_save_error(), None);
    let persisted = saved
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .expect("saved snapshot");
    assert_eq!(persisted.editor_font_size, 22);
    Ok(())
}

#[test]
fn preferences_flush_handle_persists_pending_edits_without_app_context() -> Result<()> {
    let temp = TempDir::new()?;
    let dirs = AppDirs::from_root(temp.path());
    let mut store = PreferencesStore::new(AppPreferences::default(), Some(dirs.clone()));
    let handle = store.flush_handle();

    assert!(!handle.has_dirty());
    let rev = store.mutate(|p| {
        p.editor_font_size = 250; // out of range -> normalized to MAX_EDITOR_FONT_SIZE
        p.editor_content_width = 100; // out of range -> normalized
    });
    assert!(handle.has_dirty());
    assert_eq!(store.current().editor_font_size, MAX_EDITOR_FONT_SIZE);
    assert!(store.current().editor_content_width >= 480);

    // Detached handle flushes synchronously without touching `&mut store`.
    handle.flush_now()?;
    assert!(!handle.has_dirty());
    assert_eq!(handle.last_written_revision(), rev);
    assert_eq!(store.persisted_revision(), rev);
    assert!(!store.is_dirty());

    let reloaded = read_app_preferences_with_dirs(&dirs)?;
    assert_eq!(reloaded.editor_font_size, MAX_EDITOR_FONT_SIZE);

    // Lower bound clamping also holds on subsequent mutations.
    let _ = store.mutate(|p| {
        p.editor_font_size = 1;
    });
    assert_eq!(store.current().editor_font_size, MIN_EDITOR_FONT_SIZE);
    Ok(())
}

#[test]
fn preferences_store_field_level_mutations_never_clobber_each_other() -> Result<()> {
    let temp = TempDir::new()?;
    let dirs = AppDirs::from_root(temp.path());
    let mut store = PreferencesStore::new(AppPreferences::default(), Some(dirs.clone()));

    let _ = store.mutate(|p| {
        p.plugins.disabled.insert("gmark.pdf".to_owned());
        p.plugins.disabled.insert(" gmark.pdf ".to_owned());
        // Core and unknown plugin IDs must be stripped by normalization.
        p.plugins.disabled.insert("gmark.markdown".to_owned());
        p.plugins.disabled.insert("unknown.plugin".to_owned());
    });
    let _ = store.update_recent_editing_commands(vec!["bold".to_owned(), "table".to_owned()]);
    let _ = store.mutate(|p| {
        p.editor_font_size = 20;
    });

    store.flush_now()?;
    let reloaded = read_app_preferences_with_dirs(&dirs)?;
    let expected_disabled: BTreeSet<String> = ["gmark.pdf".to_owned()].into_iter().collect();
    assert_eq!(reloaded.plugins.disabled, expected_disabled);
    assert_eq!(reloaded.recent_editing_commands, vec!["bold", "table"]);
    assert_eq!(reloaded.editor_font_size, 20);
    Ok(())
}
