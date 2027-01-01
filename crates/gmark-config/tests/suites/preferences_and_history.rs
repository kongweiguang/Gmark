// @author kongweiguang

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::Result;
use gmark_config::{
    AccessibilityOverride, AppDirs, AppPreferences, AttachmentDisplayMode, AutoSavePreference,
    DEFAULT_MARKDOWN_STYLE_ID, DocumentLoadingPreferences, ExportEnginePreference,
    ExportPreferences, ImageDisplayMode, MediaDisplayPreferences, ResourceInsertBehavior,
    StartupOpenPreference, StatusBarButton, StatusBarPreferences, SystemVisualPreferences,
    ThemeAppearance, ThemePalette, ThemePreferences, TypstCompileMode, TypstPaperSize,
    TypstPreferences, TypstPreviewAppearance, TypstPreviewFitPreference, TypstSandboxMode,
    VisualAccessibilityPreferences, load_or_create_app_preferences_with_dirs,
    load_or_create_installation_id_with_dirs, read_app_preferences_with_dirs,
    read_recent_files_with_dirs, record_recent_file_with_dirs, remove_recent_file_with_dirs,
    save_app_preferences_with_dirs,
};
use tempfile::TempDir;

fn temporary_dirs() -> Result<(TempDir, AppDirs)> {
    let temporary = TempDir::new()?;
    let dirs = AppDirs::from_root(temporary.path());
    Ok((temporary, dirs))
}

#[test]
fn config_paths_preserve_the_existing_contract() -> Result<()> {
    let (_temporary, dirs) = temporary_dirs()?;
    assert_eq!(dirs.languages_dir(), dirs.config_root().join("languages"));
    assert_eq!(dirs.themes_dir(), dirs.config_root().join("themes"));
    assert_eq!(dirs.styles_dir(), dirs.config_root().join("styles"));
    assert_eq!(dirs.history_file(), dirs.state_root().join(".history"));
    assert_eq!(
        dirs.app_config_file(),
        dirs.config_root().join("config.toml")
    );
    assert_eq!(dirs.recovery_dir(), dirs.state_root().join("recovery"));
    assert_eq!(
        dirs.crash_reports_dir(),
        dirs.state_root().join("crash-reports")
    );
    assert_eq!(dirs.updates_dir(), dirs.cache_root().join("updates"));
    assert_eq!(
        dirs.installation_id_file(),
        dirs.state_root().join("installation-id")
    );
    assert_eq!(
        dirs.workspace_session_file(),
        dirs.state_root().join("workspace-session.json")
    );
    Ok(())
}

