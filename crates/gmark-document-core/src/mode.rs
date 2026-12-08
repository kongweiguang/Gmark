// @author kongweiguang

//! 强类型四模式契约（`DocumentMode` / `DocumentModeOption` / `DocumentModeCapabilities`）。
//!
//! 统一 Markdown、结构化文档（JSON / JSONL / CSV / TSV）、SVG 与未来外部插件的展示模式语义，
//! 避免工作台壳层按 `FormatId` 硬编码模式列表或直接依赖字符串字面量。

use std::borrow::Cow;
use std::fmt;

/// 文档视图的标准四模式语义枚举。
///
/// - `Live`：实时富交互编辑态（Markdown Live、JSON 图谱、CSV/TSV 表格、JSONL 记录编辑）；
/// - `Source`：底层纯文本/源码编辑态；
/// - `Split`：源码与实时/预览双栏同步分屏态；
/// - `Preview`：独立只读投影/预览态（拦截所有写操作，完整放行浏览、缩放、搜索、筛选、排序与复制）。
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum DocumentMode {
    #[default]
    Live,
    Source,
    Split,
    Preview,
}

impl DocumentMode {
    /// 返回用于会话持久化与跨层路由的规范小写字符串标识。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Source => "source",
            Self::Split => "split",
            Self::Preview => "preview",
        }
    }

    /// 返回该模式对应的标准状态栏选择器条目 ID。
    #[must_use]
    pub const fn picker_item_id(self) -> &'static str {
        match self {
            Self::Live => "mode-live",
            Self::Source => "mode-source",
            Self::Split => "mode-split",
            Self::Preview => "mode-preview",
        }
    }

    /// 返回该模式对应的默认 15px 矢量图标资源路径。
    #[must_use]
    pub const fn default_icon_path(self) -> &'static str {
        match self {
            Self::Live => "icon/ui/live.svg",
            Self::Source => "icon/ui/source.svg",
            Self::Split => "icon/ui/split.svg",
            Self::Preview => "icon/ui/preview.svg",
        }
    }

    /// 解析规范与历史兼容字符串（如 `"rendered"`、`"structure"`、`"svg-preview"`、`"typst-preview"`、`"paged source"`）。
    #[must_use]
    pub fn from_str_compat(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "live" | "rendered" | "structure" | "json-graph" | "json-structure"
            | "delimited-table" => Some(Self::Live),
            "source" | "paged-source" | "paged source" => Some(Self::Source),
            "split" => Some(Self::Split),
            "preview" | "svg-preview" | "typst-preview" | "image-preview" | "pdf-preview" => {
                Some(Self::Preview)
            }
            _ => None,
        }
    }

    /// 返回该模式是否为只读预览态。
    #[must_use]
    pub const fn is_read_only_preview(self) -> bool {
        matches!(self, Self::Preview)
    }
}

impl fmt::Display for DocumentMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 单个可切换视图模式候选项，供底部状态栏模式选择器与无头测试直接消费。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentModeOption {
    /// 强类型语义模式值。
    pub mode: DocumentMode,
    /// 选择器条目稳定标识（如 `"mode-live"` / `"mode-source"` / `"mode-split"` / `"mode-preview"`）。
    pub id: Cow<'static, str>,
    /// 已按当前语言本地化的展示名称。
    pub label: Cow<'static, str>,
    /// 对应 15px 矢量图标路径。
    pub icon_path: Cow<'static, str>,
    /// 是否为只读模式（`Preview` 默认 `true`）。
    pub read_only: bool,
}

impl DocumentModeOption {
    /// 构造标准模式候选项，自动填充默认条目 ID、图标路径与只读标志。
    #[must_use]
    pub fn new(mode: DocumentMode, label: impl Into<Cow<'static, str>>) -> Self {
        Self {
            mode,
            id: Cow::Borrowed(mode.picker_item_id()),
            label: label.into(),
            icon_path: Cow::Borrowed(mode.default_icon_path()),
            read_only: mode.is_read_only_preview(),
        }
    }

    /// 覆写自定义图标路径。
    #[must_use]
    pub fn with_icon_path(mut self, icon_path: impl Into<Cow<'static, str>>) -> Self {
        self.icon_path = icon_path.into();
        self
    }

    /// 覆写只读标志（例如分页只读源码或外部只读锁定态）。
    #[must_use]
    pub const fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }
}

/// 声明某格式或文档实例支持的模式集合与默认进入模式。
///
/// 对外同时以 [`DocumentModeSet`] 别名导出，满足插件 SDK 强类型模式集契约。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentModeCapabilities {
    pub supported: Vec<DocumentMode>,
    pub default_mode: DocumentMode,
}

/// [`DocumentModeCapabilities`] 的插件 SDK 语义别名，表示某格式或文档项支持的有序模式集合。
pub type DocumentModeSet = DocumentModeCapabilities;

impl DocumentModeCapabilities {
    /// 标准四模式预设（Markdown / 结构化数据）：`Live | Source | Split | Preview`，默认 `Live`。
    #[must_use]
    pub fn four_mode_default_live() -> Self {
        Self {
            supported: vec![
                DocumentMode::Live,
                DocumentMode::Source,
                DocumentMode::Split,
                DocumentMode::Preview,
            ],
            default_mode: DocumentMode::Live,
        }
    }

    /// SVG 三模式预设：`Source | Split | Preview`，默认 `Preview`。
    #[must_use]
    pub fn svg_three_mode() -> Self {
        Self {
            supported: vec![
                DocumentMode::Source,
                DocumentMode::Split,
                DocumentMode::Preview,
            ],
            default_mode: DocumentMode::Preview,
        }
    }

    /// Typst 三模式预设：`Source | Split | Preview`，默认 `Split`。
    #[must_use]
    pub fn typst_three_mode() -> Self {
        Self {
            supported: vec![
                DocumentMode::Source,
                DocumentMode::Split,
                DocumentMode::Preview,
            ],
            default_mode: DocumentMode::Split,
        }
    }

    /// 纯源码单模式预设（Plain Text / 大文件分页源码）。
    #[must_use]
    pub fn source_only() -> Self {
        Self {
            supported: vec![DocumentMode::Source],
            default_mode: DocumentMode::Source,
        }
    }

    /// 只读预览单模式预设（位图图片 / 失败占位页）。
    #[must_use]
    pub fn preview_only() -> Self {
        Self {
            supported: vec![DocumentMode::Preview],
            default_mode: DocumentMode::Preview,
        }
    }

    /// 判断是否支持指定模式。
    #[must_use]
    pub fn supports(&self, mode: DocumentMode) -> bool {
        self.supported.contains(&mode)
    }

    /// 返回是否存在 2 个及以上的切换模式。
    #[must_use]
    pub fn supports_switching(&self) -> bool {
        self.supported.len() > 1
    }
}
