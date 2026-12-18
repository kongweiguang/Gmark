// @author kongweiguang

//! 工作区 Markdown 链接补全（`[[query` 触发）与 `OverlayStack` 菜单投影。
//!
//! 补全候选项绝不在视图内部自绘全屏/绝对遮罩，而是转换为 `OverlayRequest::OpenContextMenu`
//! 交由 `Workbench` 唯一 `OverlayStack` 承载，回选通过 `DocumentCommand::Custom` 路由回本视图。

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use gmark_document_runtime::{DocumentId, FileIdentity};
use gmark_plugin_sdk::{DocumentCommand, OverlayMenuEntry, OverlayRequest};
use gpui::{EntityId, SharedString};

use crate::blocks::BlockKind;

pub mod standard;
pub use standard::*;

/// 统一链接补全触发结果：优先保留既有 `[[` Wiki 形态，其余交给标准 Markdown 模型。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownLinkTrigger {
    WorkspaceWiki { range: Range<usize>, query: String },
    Standard(StandardLinkTrigger),
}

/// 检测当前光标处的链接补全触发；`[[` 始终遵循既有 Wiki 语义，标准语法在独立模型中扩展。
#[must_use]
pub fn detect_markdown_link_trigger(text: &str, caret: usize) -> Option<MarkdownLinkTrigger> {
    if let Some((range, query)) = detect_workspace_link_trigger(text, caret) {
        return Some(MarkdownLinkTrigger::WorkspaceWiki { range, query });
    }
    detect_standard_link_trigger(text, caret).map(MarkdownLinkTrigger::Standard)
}

/// 链接补全选中后通过 `DocumentCommand::Custom` 回调本视图的命令前缀。
pub const LINK_COMPLETE_COMMAND_PREFIX: &str = "markdown:link_complete:";

/// 当前键盘选中候选的菜单前缀，插件自身使用既有 OverlayStack 呈现选中态。
const LINK_COMPLETION_SELECTED_MARKER: &str = "▸ ";

const WORKSPACE_LINK_MAX_RESULTS: usize = 50;

/// 为 `MarkdownView` 提供当前工作区文件快照的可插拔数据源；Wiki 补全按 Markdown 扩展名过滤。
pub type WorkspaceMarkdownProvider = Arc<dyn Fn() -> Option<(PathBuf, Vec<PathBuf>)> + Send + Sync>;

/// 单条工作区 Markdown 链接补全候选。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceLinkCandidate {
    pub title: String,
    pub path: PathBuf,
    pub relative_workspace_path: String,
    pub disambiguate: bool,
}

/// 标准链接补全会话快照：绑定触发文本、候选、索引代次与共享文档身份，供确认前逐项复核。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandardLinkCompletionSession {
    pub trigger: StandardLinkTrigger,
    pub candidates: Vec<StandardLinkCandidate>,
    pub index_generation: u64,
    pub document_id: Option<DocumentId>,
    pub document_identity: Option<FileIdentity>,
    pub current_file: PathBuf,
    pub caret: usize,
    pub target_document: Option<PathBuf>,
}

/// 绑定到具体块与文档修订号的活动链接补全会话；`standard` 为 `None` 时保留既有 Wiki 语义。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceLinkCompletionState {
    pub block_id: EntityId,
    pub base_revision: u64,
    pub trigger_range: Range<usize>,
    pub selected: usize,
    pub candidates: Vec<WorkspaceLinkCandidate>,
    pub standard: Option<StandardLinkCompletionSession>,
}

