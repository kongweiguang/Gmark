// @author kongweiguang

//! GPUI 无关的偏好领域模型。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::default_modes::FormatDefaultModes;
use crate::media_and_theme::{
    DEFAULT_MARKDOWN_STYLE_ID, MediaDisplayPreferences, ThemePreferences,
};

/// 缺失语言配置时使用的既有默认语言标识。
pub const DEFAULT_LANGUAGE_ID: &str = "en-US";

/// 启动时打开新文件还是最近文件。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StartupOpenPreference {
    /// 新建未命名文档。
    #[default]
    NewFile,
    /// 打开最近的现存文档。
    LastOpenedFile,
}

impl StartupOpenPreference {
    /// 返回稳定的 TOML 表示。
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

/// 新建未命名标签页（`+`、`Ctrl+N` 及空白启动窗口）默认创建的文档格式偏好。
///
/// 使用封闭的强类型枚举而非自由字符串，确保仅允许内置可编辑文本与结构化格式，
/// 并在读取老配置或非法值时安全回退至 `Markdown`，杜绝运行时无效格式报错。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewFileFormatPreference {
    /// Markdown 文档（`.md`，默认）。
    #[default]
    Markdown,
    /// 纯文本源码文档（`.txt`）。
    PlainText,
    /// JSON 结构化文档（`.json`）。
    Json,
    /// JSON Lines / NDJSON 流式文档（`.jsonl`）。
    JsonLines,
    /// 逗号分隔表格文档（`.csv`）。
    Csv,
    /// 制表符分隔表格文档（`.tsv`）。
    Tsv,
    /// Typst 排版文档（`.typ`）。
    Typst,
}

impl NewFileFormatPreference {
    /// 返回按界面展示顺序排列的全部支持格式。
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

    /// 返回与 `FormatId::as_str()` 一致的稳定 TOML / UI 选项值。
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

    /// 宽容解析配置值与常见扩展名别名；未知或非法值安全回退为 `Markdown`。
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

    /// 转换为核心文档路由使用的规范 `FormatId`。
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

/// PDF 与图片导出使用的排版渲染引擎偏好。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportEnginePreference {
    /// 纯 Rust 内置 Typst 排版引擎（默认推荐，极速且矢量锐利）。
    #[default]
    Typst,
    /// 无头浏览器渲染引擎（适用于含复杂原生 HTML 的文档）。
    Browser,
}

impl ExportEnginePreference {
    /// 返回稳定的 TOML 表示。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Typst => "typst",
            Self::Browser => "browser",
        }
    }

    /// 解析稳定的 TOML 表示；非法值由调用方独立回退。
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "typst" => Some(Self::Typst),
            "browser" => Some(Self::Browser),
            _ => None,
        }
    }
}

/// 文档导出主题配色与渲染引擎偏好。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportPreferences {
    /// 导出时是否跟随编辑器当前主题配色；默认 `false`（始终使用白底纸张浅色配色）。
    pub follow_editor_theme: bool,
    /// PDF 与图片导出使用的引擎偏好（默认 `Typst`）。
    pub engine: ExportEnginePreference,
}

/// Typst 默认纸张规格（用于 Markdown -> Typst PDF 导出与默认页面设置）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypstPaperSize {
    /// A4 纸张（210 × 297 mm，默认）。
    #[default]
    A4,
    /// US Letter 纸张（8.5 × 11 in）。
    Letter,
    /// A5 纸张（148 × 210 mm）。
    A5,
}

impl TypstPaperSize {
    /// 返回按界面展示顺序排列的全部纸张规格。
    #[must_use]
    pub const fn all() -> [Self; 3] {
        [Self::A4, Self::Letter, Self::A5]
    }