/// Ensure new and old preferences round-trip through stable on-disk fields, avoiding loss of user choices during upgrades.
#[test]
fn preferences_round_trip_with_stable_toml_keys() -> Result<()> {
    let (_temporary, dirs) = temporary_dirs()?;
    let preferences = AppPreferences {
        startup_open: StartupOpenPreference::LastOpenedFile,
        default_new_file_format: gmark_config::NewFileFormatPreference::Json,
        auto_check_updates: false,
        default_language_id: "zh-CN".into(),
        theme_appearance: ThemeAppearance::Dark,
        theme_palette: ThemePalette::Obsidian,
        custom_theme_id: Some("nord-dark".into()),
        markdown_style_id: "editorial".into(),
        visual_accessibility: VisualAccessibilityPreferences {
            reduced_motion: AccessibilityOverride::Enabled,
            reduced_transparency: AccessibilityOverride::Disabled,
            high_contrast: AccessibilityOverride::System,
        },
        show_table_headers: false,
        sticky_table_headers: false,
        show_hidden_files: false,
        compact_folders: false,
        image_paste_behavior: ResourceInsertBehavior::CopyToNamedAssetsFolder,
        media_display: MediaDisplayPreferences {
            image_mode: ImageDisplayMode::Card,
            video_audio_mode: AttachmentDisplayMode::Link,
            file_mode: AttachmentDisplayMode::Card,
        },
        auto_save: AutoSavePreference::AfterDelay,
        spell_check: false,
        auto_pair_brackets: false,
        auto_pair_markdown: false,
        code_folding: false,
        soft_wrap: true,
        format_on_save: true,
        editor_font_size: 28,
        editor_line_height_percent: 225,
        editor_content_width: 1840,
        editor_content_width_unlimited: true,
        editor_font_family: "Iosevka".into(),
        show_tab_bar_actions: true,
        recent_editing_commands: vec!["table.insert".into()],
        keybindings: BTreeMap::from([("editor.save".into(), vec!["ctrl-s".into()])]),
        status_bar: StatusBarPreferences {
            enabled: false,
            show_word_count: false,
            show_cursor_position: false,
            show_sidebar_toggle: false,
            show_mode_switch: false,
            custom_buttons: vec![StatusBarButton {
                id: "publish".into(),
                label: "Publish".into(),
                action_id: "app.publish".into(),
            }],
        },
        document_loading: DocumentLoadingPreferences {
            max_resident_mib: Some(64),
        },
        default_view_modes: gmark_config::FormatDefaultModes::default(),
        export: ExportPreferences {
            follow_editor_theme: true,
            engine: ExportEnginePreference::Browser,
            template_id: None,
        },
        typst: TypstPreferences {
            paper_size: TypstPaperSize::Letter,
            allow_package_downloads: true,
            preview_fit_mode: TypstPreviewFitPreference::FitPage,
            compile_mode: TypstCompileMode::Balanced,
            sandbox_mode: TypstSandboxMode::CurrentFileOnly,
            preview_appearance: TypstPreviewAppearance::OriginalPaper,
        },
        plugins: gmark_config::PluginPreferences::default(),
    };

    save_app_preferences_with_dirs(&preferences, &dirs)?;
    assert_eq!(read_app_preferences_with_dirs(&dirs)?, preferences);
    let toml = fs::read_to_string(dirs.app_config_file())?;
    assert!(toml.contains("content_width_unlimited = true"));
    assert!(toml.contains("resource_insert_behavior = \"copy_to_named_assets_folder\""));
    assert!(toml.contains("image_paste_behavior = \"copy_to_named_assets_folder\""));
    assert!(toml.contains("[keybindings]"));
    assert!(toml.contains("[workspace]"));
    assert!(toml.contains("show_hidden_files = false"));
    assert!(toml.contains("compact_folders = false"));
    assert!(toml.contains("sticky_table_headers = false"));
    assert!(toml.contains("soft_wrap = true"));
    assert!(toml.contains("default_new_format = \"json\""));
    assert!(toml.contains("[documents.loading]"));
    assert!(toml.contains("[accessibility]"));
    assert!(toml.contains("reduced_motion = \"enabled\""));
    assert!(toml.contains("custom_theme_id = \"nord-dark\""));
    assert!(toml.contains("markdown_style_id = \"editorial\""));
    assert!(toml.contains("[media_display]"));
    assert!(toml.contains("image_mode = \"card\""));
    assert!(toml.contains("video_audio_mode = \"link\""));
    assert!(toml.contains("file_mode = \"card\""));
    assert!(toml.contains("[export]"));
    assert!(toml.contains("follow_editor_theme = true"));
    assert!(toml.contains("engine = \"browser\""));
    assert!(toml.contains("[typst]"));
    assert!(toml.contains("paper_size = \"letter\""));
    assert!(toml.contains("preview_fit_mode = \"fit_page\""));
    assert!(toml.contains("compile_mode = \"balanced\""));
    assert!(toml.contains("sandbox_mode = \"current_file_only\""));
    Ok(())
}

