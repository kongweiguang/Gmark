// @author kongweiguang

//! 偏好的兼容 TOML 编解码与文件边界。

use anyhow::{Context as _, Result};

use crate::{
    AppDirs,
    default_modes::FormatDefaultModes,
    media_and_theme::{
        AttachmentDisplayMode, ImageDisplayMode, MediaDisplayPreferences,
        normalize_markdown_style_id, normalize_optional_pack_id,
    },
    persistence::atomic_write,
    preferences::{
        AccessibilityOverride, AppPreferences, AutoSavePreference, DEFAULT_LANGUAGE_ID,
        DocumentLoadingPreferences, ExportEnginePreference, ExportPreferences, ImagePasteBehavior,
        NewFileFormatPreference, ResourceInsertBehavior, StartupOpenPreference, StatusBarButton,
        StatusBarPreferences, ThemeAppearance, ThemePalette, TypstCompileMode, TypstPaperSize,
        TypstPreferences, TypstPreviewAppearance, TypstPreviewFitPreference, TypstSandboxMode,
        VisualAccessibilityPreferences,
    },
    preferences_toml::PreferencesFile,
    typography::{
        DEFAULT_EDITOR_CONTENT_WIDTH, DEFAULT_EDITOR_FONT_SIZE, DEFAULT_EDITOR_LINE_HEIGHT_PERCENT,
        normalize_editor_content_width, normalize_editor_font_family, normalize_editor_font_size,
        normalize_editor_line_height_percent,
    },
};

/// 从系统配置目录读取偏好；损坏 TOML 按既有语义回退默认值。
pub fn read_app_preferences() -> Result<AppPreferences> {
    read_app_preferences_with_dirs(&AppDirs::from_system()?)
}

/// 从显式配置目录读取偏好；损坏 TOML 按既有语义回退默认值。
pub fn read_app_preferences_with_dirs(dirs: &AppDirs) -> Result<AppPreferences> {
    dirs.validate_config_root()?;
    let path = dirs.app_config_file();
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(AppPreferences::default());
        }
        Err(error) => {
            return Err(error).with_context(|| format!("failed to read '{}'", path.display()));
        }
    };
    let Ok(value) = toml::from_str::<toml::Value>(&text) else {
        return Ok(AppPreferences::default());
    };
    Ok(preferences_from_toml(&value, DEFAULT_LANGUAGE_ID))
}

/// 读取或创建系统配置目录中的偏好，使用既有默认语言。
pub fn load_or_create_app_preferences() -> Result<AppPreferences> {
    let dirs = AppDirs::from_system()?;
    load_or_create_app_preferences_with_dirs(&dirs, DEFAULT_LANGUAGE_ID)
}

/// 读取或创建显式目录中的偏好，并由宿主提供语言检测后的回退 ID。
///
/// 遵守 `user-data-storage.md` 契约：当已有 `config.toml` 解析损坏时，仅回退内存默认值，
/// 绝不回写覆盖用户的损坏原文件，避免丢失用户手工配置。
pub fn load_or_create_app_preferences_with_dirs(
    dirs: &AppDirs,
    fallback_language_id: &str,
) -> Result<AppPreferences> {
    dirs.validate_config_root()?;
    let path = dirs.app_config_file();
    let fallback_language_id = fallback_language_id_or_default(fallback_language_id);
    match std::fs::read_to_string(&path) {
        Ok(text) => match toml::from_str::<toml::Value>(&text) {
            Ok(value) => {
                let preferences = preferences_from_toml(&value, fallback_language_id);
                save_app_preferences_with_dirs(&preferences, dirs)?;
                Ok(preferences)
            }
            Err(error) => {
                eprintln!(
                    "failed to parse '{}', keeping original file untouched and falling back to defaults: {error}",
                    path.display()
                );
                Ok(preferences_with_fallback_language(fallback_language_id))
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let preferences = preferences_with_fallback_language(fallback_language_id);
            save_app_preferences_with_dirs(&preferences, dirs)?;
            Ok(preferences)
        }
        Err(error) => Err(error).with_context(|| format!("failed to read '{}'", path.display())),
    }
}

/// 将偏好写入系统配置目录。
pub fn save_app_preferences(preferences: &AppPreferences) -> Result<()> {
    save_app_preferences_with_dirs(preferences, &AppDirs::from_system()?)
}

/// 将偏好原子写入显式配置目录。
pub fn save_app_preferences_with_dirs(preferences: &AppPreferences, dirs: &AppDirs) -> Result<()> {
    let path = dirs.app_config_file();
    dirs.ensure_config_parent(&path)?;
    let text = toml::to_string_pretty(&PreferencesFile::from(preferences))?;
    atomic_write(&path, text.as_bytes())
}

fn preferences_with_fallback_language(fallback_language_id: &str) -> AppPreferences {
    AppPreferences {
        default_language_id: fallback_language_id.into(),
        ..AppPreferences::default()
    }
}

fn fallback_language_id_or_default(value: &str) -> &str {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        DEFAULT_LANGUAGE_ID
    } else {
        trimmed
    }
}

