// @author kongweiguang

//! TOML serialization model for the preferences file, split out to keep the storage boundary simple and readable.

use serde::Serialize;

use crate::{
    default_modes::FormatDefaultModes,
    media_and_theme::{normalize_markdown_style_id, normalize_optional_pack_id},
    preferences::{AppPreferences, ShortcutConfig, StatusBarButton},
};

#[derive(Serialize)]
pub(crate) struct PreferencesFile {
    startup: StartupPreferencesFile,
    updates: UpdatesPreferencesFile,
    language: LanguagePreferencesFile,
    theme: ThemePreferencesFile,
    accessibility: AccessibilityPreferencesFile,
    editor: EditorPreferencesFile,
    media_display: MediaDisplayPreferencesFile,
    status_bar: StatusBarPreferencesFile,
    workspace: WorkspacePreferencesFile,
    documents: DocumentsPreferencesFile,
    default_view_modes: FormatDefaultModes,
    export: ExportPreferencesFile,
    typst: TypstPreferencesFile,
    #[serde(skip_serializing_if = "PluginPreferencesFile::is_empty")]
    plugins: PluginPreferencesFile,
    keybindings: ShortcutConfig,
}

#[derive(Serialize)]
struct StartupPreferencesFile {
    open: String,
}

#[derive(Serialize)]
struct UpdatesPreferencesFile {
    auto_check: bool,
}

#[derive(Serialize)]
struct LanguagePreferencesFile {
    default_language_id: String,
}

#[derive(Serialize)]
struct ThemePreferencesFile {
    appearance: String,
    palette: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    custom_theme_id: Option<String>,
    markdown_style_id: String,
}

#[derive(Serialize)]
struct AccessibilityPreferencesFile {
    reduced_motion: String,
    reduced_transparency: String,
    high_contrast: String,
}

#[derive(Serialize)]
struct EditorPreferencesFile {
    show_table_headers: bool,
    sticky_table_headers: bool,
    resource_insert_behavior: String,
    image_paste_behavior: String,
    auto_save: String,
    spell_check: bool,
    auto_pair_brackets: bool,
    auto_pair_markdown: bool,
    code_folding: bool,
    soft_wrap: bool,
    format_on_save: bool,
    font_size: u8,
    line_height_percent: u16,
    content_width: u16,
    content_width_unlimited: bool,
    show_tab_bar_actions: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    recent_editing_commands: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    font_family: String,
}

#[derive(Serialize)]
struct MediaDisplayPreferencesFile {
    image_mode: String,
    video_audio_mode: String,
    file_mode: String,
}

#[derive(Serialize)]
struct StatusBarPreferencesFile {
    enabled: bool,
    show_word_count: bool,
    show_cursor_position: bool,
    show_sidebar_toggle: bool,
    show_mode_switch: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    custom_buttons: Vec<StatusBarButton>,
}

#[derive(Serialize)]
struct WorkspacePreferencesFile {
    show_hidden_files: bool,
    compact_folders: bool,
}

#[derive(Serialize)]
struct DocumentsPreferencesFile {
    default_new_format: String,
    loading: DocumentLoadingPreferencesFile,
}

#[derive(Serialize)]
struct DocumentLoadingPreferencesFile {
    #[serde(skip_serializing_if = "Option::is_none")]
    max_resident_mib: Option<u64>,
}

#[derive(Serialize)]
struct ExportPreferencesFile {
    follow_editor_theme: bool,
    engine: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    template_id: Option<String>,
}

#[derive(Serialize)]
struct PluginPreferencesFile {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    disabled: Vec<String>,
}

impl PluginPreferencesFile {
    fn is_empty(&self) -> bool {
        self.disabled.is_empty()
    }
}

#[derive(Serialize)]
struct TypstPreferencesFile {
    paper_size: String,
    preview_fit_mode: String,
    preview_appearance: String,
    compile_mode: String,
    sandbox_mode: String,
    allow_package_downloads: bool,
}