#[test]
fn media_display_and_open_theme_preferences_preserve_backward_compatibility() -> Result<()> {
    let (_temporary, dirs) = temporary_dirs()?;
    fs::create_dir_all(dirs.config_root())?;
    // Legacy configs missing custom_theme_id, markdown_style_id, and [media_display] safely fall back to default values.
    fs::write(
        dirs.app_config_file(),
        r#"
[theme]
appearance = "light"
palette = "claude"
"#,
    )?;
    let legacy = read_app_preferences_with_dirs(&dirs)?;
    assert_eq!(legacy.theme_appearance, ThemeAppearance::Light);
    assert_eq!(legacy.theme_palette, ThemePalette::Claude);
    assert_eq!(legacy.custom_theme_id, None);
    assert_eq!(legacy.markdown_style_id, DEFAULT_MARKDOWN_STYLE_ID);
    assert_eq!(legacy.effective_theme_id(), "claude");
    assert_eq!(
        legacy.media_display,
        MediaDisplayPreferences {
            image_mode: ImageDisplayMode::Inline,
            video_audio_mode: AttachmentDisplayMode::Card,
            file_mode: AttachmentDisplayMode::Link,
        }
    );

    // Verify that ThemePreferences::effective_theme_id prefers a non-empty custom_theme_id.
    let mut theme_prefs = ThemePreferences {
        appearance: ThemeAppearance::Dark,
        palette: ThemePalette::Fleet,
        custom_theme_id: Some("  my-custom-theme  ".into()),
        markdown_style_id: "compact".into(),
    };
    assert_eq!(theme_prefs.effective_theme_id(), "my-custom-theme");
    theme_prefs.custom_theme_id = Some("   ".into());
    assert_eq!(theme_prefs.effective_theme_id(), "fleet");

    // Verify that invalid values in [media_display] fields fall back independently without corrupting valid fields in the same section.
    fs::write(
        dirs.app_config_file(),
        r#"
[theme]
appearance = "dark"
palette = "paper"
custom_theme_id = "  solarized-dark  "
markdown_style_id = "   "

[media_display]
image_mode = "link"
video_audio_mode = "invalid_mode"
file_mode = "card"
"#,
    )?;
    let partial = read_app_preferences_with_dirs(&dirs)?;
    assert_eq!(partial.custom_theme_id.as_deref(), Some("solarized-dark"));
    assert_eq!(partial.effective_theme_id(), "solarized-dark");
    assert_eq!(partial.markdown_style_id, DEFAULT_MARKDOWN_STYLE_ID);
    assert_eq!(partial.media_display.image_mode, ImageDisplayMode::Link);
    assert_eq!(
        partial.media_display.video_audio_mode,
        AttachmentDisplayMode::Card
    );
    assert_eq!(partial.media_display.file_mode, AttachmentDisplayMode::Card);
    Ok(())
}

#[test]
fn visual_accessibility_invalid_values_fall_back_independently() -> Result<()> {
    let (_temporary, dirs) = temporary_dirs()?;
    fs::create_dir_all(dirs.config_root())?;
    fs::write(
        dirs.app_config_file(),
        r#"
[accessibility]
reduced_motion = "enabled"
reduced_transparency = "invalid"
high_contrast = "disabled"
"#,
    )?;

    let preferences = read_app_preferences_with_dirs(&dirs)?;
    assert_eq!(
        preferences.visual_accessibility,
        VisualAccessibilityPreferences {
            reduced_motion: AccessibilityOverride::Enabled,
            reduced_transparency: AccessibilityOverride::System,
            high_contrast: AccessibilityOverride::Disabled,
        }
    );
    Ok(())
}

#[test]
fn explicit_visual_accessibility_overrides_win_over_system_values() {
    let preferences = VisualAccessibilityPreferences {
        reduced_motion: AccessibilityOverride::Disabled,
        reduced_transparency: AccessibilityOverride::Enabled,
        high_contrast: AccessibilityOverride::System,
    };
    let resolved = preferences.resolve(SystemVisualPreferences {
        reduced_motion: true,
        reduced_transparency: false,
        high_contrast: true,
    });

    assert!(!resolved.reduced_motion);
    assert!(resolved.reduced_transparency);
    assert!(resolved.high_contrast);
}

