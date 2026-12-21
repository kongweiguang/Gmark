// @author kongweiguang

//! 文档大纲侧栏模型、格式专属顶栏元数据与跳转命令路由。
//!
//! 本模块不直接解析任何文档格式（Markdown / JSON / CSV 等）：
//! - 所有大纲/结构/列/文档信息条目均由当前焦点窗格插件经 `OutlineContribution` 提供；
//! - 点击大纲项统一构造跳转命令并通过 `Workbench::dispatch_document_command` 精准派发给焦点窗格。

use std::collections::HashSet;
use std::rc::Rc;

use gmark_document_core::FormatId;
use gmark_ui::i18n::I18nStrings;
use gpui::{App, Context, SharedString, Window};

use crate::chrome::ChromeSnapshot;
use crate::contracts::{CommandDispatchResult, OutlineContribution, OutlineEntryContribution};
use crate::i18n::localize_mode_label;
use crate::workbench::Workbench;
use crate::workbench::sidebar_layout::{
    DOCUMENT_SIDEBAR_DEFAULT_WIDTH, DOCUMENT_SIDEBAR_MIN_WIDTH, normalize_preferred_width,
};

pub use super::outline_render::{render_document_sidebar_panel, render_outline_sidebar_panel};
pub use gmark_plugin_sdk::{
    OUTLINE_JUMP_COMMAND_PREFIX, OutlineJumpTarget, build_outline_jump_command,
    parse_outline_jump_command,
};

const OUTLINE_ICON: &str = "icon/ui/outline.svg";
const STRUCTURE_ICON: &str = "icon/ui/code.svg";
const COLUMNS_ICON: &str = "icon/ui/table.svg";
const INFO_ICON: &str = "icon/ui/info.svg";

/// 按当前焦点文档格式解析出的右侧文档导航栏标题与图标元数据。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentSidebarHeader {
    pub title: SharedString,
    pub icon: &'static str,
    pub is_info_mode: bool,
}

/// 依据 `ChromeSnapshot` 的 `format_id` 与分页状态解析右侧文档导航栏专属图标与标题。
///
/// PDF、Typst 与源码文档存在非 `"info:"` 前缀的真实条目时展示可跳转大纲，否则回退为文档信息模式。
#[must_use]
pub fn document_sidebar_header(
    snapshot: &ChromeSnapshot,
    strings: &I18nStrings,
) -> DocumentSidebarHeader {
    let is_paged = snapshot
        .status_bar
        .mode_label
        .as_deref()
        .is_some_and(|mode| mode.eq_ignore_ascii_case("paged source") || mode == "分页源码");
    if is_paged {
        return DocumentSidebarHeader {
            title: strings.document_sidebar_info.clone().into(),
            icon: INFO_ICON,
            is_info_mode: true,
        };
    }
    match snapshot.format_id.as_ref().map(FormatId::as_str) {
        Some("markdown") => DocumentSidebarHeader {
            title: strings.workspace_tab_outline.clone().into(),
            icon: OUTLINE_ICON,
            is_info_mode: false,
        },
        Some("pdf" | "typst") => {
            let has_outline_entries = snapshot
                .outline
                .entries
                .iter()
                .any(|entry| !entry.id.starts_with("info:"));
            if has_outline_entries {
                DocumentSidebarHeader {
                    title: strings.workspace_tab_outline.clone().into(),
                    icon: OUTLINE_ICON,
                    is_info_mode: false,
                }
            } else {
                DocumentSidebarHeader {
                    title: strings.document_sidebar_info.clone().into(),
                    icon: INFO_ICON,
                    is_info_mode: true,
                }
            }
        }
        Some("json" | "json_lines" | "jsonl") => DocumentSidebarHeader {
            title: strings.document_sidebar_structure.clone().into(),
            icon: STRUCTURE_ICON,
            is_info_mode: false,
        },
        Some("csv" | "tsv") => DocumentSidebarHeader {
            title: strings.document_sidebar_columns.clone().into(),
            icon: COLUMNS_ICON,
            is_info_mode: false,
        },
        _ => {
            let has_outline_entries = snapshot
                .outline
                .entries
                .iter()
                .any(|entry| !entry.id.starts_with("info:"));
            if has_outline_entries {
                DocumentSidebarHeader {
                    title: strings.workspace_tab_outline.clone().into(),
                    icon: OUTLINE_ICON,
                    is_info_mode: false,
                }
            } else {
                DocumentSidebarHeader {
                    title: strings.document_sidebar_info.clone().into(),
                    icon: INFO_ICON,
                    is_info_mode: true,
                }
            }
        }
    }
}