fn preferences_from_toml(value: &toml::Value, fallback_language_id: &str) -> AppPreferences {
    let startup_open = value
        .get("startup")
        .and_then(|startup| startup.get("open"))
        .and_then(toml::Value::as_str)
        .map(StartupOpenPreference::parse)
        .unwrap_or_default();
    let default_new_file_format = string_value(value, "documents", "default_new_format")
        .map(NewFileFormatPreference::parse)
        .unwrap_or_default();
    let default_language_id = value
        .get("language")
        .and_then(|language| language.get("default_language_id"))
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .unwrap_or(fallback_language_id)
        .to_owned();
    let theme_appearance = string_value(value, "theme", "appearance")
        .and_then(ThemeAppearance::parse)
        .unwrap_or_default();
    let theme_palette = string_value(value, "theme", "palette")
        .and_then(ThemePalette::parse)
        .unwrap_or_default();
    let custom_theme_id =
        string_value(value, "theme", "custom_theme_id").and_then(normalize_optional_pack_id);
    let markdown_style_id = string_value(value, "theme", "markdown_style_id")
        .map(normalize_markdown_style_id)
        .unwrap_or_else(|| crate::DEFAULT_MARKDOWN_STYLE_ID.to_owned());
    let keybindings = value
        .get("keybindings")
        .and_then(toml::Value::as_table)
        .map(|table| {
            table
                .iter()
                .filter_map(|(key, value)| {
                    let keys = value
                        .as_array()?
                        .iter()
                        .filter_map(|value| value.as_str().map(str::to_owned))
                        .collect();
                    Some((key.clone(), keys))
                })
                .collect()
        })
        .unwrap_or_default();
    let visual_accessibility = VisualAccessibilityPreferences {
        reduced_motion: accessibility_override(value, "reduced_motion"),
        reduced_transparency: accessibility_override(value, "reduced_transparency"),
        high_contrast: accessibility_override(value, "high_contrast"),
    };
    let legacy_image_paste_behavior = string_value(value, "editor", "image_paste_behavior")
        .map(ImagePasteBehavior::parse)
        .unwrap_or_default();
    let image_paste_behavior = string_value(value, "editor", "resource_insert_behavior")
        .map(ResourceInsertBehavior::parse)
        .unwrap_or(legacy_image_paste_behavior);
    let media_display = media_display_from_toml(value);

    AppPreferences {
        startup_open,
        default_new_file_format,
        auto_check_updates: bool_value(value, "updates", "auto_check").unwrap_or(true),
        default_language_id,
        theme_appearance,
        theme_palette,
        custom_theme_id,
        markdown_style_id,
        visual_accessibility,
        show_table_headers: bool_value(value, "editor", "show_table_headers").unwrap_or(true),
        sticky_table_headers: bool_value(value, "editor", "sticky_table_headers").unwrap_or(true),
        show_hidden_files: bool_value(value, "workspace", "show_hidden_files").unwrap_or(true),
        compact_folders: bool_value(value, "workspace", "compact_folders").unwrap_or(true),
        image_paste_behavior,
        media_display,
        auto_save: string_value(value, "editor", "auto_save")
            .map(AutoSavePreference::parse)
            .unwrap_or_default(),
        spell_check: bool_value(value, "editor", "spell_check").unwrap_or(true),
        auto_pair_brackets: bool_value(value, "editor", "auto_pair_brackets").unwrap_or(true),
        auto_pair_markdown: bool_value(value, "editor", "auto_pair_markdown").unwrap_or(true),
        code_folding: bool_value(value, "editor", "code_folding").unwrap_or(true),
        soft_wrap: bool_value(value, "editor", "soft_wrap").unwrap_or(false),
        format_on_save: bool_value(value, "editor", "format_on_save").unwrap_or(false),
        editor_font_size: normalize_editor_font_size(
            integer_value(value, "editor", "font_size")
                .and_then(|number| u8::try_from(number).ok())
                .unwrap_or(DEFAULT_EDITOR_FONT_SIZE),
        ),
        editor_line_height_percent: normalize_editor_line_height_percent(
            integer_value(value, "editor", "line_height_percent")
                .and_then(|number| u16::try_from(number).ok())
                .unwrap_or(DEFAULT_EDITOR_LINE_HEIGHT_PERCENT),
        ),
        editor_content_width: normalize_editor_content_width(
            integer_value(value, "editor", "content_width")
                .and_then(|number| u16::try_from(number).ok())
                .unwrap_or(DEFAULT_EDITOR_CONTENT_WIDTH),
        ),
        editor_content_width_unlimited: bool_value(value, "editor", "content_width_unlimited")
            .unwrap_or(false),
        editor_font_family: string_value(value, "editor", "font_family")
            .map(normalize_editor_font_family)
            .unwrap_or_default(),
        show_tab_bar_actions: bool_value(value, "editor", "show_tab_bar_actions").unwrap_or(false),
        recent_editing_commands: value
            .get("editor")
            .and_then(|editor| editor.get("recent_editing_commands"))
            .and_then(toml::Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_owned))
                    .take(5)
                    .collect()
            })
            .unwrap_or_default(),
        keybindings,
        status_bar: status_bar_from_toml(value).unwrap_or_default(),
        document_loading: DocumentLoadingPreferences {
            max_resident_mib: value
                .get("documents")
                .and_then(|documents| documents.get("loading"))
                .and_then(|loading| loading.get("max_resident_mib"))
                .and_then(toml::Value::as_integer)
                .and_then(|number| u64::try_from(number).ok()),
        },
        default_view_modes: default_view_modes_from_toml(value),
        export: export_from_toml(value),
        typst: typst_from_toml(value),
        plugins: plugins_from_toml(value),
    }
}