#[test]
fn preferences_default_and_invalid_values_follow_compatibility_rules() -> Result<()> {
    let (_temporary, dirs) = temporary_dirs()?;
    assert_eq!(
        read_app_preferences_with_dirs(&dirs)?,
        AppPreferences::default()
    );

    fs::create_dir_all(dirs.config_root())?;
    let broken_toml = "this is not valid = [";
    fs::write(dirs.app_config_file(), broken_toml)?;
    assert_eq!(
        read_app_preferences_with_dirs(&dirs)?,
        AppPreferences::default()
    );
    let created = load_or_create_app_preferences_with_dirs(&dirs, "zh-CN")?;
    assert_eq!(created.default_language_id, "zh-CN");
    assert_eq!(
        fs::read_to_string(dirs.app_config_file())?,
        broken_toml,
        "corrupted config.toml must stay untouched when falling back to defaults"
    );

    fs::write(
        dirs.app_config_file(),
        r#"
[language]
default_language_id = "   "

[theme]
appearance = "dark"
palette = "unknown"

[editor]
image_paste_behavior = "copy_to_assets_folder"
font_size = 99
line_height_percent = 121
content_width = 1599
font_family = "  Iosevka\u0001Term  "
recent_editing_commands = ["one", "two", "three", "four", "five", "six"]

[documents.loading]
max_resident_mib = 0
"#,
    )?;
    let preferences = read_app_preferences_with_dirs(&dirs)?;
    assert_eq!(preferences.default_language_id, "en-US");
    assert_eq!(preferences.theme_appearance, ThemeAppearance::Dark);
    assert_eq!(preferences.theme_palette, ThemePalette::GMark);
    assert_eq!(AppPreferences::default().theme_palette, ThemePalette::GMark);
    assert_eq!(ThemePalette::default().as_str(), "gmark");
    assert_eq!(ThemePalette::parse("gmark"), Some(ThemePalette::GMark));
    assert_eq!(
        preferences.image_paste_behavior,
        ResourceInsertBehavior::CopyToAssetsFolder
    );
    assert_eq!(preferences.editor_font_size, 40);
    assert_eq!(preferences.editor_line_height_percent, 120);
    assert_eq!(preferences.editor_content_width, 1600);
    assert!(!preferences.editor_content_width_unlimited);
    assert_eq!(preferences.editor_font_family, "IosevkaTerm");
    assert_eq!(preferences.recent_editing_commands.len(), 5);
    assert!(preferences.document_loading.has_invalid_override());
    assert_eq!(
        preferences.document_loading.policy().max_resident_bytes,
        None
    );
    Ok(())
}

#[test]
fn recent_files_dedupe_trim_and_limit_history() -> Result<()> {
    let (_temporary, dirs) = temporary_dirs()?;
    for index in 0..22 {
        record_recent_file_with_dirs(Path::new(&format!("note-{index}.md")), &dirs)?;
    }
    let recent = read_recent_files_with_dirs(&dirs)?;
    assert_eq!(recent.len(), 20);
    assert_eq!(recent.first(), Some(&PathBuf::from("note-21.md")));
    assert_eq!(recent.last(), Some(&PathBuf::from("note-2.md")));

    let updated = record_recent_file_with_dirs(Path::new("note-10.md"), &dirs)?;
    assert_eq!(updated.first(), Some(&PathBuf::from("note-10.md")));
    assert_eq!(updated.len(), 20);
    let without_ten = remove_recent_file_with_dirs(Path::new("note-10.md"), &dirs)?;
    assert!(!without_ten.contains(&PathBuf::from("note-10.md")));

    fs::write(dirs.history_file(), "  a.md\n\n a.md\n b.md\n")?;
    assert_eq!(
        read_recent_files_with_dirs(&dirs)?,
        vec![PathBuf::from("a.md"), PathBuf::from("b.md")]
    );
    Ok(())
}

#[test]
fn installation_id_is_created_once_and_then_remains_stable() -> Result<()> {
    let (_temporary, dirs) = temporary_dirs()?;
    let first = load_or_create_installation_id_with_dirs(&dirs)?;
    let second = load_or_create_installation_id_with_dirs(&dirs)?;
    assert_eq!(first, second);
    assert_eq!(
        fs::read_to_string(dirs.installation_id_file())?.trim(),
        first.to_string()
    );
    Ok(())
}

