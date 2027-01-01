// @author kongweiguang

//! External theme packages, Markdown style packages, `ColorValue` encoding/decoding, security validation, and `ThemeManager` hot reload testing.

use std::fs;

use anyhow::Result;
use gmark_ui::theme::{
    ColorValue, MAX_PACK_BYTES, MarkdownStylePack, MarkdownStyleRegistry, PackError, Theme,
    ThemeAppearance, ThemeManager, ThemePack, ThemePackAppearance, ThemePackRegistry,
};
use gpui::{Hsla, Rgba, WindowAppearance};
use tempfile::TempDir;

#[test]
fn color_value_parses_hex_rgba_legacy_hsla_and_round_trips() -> Result<()> {
    // #RGB / #RGBA / #RRGGBB / #RRGGBBAA / rgb() / rgba()
    let short_rgb = ColorValue::parse("#0f8")?;
    assert_eq!(short_rgb.to_rgba8(), (0x00, 0xff, 0x88, 0xff));
    assert_eq!(short_rgb.to_hex_string(), "#00FF88");

    let short_rgba = ColorValue::parse("#1234")?;
    assert_eq!(short_rgba.to_rgba8(), (0x11, 0x22, 0x33, 0x44));
    assert_eq!(short_rgba.to_hex_string(), "#11223344");

    let full_hex = ColorValue::parse("#1e2026")?;
    assert_eq!(full_hex.to_hex_string(), "#1E2026");

    let alpha_hex = ColorValue::parse("#2563eb80")?;
    assert_eq!(alpha_hex.to_rgba8(), (0x25, 0x63, 0xeb, 0x80));
    assert_eq!(alpha_hex.to_hex_string(), "#2563EB80");

    let rgba_text = ColorValue::parse("rgba(30, 32, 38, 0.5)")?;
    assert_eq!(rgba_text.to_rgba8(), (30, 32, 38, 128));
    assert_eq!(rgba_text.to_hex_string(), "#1E202680");

    let rgb_text = ColorValue::parse("rgb(220, 225, 234)")?;
    assert_eq!(rgb_text.to_hex_string(), "#DCE1EA");

    // The serialize always results in a standard #RRGGBB or #RRGGBBAA string.
    let opaque_json = serde_json::to_string(&full_hex)?;
    assert_eq!(opaque_json, "\"#1E2026\"");
    let alpha_json = serde_json::to_string(&alpha_hex)?;
    assert_eq!(alpha_json, "\"#2563EB80\"");

    // The deserialize of the compatible historical {h, s, l, a} JSON object can be converted to gpui::Hsla without loss.
    let legacy_hsla = Hsla::from(Rgba {
        r: 37.0 / 255.0,
        g: 99.0 / 255.0,
        b: 235.0 / 255.0,
        a: 1.0,
    });
    let legacy_json = serde_json::to_string(&legacy_hsla)?;
    let restored: ColorValue = serde_json::from_str(&legacy_json)?;
    assert_eq!(restored.to_rgba8(), (37, 99, 235, 255));
    let round_tripped_hsla: Hsla = restored.into();
    assert_eq!(
        ColorValue::from(round_tripped_hsla).to_hex_string(),
        "#2563EB"
    );

    // The validate process for 12 sets of built-in theme key colors shows no precision loss during round trips.
    for theme in [
        Theme::gmark_dark(),
        Theme::gmark_light(),
        Theme::paper_dark(),
        Theme::paper_light(),
        Theme::xcode_dark(),
        Theme::xcode_light(),
        Theme::fleet_dark(),
        Theme::fleet_light(),
        Theme::obsidian_dark(),
        Theme::obsidian_light(),
        Theme::claude_dark(),
        Theme::claude_light(),
    ] {
        for hsla in [
            theme.colors.editor_background,
            theme.colors.text_default,
            theme.colors.text_link,
            theme.colors.workbench.accent,
            theme.colors.selection,
        ] {
            let cv = ColorValue::from_hsla(hsla);
            let parsed = ColorValue::parse(&cv.to_hex_string())?;
            assert_eq!(parsed.to_rgba8(), cv.to_rgba8());
        }
    }

    // Reject any illegal formats or out-of-bounds parameters.
    assert!(ColorValue::parse("not-a-color").is_err());
    assert!(ColorValue::parse("#12345").is_err());
    assert!(ColorValue::parse("#GGGGGG").is_err());
    assert!(ColorValue::parse("rgba(300, 0, 0, 1.0)").is_err());
    assert!(ColorValue::parse("rgba(10, 20, 30, 1.5)").is_err());
    assert!(ColorValue::parse("rgba(10, 20, 30, -0.1)").is_err());
    Ok(())
}