impl From<&AppPreferences> for PreferencesFile {
    /// Explicitly maps the on-disk format so the new network permission persists without changing other preferences.
    fn from(value: &AppPreferences) -> Self {
        Self {
            startup: StartupPreferencesFile {
                open: value.startup_open.as_str().into(),
            },
            updates: UpdatesPreferencesFile {
                auto_check: value.auto_check_updates,
            },
            language: LanguagePreferencesFile {
                default_language_id: value.default_language_id.clone(),
            },
            theme: ThemePreferencesFile {
                appearance: value.theme_appearance.as_str().into(),
                palette: value.theme_palette.as_str().into(),
                custom_theme_id: value
                    .custom_theme_id
                    .as_deref()
                    .and_then(normalize_optional_pack_id),
                markdown_style_id: normalize_markdown_style_id(&value.markdown_style_id),
            },
            accessibility: AccessibilityPreferencesFile {
                reduced_motion: value.visual_accessibility.reduced_motion.as_str().into(),
                reduced_transparency: value
                    .visual_accessibility
                    .reduced_transparency
                    .as_str()
                    .into(),
                high_contrast: value.visual_accessibility.high_contrast.as_str().into(),
            },
            editor: EditorPreferencesFile {
                show_table_headers: value.show_table_headers,
                sticky_table_headers: value.sticky_table_headers,
                resource_insert_behavior: value.resource_insert_behavior().as_str().into(),
                // Dual-write the legacy key within one compatibility version so older Gmark downgrades still read the same behavior.
                image_paste_behavior: value.image_paste_behavior.as_str().into(),
                auto_save: value.auto_save.as_str().into(),
                spell_check: value.spell_check,
                auto_pair_brackets: value.auto_pair_brackets,
                auto_pair_markdown: value.auto_pair_markdown,
                code_folding: value.code_folding,
                soft_wrap: value.soft_wrap,
                format_on_save: value.format_on_save,
                font_size: value.editor_font_size,
                line_height_percent: value.editor_line_height_percent,
                content_width: value.editor_content_width,
                content_width_unlimited: value.editor_content_width_unlimited,
                show_tab_bar_actions: value.show_tab_bar_actions,
                recent_editing_commands: value.recent_editing_commands.clone(),
                font_family: value.editor_font_family.clone(),
            },
            media_display: MediaDisplayPreferencesFile {
                image_mode: value.media_display.image_mode.as_str().into(),
                video_audio_mode: value.media_display.video_audio_mode.as_str().into(),
                file_mode: value.media_display.file_mode.as_str().into(),
            },
            status_bar: StatusBarPreferencesFile {
                enabled: value.status_bar.enabled,
                show_word_count: value.status_bar.show_word_count,
                show_cursor_position: value.status_bar.show_cursor_position,
                show_sidebar_toggle: value.status_bar.show_sidebar_toggle,
                show_mode_switch: value.status_bar.show_mode_switch,
                custom_buttons: value.status_bar.custom_buttons.clone(),
            },
            workspace: WorkspacePreferencesFile {
                show_hidden_files: value.show_hidden_files,
                compact_folders: value.compact_folders,
            },
            documents: DocumentsPreferencesFile {
                default_new_format: value.default_new_file_format.as_str().into(),
                loading: DocumentLoadingPreferencesFile {
                    max_resident_mib: value.document_loading.max_resident_mib,
                },
            },
            default_view_modes: value.default_view_modes.normalized(),
            export: ExportPreferencesFile {
                follow_editor_theme: value.export.follow_editor_theme,
                engine: value.export.engine.as_str().into(),
                template_id: value
                    .export
                    .template_id
                    .as_deref()
                    .and_then(normalize_optional_pack_id),
            },
            typst: TypstPreferencesFile {
                paper_size: value.typst.paper_size.as_str().into(),
                preview_fit_mode: value.typst.preview_fit_mode.as_str().into(),
                preview_appearance: value.typst.preview_appearance.as_str().into(),
                compile_mode: value.typst.compile_mode.as_str().into(),
                sandbox_mode: value.typst.sandbox_mode.as_str().into(),
                allow_package_downloads: value.typst.allow_package_downloads,
            },
            plugins: PluginPreferencesFile {
                disabled: value.plugins.normalized().disabled.into_iter().collect(),
            },
            keybindings: value.keybindings.clone(),
        }
    }
}
