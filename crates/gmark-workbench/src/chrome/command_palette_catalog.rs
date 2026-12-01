// @author kongweiguang

//! 命令面板与自绘菜单共用的能力门禁、命令目录与模糊过滤算法。
//!
//! 命令可用性 100% 由当前焦点 `PaneItemHandle::capabilities(cx)` 决定，
//! 不读取根壳空状态，从而从根源消除多窗格下命令面板错误禁用或误启用的问题（BUG-06）。

use gmark_document_core::DocumentCapabilities;
use gpui::SharedString;

use crate::contracts::{DocumentCommand, OverlayMenuEntry};

const MAX_PALETTE_RESULTS: usize = 100;

/// 命令面板与菜单项的能力前置条件，严格映射到 `DocumentCapabilities`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CommandCapabilityRequirement {
    /// 始终可用（如壳层窗口/平衡窗格/快速打开/检查更新等动作）。
    #[default]
    Always,
    /// 需要焦点项支持编辑且未强制只读。
    Editable,
    /// 需要焦点项支持保存且未强制只读。
    Saveable,
    /// 需要焦点项支持查找。
    Searchable,
    /// 需要焦点项支持替换且未强制只读。
    Replaceable,
    /// 需要焦点项支持跳转行。
    GoToLine,
    /// 需要焦点项支持文档大纲。
    Outline,
    /// 需要焦点项支持导出。
    Exportable,
    /// 需要焦点项支持同文档拆分视图。
    CanSplitSameDocument,
    /// 需要焦点项支持多视图模式切换。
    SupportsViewModes,
    /// 需要焦点项支持拼写检查。
    SupportsSpellcheck,
    /// 需要焦点项支持文档/选区格式化且未强制只读。
    SupportsFormatting,
    /// 需要焦点项支持代码/标题折叠。
    SupportsFolding,
}

impl CommandCapabilityRequirement {
    /// 依据当前焦点 `PaneItemHandle::capabilities(cx)` 动态判定命令是否可用。
    #[must_use]
    pub const fn is_satisfied_by(self, capabilities: DocumentCapabilities) -> bool {
        match self {
            Self::Always => true,
            Self::Editable => capabilities.editable && !capabilities.read_only_forced,
            Self::Saveable => capabilities.saveable && !capabilities.read_only_forced,
            Self::Searchable => capabilities.searchable,
            Self::Replaceable => capabilities.replaceable && !capabilities.read_only_forced,
            Self::GoToLine => capabilities.go_to_line,
            Self::Outline => capabilities.outline,
            Self::Exportable => capabilities.exportable,
            Self::CanSplitSameDocument => capabilities.can_split_same_document,
            Self::SupportsViewModes => capabilities.supports_view_modes,
            Self::SupportsSpellcheck => capabilities.supports_spellcheck,
            Self::SupportsFormatting => {
                capabilities.supports_formatting && !capabilities.read_only_forced
            }
            Self::SupportsFolding => capabilities.supports_folding,
        }
    }
}

/// 窗口级壳层动作（非单文档语义命令）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellChromeAction {
    SplitRight,
    SplitDown,
    BalancePanes,
    ToggleWorkspaceSidebar,
    ToggleDocumentSidebar,
    OpenQuickOpen,
    CheckUpdates,
    Custom(SharedString),
}

/// 命令面板条目触发的目标动作：文档命令或窗口壳层动作。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteAction {
    Document(DocumentCommand),
    Shell(ShellChromeAction),
}

/// 单条命令面板静态描述符。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteCommandDescriptor {
    pub id: SharedString,
    pub label: SharedString,
    pub description: SharedString,
    pub keywords: SharedString,
    pub shortcut: Option<SharedString>,
    pub icon: &'static str,
    pub requirement: CommandCapabilityRequirement,
    pub action: PaletteAction,
    pub danger: bool,
}

/// 结合焦点项能力解析后的运行时命令条目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedPaletteCommand {
    pub descriptor: PaletteCommandDescriptor,
    pub enabled: bool,
}