#[test]
fn builtin_markdown_style_packs_load_and_resolve_inheritance() -> Result<()> {
    let registry = MarkdownStyleRegistry::with_builtins();
    let ids: Vec<String> = registry.summaries().into_iter().map(|s| s.id).collect();
    assert!(ids.contains(&"default".to_owned()));
    assert!(ids.contains(&"editorial".to_owned()));
    assert!(ids.contains(&"compact".to_owned()));

    let default_tokens = registry.resolve_tokens("default")?;
    let editorial_tokens = registry.resolve_tokens("editorial")?;
    let compact_tokens = registry.resolve_tokens("compact")?;

    assert_eq!(default_tokens.typography.text_size, 16.0);
    assert_eq!(default_tokens.layout.content_max_width, 1200.0);

    // Editorial inherits from the default setting, increasing the row height and reducing the column width for magazine-style reading. H6 elements that have not been overwritten will still use the default settings.
    assert_eq!(editorial_tokens.typography.text_size, 17.5);
    assert_eq!(editorial_tokens.typography.text_line_height, 1.78);
    assert_eq!(editorial_tokens.layout.content_max_width, 820.0);
    assert_eq!(editorial_tokens.typography.h6, default_tokens.typography.h6);

    // Compact: high-density formatting.
    assert_eq!(compact_tokens.typography.text_size, 14.5);
    assert_eq!(compact_tokens.layout.content_max_width, 1360.0);
    assert_eq!(compact_tokens.blocks.table_cell_min_height, 32.0);
    Ok(())
}

#[test]
fn theme_pack_supports_json_toml_extends_and_embedded_style() -> Result<()> {
    let mut registry = ThemePackRegistry::with_builtins();
    assert!(registry.contains("gmark-dark"));
    assert!(registry.contains("gmark-light"));
    assert!(registry.contains("paper-dark"));
    assert!(registry.contains("nord-dark"));
    assert!(registry.contains("solarized-light"));
    assert!(registry.contains("solarized-dark"));

    // Built-in JSON preset allows lossless expansion.
    let nord = registry.resolve_theme("nord-dark")?;
    assert_eq!(nord.name, "Nord Dark");
    assert_eq!(
        ColorValue::from_hsla(nord.colors.editor_background).to_hex_string(),
        "#2E3440"
    );

    // The JSON theme package only overrides two colors; the rest are inherited from paper-dark.
    let json_pack = ThemePack::from_json_str(
        r##"{
            "schema_version": 1,
            "id": "midnight-ink",
            "name": "Midnight Ink",
            "author": "Tester",
            "appearance": "dark",
            "extends": "paper-dark",
            "colors": {
                "editor": {
                    "background": "#0F172A",
                    "text_link": "#38BDF8"
                }
            }
        }"##,
    )?;
    registry.register_user_pack(json_pack)?;
    let midnight = registry.resolve_theme("midnight-ink")?;
    let paper_dark = Theme::paper_dark();
    assert_eq!(
        ColorValue::from_hsla(midnight.colors.editor_background).to_hex_string(),
        "#0F172A"
    );
    assert_eq!(
        ColorValue::from_hsla(midnight.colors.text_link).to_hex_string(),
        "#38BDF8"
    );
    assert_eq!(midnight.colors.text_default, paper_dark.colors.text_default);

    // The TOML theme package supports both overwriting of colors groups and embedding Markdown-style formatting.
    let toml_pack = ThemePack::from_toml_str(
        r##"
schema_version = 1
id = "warm-sepia"
name = "Warm Sepia"
author = "Tester"
appearance = "light"
extends = "paper-light"

[colors.editor]
background = "#FBF3E4"
text_default = "#2C241B"

[colors.syntax]
code_syntax_keyword = "#9B3B1E"

[markdown_style.layout]
content_max_width = 900.0
editor_padding = 32.0
"##,
    )?;
    assert_eq!(toml_pack.appearance, ThemePackAppearance::Light);
    registry.register_user_pack(toml_pack)?;
    let sepia = registry.resolve_theme("warm-sepia")?;
    assert_eq!(
        ColorValue::from_hsla(sepia.colors.editor_background).to_hex_string(),
        "#FBF3E4"
    );
    assert_eq!(
        ColorValue::from_hsla(sepia.colors.code_syntax_keyword).to_hex_string(),
        "#9B3B1E"
    );
    assert_eq!(sepia.markdown_style.layout.content_max_width, 900.0);
    assert_eq!(sepia.dimensions.centered_max_width, 900.0);
    assert_eq!(sepia.dimensions.editor_padding, 32.0);
    Ok(())
}