/// 独立回退非法或缺失字段，确保旧配置不会意外启用网络访问。
fn typst_from_toml(value: &toml::Value) -> TypstPreferences {
    let defaults = TypstPreferences::default();
    TypstPreferences {
        paper_size: string_value(value, "typst", "paper_size")
            .and_then(TypstPaperSize::parse)
            .unwrap_or(defaults.paper_size),
        preview_fit_mode: string_value(value, "typst", "preview_fit_mode")
            .and_then(TypstPreviewFitPreference::parse)
            .unwrap_or(defaults.preview_fit_mode),
        preview_appearance: string_value(value, "typst", "preview_appearance")
            .and_then(TypstPreviewAppearance::parse)
            .unwrap_or(defaults.preview_appearance),
        compile_mode: string_value(value, "typst", "compile_mode")
            .and_then(TypstCompileMode::parse)
            .unwrap_or(defaults.compile_mode),
        sandbox_mode: string_value(value, "typst", "sandbox_mode")
            .and_then(TypstSandboxMode::parse)
            .unwrap_or(defaults.sandbox_mode),
        allow_package_downloads: bool_value(value, "typst", "allow_package_downloads")
            .unwrap_or(defaults.allow_package_downloads),
    }
}

/// 读取 `[export]` 节，缺失或非法字段各自独立回退默认值以兼容老版本 `config.toml`。
fn export_from_toml(value: &toml::Value) -> ExportPreferences {
    let defaults = ExportPreferences::default();
    ExportPreferences {
        follow_editor_theme: bool_value(value, "export", "follow_editor_theme")
            .unwrap_or(defaults.follow_editor_theme),
        engine: string_value(value, "export", "engine")
            .and_then(ExportEnginePreference::parse)
            .unwrap_or(defaults.engine),
        template_id: string_value(value, "export", "template_id")
            .and_then(normalize_optional_pack_id),
    }
}

