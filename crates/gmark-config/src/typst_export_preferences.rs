// @author kongweiguang

//! 导出与 Typst 相关的偏好类型定义（由 `preferences.rs` 统一对外重导出）。

use serde::{Deserialize, Serialize};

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

/// 文档导出主题配色、模板与渲染引擎偏好。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportPreferences {
    /// 导出时是否跟随编辑器当前主题配色；默认 `false`（始终使用白底纸张浅色配色）。
    pub follow_editor_theme: bool,
    /// PDF 与图片导出使用的引擎偏好（默认 `Typst`）。
    pub engine: ExportEnginePreference,
    /// 可选的用户导出模板包 ID（`None` 表示内置默认版式）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template_id: Option<String>,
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
    /// 跟随应用主题（浅色主题显示纯净白纸，深色主题自动护眼反色，默认）。
    #[default]
    FollowTheme,
    /// 始终保持纯净白纸原色（方便在深色模式下直接校对印刷外观）。
    OriginalPaper,
}

impl TypstPreviewAppearance {
    /// 返回按界面展示顺序排列的全部预览纸面外观模式。
    #[must_use]
    pub const fn all() -> [Self; 2] {
        [Self::FollowTheme, Self::OriginalPaper]
    }

    /// 返回稳定的 TOML 表示。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FollowTheme => "follow_theme",
            Self::OriginalPaper => "original_paper",
        }
    }

    /// 解析稳定的 TOML 表示；非法值由调用方独立回退。
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "follow_theme" | "follow-theme" | "auto" | "system" | "dark_invert" | "dark-invert"
            | "soft_paper" | "soft-paper" => Some(Self::FollowTheme),
            "original_paper" | "original-paper" | "paper" | "light" => Some(Self::OriginalPaper),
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
    /// 实时预览纸面外观（默认 `FollowTheme`，仅影响预览不影响导出）。
    pub preview_appearance: TypstPreviewAppearance,
    /// 实时编译频率（默认 `Realtime` 120ms）。
    pub compile_mode: TypstCompileMode,
    /// 外部文件引用沙箱边界（默认 `Workspace`）。
    pub sandbox_mode: TypstSandboxMode,
    /// 仅在用户明确允许时下载缺失的 Typst Universe 包。
    pub allow_package_downloads: bool,
}