#[test]
fn pack_security_rejects_cycles_missing_base_bad_id_and_oversized_files() -> Result<()> {
    let temp = TempDir::new()?;

    // 1. Theme packages larger than 256 KiB are rejected during both parsing and reading processes.
    let oversized_text = format!(
        r#"{{"schema_version":1,"id":"huge","name":"{}","appearance":"dark"}}"#,
        "A".repeat(MAX_PACK_BYTES + 64)
    );
    assert!(matches!(
        ThemePack::from_json_str(&oversized_text),
        Err(PackError::SizeLimitExceeded { .. })
    ));
    let oversized_path = temp.path().join("huge.json");
    fs::write(&oversized_path, &oversized_text)?;
    assert!(matches!(
        ThemePack::from_file(&oversized_path),
        Err(PackError::SizeLimitExceeded { .. })
    ));
    assert!(matches!(
        MarkdownStylePack::from_file(&oversized_path),
        Err(PackError::SizeLimitExceeded { .. })
    ));

    // 2. The path traversal ID has been rejected.
    let bad_id_json = r#"{"schema_version":1,"id":"../escape","name":"Bad","appearance":"dark"}"#;
    assert!(matches!(
        ThemePack::from_json_str(bad_id_json),
        Err(PackError::InvalidId { .. })
    ));

    // 3. Theme packages inherit from self-loop and bidirectional loops, which means they are not intercepted, and thus no stack overflow or panic occurs.
    let themes_dir = temp.path().join("themes");
    fs::create_dir_all(&themes_dir)?;
    fs::write(
        themes_dir.join("self-cycle.json"),
        r#"{"schema_version":1,"id":"self-cycle","name":"Self","appearance":"dark","extends":"self-cycle"}"#,
    )?;
    fs::write(
        themes_dir.join("cycle-a.json"),
        r#"{"schema_version":1,"id":"cycle-a","name":"A","appearance":"dark","extends":"cycle-b"}"#,
    )?;
    fs::write(
        themes_dir.join("cycle-b.json"),
        r#"{"schema_version":1,"id":"cycle-b","name":"B","appearance":"dark","extends":"cycle-a"}"#,
    )?;
    let mut theme_registry = ThemePackRegistry::with_builtins();
    theme_registry.reload_from_dir(Some(&themes_dir));
    assert!(!theme_registry.contains("self-cycle"));
    assert!(!theme_registry.contains("cycle-a"));
    assert!(!theme_registry.contains("cycle-b"));
    assert!(
        theme_registry
            .diagnostics()
            .iter()
            .any(|diag| diag.message.contains("cyclic pack inheritance"))
    );

    // 4. Both the inheritance of style packages through loops, as well as the absence of base classes, are intercepted and logged for diagnostic purposes.
    let styles_dir = temp.path().join("styles");
    fs::create_dir_all(&styles_dir)?;
    fs::write(
        styles_dir.join("loop-a.toml"),
        "schema_version = 1\nid = \"loop-a\"\nname = \"Loop A\"\nextends = \"loop-b\"\n",
    )?;
    fs::write(
        styles_dir.join("loop-b.toml"),
        "schema_version = 1\nid = \"loop-b\"\nname = \"Loop B\"\nextends = \"loop-a\"\n",
    )?;
    fs::write(
        styles_dir.join("orphan.json"),
        r#"{"schema_version":1,"id":"orphan","name":"Orphan","extends":"nonexistent-base"}"#,
    )?;
    let mut style_registry = MarkdownStyleRegistry::with_builtins();
    style_registry.reload_from_dir(Some(&styles_dir));
    assert!(style_registry.summary("loop-a").is_none());
    assert!(style_registry.summary("loop-b").is_none());
    assert!(style_registry.summary("orphan").is_none());
    assert_eq!(style_registry.diagnostics().len(), 3);
    assert!(style_registry.summary("default").is_some());
    Ok(())
}

