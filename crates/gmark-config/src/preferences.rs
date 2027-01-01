// @author kongweiguang

//! GPUI-independent preference domain model.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::default_modes::FormatDefaultModes;
use crate::media_and_theme::{
    DEFAULT_MARKDOWN_STYLE_ID, MediaDisplayPreferences, ThemePreferences,
};

/// Existing default language ID used when no language is configured.
pub const DEFAULT_LANGUAGE_ID: &str = "en-US";

/// Whether to open a new file or the most recent file at startup.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StartupOpenPreference {
    /// Create a new untitled document.
    #[default]
    NewFile,
    /// Open the most recent existing document.
    LastOpenedFile,
}

impl StartupOpenPreference {
    /// Returns the stable TOML representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NewFile => "new_file",
            Self::LastOpenedFile => "last_opened_file",
        }
    }

    pub(crate) fn parse(value: &str) -> Self {
        match value {
            "last_opened_file" => Self::LastOpenedFile,
            _ => Self::NewFile,
        }
    }
}

/// Preference for the document format created by default for new untitled tabs (`+`, `Ctrl+N` and blank startup windows).
///
/// Uses a closed strongly-typed enum instead of free-form strings so only built-in editable text and structured formats are allowed,
/// and falls back safely to `Markdown` when reading legacy configs or invalid values, eliminating runtime invalid-format errors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewFileFormatPreference {
    /// Markdown document (`.md`, default).
    #[default]
    Markdown,
    /// Plain-text source document (`.txt`).
    PlainText,
    /// JSON structured document (`.json`).
    Json,
    /// JSON Lines / NDJSON streaming document (`.jsonl`).
    JsonLines,
    /// Comma-separated tabular document (`.csv`).
    Csv,
    /// Tab-separated tabular document (`.tsv`).
    Tsv,
    /// Typst typesetting document (`.typ`).
    Typst,
}

impl NewFileFormatPreference {
    /// Returns all supported formats in UI display order.
    #[must_use]
    pub const fn all() -> [Self; 7] {
        [
            Self::Markdown,
            Self::PlainText,
            Self::Json,
            Self::JsonLines,
            Self::Csv,
            Self::Tsv,
            Self::Typst,
        ]
    }

    /// Returns the stable TOML / UI option value consistent with `FormatId::as_str()`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::PlainText => "plain_text",
            Self::Json => "json",
            Self::JsonLines => "json_lines",
            Self::Csv => "csv",
            Self::Tsv => "tsv",
            Self::Typst => "typst",
        }
    }

    /// Leniently parses config values and common extension aliases; unknown or invalid values fall back safely to `Markdown`.
    #[must_use]
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "markdown" | "md" => Self::Markdown,
            "plain_text" | "plaintext" | "text" | "txt" => Self::PlainText,
            "json" => Self::Json,
            "json_lines" | "jsonl" | "ndjson" => Self::JsonLines,
            "csv" => Self::Csv,
            "tsv" => Self::Tsv,
            "typst" | "typ" => Self::Typst,
            _ => Self::Markdown,
        }
    }

    /// Converts to the canonical `FormatId` used by core document routing.
    #[must_use]
    pub const fn to_format_id(self) -> gmark_document_core::FormatId {
        match self {
            Self::Markdown => gmark_document_core::FormatId::MARKDOWN,
            Self::PlainText => gmark_document_core::FormatId::PLAIN_TEXT,
            Self::Json => gmark_document_core::FormatId::JSON,
            Self::JsonLines => gmark_document_core::FormatId::JSON_LINES,
            Self::Csv => gmark_document_core::FormatId::CSV,
            Self::Tsv => gmark_document_core::FormatId::TSV,
            Self::Typst => gmark_document_core::FormatId::new("typst"),
        }
    }
}

#[path = "typst_export_preferences.rs"]
mod typst_export;

pub use typst_export::{
    ExportEnginePreference, ExportPreferences, TypstCompileMode, TypstPaperSize, TypstPreferences,
    TypstPreviewAppearance, TypstPreviewFitPreference, TypstSandboxMode,
};

/// Auto-save policy; crash recovery is independent of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AutoSavePreference {
    /// Write Markdown files only on explicit save.
    #[default]
    Off,
    /// Save conflict-free existing files one second after editing stops.
    AfterDelay,
}

impl AutoSavePreference {
    /// Returns the stable TOML representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::AfterDelay => "after_delay",
        }
    }

    pub(crate) fn parse(value: &str) -> Self {
        match value {
            "after_delay" => Self::AfterDelay,
            _ => Self::Off,
        }
    }
}