/// 当信息模式插件未提供显式条目时，由 `ChromeSnapshot` 生成基础文档元信息回退列表。
#[must_use]
pub fn fallback_document_info_entries(
    snapshot: &ChromeSnapshot,
    strings: &I18nStrings,
) -> Vec<OutlineEntryContribution> {
    let mut entries = Vec::new();
    let entry = |id: &'static str, title: String| OutlineEntryContribution {
        id: id.into(),
        title: title.into(),
        level: 1,
        source_line: 0,
    };
    if !snapshot.title.is_empty() {
        entries.push(entry("info:name", snapshot.title.to_string()));
    }
    if let Some(format) = snapshot.format_id.as_ref() {
        let label = if *format == FormatId::JSON_LINES {
            "JSONL".to_owned()
        } else {
            format.as_str().to_ascii_uppercase()
        };
        entries.push(entry(
            "info:format",
            format!("{}: {label}", strings.document_sidebar_format),
        ));
    }
    if let Some(enc) = snapshot.status_bar.encoding_label.as_ref() {
        entries.push(entry(
            "info:encoding",
            format!("{}: {enc}", strings.document_sidebar_encoding),
        ));
    }
    if let Some(eol) = snapshot.status_bar.line_ending_label.as_ref() {
        entries.push(entry(
            "info:eol",
            format!("{}: {eol}", strings.document_sidebar_line_endings),
        ));
    }
    if let Some(mode) = snapshot.status_bar.mode_label.as_ref() {
        entries.push(entry(
            "info:mode",
            localize_mode_label(mode.as_ref(), strings).to_string(),
        ));
    }
    entries
}

/// 层次化后的大纲展示节点，兼容 Markdown 标题与任意 JSON/结构化插件层级。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineTreeNode {
    pub entry: OutlineEntryContribution,
    pub children: Vec<OutlineTreeNode>,
}

/// 扁平化后的大纲可见行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisibleOutlineRow {
    pub entry: OutlineEntryContribution,
    pub depth: usize,
    pub has_children: bool,
    pub collapsed: bool,
}