#[test]
fn format_default_modes_toml_roundtrip_legacy_compat_and_svg_guard() -> Result<()> {
    use gmark_config::FormatDefaultModes;

    let (_temporary, dirs) = temporary_dirs()?;

    // 1. Default values conform to the spec: Markdown/JSON/JSONL/CSV/TSV are live, SVG is preview, and Typst is split.
    let defaults = FormatDefaultModes::default();
    assert_eq!(defaults.default_mode_for_format("markdown"), "live");
    assert_eq!(defaults.default_mode_for_format("json"), "live");
    assert_eq!(defaults.default_mode_for_format("json_lines"), "live");
    assert_eq!(defaults.default_mode_for_format("csv"), "live");
    assert_eq!(defaults.default_mode_for_format("tsv"), "live");
    assert_eq!(defaults.default_mode_for_format("svg"), "preview");
    assert_eq!(defaults.default_mode_for_format("typst"), "split");
    assert_eq!(defaults.default_mode_for_format("typ"), "split");
    assert_eq!(defaults.default_mode_for_format("image"), "preview");
    assert_eq!(defaults.default_mode_for_format("plain_text"), "source");

    // 2. Legacy config files missing the [default_view_modes] section are fully backward compatible and fall back to defaults.
    let legacy_toml = "[startup]\nopen = \"new_file\"\n[editor]\nfont_size = 18\n";
    fs::write(dirs.app_config_file(), legacy_toml)?;
    let loaded_legacy = read_app_preferences_with_dirs(&dirs)?;
    assert_eq!(loaded_legacy.editor_font_size, 18);
    assert_eq!(
        loaded_legacy.default_view_modes,
        FormatDefaultModes::default()
    );

    // 3. Valid config TOML serialization/deserialization round-trips exactly.
    let custom = AppPreferences {
        default_view_modes: FormatDefaultModes {
            markdown: "split".into(),
            json: "source".into(),
            jsonl: "preview".into(),
            csv_tsv: "split".into(),
            svg: "split".into(),
            typst: "preview".into(),
        },
        ..AppPreferences::default()
    };
    save_app_preferences_with_dirs(&custom, &dirs)?;
    let loaded_custom = read_app_preferences_with_dirs(&dirs)?;
    assert_eq!(loaded_custom.default_view_modes, custom.default_view_modes);

    // 4. Invalid fields fall back independently and safely; in particular SVG/Typst strictly forbid live and must fall back to preview / split respectively.
    let invalid_toml = r#"
[default_view_modes]
markdown = "SOURCE"
json = "invalid-mode"
jsonl = "split"
csv_tsv = "preview"
svg = "live"
typst = "live"
"#;
    fs::write(dirs.app_config_file(), invalid_toml)?;
    let loaded_invalid = read_app_preferences_with_dirs(&dirs)?;
    assert_eq!(loaded_invalid.default_view_modes.markdown, "source");
    assert_eq!(loaded_invalid.default_view_modes.json, "live");
    assert_eq!(loaded_invalid.default_view_modes.jsonl, "split");
    assert_eq!(loaded_invalid.default_view_modes.csv_tsv, "preview");
    assert_eq!(loaded_invalid.default_view_modes.svg, "preview");
    assert_eq!(loaded_invalid.default_view_modes.typst, "split");
    assert_eq!(
        loaded_invalid
            .default_view_modes
            .default_mode_for_format("svg"),
        "preview"
    );
    assert_eq!(
        loaded_invalid
            .default_view_modes
            .default_mode_for_format("typst"),
        "split"
    );

    // When directly constructing in-memory structures with invalid fields, the query methods fall back safely as well.
    let raw_struct = FormatDefaultModes {
        markdown: "bogus".into(),
        json: "split".into(),
        jsonl: "".into(),
        csv_tsv: "source".into(),
        svg: "live".into(),
        typst: "live".into(),
    };
    assert_eq!(raw_struct.default_mode_for_format("markdown"), "live");
    assert_eq!(raw_struct.default_mode_for_format("json"), "split");
    assert_eq!(raw_struct.default_mode_for_format("json_lines"), "live");
    assert_eq!(raw_struct.default_mode_for_format("csv"), "source");
    assert_eq!(raw_struct.default_mode_for_format("tsv"), "source");
    assert_eq!(raw_struct.default_mode_for_format("svg"), "preview");
    assert_eq!(raw_struct.default_mode_for_format("typst"), "split");
    Ok(())
}