impl WorkspaceLinkCompletionState {
    /// 标准补全浮层按输入类别生成中英文标题；Wiki 仍使用既有“工作区链接”标题。
    pub(crate) fn standard_overlay_title(
        kind: &StandardLinkCompletionKind,
        is_image: bool,
        chinese: bool,
    ) -> &'static str {
        if is_image || matches!(kind, StandardLinkCompletionKind::ImageResource) {
            if chinese { "图片" } else { "Images" }
        } else if matches!(
            kind,
            StandardLinkCompletionKind::CurrentDocumentHeading
                | StandardLinkCompletionKind::TargetDocumentHeading { .. }
        ) {
            if chinese {
                "文档标题"
            } else {
                "Document Headings"
            }
        } else if chinese {
            "文件链接"
        } else {
            "File Links"
        }
    }

    /// 将当前补全会话转换为 `OverlayRequest::OpenContextMenu`，由 `Workbench` 唯一 `OverlayStack` 展示。
    #[must_use]
    pub fn to_overlay_request(&self, anchor_x: f32, anchor_y: f32) -> OverlayRequest {
        self.to_localized_overlay_request(anchor_x, anchor_y, false)
    }

    /// 按当前界面语言生成补全菜单载荷；标准会话输出标准候选标签，Wiki 保持旧标题与条目 ID。
    #[must_use]
    pub fn to_localized_overlay_request(
        &self,
        anchor_x: f32,
        anchor_y: f32,
        chinese: bool,
    ) -> OverlayRequest {
        let (items, title): (Vec<OverlayMenuEntry>, String) = if let Some(session) = &self.standard
        {
            let item_count = session.candidates.len();
            let selected = self.selected.min(item_count.saturating_sub(1));
            let items = session
                .candidates
                .iter()
                .enumerate()
                .map(|(index, candidate)| {
                    let label = candidate.display_label();
                    let label = if index == selected && item_count > 0 {
                        format!("{LINK_COMPLETION_SELECTED_MARKER}{label}")
                    } else {
                        label
                    };
                    OverlayMenuEntry {
                        id: SharedString::from(format!("link-completion-{index}")),
                        label: SharedString::from(label),
                        shortcut: None,
                        disabled: false,
                        danger: false,
                        command: Some(DocumentCommand::Custom(format!(
                            "{LINK_COMPLETE_COMMAND_PREFIX}{index}"
                        ))),
                    }
                })
                .collect();
            let title = Self::standard_overlay_title(
                &session.trigger.kind,
                session.trigger.is_image,
                chinese,
            )
            .to_owned();
            (items, title)
        } else {
            let item_count = self.candidates.len();
            let selected = self.selected.min(item_count.saturating_sub(1));
            let items = self
                .candidates
                .iter()
                .enumerate()
                .map(|(index, candidate)| {
                    let label = if candidate.disambiguate {
                        format!(
                            "{} ({})",
                            candidate.title, candidate.relative_workspace_path
                        )
                    } else {
                        candidate.title.clone()
                    };
                    let label = if index == selected && item_count > 0 {
                        format!("{LINK_COMPLETION_SELECTED_MARKER}{label}")
                    } else {
                        label
                    };
                    OverlayMenuEntry {
                        id: SharedString::from(format!("workspace-link-{index}")),
                        label: SharedString::from(label),
                        shortcut: None,
                        disabled: false,
                        danger: false,
                        command: Some(DocumentCommand::Custom(format!(
                            "{LINK_COMPLETE_COMMAND_PREFIX}{index}"
                        ))),
                    }
                })
                .collect();
            let title = if chinese {
                "工作区链接".to_owned()
            } else {
                "Workspace Links".to_owned()
            };
            (items, title)
        };
        OverlayRequest::OpenContextMenu {
            title: Some(SharedString::from(title)),
            anchor_x,
            anchor_y,
            items,
        }
    }
}

/// 从 `DocumentCommand::Custom` 解析工作区链接补全候选索引。
#[must_use]
pub fn parse_link_complete_command(command: &DocumentCommand) -> Option<usize> {
    let DocumentCommand::Custom(raw) = command else {
        return None;
    };
    raw.strip_prefix(LINK_COMPLETE_COMMAND_PREFIX)?
        .parse::<usize>()
        .ok()
}

/// 判定给定块类型是否允许触发 `[[` 工作区链接补全。
#[must_use]
pub fn workspace_link_block_kind(kind: &BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::Paragraph
            | BlockKind::Heading { .. }
            | BlockKind::HeadingListItem { .. }
            | BlockKind::BulletedListItem
            | BlockKind::NumberedListItem
            | BlockKind::TaskListItem { .. }
            | BlockKind::Quote
            | BlockKind::Callout(_)
            | BlockKind::FootnoteDefinition
    )
}

/// 检测光标前是否存在未转义且不在行内代码内的 `[[query` 触发前缀。
#[must_use]
pub fn detect_workspace_link_trigger(text: &str, caret: usize) -> Option<(Range<usize>, String)> {
    if caret > text.len() || !text.is_char_boundary(caret) {
        return None;
    }
    let prefix = &text[..caret];
    let start = prefix.rfind("[[")?;
    let escape_count = prefix.as_bytes()[..start]
        .iter()
        .rev()
        .take_while(|byte| **byte == b'\\')
        .count();
    if escape_count % 2 == 1 {
        return None;
    }
    let query = &prefix[start + 2..];
    if query.contains(['\n', '[', ']']) || inside_inline_code(prefix, start) {
        return None;
    }
    Some((start..caret, query.to_owned()))
}