#[test]
fn theme_manager_import_export_open_ids_and_hot_reload() -> Result<()> {
    let temp = TempDir::new()?;
    let themes_dir = temp.path().join("themes");
    let styles_dir = temp.path().join("styles");
    let staging_dir = temp.path().join("staging");
    fs::create_dir_all(&staging_dir)?;

    let mut manager =
        ThemeManager::with_pack_dirs(Some(themes_dir.clone()), Some(styles_dir.clone()));

    // The built-in list includes 12 default settings and 3 custom JSON preset options. The style list also contains 3 built-in preset options.
    assert!(manager.available_themes().len() >= 15);
    assert_eq!(manager.available_markdown_styles().len(), 3);

    // Open ID switching: The specific ID and clan name are automatically determined based on the lightness/darkness of the corresponding elements.
    assert!(manager.set_theme_by_id("nord-dark", ThemeAppearance::Dark)?);
    assert_eq!(manager.current_theme_id(), "nord-dark");
    assert_eq!(manager.custom_theme_id(), Some("nord-dark"));

    assert!(manager.set_theme_by_id("solarized", ThemeAppearance::Light)?);
    assert_eq!(manager.current_theme_id(), "solarized-light");
    assert!(manager.set_theme_by_id("solarized", ThemeAppearance::System)?);
    assert_eq!(manager.current_theme_id(), "solarized-dark");
    assert!(manager.update_system_appearance(WindowAppearance::Light));
    assert_eq!(manager.current_theme_id(), "solarized-light");
    assert!(manager.update_system_appearance(WindowAppearance::Dark));
    assert_eq!(manager.current_theme_id(), "solarized-dark");

    // Switch to the Markdown style package and verify that the user's explicit formatting is still retained after the switch.
    manager.set_editor_content_width(1_040);
    assert!(manager.set_markdown_style_by_id("editorial")?);
    assert_eq!(manager.current_markdown_style_id(), "editorial");
    assert_eq!(manager.current().markdown_style.typography.text_size, 17.5);
    assert_eq!(manager.current().dimensions.centered_max_width, 1_040.0);

    // Export the current theme as a human-readable Hex JSON format, and then import it back with a new ID.
    let exported_theme_json = manager.export_active_theme_json()?;
    assert!(exported_theme_json.contains("\"#002B36\""));
    let mut exported_pack = ThemePack::from_json_str(&exported_theme_json)?;
    exported_pack.id = "my-exported-theme".to_owned();
    exported_pack.name = "My Exported Theme".to_owned();
    let import_theme_src = staging_dir.join("my-exported-theme.json");
    fs::write(&import_theme_src, exported_pack.to_json_pretty()?)?;

    let imported_theme = manager.import_theme_file(&import_theme_src, &themes_dir)?;
    assert_eq!(imported_theme.id, "my-exported-theme");
    assert!(themes_dir.join("my-exported-theme.json").is_file());
    assert!(manager.set_theme_by_id("my-exported-theme", ThemeAppearance::Dark)?);
    assert_eq!(manager.current().name, "My Exported Theme");

    // Export the current style package and import it with a new ID for round trips.
    let exported_style_json = manager.export_active_style_json()?;
    let mut style_pack = MarkdownStylePack::from_json_str(&exported_style_json)?;
    style_pack.id = "my-custom-style".to_owned();
    style_pack.name = "My Custom Style".to_owned();
    style_pack.layout.editor_padding = Some(40.0);
    let import_style_src = staging_dir.join("my-custom-style.json");
    fs::write(&import_style_src, style_pack.to_json_pretty()?)?;

    let imported_style = manager.import_style_file(&import_style_src, &styles_dir)?;
    assert_eq!(imported_style.id, "my-custom-style");
    assert!(manager.set_markdown_style_by_id("my-custom-style")?);
    assert_eq!(manager.current().dimensions.editor_padding, 40.0);

    // Hot reload: The edited theme files are activated immediately after calling reload_user_packs.
    let live_theme_path = themes_dir.join("my-exported-theme.json");
    fs::write(
        &live_theme_path,
        r##"{
            "schema_version": 1,
            "id": "my-exported-theme",
            "name": "My Reloaded Theme",
            "appearance": "dark",
            "extends": "paper-dark",
            "colors": {
                "editor": {
                    "background": "#123456"
                }
            }
        }"##,
    )?;
    assert!(manager.reload_user_packs());
    assert_eq!(manager.current().name, "My Reloaded Theme");
    assert_eq!(
        ColorValue::from_hsla(manager.current().colors.editor_background).to_hex_string(),
        "#123456"
    );

    // Hot backup fault tolerance: It can handle bad files without crashing and records the diagnosis; after deleting the current custom theme file, it will safely fallback to the built-in theme.
    fs::write(themes_dir.join("broken.json"), "{ invalid json")?;
    fs::remove_file(&live_theme_path)?;
    assert!(manager.reload_user_packs());
    assert!(!manager.theme_diagnostics().is_empty());
    assert_ne!(manager.current_theme_id(), "my-exported-theme");
    assert_eq!(manager.custom_theme_id(), None);
    Ok(())
}