    /// 返回稳定的 TOML 表示。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::A4 => "a4",
            Self::Letter => "letter",
            Self::A5 => "a5",
        }
    }

    /// 返回 Typst `#set page(paper: ...)` 所需的规范纸张名。
    #[must_use]
    pub const fn typst_paper_name(self) -> &'static str {
        match self {
            Self::A4 => "a4",
            Self::Letter => "us-letter",
            Self::A5 => "a5",
        }
    }

    /// 解析稳定的 TOML 表示；非法值由调用方独立回退。
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "a4" => Some(Self::A4),
            "letter" | "us_letter" | "us-letter" => Some(Self::Letter),
            "a5" => Some(Self::A5),
            _ => None,
        }
    }
}

/// Typst 矢量预览默认缩放适应模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypstPreviewFitPreference {
    /// 适应预览容器宽度（默认）。
    #[default]
    FitWidth,
    /// 适应完整页面高度与宽度。
    FitPage,
    /// 100% 原始尺寸。
    ActualSize,
}

impl TypstPreviewFitPreference {
    /// 返回按界面展示顺序排列的全部预览缩放偏好。
    #[must_use]
    pub const fn all() -> [Self; 3] {
        [Self::FitWidth, Self::FitPage, Self::ActualSize]
    }

    /// 返回稳定的 TOML 表示。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FitWidth => "fit_width",
            Self::FitPage => "fit_page",
            Self::ActualSize => "actual_size",
        }
    }

    /// 解析稳定的 TOML 表示；非法值由调用方独立回退。
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "fit_width" | "fit-width" => Some(Self::FitWidth),
            "fit_page" | "fit-page" => Some(Self::FitPage),
            "actual_size" | "actual-size" | "100%" | "100" => Some(Self::ActualSize),
            _ => None,
        }
    }
}

/// Typst 实时编译防抖频率策略。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypstCompileMode {
    /// 实时编译（120ms 防抖，默认）。
    #[default]
    Realtime,
    /// 均衡模式（350ms 防抖，降低长文档输入期间的 CPU 占用）。
    Balanced,
    /// 仅在保存文档或手动触发重编译时编译。
    OnSave,
}

impl TypstCompileMode {
    /// 返回按界面展示顺序排列的全部编译频率模式。
    #[must_use]
    pub const fn all() -> [Self; 3] {
        [Self::Realtime, Self::Balanced, Self::OnSave]
    }

    /// 返回稳定的 TOML 表示。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Realtime => "realtime",
            Self::Balanced => "balanced",
            Self::OnSave => "on_save",
        }
    }

    /// 返回自动编译防抖延迟毫秒数；`OnSave` 模式返回 `None`。
    #[must_use]
    pub const fn debounce_ms(self) -> Option<u64> {
        match self {
            Self::Realtime => Some(120),
            Self::Balanced => Some(350),
            Self::OnSave => None,
        }
    }

    /// 解析稳定的 TOML 表示；非法值由调用方独立回退。
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "realtime" | "real_time" | "real-time" => Some(Self::Realtime),
            "balanced" => Some(Self::Balanced),
            "on_save" | "on-save" => Some(Self::OnSave),
            _ => None,
        }
    }
}

/// Typst 外部文件引用沙箱边界策略。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypstSandboxMode {
    /// 仅允许访问当前工作区目录内的本地文件（离线安全，默认）。
    #[default]
    Workspace,
    /// 仅允许访问当前 Typst 文档自身（禁止读取外部本地文件）。
    CurrentFileOnly,
}

impl TypstSandboxMode {
    /// 返回按界面展示顺序排列的全部沙箱模式。
    #[must_use]
    pub const fn all() -> [Self; 2] {
        [Self::Workspace, Self::CurrentFileOnly]
    }

    /// 返回稳定的 TOML 表示。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::CurrentFileOnly => "current_file_only",
        }
    }

    /// 解析稳定的 TOML 表示；非法值由调用方独立回退。
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "workspace" => Some(Self::Workspace),
            "current_file_only" | "current-file-only" | "file_only" => Some(Self::CurrentFileOnly),
            _ => None,
        }
    }
}