/// Inserted-resource storage policy shared by images, attachments and videos.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResourceInsertBehavior {
    /// Do not copy resources.
    #[default]
    None,
    /// Copy into the Markdown document's folder.
    CopyToDocumentFolder,
    /// Copy into the `assets` folder.
    CopyToAssetsFolder,
    /// Copy into an assets folder named after the Markdown document.
    CopyToNamedAssetsFolder,
}

impl ResourceInsertBehavior {
    /// Returns the stable TOML representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::CopyToDocumentFolder => "copy_to_document_folder",
            Self::CopyToAssetsFolder => "copy_to_assets_folder",
            Self::CopyToNamedAssetsFolder => "copy_to_named_assets_folder",
        }
    }

    pub(crate) fn parse(value: &str) -> Self {
        match value {
            "copy_to_document_folder" => Self::CopyToDocumentFolder,
            "copy_to_assets_folder" => Self::CopyToAssetsFolder,
            "copy_to_named_assets_folder" => Self::CopyToNamedAssetsFolder,
            _ => Self::None,
        }
    }
}

/// Legacy preference type name kept for downgrade compatibility.
pub type ImagePasteBehavior = ResourceInsertBehavior;

/// Platform-independent light/dark theme preference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeAppearance {
    /// Dark theme.
    Dark,
    /// Light theme.
    Light,
    /// Decided by the host platform.
    #[default]
    System,
}

impl ThemeAppearance {
    /// Returns the stable TOML representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::System => "system",
        }
    }

    /// Parses the stable TOML representation.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "dark" => Some(Self::Dark),
            "light" => Some(Self::Light),
            "system" => Some(Self::System),
            _ => None,
        }
    }
}

/// Built-in theme palette.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePalette {
    /// GMark first-party palette (sunny-mist rice-paper Light / starry-night slate Dark), brand cobalt blue with highly legible hierarchy.
    #[default]
    GMark,
    /// Paper & Ink palette, balancing long-form eye comfort with clear hierarchy.
    Paper,
    /// Xcode-style palette.
    Xcode,
    /// Fleet-style palette.
    Fleet,
    /// Obsidian-style palette.
    Obsidian,
    /// Claude-style palette.
    Claude,
}

impl ThemePalette {
    /// Returns the stable TOML representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GMark => "gmark",
            Self::Paper => "paper",
            Self::Xcode => "xcode",
            Self::Fleet => "fleet",
            Self::Obsidian => "obsidian",
            Self::Claude => "claude",
        }
    }

    /// Parses the stable TOML representation.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "gmark" => Some(Self::GMark),
            "paper" => Some(Self::Paper),
            "xcode" => Some(Self::Xcode),
            "fleet" => Some(Self::Fleet),
            "obsidian" => Some(Self::Obsidian),
            "claude" => Some(Self::Claude),
            _ => None,
        }
    }
}

/// How the user overrides system visual accessibility settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AccessibilityOverride {
    /// Follow the operating system; use safe defaults when the platform cannot be read reliably.
    #[default]
    System,
    /// Enable the capability regardless of the system value.
    Enabled,
    /// Disable the capability regardless of the system value.
    Disabled,
}

impl AccessibilityOverride {
    /// Returns the stable TOML representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
        }
    }

    /// Parses the stable TOML representation; invalid values fall back independently at the caller.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "system" => Some(Self::System),
            "enabled" => Some(Self::Enabled),
            "disabled" => Some(Self::Disabled),
            _ => None,
        }
    }

    const fn resolve(self, system_value: bool) -> bool {
        match self {
            Self::System => system_value,
            Self::Enabled => true,
            Self::Disabled => false,
        }
    }
}

/// Persisted visual accessibility preferences.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VisualAccessibilityPreferences {
    /// Reduce non-essential motion, zoom and inertia animations.
    pub reduced_motion: AccessibilityOverride,
    /// Use stable solid colors instead of translucent materials.
    pub reduced_transparency: AccessibilityOverride,
    /// Increase the distinction of text, borders and focus rings.
    pub high_contrast: AccessibilityOverride,
}

impl VisualAccessibilityPreferences {
    /// Resolves final values with explicit overrides taking priority over system settings.
    #[must_use]
    pub const fn resolve(self, system: SystemVisualPreferences) -> ResolvedVisualPreferences {
        ResolvedVisualPreferences {
            reduced_motion: self.reduced_motion.resolve(system.reduced_motion),
            reduced_transparency: self
                .reduced_transparency
                .resolve(system.reduced_transparency),
            high_contrast: self.high_contrast.resolve(system.high_contrast),
        }
    }
}