#[test]
fn style_pack_and_theme_pack_reject_non_finite_or_out_of_range_floats() {
    let nan_style = "\
schema_version = 1
id = \"bad-nan\"
name = \"Bad NaN\"

[typography]
text_size = nan
";
    assert!(matches!(
        MarkdownStylePack::from_toml_str(nan_style),
        Err(PackError::Parse { .. })
    ));

    let inf_style = "\
schema_version = 1
id = \"bad-inf\"
name = \"Bad Inf\"

[layout]
content_max_width = inf
";
    assert!(matches!(
        MarkdownStylePack::from_toml_str(inf_style),
        Err(PackError::Parse { .. })
    ));

    let negative_padding = "\
schema_version = 1
id = \"bad-neg\"
name = \"Bad Negative\"

[blocks]
callout_radius = -4.0
";
    assert!(matches!(
        MarkdownStylePack::from_toml_str(negative_padding),
        Err(PackError::Parse { .. })
    ));

    let embedded_nan_theme = "\
schema_version = 1
id = \"bad-theme-style\"
name = \"Bad Theme Style\"
appearance = \"dark\"

[markdown_style.typography.h1]
size = inf
";
    assert!(matches!(
        ThemePack::from_toml_str(embedded_nan_theme),
        Err(PackError::Parse { .. })
    ));
}

#[test]
fn importing_same_id_in_new_format_removes_stale_sibling_extension_file() -> Result<()> {
    let temp = TempDir::new()?;
    let themes_dir = temp.path().join("themes");
    let styles_dir = temp.path().join("styles");
    let staging_dir = temp.path().join("staging");
    fs::create_dir_all(&staging_dir)?;

    let mut manager =
        ThemeManager::with_pack_dirs(Some(themes_dir.clone()), Some(styles_dir.clone()));

    let theme_toml = staging_dir.join("dual-theme.toml");
    fs::write(
        &theme_toml,
        "schema_version = 1\nid = \"dual-theme\"\nname = \"Old TOML Theme\"\nappearance = \"dark\"\nextends = \"paper-dark\"\n",
    )?;
    manager.import_theme_file(&theme_toml, &themes_dir)?;
    assert!(themes_dir.join("dual-theme.toml").is_file());

    // Import another.json file with the same ID. The old.toml file must be cleaned up to prevent overwriting of the new theme due to dictionary order reloading.
    let theme_json = staging_dir.join("dual-theme.json");
    fs::write(
        &theme_json,
        r#"{"schema_version":1,"id":"dual-theme","name":"New JSON Theme","appearance":"dark","extends":"paper-dark"}"#,
    )?;
    let imported = manager.import_theme_file(&theme_json, &themes_dir)?;
    assert_eq!(imported.name, "New JSON Theme");
    assert!(themes_dir.join("dual-theme.json").is_file());
    assert!(!themes_dir.join("dual-theme.toml").exists());

    let style_toml = staging_dir.join("dual-style.toml");
    fs::write(
        &style_toml,
        "schema_version = 1\nid = \"dual-style\"\nname = \"Old TOML Style\"\nextends = \"default\"\n",
    )?;
    manager.import_style_file(&style_toml, &styles_dir)?;
    assert!(styles_dir.join("dual-style.toml").is_file());

    let style_json = staging_dir.join("dual-style.json");
    fs::write(
        &style_json,
        r#"{"schema_version":1,"id":"dual-style","name":"New JSON Style","extends":"default"}"#,
    )?;
    let imported_style = manager.import_style_file(&style_json, &styles_dir)?;
    assert_eq!(imported_style.name, "New JSON Style");
    assert!(styles_dir.join("dual-style.json").is_file());
    assert!(!styles_dir.join("dual-style.toml").exists());
    Ok(())
}

