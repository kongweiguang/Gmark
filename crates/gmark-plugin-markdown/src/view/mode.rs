// @author kongweiguang

//! `MarkdownView` 视图模式、配置、导航历史与事件 DTO。
//!
//! 每个 `MarkdownView` 实例独立持有自身的 [`MarkdownViewMode`] 与 `split_ratio`，
//! 绝不在渲染或焦点切换期间向兄弟窗格广播覆盖（根治 BUG-07）。

use std::path::PathBuf;

use gmark_document_core::{DocumentMode, DocumentViewId, TextEncoding};
use gmark_plugin_sdk::{
    PaneItemEventSink, PaneItemId, SPLIT_VIEW_DEFAULT_RATIO, SPLIT_VIEW_MAX_RATIO,
    SPLIT_VIEW_MIN_RATIO,
};
use gmark_ui::accessibility::AccessibilityMode;
use serde::{Deserialize, Serialize};

use crate::link_completion::WorkspaceMarkdownProvider;

/// Split 模式默认源码/预览列比例（与 `SplitViewHost` 保持一致）。
pub const DEFAULT_SPLIT_RATIO: f32 = SPLIT_VIEW_DEFAULT_RATIO;
/// Split 比例允许的最小下限（与 `SplitViewHost` 一致，防止窄分栏塌陷）。
pub const MIN_SPLIT_RATIO: f32 = SPLIT_VIEW_MIN_RATIO;
/// Split 比例允许的最大上限（与 `SplitViewHost` 一致）。
pub const MAX_SPLIT_RATIO: f32 = SPLIT_VIEW_MAX_RATIO;

/// 通过 `OverlayRequest::OpenCustomModal` 提交给 `Workbench` `OverlayStack` 的模态类别常量。
pub mod overlay_kind {
    pub const TABLE_INSERT: &str = "table_insert";
    pub const TABLE_FRAGMENT_MERGE: &str = "table_fragment_merge";
    pub const DIAGRAM_OVERLAY: &str = "diagram_overlay";
    pub const MERMAID_SVG: &str = "mermaid_svg";
    pub const RESOURCE_TITLE: &str = "resource_title";
    pub const EXTERNAL_CONFLICT: &str = "external_conflict";
    pub const ENCODING_CONVERSION: &str = "encoding_conversion";
}

/// 单个 Markdown 窗格实例的独立视图模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MarkdownViewMode {
    /// 可直接编辑的富文本实时渲染态。
    #[default]
    Live,
    /// 纯 Markdown 源码编辑态（带行号与语法高亮）。
    Source,
    /// 只读富文本预览态。
    Preview,
    /// 左源码、右渲染的分屏联动编辑态。
    Split,
}