/// Visual accessibility state read by the platform adapter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystemVisualPreferences {
    pub reduced_motion: bool,
    pub reduced_transparency: bool,
    pub high_contrast: bool,
}

/// Final visual accessibility state consumed by the rendering layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResolvedVisualPreferences {
    pub reduced_motion: bool,
    pub reduced_transparency: bool,
    pub high_contrast: bool,
}

/// Custom button in the status bar.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusBarButton {
    /// Stable button ID used by the host.
    pub id: String,
    /// User-visible label.
    pub label: String,
    /// Action ID resolved by the host.
    pub action_id: String,
}

/// Status bar visibility and component toggles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusBarPreferences {
    /// Whether to show the status bar.
    pub enabled: bool,
    /// Whether to show the word count.
    pub show_word_count: bool,
    /// Whether to show the cursor position.
    pub show_cursor_position: bool,
    /// Whether to show the sidebar toggle.
    pub show_sidebar_toggle: bool,
    /// Whether to show the mode switch toggle.
    pub show_mode_switch: bool,
    /// Custom status bar buttons.
    pub custom_buttons: Vec<StatusBarButton>,
}

impl Default for StatusBarPreferences {
    fn default() -> Self {
        Self {
            enabled: true,
            show_word_count: true,
            show_cursor_position: true,
            show_sidebar_toggle: true,
            show_mode_switch: true,
            custom_buttons: Vec::new(),
        }
    }
}

/// User override values for the document loading policy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DocumentLoadingPreferences {
    /// Resident document limit (MiB); invalid values are kept for the user to correct.
    pub max_resident_mib: Option<u64>,
}

impl DocumentLoadingPreferences {
    const MIB_RANGE: std::ops::RangeInclusive<u64> = 1..=1_024;

    /// Converts to a loading policy directly usable by the document core.
    #[must_use]
    pub fn policy(&self) -> gmark_document_core::LoadingPolicy {
        gmark_document_core::LoadingPolicy {
            max_resident_bytes: self
                .max_resident_mib
                .filter(|value| Self::MIB_RANGE.contains(value))
                .and_then(|mib| mib.checked_mul(1024 * 1024)),
            force_safe_source: false,
        }
    }

    /// Returns the effective limit; invalid overrides fall back to the core default.
    #[must_use]
    pub fn effective_max_resident_mib(&self) -> u64 {
        self.max_resident_mib
            .filter(|value| Self::MIB_RANGE.contains(value))
            .unwrap_or(
                gmark_document_core::DEFAULT_LOADING_LIMITS.max_resident_bytes / (1024 * 1024),
            )
    }

    /// Returns whether the config contains an override value that can be preserved but not take effect.
    #[must_use]
    pub fn has_invalid_override(&self) -> bool {
        self.max_resident_mib
            .is_some_and(|value| !Self::MIB_RANGE.contains(&value))
    }
}

/// Persisted keybinding overrides; the strings are interpreted by the Wave 2 UI adapter.
pub type ShortcutConfig = BTreeMap<String, Vec<String>>;

/// User preference domain model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppPreferences {
    /// Startup open behavior.
    pub startup_open: StartupOpenPreference,
    /// Default document format for new untitled tabs.
    pub default_new_file_format: NewFileFormatPreference,
    /// Whether to check for updates automatically.
    pub auto_check_updates: bool,
    /// Default UI language ID.
    pub default_language_id: String,
    /// Light/dark theme preference.
    pub theme_appearance: ThemeAppearance,
    /// Theme palette preference.
    pub theme_palette: ThemePalette,
    /// Optional open theme pack ID; falls back to `theme_palette` when empty.
    pub custom_theme_id: Option<String>,
    /// Currently enabled Markdown style pack ID (default `"default"`).
    pub markdown_style_id: String,
    /// Visual accessibility override preferences.
    pub visual_accessibility: VisualAccessibilityPreferences,
    /// Whether to show table header rows.
    pub show_table_headers: bool,
    /// Whether to pin the header row to the top of the viewport when scrolling long Markdown tables.
    pub sticky_table_headers: bool,
    /// Whether the workspace loads hidden files and hidden directories.
    pub show_hidden_files: bool,
    /// Whether the workspace collapses single-child directory chains into compact single rows (on by default).
    pub compact_folders: bool,
    /// Storage policy when inserting resources.
    pub image_paste_behavior: ImagePasteBehavior,
    /// Default display preferences for media and attachments.
    pub media_display: MediaDisplayPreferences,
    /// Auto-save policy.
    pub auto_save: AutoSavePreference,
    /// Whether spell checking is enabled.
    pub spell_check: bool,
    /// Whether brackets are auto-paired.
    pub auto_pair_brackets: bool,
    /// Whether Markdown markers are auto-paired.
    pub auto_pair_markdown: bool,
    /// Whether code folding is enabled.
    pub code_folding: bool,
    /// Whether source and split editors soft-wrap long lines by default.
    pub soft_wrap: bool,
    /// Whether to format on save.
    pub format_on_save: bool,
    /// Editor font size.
    pub editor_font_size: u8,
    /// Editor line height percentage.
    pub editor_line_height_percent: u16,
    /// Editor content width.
    pub editor_content_width: u16,
    /// Whether to remove the max column-width limit so the body fills the window width.
    pub editor_content_width_unlimited: bool,
    /// Editor font family.
    pub editor_font_family: String,
    /// Whether to show tab bar actions.
    pub show_tab_bar_actions: bool,
    /// Recently used editing commands.
    pub recent_editing_commands: Vec<String>,
    /// User keybinding overrides.
    pub keybindings: ShortcutConfig,
    /// Status bar preferences.
    pub status_bar: StatusBarPreferences,
    /// Document loading preferences.
    pub document_loading: DocumentLoadingPreferences,
    /// Default view mode preferences for each document format on first open.
    pub default_view_modes: FormatDefaultModes,
    /// Document export preferences (theme colors and export engine).
    pub export: ExportPreferences,
    /// Typst typesetting, preview, compile and security sandbox preferences.
    pub typst: TypstPreferences,
    /// Optional built-in plugin enable/disable preferences.
    pub plugins: crate::PluginPreferences,
}