/// Typst 交互预览纸面护眼外观（仅影响实时预览渲染，绝不影响 PDF/PNG/SVG 导出配色）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypstPreviewAppearance {
    /// 纯净纸面（原始文档白底色彩，默认）。
    #[default]
    Paper,
    /// 护眼暖纸（柔和降低纯白眩光，保留原始彩图色相）。
    SoftPaper,
    /// 夜间反色（暗色主题下智能色相保持亮度反转，深炭纸面配柔和亮字）。
    DarkInvert,
}

impl TypstPreviewAppearance {
    /// 返回按界面展示顺序排列的全部预览纸面外观模式。
    #[must_use]
    pub const fn all() -> [Self; 3] {
        [Self::Paper, Self::SoftPaper, Self::DarkInvert]
    }

    /// 返回稳定的 TOML 表示。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Paper => "paper",
            Self::SoftPaper => "soft_paper",
            Self::DarkInvert => "dark_invert",
        }
    }

    /// 解析稳定的 TOML 表示；非法值由调用方独立回退。
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "paper" | "default" | "light" => Some(Self::Paper),
            "soft_paper" | "soft-paper" | "soft" | "warm" => Some(Self::SoftPaper),
            "dark_invert" | "dark-invert" | "invert" | "dark" => Some(Self::DarkInvert),
            _ => None,
        }
    }
}

/// Typst 排版、预览、编译频率与安全沙箱偏好。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TypstPreferences {
    /// 默认纸张尺寸（默认 `A4`）。
    pub paper_size: TypstPaperSize,
    /// 预览默认适应缩放方式（默认 `FitWidth`）。
    pub preview_fit_mode: TypstPreviewFitPreference,
    /// 实时预览纸面外观（默认 `Paper`，仅影响预览不影响导出）。
    pub preview_appearance: TypstPreviewAppearance,
    /// 实时编译频率（默认 `Realtime` 120ms）。
    pub compile_mode: TypstCompileMode,
    /// 外部文件引用沙箱边界（默认 `Workspace`）。
    pub sandbox_mode: TypstSandboxMode,
}

/// 自动保存策略；崩溃恢复与其独立。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AutoSavePreference {
    /// 仅显式保存时写入 Markdown 文件。
    #[default]
    Off,
    /// 停止编辑一秒后保存无冲突的既有文件。
    AfterDelay,
}

impl AutoSavePreference {
    /// 返回稳定的 TOML 表示。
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

/// 图片、附件和视频共用的插入资源存储策略。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResourceInsertBehavior {
    /// 不复制资源。
    #[default]
    None,
    /// 复制到 Markdown 文档目录。
    CopyToDocumentFolder,
    /// 复制到 `assets` 目录。
    CopyToAssetsFolder,
    /// 复制到以 Markdown 文档命名的资源目录。
    CopyToNamedAssetsFolder,
}

impl ResourceInsertBehavior {
    /// 返回稳定的 TOML 表示。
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

/// 降级兼容使用的旧偏好类型名。
pub type ImagePasteBehavior = ResourceInsertBehavior;

/// 平台无关的主题明暗偏好。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeAppearance {
    /// 深色主题。
    Dark,
    /// 浅色主题。
    Light,
    /// 由宿主平台决定。
    #[default]
    System,
}

impl ThemeAppearance {
    /// 返回稳定的 TOML 表示。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::System => "system",
        }
    }

    /// 解析稳定的 TOML 表示。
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

/// 内建主题调色板。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePalette {
    /// GMark 第一方专属调色板（晴雾宣纸 Light / 星夜石板 Dark），品牌钴蓝与高耐看层级。
    #[default]
    GMark,
    /// 纸墨（Paper & Ink）调色板，兼顾长文护眼与清晰层级。
    Paper,
    /// Xcode 风格调色板。
    Xcode,
    /// Fleet 风格调色板。
    Fleet,
    /// Obsidian 风格调色板。
    Obsidian,
    /// Claude 风格调色板。
    Claude,
}

impl ThemePalette {
    /// 返回稳定的 TOML 表示。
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