impl MarkdownViewMode {
    /// 从 `WorkspaceSession` v1–v10 或 `DocumentCommand::SetViewMode` 文本解析视图模式。
    #[must_use]
    pub fn from_mode_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "live" | "rendered" | "markdown-live" => Some(Self::Live),
            "source" | "markdown-source" => Some(Self::Source),
            "preview" | "markdown-preview" => Some(Self::Preview),
            "split" | "markdown-split" => Some(Self::Split),
            _ => None,
        }
    }

    /// 从核心 `DocumentViewId` 推导初始 Markdown 视图模式（兼容 `markdown-split` / `markdown-preview` 等规范 ID）。
    #[must_use]
    pub fn from_document_view_id(view_id: &DocumentViewId) -> Self {
        Self::from_mode_str(view_id.as_str()).unwrap_or(Self::Live)
    }

    /// 序列化为 `WorkspaceSession` v10 `normalize_view_state` 认可的规范字符串。
    #[must_use]
    pub const fn as_session_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Source => "source",
            Self::Preview => "preview",
            Self::Split => "split",
        }
    }

    /// 转换为统一跨插件 `DocumentMode`。
    #[must_use]
    pub const fn to_document_mode(self) -> DocumentMode {
        match self {
            Self::Live => DocumentMode::Live,
            Self::Source => DocumentMode::Source,
            Self::Preview => DocumentMode::Preview,
            Self::Split => DocumentMode::Split,
        }
    }

    /// 返回用于状态栏与工具栏展示的简短英文规范模式标签。
    #[must_use]
    pub const fn status_label(self) -> &'static str {
        match self {
            Self::Live => "Live",
            Self::Source => "Source",
            Self::Preview => "Preview",
            Self::Split => "Split",
        }
    }

    /// 返回按当前界面语种解析的规范四模式名称（中文：`实时编辑`/`源码`/`分屏`/`预览`；英文：`Live`/`Source`/`Split`/`Preview`）。
    #[must_use]
    pub fn localized_label(self, cx: &gpui::App) -> String {
        let ui = crate::i18n::markdown_strings(cx);
        match self {
            Self::Live => ui.mode_live,
            Self::Source => ui.mode_source,
            Self::Split => ui.mode_split,
            Self::Preview => ui.mode_preview,
        }
    }

    /// 返回 `ToggleViewMode` 的下一个循环模式。
    #[must_use]
    pub const fn next_toggle(self) -> Self {
        match self {
            Self::Live => Self::Source,
            Self::Source => Self::Split,
            Self::Split => Self::Preview,
            Self::Preview => Self::Live,
        }
    }

    /// 返回该模式是否处于只读预览投影。
    #[must_use]
    pub const fn is_read_only_projection(self) -> bool {
        matches!(self, Self::Preview)
    }

    /// 返回该模式是否包含源码编辑列。
    #[must_use]
    pub const fn shows_source(self) -> bool {
        matches!(self, Self::Source | Self::Split)
    }

    /// 返回该模式是否包含富文本块树列。
    #[must_use]
    pub const fn shows_rendered(self) -> bool {
        matches!(self, Self::Live | Self::Preview | Self::Split)
    }
}

impl From<MarkdownViewMode> for AccessibilityMode {
    fn from(mode: MarkdownViewMode) -> Self {
        match mode {
            MarkdownViewMode::Live => Self::Live,
            MarkdownViewMode::Source => Self::Source,
            MarkdownViewMode::Preview => Self::Preview,
            MarkdownViewMode::Split => Self::Split,
        }
    }
}

/// 窗格内单条导航历史记录（大纲跳转、脚注跳转、Go-To-Line），支持 v10 会话持久化。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkdownNavigationEntry {
    pub line: usize,
    pub column: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading_id: Option<String>,
}

/// 构造 `MarkdownView` 的配置载荷，严禁携带任何窗口壳字段。
#[derive(Clone)]
pub struct MarkdownViewConfig {
    pub item_id: PaneItemId,
    pub initial_mode: MarkdownViewMode,
    pub split_ratio: f32,
    pub recovery_dir: Option<PathBuf>,
    pub event_sink: Option<PaneItemEventSink>,
    /// 工作区文件快照；Wiki 过滤 Markdown，标准链接覆盖文件/图片与标题目标。
    pub workspace_markdown_provider: Option<WorkspaceMarkdownProvider>,
}

impl Default for MarkdownViewConfig {
    fn default() -> Self {
        Self {
            item_id: PaneItemId::new(),
            initial_mode: MarkdownViewMode::Live,
            split_ratio: DEFAULT_SPLIT_RATIO,
            recovery_dir: None,
            event_sink: None,
            workspace_markdown_provider: None,
        }
    }
}

/// `MarkdownView` 向上层观测者发射的细粒度内部事件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownViewEvent {
    ContentChanged { revision: u64, dirty: bool },
    ViewModeChanged(MarkdownViewMode),
    Saved(PathBuf),
    EncodingChanged(TextEncoding),
}

/// 将外部传入的分屏比例归一化到合法显示范围。
#[must_use]
pub fn clamp_split_ratio(ratio: f32) -> f32 {
    if ratio.is_finite() {
        ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO)
    } else {
        DEFAULT_SPLIT_RATIO
    }
}
