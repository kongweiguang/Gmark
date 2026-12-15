// @author kongweiguang

//! 标准 Markdown 链接补全独立模型。
//!
//! 本模块只承载纯触发、工作区/标题索引、排序、路径/锚点转义解析与确认回写计算，
//! 不依赖 GPUI 视图或根入口接线；第二批接入时由视图复用同一模型，保证补全结果与
//! 实际链接跳转的路径解码、锚点 `slugify` 与同名消歧规则一致，且确认前可复核触发文本。

use std::ops::Range;
use std::path::{Path, PathBuf};

/// 单次标准链接补全最多返回的候选数，防止大工作区浮层无界增长。
pub const MAX_STANDARD_LINK_RESULTS: usize = 50;

/// 显式目标 Markdown 标题读取的硬上限（字节）；调用方可以传更小上限。
pub const MAX_TARGET_HEADING_BYTES: usize = 256 * 1024;

mod heading;
mod index;
mod path;
mod pinyin;
mod trigger;

pub use heading::{
    HeadingReadError, MarkdownHeading, compute_heading_anchors, index_markdown_headings,
    read_target_headings_bounded, read_target_headings_from_reader,
};
pub use index::{
    StandardLinkCompletionEdit, WorkspaceLinkFileClass, WorkspaceLinkIndex,
    apply_standard_link_completion,
};
pub use path::{
    ParsedLinkDestination, decode_link_destination_query, escape_link_anchor, escape_link_path,
    format_link_destination, format_standard_link, parse_link_destination, path_is_within_root,
    relative_completion_destination, resolve_relative_workspace_path,
    resolve_workspace_target_path, same_workspace_file_path,
};
pub use pinyin::{PinyinSearchKey, pinyin_search_keys};
pub use trigger::{MAX_TRIGGER_LOOKBACK_BYTES, detect_standard_link_trigger};

/// 标准 Markdown 链接补全的输入语义。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StandardLinkCompletionKind {
    /// `[文字](`：工作区全部文件。
    WorkspaceFile,
    /// `![](`：图片与受支持图形资源。
    ImageResource,
    /// `[文字](./` 或 `[文字](../`：当前/上级目录内文件，沿用工作区访问边界。
    RelativePath,
    /// `[文字](#`：当前文档标题。
    CurrentDocumentHeading,
    /// `[文字](guide.md#`：明确目标 Markdown 文档的标题。
    TargetDocumentHeading {
        /// `#` 之前用户书写的原始目标路径，确认时保留其书写形式。
        target: String,
    },
}

/// 光标前已检测到的标准 Markdown 链接触发器。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandardLinkTrigger {
    /// 从 `[` 或 `![` 到光标的完整语法前缀范围。
    pub syntax_range: Range<usize>,
    /// `(` 之后到光标的完整目标范围。
    pub destination_range: Range<usize>,
    /// 选中候选后实际替换的范围：路径目标为整个 query，标题目标仅为 `#` 后的锚点 query。
    pub replace_range: Range<usize>,
    /// `[` 与 `]` 之间原始标签/alt 文本。
    pub label: String,
    /// 待匹配查询；路径类为原始目标 query，标题类为 `#` 后原始锚点 query。
    pub query: String,
    /// 是否图片语法 `![...](`。
    pub is_image: bool,
    /// 对应的补全类型。
    pub kind: StandardLinkCompletionKind,
}

impl StandardLinkTrigger {
    /// 复核文本与触发范围仍一致；直接复用有界触发器扫描，确保标签、目标、转义与类型都未变化。
    #[must_use]
    pub fn revalidate(&self, text: &str) -> bool {
        trigger::detect_standard_link_trigger(text, self.destination_range.end)
            .is_some_and(|detected| detected == *self)
    }
}

/// 候选排序时复用的上下文；标题类复用当前文档或明确目标文档的标题索引快照。
#[derive(Clone, Copy, Debug)]
pub struct StandardLinkCompletionContext<'a> {
    pub current_file: &'a Path,
    pub current_headings: &'a [MarkdownHeading],
    pub target_headings: &'a [MarkdownHeading],
}

/// 标准链接候选类别，供后续浮层选择图标或交互分支。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StandardLinkCandidateKind {
    File,
    Image,
    Heading,
}

/// 单条标准链接补全候选。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandardLinkCandidate {
    pub kind: StandardLinkCandidateKind,
    /// 主展示文本：文件名去扩展名、目录文件名或标题可见文本。
    pub title: String,
    /// 重名消歧详情：文件的工作区相对路径，或标题的 `#anchor`。
    pub detail: Option<String>,
    /// 是否应把详情并入展示标签以区分重名。
    pub disambiguate: bool,
    pub path: Option<PathBuf>,
    pub relative_workspace_path: Option<String>,
    pub anchor: Option<String>,
    pub heading_level: Option<u8>,
    /// 替换 `trigger.replace_range` 的目标片段（不含补全右括号）。
    pub insert_text: String,
    /// 完整目标展示值（路径目标含路径；标题目标含 `#` 锚点或完整 `target#anchor`）。
    pub destination: String,
}

impl StandardLinkCandidate {
    /// 返回浮层展示标签；仅在重名消歧时附带详情，避免普通文件名被路径噪声拉长。
    #[must_use]
    pub fn display_label(&self) -> String {
        match (self.disambiguate, self.detail.as_deref()) {
            (true, Some(detail)) => format!("{} ({detail})", self.title),
            _ => self.title.clone(),
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/link_completion/standard.rs"]
mod tests;
