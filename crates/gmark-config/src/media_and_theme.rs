// @author kongweiguang

//! 媒体展示模式、开放主题偏好与通用 TOML 解析辅助。

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::preferences::{ThemeAppearance, ThemePalette};

/// 缺失样式配置时使用的内置 Markdown 样式预设标识。
pub const DEFAULT_MARKDOWN_STYLE_ID: &str = "default";

const MAX_PACK_ID_CHARS: usize = 64;

/// Markdown 中图片的默认呈现形态。
///
/// 与资源存储策略解耦：插入方式决定文件落盘位置，本枚举仅控制文档内展示形态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageDisplayMode {
    /// 直接行内渲染图片本体。
    #[default]
    Inline,
    /// 以带元信息的附件卡片形态展示。
    Card,
    /// 折叠为紧凑文字链接。
    Link,
}

impl ImageDisplayMode {
    /// 返回稳定的 TOML/JSON 字符串表示。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inline => "inline",
            Self::Card => "card",
            Self::Link => "link",
        }
    }

    /// 解析稳定的字符串表示；未知值返回 `None` 以便调用方独立回退。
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

/// 视频、音频与通用文件附件的默认呈现形态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentDisplayMode {
    /// 以结构化媒体/文件卡片形态展示。
    Card,
    /// 以紧凑链接形态展示。
    #[default]
    Link,
}

impl AttachmentDisplayMode {
    /// 返回稳定的 TOML/JSON 字符串表示。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Card => "card",
            Self::Link => "link",
        }
    }

    /// 解析稳定的字符串表示；未知值返回 `None` 以便调用方独立回退。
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

/// 媒体与附件展示偏好集合。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaDisplayPreferences {
    /// 图片默认展示模式（默认 `Inline`）。
    #[serde(default)]
    pub image_mode: ImageDisplayMode,
    /// 音视频附件默认展示模式（默认 `Card`）。
    #[serde(default = "default_video_audio_mode")]
    pub video_audio_mode: AttachmentDisplayMode,
    /// 普通文件附件默认展示模式（默认 `Link`）。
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

/// 聚合的主题与 Markdown 样式偏好视图。
///
/// 保留 `appearance` + `palette` 两个既有维度以兼容旧配置，同时通过
/// `custom_theme_id` 与 `markdown_style_id` 开放外置主题包和样式预设能力。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemePreferences {
    /// 明暗偏好（`dark` / `light` / `system`）。
    #[serde(default)]
    pub appearance: ThemeAppearance,
    /// 既有内建调色板枚举（向后兼容旧版配置与回退路径）。
    #[serde(default)]
    pub palette: ThemePalette,
    /// 可选的开放主题包 ID；设置后覆盖 `palette` 作为优先解析标识。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_theme_id: Option<String>,
    /// 当前启用的 Markdown 样式包 ID（默认 `"default"`）。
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
    /// 返回生效的主题标识：优先使用非空 `custom_theme_id`，否则回退到 `palette.as_str()`。
    ///
    /// 该策略保障旧配置（仅含 `palette`）零迁移即可继续工作，并让新 UI 统一按开放字符串 ID 消费。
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

/// 规范化可选主题/样式包标识：去空白与控制字符，空串返回 `None`。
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

/// 规范化 Markdown 样式标识：空值回退到 `"default"`。
#[must_use]
pub(crate) fn normalize_markdown_style_id(value: &str) -> String {
    normalize_optional_pack_id(value).unwrap_or_else(|| DEFAULT_MARKDOWN_STYLE_ID.to_owned())
}

/// 使用工作区统一的 `toml` 解析器反序列化 TOML 文本。
///
/// 供 `gmark-ui` 等上层 crate 解析外置 TOML 主题/样式包时复用，避免重复引入依赖。
pub fn parse_toml_str<T: DeserializeOwned>(text: &str) -> Result<T> {
    toml::from_str(text).context("failed to parse TOML document")
}