impl ResolvedPaletteCommand {
    /// 转换为 `OverlayStack` 可承载的 `OverlayMenuEntry` 快照。
    #[must_use]
    pub fn to_overlay_entry(&self) -> OverlayMenuEntry {
        OverlayMenuEntry {
            id: self.descriptor.id.clone(),
            label: self.descriptor.label.clone(),
            shortcut: self.descriptor.shortcut.clone(),
            disabled: !self.enabled,
            danger: self.descriptor.danger,
            command: match &self.descriptor.action {
                PaletteAction::Document(cmd) => Some(cmd.clone()),
                PaletteAction::Shell(_) => None,
            },
        }
    }
}

/// 依据焦点 `DocumentCapabilities` 解析整份命令目录的启用/禁用状态。
#[must_use]
pub fn resolve_palette_commands(
    catalog: &[PaletteCommandDescriptor],
    capabilities: DocumentCapabilities,
) -> Vec<ResolvedPaletteCommand> {
    catalog
        .iter()
        .cloned()
        .map(|descriptor| {
            let enabled = descriptor.requirement.is_satisfied_by(capabilities);
            ResolvedPaletteCommand {
                descriptor,
                enabled,
            }
        })
        .collect()
}

/// 对已解析命令执行不区分大小写的前缀/子串/子序列打分过滤，可用项优先于同分禁用项。
#[must_use]
pub fn filter_resolved_commands(commands: &[ResolvedPaletteCommand], query: &str) -> Vec<usize> {
    let trimmed = query.trim();
    let mut matches = commands
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let search_haystack = format!(
                "{} {} {}",
                entry.descriptor.label, entry.descriptor.description, entry.descriptor.keywords
            );
            let base_score = fuzzy_match_score(&search_haystack, trimmed)?;
            let availability_bonus = if entry.enabled { 500 } else { 0 };
            Some((index, base_score + availability_bonus))
        })
        .collect::<Vec<_>>();
    matches.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    matches.truncate(MAX_PALETTE_RESULTS);
    matches.into_iter().map(|(index, _)| index).collect()
}

/// 通用大小写不敏感模糊匹配打分，供命令面板与 QuickOpen 共用。
#[must_use]
pub fn fuzzy_match_score(haystack: &str, query: &str) -> Option<i64> {
    if query.is_empty() {
        return Some(0);
    }
    let query_lower = query.to_lowercase();
    let haystack_lower = haystack.to_lowercase();
    let len_penalty = i64::try_from(haystack_lower.len()).unwrap_or(i64::MAX / 4);
    if haystack_lower.starts_with(&query_lower) {
        return Some(10_000 - len_penalty);
    }
    if let Some(pos) = haystack_lower.find(&query_lower) {
        let pos_penalty = i64::try_from(pos).unwrap_or(i64::MAX / 4);
        return Some(7_500 - pos_penalty - len_penalty);
    }
    let mut wanted_iter = query_lower.chars();
    let mut wanted = wanted_iter.next()?;
    let mut score = 0_i64;
    let mut previous = None;
    for (index, ch) in haystack_lower.chars().enumerate() {
        if ch != wanted {
            continue;
        }
        score += 100;
        if previous == Some(index.saturating_sub(1)) {
            score += 60;
        }
        previous = Some(index);
        if let Some(next) = wanted_iter.next() {
            wanted = next;
        } else {
            return Some(score - len_penalty);
        }
    }
    None
}