#[test]
fn default_new_file_format_defaults_round_trip_aliases_and_fallback() -> Result<()> {
    use gmark_config::NewFileFormatPreference;
    use gmark_document_core::FormatId;

    let (_temporary, dirs) = temporary_dirs()?;

    // 1. The default value must be Markdown.
    let defaults = AppPreferences::default();
    assert_eq!(
        defaults.default_new_file_format,
        NewFileFormatPreference::Markdown
    );
    assert_eq!(
        defaults.default_new_file_format.to_format_id(),
        FormatId::MARKDOWN
    );

    // 2. Legacy config files missing [documents].default_new_format safely fall back to Markdown.
    let legacy_toml =
        "[startup]\nopen = \"new_file\"\n[documents.loading]\nmax_resident_mib = 32\n";
    fs::write(dirs.app_config_file(), legacy_toml)?;
    let loaded_legacy = read_app_preferences_with_dirs(&dirs)?;
    assert_eq!(
        loaded_legacy.default_new_file_format,
        NewFileFormatPreference::Markdown
    );
    assert_eq!(loaded_legacy.document_loading.max_resident_mib, Some(32));

    // 3. All 7 built-in formats round-trip persistently and map strictly consistently with FormatId.
    assert_eq!(NewFileFormatPreference::all().len(), 7);
    let expected = [
        (NewFileFormatPreference::Markdown, FormatId::MARKDOWN),
        (NewFileFormatPreference::PlainText, FormatId::PLAIN_TEXT),
        (NewFileFormatPreference::Json, FormatId::JSON),
        (NewFileFormatPreference::JsonLines, FormatId::JSON_LINES),
        (NewFileFormatPreference::Csv, FormatId::CSV),
        (NewFileFormatPreference::Tsv, FormatId::TSV),
        (NewFileFormatPreference::Typst, FormatId::new("typst")),
    ];
    for (pref, format_id) in expected {
        assert_eq!(pref.to_format_id(), format_id);
        let custom = AppPreferences {
            default_new_file_format: pref,
            ..AppPreferences::default()
        };
        save_app_preferences_with_dirs(&custom, &dirs)?;
        let loaded = read_app_preferences_with_dirs(&dirs)?;
        assert_eq!(loaded.default_new_file_format, pref);
    }

    // 4. Lenient alias resolution and safe fallback of invalid values to Markdown.
    assert_eq!(
        NewFileFormatPreference::parse("MD"),
        NewFileFormatPreference::Markdown
    );
    assert_eq!(
        NewFileFormatPreference::parse("txt"),
        NewFileFormatPreference::PlainText
    );
    assert_eq!(
        NewFileFormatPreference::parse("jsonl"),
        NewFileFormatPreference::JsonLines
    );
    assert_eq!(
        NewFileFormatPreference::parse("ndjson"),
        NewFileFormatPreference::JsonLines
    );
    assert_eq!(
        NewFileFormatPreference::parse("typ"),
        NewFileFormatPreference::Typst
    );
    assert_eq!(
        NewFileFormatPreference::parse("TYPST"),
        NewFileFormatPreference::Typst
    );
    assert_eq!(
        NewFileFormatPreference::parse("pdf"),
        NewFileFormatPreference::Markdown
    );
    assert_eq!(
        NewFileFormatPreference::parse("unknown-format"),
        NewFileFormatPreference::Markdown
    );

    let invalid_toml = "[documents]\ndefault_new_format = \"binary_unsupported\"\n";
    fs::write(dirs.app_config_file(), invalid_toml)?;
    let loaded_invalid = read_app_preferences_with_dirs(&dirs)?;
    assert_eq!(
        loaded_invalid.default_new_file_format,
        NewFileFormatPreference::Markdown
    );
    Ok(())
}