/// Short domain alias usable by the Wave 2 adapter.
pub type Preferences = AppPreferences;

impl Default for AppPreferences {
    fn default() -> Self {
        Self {
            startup_open: StartupOpenPreference::NewFile,
            default_new_file_format: NewFileFormatPreference::Markdown,
            auto_check_updates: true,
            default_language_id: DEFAULT_LANGUAGE_ID.into(),
            theme_appearance: ThemeAppearance::System,
            theme_palette: ThemePalette::default(),
            custom_theme_id: None,
            markdown_style_id: DEFAULT_MARKDOWN_STYLE_ID.into(),
            visual_accessibility: VisualAccessibilityPreferences::default(),
            show_table_headers: true,
            sticky_table_headers: true,
            show_hidden_files: true,
            compact_folders: true,
            image_paste_behavior: ImagePasteBehavior::None,
            media_display: MediaDisplayPreferences::default(),
            auto_save: AutoSavePreference::Off,
            spell_check: true,
            auto_pair_brackets: true,
            auto_pair_markdown: true,
            code_folding: true,
            soft_wrap: false,
            format_on_save: false,
            editor_font_size: crate::DEFAULT_EDITOR_FONT_SIZE,
            editor_line_height_percent: crate::DEFAULT_EDITOR_LINE_HEIGHT_PERCENT,
            editor_content_width: crate::DEFAULT_EDITOR_CONTENT_WIDTH,
            editor_content_width_unlimited: false,
            editor_font_family: String::new(),
            show_tab_bar_actions: false,
            recent_editing_commands: Vec::new(),
            keybindings: ShortcutConfig::new(),
            status_bar: StatusBarPreferences::default(),
            document_loading: DocumentLoadingPreferences::default(),
            default_view_modes: FormatDefaultModes::default(),
            export: ExportPreferences::default(),
            typst: TypstPreferences::default(),
            plugins: crate::PluginPreferences::default(),
        }
    }
}

impl AppPreferences {
    /// Returns the modern name of the resource insert policy.
    #[must_use]
    pub const fn resource_insert_behavior(&self) -> ResourceInsertBehavior {
        self.image_paste_behavior
    }

    /// Returns the aggregated theme and style preferences view.
    #[must_use]
    pub fn theme_preferences(&self) -> ThemePreferences {
        ThemePreferences {
            appearance: self.theme_appearance,
            palette: self.theme_palette,
            custom_theme_id: self.custom_theme_id.clone(),
            markdown_style_id: self.markdown_style_id.clone(),
        }
    }

    /// Writes the aggregated theme preferences back into the flat compatibility fields of `AppPreferences`.
    pub fn apply_theme_preferences(&mut self, theme: ThemePreferences) {
        self.theme_appearance = theme.appearance;
        self.theme_palette = theme.palette;
        self.custom_theme_id = theme.custom_theme_id;
        self.markdown_style_id = theme.markdown_style_id;
    }

    /// Returns the effective theme ID (prefers `custom_theme_id`, otherwise falls back to `theme_palette`).
    #[must_use]
    pub fn effective_theme_id(&self) -> String {
        self.theme_preferences().effective_theme_id()
    }
}