/// 默认内置工作台命令目录，覆盖常见文档语义命令与窗口级壳层动作。
#[must_use]
pub fn default_command_palette_catalog() -> Vec<PaletteCommandDescriptor> {
    vec![
        build_cmd(
            CommandMeta {
                id: "doc.find",
                label: "Find in Document",
                description: "Search text in the focused pane",
                keywords: "search find",
                shortcut: Some("Ctrl+F"),
                icon: "icon/ui/search.svg",
            },
            CommandCapabilityRequirement::Searchable,
            PaletteAction::Document(DocumentCommand::Find),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.replace",
                label: "Replace in Document",
                description: "Find and replace text in the focused pane",
                keywords: "replace search edit",
                shortcut: Some("Ctrl+H"),
                icon: "icon/ui/search.svg",
            },
            CommandCapabilityRequirement::Replaceable,
            PaletteAction::Document(DocumentCommand::Replace),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.go_to_line",
                label: "Go to Line",
                description: "Jump cursor to a line number",
                keywords: "jump line goto",
                shortcut: Some("Ctrl+G"),
                icon: "icon/ui/type.svg",
            },
            CommandCapabilityRequirement::GoToLine,
            PaletteAction::Document(DocumentCommand::GoToLine),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.save",
                label: "Save Document",
                description: "Save changes in the focused document",
                keywords: "save write disk",
                shortcut: Some("Ctrl+S"),
                icon: "icon/ui/save.svg",
            },
            CommandCapabilityRequirement::Saveable,
            PaletteAction::Document(DocumentCommand::Save),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.save_as",
                label: "Save Document As",
                description: "Save the focused document to a new path",
                keywords: "save as copy",
                shortcut: Some("Ctrl+Shift+S"),
                icon: "icon/ui/save.svg",
            },
            CommandCapabilityRequirement::Saveable,
            PaletteAction::Document(DocumentCommand::SaveAs),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.undo",
                label: "Undo",
                description: "Undo last edit in the focused pane",
                keywords: "undo revert",
                shortcut: Some("Ctrl+Z"),
                icon: "icon/ui/undo.svg",
            },
            CommandCapabilityRequirement::Editable,
            PaletteAction::Document(DocumentCommand::Undo),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.redo",
                label: "Redo",
                description: "Redo undone edit in the focused pane",
                keywords: "redo repeat",
                shortcut: Some("Ctrl+Y"),
                icon: "icon/ui/redo.svg",
            },
            CommandCapabilityRequirement::Editable,
            PaletteAction::Document(DocumentCommand::Redo),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.format",
                label: "Format Document",
                description: "Format the focused document content",
                keywords: "format prettify lint",
                shortcut: None,
                icon: "icon/ui/code.svg",
            },
            CommandCapabilityRequirement::SupportsFormatting,
            PaletteAction::Document(DocumentCommand::FormatDocument),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.toggle_view_mode",
                label: "Toggle View Mode",
                description: "Switch between live, source, and preview modes",
                keywords: "mode view live source preview",
                shortcut: Some("Ctrl+/"),
                icon: "icon/ui/live.svg",
            },
            CommandCapabilityRequirement::SupportsViewModes,
            PaletteAction::Document(DocumentCommand::ToggleViewMode),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.collapse_all_folds",
                label: "Collapse All Folds",
                description: "Collapse all foldable sections in the focused document",
                keywords: "fold collapse headings",
                shortcut: None,
                icon: "icon/ui/list.svg",
            },
            CommandCapabilityRequirement::SupportsFolding,
            PaletteAction::Document(DocumentCommand::CollapseAllFolds),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.expand_all_folds",
                label: "Expand All Folds",
                description: "Expand all collapsed sections in the focused document",
                keywords: "fold expand headings",
                shortcut: None,
                icon: "icon/ui/list.svg",
            },
            CommandCapabilityRequirement::SupportsFolding,
            PaletteAction::Document(DocumentCommand::ExpandAllFolds),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.outline",
                label: "Show Document Outline",
                description: "Reveal document heading outline in the sidebar",
                keywords: "outline headings toc",
                shortcut: None,
                icon: "icon/ui/panel-right.svg",
            },
            CommandCapabilityRequirement::Outline,
            PaletteAction::Document(DocumentCommand::ShowDocumentOutline),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.export_html",
                label: "Export as HTML",
                description: "Export focused document to standalone HTML",
                keywords: "export html publish",
                shortcut: None,
                icon: "icon/ui/file-output.svg",
            },
            CommandCapabilityRequirement::Exportable,
            PaletteAction::Document(DocumentCommand::ExportHtml),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.export_pdf",
                label: "Export as PDF",
                description: "Export focused document to PDF",
                keywords: "export pdf print",
                shortcut: None,
                icon: "icon/ui/file-output.svg",
            },
            CommandCapabilityRequirement::Exportable,
            PaletteAction::Document(DocumentCommand::ExportPdf),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.line_endings_lf",
                label: "Normalize Line Endings to LF",
                description: "Convert line endings in the focused document to LF",
                keywords: "lf eol line endings unix",
                shortcut: None,
                icon: "icon/ui/type.svg",
            },
            CommandCapabilityRequirement::Editable,
            PaletteAction::Document(DocumentCommand::NormalizeLineEndings("lf".to_owned())),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.line_endings_crlf",
                label: "Normalize Line Endings to CRLF",
                description: "Convert line endings in the focused document to CRLF",
                keywords: "crlf eol line endings windows",
                shortcut: None,
                icon: "icon/ui/type.svg",
            },
            CommandCapabilityRequirement::Editable,
            PaletteAction::Document(DocumentCommand::NormalizeLineEndings("crlf".to_owned())),
        ),
        build_cmd(
            CommandMeta {
                id: "shell.split_right",
                label: "Split Pane Right",
                description: "Open a sibling view of the focused document on the right",
                keywords: "split pane right horizontal",
                shortcut: None,
                icon: "icon/ui/panel-right.svg",
            },
            CommandCapabilityRequirement::CanSplitSameDocument,
            PaletteAction::Shell(ShellChromeAction::SplitRight),
        ),
        build_cmd(
            CommandMeta {
                id: "shell.split_down",
                label: "Split Pane Down",
                description: "Open a sibling view of the focused document below",
                keywords: "split pane down vertical",
                shortcut: None,
                icon: "icon/ui/panel-bottom.svg",
            },
            CommandCapabilityRequirement::CanSplitSameDocument,
            PaletteAction::Shell(ShellChromeAction::SplitDown),
        ),
        build_cmd(
            CommandMeta {
                id: "shell.balance_panes",
                label: "Balance Panes",
                description: "Reset all pane split ratios evenly",
                keywords: "balance panes layout reset",
                shortcut: None,
                icon: "icon/ui/align-center.svg",
            },
            CommandCapabilityRequirement::Always,
            PaletteAction::Shell(ShellChromeAction::BalancePanes),
        ),
        build_cmd(
            CommandMeta {
                id: "shell.quick_open",
                label: "Quick Open File",
                description: "Filter and open a file from the workspace",
                keywords: "quick open file search",
                shortcut: Some("Ctrl+P"),
                icon: "icon/ui/files.svg",
            },
            CommandCapabilityRequirement::Always,
            PaletteAction::Shell(ShellChromeAction::OpenQuickOpen),
        ),
        build_cmd(
            CommandMeta {
                id: "shell.check_updates",
                label: "Check for Updates",
                description: "Check whether a newer GMark release is available",
                keywords: "update release upgrade",
                shortcut: None,
                icon: "icon/ui/refresh.svg",
            },
            CommandCapabilityRequirement::Always,
            PaletteAction::Shell(ShellChromeAction::CheckUpdates),
        ),
    ]
}

struct CommandMeta {
    id: &'static str,
    label: &'static str,
    description: &'static str,
    keywords: &'static str,
    shortcut: Option<&'static str>,
    icon: &'static str,
}

fn build_cmd(
    meta: CommandMeta,
    requirement: CommandCapabilityRequirement,
    action: PaletteAction,
) -> PaletteCommandDescriptor {
    PaletteCommandDescriptor {
        id: meta.id.into(),
        label: meta.label.into(),
        description: meta.description.into(),
        keywords: meta.keywords.into(),
        shortcut: meta.shortcut.map(Into::into),
        icon: meta.icon,
        requirement,
        action,
        danger: false,
    }
}