/// 按前缀/子序列相关度对工作区 Markdown 候选排序并标记重名消歧。
#[must_use]
pub fn rank_workspace_link_candidates(
    root: &Path,
    paths: Vec<PathBuf>,
    current_file: &Path,
    query: &str,
) -> Vec<WorkspaceLinkCandidate> {
    let query_lower = query.to_lowercase();
    let mut ranked = paths
        .into_iter()
        .filter(|path| path != current_file)
        .filter_map(|path| {
            let title = path.file_stem()?.to_string_lossy().to_string();
            let relative = path
                .strip_prefix(root)
                .ok()?
                .to_string_lossy()
                .replace('\\', "/");
            let title_lower = title.to_lowercase();
            let (group, score) = if title_lower.starts_with(&query_lower) {
                (0u8, -(title.len() as i64))
            } else if let Some(score) = subsequence_score(&title, query) {
                (1, -score)
            } else {
                let score = subsequence_score(&relative, query)?;
                (2, -score)
            };
            Some((group, score, relative, path, title))
        })
        .collect::<Vec<_>>();
    ranked.sort_by(|left, right| {
        (left.0, left.1, left.2.to_lowercase()).cmp(&(right.0, right.1, right.2.to_lowercase()))
    });
    ranked.truncate(WORKSPACE_LINK_MAX_RESULTS);
    let counts = ranked.iter().fold(HashMap::new(), |mut counts, item| {
        *counts.entry(item.4.to_lowercase()).or_insert(0usize) += 1;
        counts
    });
    ranked
        .into_iter()
        .map(
            |(_, _, relative_workspace_path, path, title)| WorkspaceLinkCandidate {
                disambiguate: counts.get(&title.to_lowercase()).copied().unwrap_or(0) > 1,
                path,
                relative_workspace_path,
                title,
            },
        )
        .collect()
}

/// 计算从当前文件目录到目标 Markdown 文件的 POSIX 相对路径。
#[must_use]
pub fn relative_markdown_path(from_dir: &Path, target: &Path) -> Option<String> {
    let from = from_dir.components().collect::<Vec<_>>();
    let to = target.components().collect::<Vec<_>>();
    let mut common = 0usize;
    while common < from.len() && common < to.len() && component_eq(from[common], to[common]) {
        common += 1;
    }
    if common == 0 {
        return None;
    }
    let mut parts = vec!["..".to_owned(); from.len().saturating_sub(common)];
    parts.extend(to[common..].iter().filter_map(|component| match component {
        Component::Normal(value) => Some(value.to_string_lossy().to_string()),
        _ => None,
    }));
    Some(parts.join("/"))
}

/// 拆分已经过行内解析器 ASCII 标点反转义的 `open_target`，只按首个 `#` 分离路径与锚点。
///
/// 与处理 raw Markdown 目标的 `parse_link_destination` 不同，本函数绝不再次反转义 ASCII 标点；
/// 路径和锚点的百分号解码分别由导航解析路径与锚点时各执行一次，避免 `a\\(1).md`
/// 这类已保留的反斜杠被二次解码成 `a(1).md`。
#[must_use]
pub fn split_normalized_link_target(target: &str) -> (&str, Option<&str>) {
    target
        .split_once('#')
        .map_or((target, None), |(path, anchor)| (path, Some(anchor)))
}

/// 将候选项格式化为标准 Markdown 链接文本：保留旧 Wiki 的相对路径形态，
/// 但目标统一经共享 `escape_link_path` 做且仅做一次百分号编码，再交 `format_standard_link` 序列化，
/// 使中文、空格、括号、`#`、`%` 及字面 `%23` 与跳转解析契约一致且不会重复转义已编码内容。
#[must_use]
pub fn format_completed_markdown_link(
    current_file: &Path,
    candidate: &WorkspaceLinkCandidate,
) -> Option<String> {
    let current_dir = current_file.parent()?;
    let target = relative_markdown_path(current_dir, &candidate.path)?;
    // `escape_link_path` 负责唯一一次百分号编码；`format_standard_link` 只做标签与目标定界，
    // 不再二次编码 `%`，避免把 `%23` 变成 `%2523` 或对已编码目标重复转义。
    let destination = escape_link_path(&target);
    Some(format_standard_link(&candidate.title, &destination, false))
}

fn inside_inline_code(text: &str, offset: usize) -> bool {
    let mut run = 0usize;
    let mut open: Option<usize> = None;
    for ch in text[..offset].chars() {
        if ch == '`' {
            run += 1;
        } else if run > 0 {
            open = if open == Some(run) { None } else { Some(run) };
            run = 0;
        }
    }
    if run > 0 {
        open = if open == Some(run) { None } else { Some(run) };
    }
    open.is_some()
}

fn subsequence_score(haystack: &str, query: &str) -> Option<i64> {
    if query.is_empty() {
        return Some(0);
    }
    let query_lower = query.to_lowercase();
    let haystack_lower = haystack.to_lowercase();
    let mut wanted = query_lower.chars();
    let mut current = wanted.next()?;
    let mut score = 0i64;
    let mut prev: Option<usize> = None;
    for (idx, ch) in haystack_lower.chars().enumerate() {
        if ch != current {
            continue;
        }
        score += 100;
        if prev == Some(idx.saturating_sub(1)) {
            score += 60;
        }
        prev = Some(idx);
        if let Some(next) = wanted.next() {
            current = next;
        } else {
            return Some(score - (haystack_lower.len() as i64));
        }
    }
    None
}

fn component_eq(left: Component<'_>, right: Component<'_>) -> bool {
    left.as_os_str()
        .to_string_lossy()
        .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy())
}

#[cfg(test)]
#[path = "../../tests/unit/link_completion/wiki.rs"]
mod wiki_tests;