#[test]
fn swapped_filenames_delete_exact_source_and_export_by_id_returns_json() -> Result<()> {
    let temp = TempDir::new()?;
    let themes_dir = temp.path().join("themes");
    let styles_dir = temp.path().join("styles");
    let staging_dir = temp.path().join("staging");
    fs::create_dir_all(&themes_dir)?;
    fs::create_dir_all(&styles_dir)?;
    fs::create_dir_all(&staging_dir)?;

    // Theme adversarial swap: personal.json declares "work", work.toml declares "personal".
    fs::write(
        themes_dir.join("personal.json"),
        r#"{"schema_version":1,"id":"work","name":"Work Theme","appearance":"dark","extends":"paper-dark"}"#,
    )?;
    fs::write(
        themes_dir.join("work.toml"),
        "schema_version = 1\nid = \"personal\"\nname = \"Personal TOML Theme\"\nappearance = \"light\"\nextends = \"paper-light\"\n",
    )?;

    // Style adversarial swap: personal.json declares "work", work.toml declares "personal".
    fs::write(
        styles_dir.join("personal.json"),
        r#"{"schema_version":1,"id":"work","name":"Work Style","extends":"default"}"#,
    )?;
    fs::write(
        styles_dir.join("work.toml"),
        "schema_version = 1\nid = \"personal\"\nname = \"Personal TOML Style\"\nextends = \"default\"\n",
    )?;

    let mut manager =
        ThemeManager::with_pack_dirs(Some(themes_dir.clone()), Some(styles_dir.clone()));

    // export_*_json_by_id must serialize the requested TOML pack as JSON (not active pack, not raw TOML).
    let theme_json = manager.export_theme_json_by_id("personal")?;
    let exported_theme = ThemePack::from_json_str(&theme_json)?;
    assert_eq!(exported_theme.id, "personal");
    assert_eq!(exported_theme.name, "Personal TOML Theme");
    assert!(manager.export_theme_json_by_id("no-such-theme").is_err());

    let style_json = manager.export_style_json_by_id("personal")?;
    let exported_style = MarkdownStylePack::from_json_str(&style_json)?;
    assert_eq!(exported_style.id, "personal");
    assert_eq!(exported_style.name, "Personal TOML Style");
    assert!(manager.export_style_json_by_id("no-such-style").is_err());

    // Delete "work" must remove personal.json and keep work.toml untouched.
    assert!(manager.delete_theme_pack("work", &themes_dir)?);
    assert!(!themes_dir.join("personal.json").exists());
    assert!(themes_dir.join("work.toml").exists());

    assert!(manager.delete_style_pack("work", &styles_dir)?);
    assert!(!styles_dir.join("personal.json").exists());
    assert!(styles_dir.join("work.toml").exists());

    // Tamper test: changing declared id after load causes delete to refuse.
    fs::write(
        themes_dir.join("work.toml"),
        "schema_version = 1\nid = \"hijacked\"\nname = \"Hijacked\"\nappearance = \"light\"\nextends = \"paper-light\"\n",
    )?;
    assert!(manager.delete_theme_pack("personal", &themes_dir).is_err());
    assert!(themes_dir.join("work.toml").exists());

    // Reserved OS device names and trailing dots are rejected via shared gmark_config contract.
    assert!(matches!(
        ThemePack::from_json_str(
            r#"{"schema_version":1,"id":"CON","name":"Bad","appearance":"dark"}"#
        ),
        Err(PackError::InvalidId { .. })
    ));
    assert!(matches!(
        MarkdownStylePack::from_json_str(r#"{"schema_version":1,"id":"bad.","name":"Bad"}"#),
        Err(PackError::InvalidId { .. })
    ));

    // Sibling cleanup safety: importing safe-theme.json must NOT delete safe-theme.toml declaring another id.
    fs::write(
        themes_dir.join("safe-theme.toml"),
        "schema_version = 1\nid = \"other-theme\"\nname = \"Other\"\nappearance = \"dark\"\nextends = \"paper-dark\"\n",
    )?;
    let safe_src = staging_dir.join("safe-theme.json");
    fs::write(
        &safe_src,
        r#"{"schema_version":1,"id":"safe-theme","name":"Safe Theme","appearance":"dark","extends":"paper-dark"}"#,
    )?;
    manager.import_theme_file(&safe_src, &themes_dir)?;
    assert!(themes_dir.join("safe-theme.json").exists());
    assert!(themes_dir.join("safe-theme.toml").exists());

    Ok(())
}

#[test]
fn theme_and_style_registries_preserve_previous_packs_on_dir_error() -> Result<()> {
    let temp = TempDir::new()?;
    let themes_dir = temp.path().join("themes");
    let styles_dir = temp.path().join("styles");
    fs::create_dir_all(&themes_dir)?;
    fs::create_dir_all(&styles_dir)?;
    fs::write(
        themes_dir.join("custom.json"),
        r#"{"schema_version":1,"id":"kept-theme","name":"Kept Theme","appearance":"dark","extends":"paper-dark"}"#,
    )?;
    fs::write(
        styles_dir.join("custom.json"),
        r#"{"schema_version":1,"id":"kept-style","name":"Kept Style","extends":"default"}"#,
    )?;

    let not_a_dir = temp.path().join("not-a-dir");
    fs::write(&not_a_dir, "plain file")?;

    let mut theme_reg = ThemePackRegistry::with_builtins();
    theme_reg.reload_from_dir(Some(&themes_dir));
    assert!(theme_reg.contains("kept-theme"));
    theme_reg.reload_from_dir(Some(&not_a_dir));
    assert!(theme_reg.contains("kept-theme"));
    assert_eq!(theme_reg.diagnostics().len(), 1);

    let mut style_reg = MarkdownStyleRegistry::with_builtins();
    style_reg.reload_from_dir(Some(&styles_dir));
    assert!(style_reg.summary("kept-style").is_some());
    style_reg.reload_from_dir(Some(&not_a_dir));
    assert!(style_reg.summary("kept-style").is_some());
    assert_eq!(style_reg.diagnostics().len(), 1);
    Ok(())
}

#[test]
fn export_template_manager_tracks_source_path_and_attaches_filename_to_diagnostics() -> Result<()> {
    use gmark_ui::extensions::ExportTemplateManager;

    let temp = TempDir::new()?;
    let dir = temp.path().join("export-templates");
    fs::create_dir_all(&dir)?;

    // Adversarial swap.
    fs::write(
        dir.join("personal.json"),
        r#"{"schema_version":1,"id":"work","name":"Work Template","target":"both"}"#,
    )?;
    fs::write(
        dir.join("work.toml"),
        "schema_version = 1\nid = \"personal\"\nname = \"Personal Template\"\ntarget = \"both\"\n",
    )?;
    // Invalid domain field to verify filename is attached to diagnostics.
    fs::write(
        dir.join("bad-margin.toml"),
        "schema_version = 1\nid = \"bad-margin\"\nname = \"Bad Margin\"\ntarget = \"typst\"\n[typst]\nmargin_x_mm = 999.0\n",
    )?;

    let mut manager = ExportTemplateManager::new();
    let report = manager.reload_from_dir(&dir);
    assert_eq!(report.loaded_templates, 2);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|diag| diag
                .field
                .as_deref()
                .is_some_and(|field| field.contains("bad-margin.toml")
                    && field.contains("typst.margin_x_mm"))),
        "expected filename attached to typst.margin_x_mm diagnostic: {:?}",
        report.diagnostics
    );

    assert!(manager.delete_pack("work", &dir)?);
    assert!(!dir.join("personal.json").exists());
    assert!(dir.join("work.toml").exists());
    Ok(())
}