/// 将大纲点击事件精准派发给当前焦点窗格。
pub fn dispatch_outline_jump(
    workbench: &mut Workbench,
    entry: &OutlineEntryContribution,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> CommandDispatchResult {
    let origin = workbench.capture_current_navigation_spot(cx);
    let target = crate::navigation::NavigationSpot {
        path: workbench.focused_item().and_then(|item| item.file_path(cx)),
        line: entry.source_line,
        column: 0,
    };
    workbench.dispatch_recorded_navigation_command(
        build_outline_jump_command(entry),
        origin,
        target,
        window,
        cx,
    )
}

/// 根据平铺 `OutlineContribution::entries` 的 `level` 构建层级大纲树。
#[must_use]
pub fn build_outline_hierarchy(entries: &[OutlineEntryContribution]) -> Vec<OutlineTreeNode> {
    let mut roots: Vec<OutlineTreeNode> = Vec::new();
    let mut stack: Vec<(u8, Vec<usize>)> = Vec::new();

    for entry in entries {
        while stack
            .last()
            .is_some_and(|(parent_level, _)| *parent_level >= entry.level)
        {
            stack.pop();
        }
        let node = OutlineTreeNode {
            entry: entry.clone(),
            children: Vec::new(),
        };
        let parent_path = stack.last().map(|(_, path)| path.clone());
        let siblings = match &parent_path {
            Some(path) => children_at_path_mut(&mut roots, path),
            None => &mut roots,
        };
        siblings.push(node);
        let mut next_path = parent_path.unwrap_or_default();
        next_path.push(siblings.len() - 1);
        stack.push((entry.level, next_path));
    }
    roots
}

/// 按当前折叠状态将大纲树扁平化为可见行。
#[must_use]
pub fn flatten_outline_rows(
    nodes: &[OutlineTreeNode],
    collapsed: &HashSet<SharedString>,
) -> Vec<VisibleOutlineRow> {
    let mut rows = Vec::new();
    collect_outline_rows(nodes, collapsed, 0, &mut rows);
    rows
}

/// 大纲侧栏折叠与停靠状态（独立于文档内容，不污染插件状态）。
#[derive(Clone, Debug)]
pub struct OutlineSidebarState {
    pub is_open: bool,
    pub width: f32,
    pub collapsed: HashSet<SharedString>,
    pub selected_entry_id: Option<SharedString>,
}

impl Default for OutlineSidebarState {
    fn default() -> Self {
        Self {
            is_open: true,
            width: DOCUMENT_SIDEBAR_DEFAULT_WIDTH,
            collapsed: HashSet::new(),
            selected_entry_id: None,
        }
    }
}

impl OutlineSidebarState {
    /// 切换指定大纲节点的展开/折叠状态。
    pub fn toggle_collapsed(&mut self, entry_id: &SharedString) {
        if !self.collapsed.remove(entry_id) {
            self.collapsed.insert(entry_id.clone());
        }
    }

    /// 调整侧栏偏好宽度：使用共享最小宽度与防御性存储上限，不再施加 360px 视觉上限。
    pub fn set_width(&mut self, width: f32) {
        self.width = normalize_preferred_width(
            width,
            DOCUMENT_SIDEBAR_MIN_WIDTH,
            DOCUMENT_SIDEBAR_DEFAULT_WIDTH,
        );
    }

    /// 按最新 `OutlineContribution` 裁剪已失效的折叠/选中 ID，防止跨文档切换残留旧状态。
    pub fn prune_against(&mut self, contribution: &OutlineContribution) {
        let valid: HashSet<&SharedString> = contribution.entries.iter().map(|e| &e.id).collect();
        self.collapsed.retain(|id| valid.contains(id));
        if let Some(selected) = &self.selected_entry_id
            && !valid.contains(selected)
        {
            self.selected_entry_id = None;
        }
    }
}

/// 点击大纲条目的回调类型。
pub type OutlineJumpHandler = Rc<dyn Fn(OutlineEntryContribution, &mut Window, &mut App) + 'static>;
/// 切换大纲节点折叠状态的回调类型。
pub type OutlineToggleHandler = Rc<dyn Fn(SharedString, &mut Window, &mut App) + 'static>;

fn children_at_path_mut<'a>(
    nodes: &'a mut Vec<OutlineTreeNode>,
    path: &[usize],
) -> &'a mut Vec<OutlineTreeNode> {
    let mut current = nodes;
    for &index in path {
        current = &mut current[index].children;
    }
    current
}

fn collect_outline_rows(
    nodes: &[OutlineTreeNode],
    collapsed: &HashSet<SharedString>,
    depth: usize,
    out: &mut Vec<VisibleOutlineRow>,
) {
    for node in nodes {
        let has_children = !node.children.is_empty();
        let is_collapsed = has_children && collapsed.contains(&node.entry.id);
        out.push(VisibleOutlineRow {
            entry: node.entry.clone(),
            depth,
            has_children,
            collapsed: is_collapsed,
        });
        if has_children && !is_collapsed {
            collect_outline_rows(&node.children, collapsed, depth + 1, out);
        }
    }
}