/// 读取 `[plugins]` 节，仅保留已知可选内置插件的禁用标识，确保核心插件永不被误禁用。
fn plugins_from_toml(value: &toml::Value) -> crate::PluginPreferences {
    let disabled = value
        .get("plugins")
        .and_then(|plugins| plugins.get("disabled"))
        .and_then(toml::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(toml::Value::as_str)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    crate::PluginPreferences {
        disabled: crate::normalize_disabled_plugins(disabled),
    }
}

/// 读取 `[default_view_modes]` 节，缺失或非法字段各自独立安全回退以兼容历史配置文件。
fn default_view_modes_from_toml(value: &toml::Value) -> FormatDefaultModes {
    let defaults = FormatDefaultModes::default();
    FormatDefaultModes {
        markdown: string_value(value, "default_view_modes", "markdown")
            .map(|raw| FormatDefaultModes::normalize_four_mode(raw).to_owned())
            .unwrap_or(defaults.markdown),
        json: string_value(value, "default_view_modes", "json")
            .map(|raw| FormatDefaultModes::normalize_four_mode(raw).to_owned())
            .unwrap_or(defaults.json),
        jsonl: string_value(value, "default_view_modes", "jsonl")
            .map(|raw| FormatDefaultModes::normalize_four_mode(raw).to_owned())
            .unwrap_or(defaults.jsonl),
        csv_tsv: string_value(value, "default_view_modes", "csv_tsv")
            .map(|raw| FormatDefaultModes::normalize_four_mode(raw).to_owned())
            .unwrap_or(defaults.csv_tsv),
        svg: string_value(value, "default_view_modes", "svg")
            .map(|raw| FormatDefaultModes::normalize_svg_mode(raw).to_owned())
            .unwrap_or(defaults.svg),
        typst: string_value(value, "default_view_modes", "typst")
            .map(|raw| FormatDefaultModes::normalize_typst_mode(raw).to_owned())
            .unwrap_or(defaults.typst),
    }
}

/// 读取 `[media_display]` 节，缺失或非法字段各自独立回退默认值以保证旧配置兼容。
fn media_display_from_toml(value: &toml::Value) -> MediaDisplayPreferences {
    let defaults = MediaDisplayPreferences::default();
    MediaDisplayPreferences {
        image_mode: string_value(value, "media_display", "image_mode")
            .and_then(ImageDisplayMode::parse)
            .unwrap_or(defaults.image_mode),
        video_audio_mode: string_value(value, "media_display", "video_audio_mode")
            .and_then(AttachmentDisplayMode::parse)
            .unwrap_or(defaults.video_audio_mode),
        file_mode: string_value(value, "media_display", "file_mode")
            .and_then(AttachmentDisplayMode::parse)
            .unwrap_or(defaults.file_mode),
    }
}

fn accessibility_override(value: &toml::Value, key: &str) -> AccessibilityOverride {
    string_value(value, "accessibility", key)
        .and_then(AccessibilityOverride::parse)
        .unwrap_or_default()
}

fn bool_value(value: &toml::Value, section: &str, key: &str) -> Option<bool> {
    value
        .get(section)
        .and_then(|section| section.get(key))
        .and_then(toml::Value::as_bool)
}

fn string_value<'a>(value: &'a toml::Value, section: &str, key: &str) -> Option<&'a str> {
    value
        .get(section)
        .and_then(|section| section.get(key))
        .and_then(toml::Value::as_str)
}

fn integer_value(value: &toml::Value, section: &str, key: &str) -> Option<i64> {
    value
        .get(section)
        .and_then(|section| section.get(key))
        .and_then(toml::Value::as_integer)
}

fn status_bar_from_toml(value: &toml::Value) -> Option<StatusBarPreferences> {
    let status_bar = value.get("status_bar")?;
    let custom_buttons = status_bar
        .get("custom_buttons")
        .and_then(toml::Value::as_array)
        .map(|buttons| {
            buttons
                .iter()
                .filter_map(|button| {
                    let id = button.get("id")?.as_str()?.to_owned();
                    let label = button.get("label")?.as_str()?.to_owned();
                    let action_id = button
                        .get("action_id")
                        .and_then(toml::Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    Some(StatusBarButton {
                        id,
                        label,
                        action_id,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(StatusBarPreferences {
        enabled: status_bar
            .get("enabled")
            .and_then(toml::Value::as_bool)
            .unwrap_or(true),
        show_word_count: status_bar
            .get("show_word_count")
            .and_then(toml::Value::as_bool)
            .unwrap_or(true),
        show_cursor_position: status_bar
            .get("show_cursor_position")
            .and_then(toml::Value::as_bool)
            .unwrap_or(true),
        show_sidebar_toggle: status_bar
            .get("show_sidebar_toggle")
            .and_then(toml::Value::as_bool)
            .unwrap_or(true),
        show_mode_switch: status_bar
            .get("show_mode_switch")
            .and_then(toml::Value::as_bool)
            .unwrap_or(true),
        custom_buttons,
    })
}