#[test]
fn theme_appearance_and_palette_fall_back_independently() -> Result<()> {
    let (_temporary, dirs) = temporary_dirs()?;
    fs::create_dir_all(dirs.config_root())?;

    fs::write(
        dirs.app_config_file(),
        "[theme]\nappearance = \"dark\"\npalette = \"nonexistent\"\n",
    )?;
    let invalid_palette = read_app_preferences_with_dirs(&dirs)?;
    assert_eq!(invalid_palette.theme_appearance, ThemeAppearance::Dark);
    assert_eq!(invalid_palette.theme_palette, ThemePalette::GMark);

    fs::write(
        dirs.app_config_file(),
        "[theme]\nappearance = \"nonexistent\"\npalette = \"claude\"\n",
    )?;
    let invalid_appearance = read_app_preferences_with_dirs(&dirs)?;
    assert_eq!(invalid_appearance.theme_appearance, ThemeAppearance::System);
    assert_eq!(invalid_appearance.theme_palette, ThemePalette::Claude);
    Ok(())
}

#[test]
fn export_preferences_defaults_legacy_compat_and_independent_fallback() -> Result<()> {
    let (_temporary, dirs) = temporary_dirs()?;
    fs::create_dir_all(dirs.config_root())?;

    // 1. Follow-theme coloring is off by default, and the engine defaults to Typst.
    let defaults = AppPreferences::default();
    assert!(!defaults.export.follow_editor_theme);
    assert_eq!(defaults.export.engine, ExportEnginePreference::Typst);

    // 2. Legacy config files without an [export] section safely fall back to defaults.
    fs::write(dirs.app_config_file(), "[startup]\nopen = \"new_file\"\n")?;
    let legacy = read_app_preferences_with_dirs(&dirs)?;
    assert_eq!(legacy.export, ExportPreferences::default());

    // 3. Fields inside [export] fall back independently without corrupting one another.
    fs::write(
        dirs.app_config_file(),
        "[export]\nfollow_editor_theme = true\nengine = \"unknown_engine\"\n",
    )?;
    let bad_engine = read_app_preferences_with_dirs(&dirs)?;
    assert!(bad_engine.export.follow_editor_theme);
    assert_eq!(bad_engine.export.engine, ExportEnginePreference::Typst);

    fs::write(
        dirs.app_config_file(),
        "[export]\nfollow_editor_theme = \"not-a-bool\"\nengine = \"BROWSER\"\n",
    )?;
    let bad_bool = read_app_preferences_with_dirs(&dirs)?;
    assert!(!bad_bool.export.follow_editor_theme);
    assert_eq!(bad_bool.export.engine, ExportEnginePreference::Browser);
    Ok(())
}

/// Ensure legacy and corrupted configs do not accidentally enable the network, and verify that the choice persists.
#[test]
fn typst_preferences_defaults_legacy_compat_and_independent_fallback() -> Result<()> {
    let (_temporary, dirs) = temporary_dirs()?;
    fs::create_dir_all(dirs.config_root())?;

    // 1. Default values and enum metadata conform to the contract.
    let defaults = AppPreferences::default().typst;
    assert!(!defaults.allow_package_downloads);
    assert_eq!(defaults.paper_size, TypstPaperSize::A4);
    assert_eq!(
        defaults.preview_fit_mode,
        TypstPreviewFitPreference::FitWidth
    );
    assert_eq!(defaults.compile_mode, TypstCompileMode::Realtime);
    assert_eq!(defaults.sandbox_mode, TypstSandboxMode::Workspace);
    assert_eq!(TypstPaperSize::A4.typst_paper_name(), "a4");
    assert_eq!(TypstPaperSize::Letter.typst_paper_name(), "us-letter");
    assert_eq!(TypstPaperSize::A5.typst_paper_name(), "a5");
    assert_eq!(TypstCompileMode::Realtime.debounce_ms(), Some(120));
    assert_eq!(TypstCompileMode::Balanced.debounce_ms(), Some(350));
    assert_eq!(TypstCompileMode::OnSave.debounce_ms(), None);

    // 2. Legacy config files missing the [typst] section are fully backward compatible and fall back to defaults.
    fs::write(dirs.app_config_file(), "[startup]\nopen = \"new_file\"\n")?;
    let legacy = read_app_preferences_with_dirs(&dirs)?;
    assert_eq!(legacy.typst, TypstPreferences::default());

    // 3. Fields inside [typst] fall back independently; invalid fields do not corrupt other valid fields.
    fs::write(
        dirs.app_config_file(),
        r#"
[typst]
paper_size = "A5"
preview_fit_mode = "unknown_fit"
compile_mode = "on_save"
sandbox_mode = "invalid_sandbox"
preview_appearance = "invalid_tone"
allow_package_downloads = "true"
"#,
    )?;
    let partial = read_app_preferences_with_dirs(&dirs)?;
    assert!(!partial.typst.allow_package_downloads);
    assert_eq!(partial.typst.paper_size, TypstPaperSize::A5);
    assert_eq!(
        partial.typst.preview_fit_mode,
        TypstPreviewFitPreference::FitWidth
    );
    assert_eq!(partial.typst.compile_mode, TypstCompileMode::OnSave);
    assert_eq!(partial.typst.sandbox_mode, TypstSandboxMode::Workspace);
    assert_eq!(
        partial.typst.preview_appearance,
        TypstPreviewAppearance::FollowTheme
    );

    // 4. All enum variants round-trip serialization consistently.
    let custom = AppPreferences {
        typst: TypstPreferences {
            paper_size: TypstPaperSize::A5,
            preview_fit_mode: TypstPreviewFitPreference::ActualSize,
            allow_package_downloads: true,
            compile_mode: TypstCompileMode::OnSave,
            sandbox_mode: TypstSandboxMode::CurrentFileOnly,
            preview_appearance: TypstPreviewAppearance::OriginalPaper,
        },
        ..AppPreferences::default()
    };
    save_app_preferences_with_dirs(&custom, &dirs)?;
    let reloaded = read_app_preferences_with_dirs(&dirs)?;
    assert_eq!(reloaded.typst, custom.typst);
    Ok(())
}