    /// 解析稳定的 TOML 表示。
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

/// 用户对系统视觉无障碍设置的覆盖方式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AccessibilityOverride {
    /// 跟随操作系统；平台无法可靠读取时使用安全默认值。
    #[default]
    System,
    /// 无论系统值如何都启用该能力。
    Enabled,
    /// 无论系统值如何都禁用该能力。
    Disabled,
}

impl AccessibilityOverride {
    /// 返回稳定的 TOML 表示。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
        }
    }

    /// 解析稳定的 TOML 表示；非法值由调用方独立回退。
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

/// 持久化的视觉无障碍偏好。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VisualAccessibilityPreferences {
    /// 减少非必要位移、缩放和惯性动画。
    pub reduced_motion: AccessibilityOverride,
    /// 使用稳定实色替代半透明材质。
    pub reduced_transparency: AccessibilityOverride,
    /// 增强文字、边界和焦点环的区分度。
    pub high_contrast: AccessibilityOverride,
}

impl VisualAccessibilityPreferences {
    /// 以显式覆盖优先、系统设置次之的顺序解析最终值。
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

/// 平台 adapter 读取到的视觉无障碍状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystemVisualPreferences {
    pub reduced_motion: bool,
    pub reduced_transparency: bool,
    pub high_contrast: bool,
}

/// 渲染层消费的最终视觉无障碍状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResolvedVisualPreferences {
    pub reduced_motion: bool,
    pub reduced_transparency: bool,
    pub high_contrast: bool,
}

/// 状态栏中的自定义按钮。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusBarButton {
    /// 宿主使用的稳定按钮 ID。
    pub id: String,
    /// 用户可见标签。
    pub label: String,
    /// 交由宿主解析的操作 ID。
    pub action_id: String,
}

/// 状态栏可见性与组件开关。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusBarPreferences {
    /// 是否显示状态栏。
    pub enabled: bool,
    /// 是否显示字数。
    pub show_word_count: bool,
    /// 是否显示光标位置。
    pub show_cursor_position: bool,
    /// 是否显示侧栏开关。
    pub show_sidebar_toggle: bool,
    /// 是否显示模式切换开关。
    pub show_mode_switch: bool,
    /// 自定义状态栏按钮。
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

/// 文档加载策略的用户覆盖值。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DocumentLoadingPreferences {
    /// 驻留文档上限（MiB）；非法值保留供用户修正。
    pub max_resident_mib: Option<u64>,
}

impl DocumentLoadingPreferences {
    const MIB_RANGE: std::ops::RangeInclusive<u64> = 1..=1_024;

    /// 转换为文档核心可直接使用的加载策略。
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

    /// 返回有效上限，非法覆盖值回退为核心默认值。
    #[must_use]
    pub fn effective_max_resident_mib(&self) -> u64 {
        self.max_resident_mib
            .filter(|value| Self::MIB_RANGE.contains(value))
            .unwrap_or(
                gmark_document_core::DEFAULT_LOADING_LIMITS.max_resident_bytes / (1024 * 1024),
            )
    }

    /// 判断配置是否包含可保留但不可生效的覆盖值。
    #[must_use]
    pub fn has_invalid_override(&self) -> bool {
        self.max_resident_mib
            .is_some_and(|value| !Self::MIB_RANGE.contains(&value))
    }
}

/// 持久化的快捷键覆盖；字符串由 Wave 2 的 UI adapter 解释。
pub type ShortcutConfig = BTreeMap<String, Vec<String>>;

