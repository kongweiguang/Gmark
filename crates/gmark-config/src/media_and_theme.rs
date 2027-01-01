// @author kongweiguang

//! Media display modes, open theme preferences and shared TOML parsing helpers.

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::preferences::{ThemeAppearance, ThemePalette};

/// Built-in Markdown style preset ID used when no style is configured.
pub const DEFAULT_MARKDOWN_STYLE_ID: &str = "default";

const MAX_PACK_ID_CHARS: usize = 64;

/// Default presentation form of images in Markdown.
///
/// Decoupled from the resource storage policy: the insert behavior decides where files land on disk, while this enum only controls in-document presentation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageDisplayMode {
    /// Render the image itself inline.
    #[default]
    Inline,
    /// Display as an attachment card with metadata.
    Card,
    /// Collapse into a compact text link.
    Link,
}

impl ImageDisplayMode {
    /// Returns the stable TOML/JSON string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inline => "inline",
            Self::Card => "card",
            Self::Link => "link",
        }
    }

    /// Parses the stable string representation; unknown values return `None` so the caller can fall back independently.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "inline" => Some(Self::Inline),
            "card" => Some(Self::Card),
            "link" => Some(Self::Link),
            _ => None,
        }
    }
}

/// Default presentation form of video, audio and generic file attachments.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentDisplayMode {
    /// Display as a structured media/file card.
    Card,
    /// Display as a compact link.
    #[default]
    Link,
}

impl AttachmentDisplayMode {
    /// Returns the stable TOML/JSON string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Card => "card",
            Self::Link => "link",
        }
    }

    /// Parses the stable string representation; unknown values return `None` so the caller can fall back independently.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "card" => Some(Self::Card),
            "link" => Some(Self::Link),
            _ => None,
        }
    }
}

const fn default_video_audio_mode() -> AttachmentDisplayMode {
    AttachmentDisplayMode::Card
}

const fn default_file_mode() -> AttachmentDisplayMode {
    AttachmentDisplayMode::Link
}

/// Media and attachment display preference set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaDisplayPreferences {
    /// Default image display mode (default `Inline`).
    #[serde(default)]
    pub image_mode: ImageDisplayMode,
    /// Default audio/video attachment display mode (default `Card`).
    #[serde(default = "default_video_audio_mode")]
    pub video_audio_mode: AttachmentDisplayMode,
    /// Default generic file attachment display mode (default `Link`).
    #[serde(default = "default_file_mode")]
    pub file_mode: AttachmentDisplayMode,
}

impl Default for MediaDisplayPreferences {
    fn default() -> Self {
        Self {
            image_mode: ImageDisplayMode::Inline,
            video_audio_mode: AttachmentDisplayMode::Card,
            file_mode: AttachmentDisplayMode::Link,
        }
    }
}

/// Aggregated theme and Markdown style preferences view.
///
/// Keeps the two existing dimensions `appearance` + `palette` for legacy config compatibility, while opening up
/// external theme packs and style presets through `custom_theme_id` and `markdown_style_id`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemePreferences {
    /// Light/dark preference (`dark` / `light` / `system`).
    #[serde(default)]
    pub appearance: ThemeAppearance,
    /// Existing built-in palette enum (backward compatible with legacy configs and fallback paths).
    #[serde(default)]
    pub palette: ThemePalette,
    /// Optional open theme pack ID; when set it overrides `palette` as the preferred resolution identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_theme_id: Option<String>,
    /// Currently enabled Markdown style pack ID (default `"default"`).
    #[serde(default = "default_markdown_style_id")]
    pub markdown_style_id: String,
}

impl Default for ThemePreferences {
    fn default() -> Self {
        Self {
            appearance: ThemeAppearance::System,
            palette: ThemePalette::default(),
            custom_theme_id: None,
            markdown_style_id: DEFAULT_MARKDOWN_STYLE_ID.to_owned(),
        }
    }
}

impl ThemePreferences {
    /// Returns the effective theme ID: prefers a non-empty `custom_theme_id`, otherwise falls back to `palette.as_str()`.
    ///
    /// This policy lets legacy configs (containing only `palette`) keep working with zero migration, and lets the new UI uniformly consume open string IDs.
    #[must_use]
    pub fn effective_theme_id(&self) -> String {
        self.custom_theme_id
            .as_deref()
            .and_then(normalize_optional_pack_id)
            .unwrap_or_else(|| self.palette.as_str().to_owned())
    }
}

fn default_markdown_style_id() -> String {
    DEFAULT_MARKDOWN_STYLE_ID.to_owned()
}

/// Normalizes an optional theme/style pack ID: strips whitespace and control characters, returning `None` for empty strings.
#[must_use]
pub(crate) fn normalize_optional_pack_id(value: &str) -> Option<String> {
    let cleaned: String = value
        .trim()
        .chars()
        .filter(|character| !character.is_control())
        .take(MAX_PACK_ID_CHARS)
        .collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Normalizes a Markdown style ID: empty values fall back to `"default"`.
#[must_use]
pub(crate) fn normalize_markdown_style_id(value: &str) -> String {
    normalize_optional_pack_id(value).unwrap_or_else(|| DEFAULT_MARKDOWN_STYLE_ID.to_owned())
}

/// Deserializes TOML text using the workspace-unified `toml` parser.
///
/// Reused by upper crates like `gmark-ui` when parsing external TOML theme/style packs, avoiding duplicate dependencies.
pub fn parse_toml_str<T: DeserializeOwned>(text: &str) -> Result<T> {
    toml::from_str(text).context("failed to parse TOML document")
}