/// Verify that the sticky header preference is on by default, supports boolean round-trips, and is backward compatible as enabled when legacy configs lack the key.
#[test]
fn sticky_table_headers_round_trips_and_defaults_for_legacy_toml() -> Result<()> {
    let (_temporary, dirs) = temporary_dirs()?;
    assert!(AppPreferences::default().sticky_table_headers);

    fs::create_dir_all(dirs.config_root())?;
    fs::write(
        dirs.app_config_file(),
        "[editor]\nshow_table_headers = false\n",
    )?;
    let legacy = read_app_preferences_with_dirs(&dirs)?;
    assert!(!legacy.show_table_headers);
    assert!(legacy.sticky_table_headers);

    for enabled in [true, false] {
        let prefs = AppPreferences {
            sticky_table_headers: enabled,
            ..AppPreferences::default()
        };
        save_app_preferences_with_dirs(&prefs, &dirs)?;
        let reloaded = read_app_preferences_with_dirs(&dirs)?;
        assert_eq!(reloaded.sticky_table_headers, enabled);
        let toml = fs::read_to_string(dirs.app_config_file())?;
        assert!(toml.contains(&format!("sticky_table_headers = {enabled}")));
    }
    Ok(())
}

/// Verify that the default word-wrap preference is off by default, supports boolean round-trips, and safely falls back to disabled when legacy configs lack the key.
#[test]
fn soft_wrap_round_trips_and_defaults_for_legacy_toml() -> Result<()> {
    let (_temporary, dirs) = temporary_dirs()?;
    assert!(!AppPreferences::default().soft_wrap);

    fs::create_dir_all(dirs.config_root())?;
    fs::write(dirs.app_config_file(), "[editor]\ncode_folding = false\n")?;
    let legacy = read_app_preferences_with_dirs(&dirs)?;
    assert!(!legacy.code_folding);
    assert!(!legacy.soft_wrap);

    for enabled in [true, false] {
        let prefs = AppPreferences {
            soft_wrap: enabled,
            ..AppPreferences::default()
        };
        save_app_preferences_with_dirs(&prefs, &dirs)?;
        let reloaded = read_app_preferences_with_dirs(&dirs)?;
        assert_eq!(reloaded.soft_wrap, enabled);
        let toml = fs::read_to_string(dirs.app_config_file())?;
        assert!(toml.contains(&format!("soft_wrap = {enabled}")));
    }
    Ok(())
}