/// 用户偏好领域模型。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppPreferences {
    /// 启动打开行为。
    pub startup_open: StartupOpenPreference,
    /// 新建未命名标签页时的默认文档格式。
    pub default_new_file_format: NewFileFormatPreference,
    /// 是否自动检查更新。
    pub auto_check_updates: bool,
    /// 默认界面语言 ID。
    pub default_language_id: String,
    /// 主题明暗偏好。
    pub theme_appearance: ThemeAppearance,
    /// 主题调色板偏好。
    pub theme_palette: ThemePalette,
    /// 可选的开放主题包 ID；为空时回退到 `theme_palette`。
    pub custom_theme_id: Option<String>,
    /// 当前启用的 Markdown 样式包 ID（默认 `"default"`）。
    pub markdown_style_id: String,
    /// 视觉无障碍覆盖偏好。
    pub visual_accessibility: VisualAccessibilityPreferences,
    /// 是否显示表格标题行。
    pub show_table_headers: bool,
    /// 工作区是否加载隐藏文件和隐藏目录。
    pub show_hidden_files: bool,
    /// 插入资源时的存储策略。
    pub image_paste_behavior: ImagePasteBehavior,
    /// 媒体与附件默认展示偏好。
    pub media_display: MediaDisplayPreferences,
    /// 自动保存策略。
    pub auto_save: AutoSavePreference,
    /// 是否开启拼写检查。
    pub spell_check: bool,
    /// 是否自动补全括号。
    pub auto_pair_brackets: bool,
    /// 是否自动补全 Markdown 标记。
    pub auto_pair_markdown: bool,
    /// 是否开启代码折叠。
    pub code_folding: bool,
    /// 是否在保存时格式化。
    pub format_on_save: bool,
    /// 编辑器字体大小。
    pub editor_font_size: u8,
    /// 编辑器行高百分比。
    pub editor_line_height_percent: u16,
    /// 编辑器内容宽度。
    pub editor_content_width: u16,
    /// 是否取消最大列宽限制，使正文随窗口宽度铺满。
    pub editor_content_width_unlimited: bool,
    /// 编辑器字体族。
    pub editor_font_family: String,
    /// 是否显示标签栏操作。
    pub show_tab_bar_actions: bool,
    /// 最近使用的编辑命令。
    pub recent_editing_commands: Vec<String>,
    /// 用户快捷键覆盖。
    pub keybindings: ShortcutConfig,
    /// 状态栏偏好。
    pub status_bar: StatusBarPreferences,
    /// 文档加载偏好。
    pub document_loading: DocumentLoadingPreferences,
    /// 各文档格式首次打开时的默认视图模式偏好。
    pub default_view_modes: FormatDefaultModes,
    /// 文档导出偏好（主题配色与导出引擎）。
    pub export: ExportPreferences,
    /// Typst 排版、预览、编译与安全沙箱偏好。
    pub typst: TypstPreferences,
}

/// Wave 2 adapter 可使用的简短领域别名。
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
            show_hidden_files: false,
            image_paste_behavior: ImagePasteBehavior::None,
            media_display: MediaDisplayPreferences::default(),
            auto_save: AutoSavePreference::Off,
            spell_check: true,
            auto_pair_brackets: true,
            auto_pair_markdown: true,
            code_folding: true,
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
        }
    }
}

impl AppPreferences {
    /// 返回资源插入策略的现代名称。
    #[must_use]
    pub const fn resource_insert_behavior(&self) -> ResourceInsertBehavior {
        self.image_paste_behavior
    }

    /// 返回聚合的主题与样式偏好视图。
    #[must_use]
    pub fn theme_preferences(&self) -> ThemePreferences {
        ThemePreferences {
            appearance: self.theme_appearance,
            palette: self.theme_palette,
            custom_theme_id: self.custom_theme_id.clone(),
            markdown_style_id: self.markdown_style_id.clone(),
        }
    }

    /// 将聚合主题偏好写回 `AppPreferences` 的兼容平铺字段。
    pub fn apply_theme_preferences(&mut self, theme: ThemePreferences) {
        self.theme_appearance = theme.appearance;
        self.theme_palette = theme.palette;
        self.custom_theme_id = theme.custom_theme_id;
        self.markdown_style_id = theme.markdown_style_id;
    }

    /// 返回当前生效的主题标识（优先 `custom_theme_id`，否则回退到 `theme_palette`）。
    #[must_use]
    pub fn effective_theme_id(&self) -> String {
        self.theme_preferences().effective_theme_id()
    }
}
