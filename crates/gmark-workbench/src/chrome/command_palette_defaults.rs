// @author kongweiguang

//! 命令面板默认内置命令目录（按 `I18nStrings` 本地化标题与说明，并保留中英双语检索关键词）。

use std::collections::BTreeMap;

use gmark_ui::{
    actions::{ShortcutCommand, format_shortcut_for_display, resolved_shortcut_keys},
    i18n::I18nStrings,
};

use crate::chrome::command_palette_catalog::{
    CommandCapabilityRequirement, PaletteAction, PaletteCommandDescriptor, ShellChromeAction,
};
use crate::contracts::DocumentCommand;
use crate::i18n::is_chinese_strings;

fn shortcut_label(
    overrides: &BTreeMap<String, Vec<String>>,
    command: ShortcutCommand,
) -> Option<String> {
    resolved_shortcut_keys(overrides, command)
        .first()
        .map(|raw| format_shortcut_for_display(raw))
}

/// 使用英文默认语言包构造工作台内置命令目录（供无头测试与默认调用保持兼容）。
#[must_use]
pub fn default_command_palette_catalog() -> Vec<PaletteCommandDescriptor> {
    default_command_palette_catalog_localized(&I18nStrings::en_us())
}

/// 按当前 `I18nStrings` 构造本地化内置命令目录，消除中文界面下的英文命令项，
/// 同时保留中英文双语关键词以便任意输入习惯均可快速检索。
#[must_use]
pub fn default_command_palette_catalog_localized(
    strings: &I18nStrings,
) -> Vec<PaletteCommandDescriptor> {
    default_command_palette_catalog_with_shortcuts(strings, &BTreeMap::new())
}

/// 按当前 `I18nStrings` 与实时用户快捷键覆盖构造本地化内置命令目录。
#[must_use]
pub fn default_command_palette_catalog_with_shortcuts(
    strings: &I18nStrings,
    overrides: &BTreeMap<String, Vec<String>>,
) -> Vec<PaletteCommandDescriptor> {
    let zh = is_chinese_strings(strings);
    let pick =
        |zh_text: &str, en_text: &str| -> String { if zh { zh_text } else { en_text }.to_owned() };
    let key = |cmd: ShortcutCommand| shortcut_label(overrides, cmd);

    vec![
        build_cmd(
            CommandMeta {
                id: "doc.find",
                label: strings.preferences_shortcut_find_in_document.clone(),
                description: pick(
                    "在当前焦点窗格中搜索文本",
                    "Search text in the focused pane",
                ),
                keywords: "search find 查找 搜索",
                shortcut: key(ShortcutCommand::FindInDocument),
                icon: "icon/ui/search.svg",
            },
            CommandCapabilityRequirement::Searchable,
            PaletteAction::Document(DocumentCommand::Find),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.replace",
                label: strings.preferences_shortcut_replace_in_document.clone(),
                description: pick(
                    "在当前焦点窗格中查找并替换文本",
                    "Find and replace text in the focused pane",
                ),
                keywords: "replace search edit 替换 查找",
                shortcut: key(ShortcutCommand::ReplaceInDocument),
                icon: "icon/ui/search.svg",
            },
            CommandCapabilityRequirement::Replaceable,
            PaletteAction::Document(DocumentCommand::Replace),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.go_to_line",
                label: strings.preferences_shortcut_go_to_line.clone(),
                description: pick("将光标跳转到指定行号", "Jump cursor to a line number"),
                keywords: "jump line goto 跳转 行",
                shortcut: key(ShortcutCommand::GoToLine),
                icon: "icon/ui/type.svg",
            },
            CommandCapabilityRequirement::GoToLine,
            PaletteAction::Document(DocumentCommand::GoToLine),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.save",
                label: strings.preferences_shortcut_save_document.clone(),
                description: pick(
                    "保存当前焦点文档的更改",
                    "Save changes in the focused document",
                ),
                keywords: "save write disk 保存 文档",
                shortcut: key(ShortcutCommand::SaveDocument),
                icon: "icon/ui/save.svg",
            },
            CommandCapabilityRequirement::Saveable,
            PaletteAction::Document(DocumentCommand::Save),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.save_as",
                label: strings.preferences_shortcut_save_document_as.clone(),
                description: pick(
                    "将当前焦点文档另存为新路径",
                    "Save the focused document to a new path",
                ),
                keywords: "save as copy 另存为",
                shortcut: key(ShortcutCommand::SaveDocumentAs),
                icon: "icon/ui/save.svg",
            },
            CommandCapabilityRequirement::Saveable,
            PaletteAction::Document(DocumentCommand::SaveAs),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.undo",
                label: strings.preferences_shortcut_undo.clone(),
                description: pick(
                    "撤销当前焦点窗格的上一步编辑",
                    "Undo last edit in the focused pane",
                ),
                keywords: "undo revert 撤销",
                shortcut: key(ShortcutCommand::Undo),
                icon: "icon/ui/undo.svg",
            },
            CommandCapabilityRequirement::Editable,
            PaletteAction::Document(DocumentCommand::Undo),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.redo",
                label: strings.preferences_shortcut_redo.clone(),
                description: pick(
                    "重做当前焦点窗格已撤销的编辑",
                    "Redo undone edit in the focused pane",
                ),
                keywords: "redo repeat 重做",
                shortcut: key(ShortcutCommand::Redo),
                icon: "icon/ui/redo.svg",
            },
            CommandCapabilityRequirement::Editable,
            PaletteAction::Document(DocumentCommand::Redo),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.format",
                label: if zh {
                    format!("{}化文档", strings.menu_format)
                } else {
                    format!("{} Document", strings.menu_format)
                },
                description: pick(
                    "格式化当前焦点文档内容",
                    "Format the focused document content",
                ),
                keywords: "format document prettify lint 格式化 文档",
                shortcut: key(ShortcutCommand::FormatDocument),
                icon: "icon/ui/code.svg",
            },
            CommandCapabilityRequirement::SupportsFormatting,
            PaletteAction::Document(DocumentCommand::FormatDocument),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.toggle_view_mode",
                label: strings.preferences_shortcut_toggle_view_mode.clone(),
                description: pick(
                    "在实时、源码与预览模式之间切换",
                    "Switch between live, source, and preview modes",
                ),
                keywords: "mode view live source preview 视图 模式 切换",
                shortcut: key(ShortcutCommand::ToggleViewMode),
                icon: "icon/ui/live.svg",
            },
            CommandCapabilityRequirement::SupportsViewModes,
            PaletteAction::Document(DocumentCommand::ToggleViewMode),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.collapse_all_folds",
                label: pick("折叠全部区块", "Collapse All Folds"),
                description: pick(
                    "折叠当前焦点文档中的所有可折叠区块",
                    "Collapse all foldable sections in the focused document",
                ),
                keywords: "fold collapse headings 折叠 全部",
                shortcut: None,
                icon: "icon/ui/list.svg",
            },
            CommandCapabilityRequirement::SupportsFolding,
            PaletteAction::Document(DocumentCommand::CollapseAllFolds),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.expand_all_folds",
                label: pick("展开全部区块", "Expand All Folds"),
                description: pick(
                    "展开当前焦点文档中的所有已折叠区块",
                    "Expand all collapsed sections in the focused document",
                ),
                keywords: "fold expand headings 展开 全部",
                shortcut: None,
                icon: "icon/ui/list.svg",
            },
            CommandCapabilityRequirement::SupportsFolding,
            PaletteAction::Document(DocumentCommand::ExpandAllFolds),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.outline",
                label: if zh {
                    format!("显示文档{}", strings.workspace_tab_outline)
                } else {
                    format!("Show Document {}", strings.workspace_tab_outline)
                },
                description: pick(
                    "在侧栏中展开文档标题大纲",
                    "Reveal document heading outline in the sidebar",
                ),
                keywords: "outline headings toc 大纲 目录",
                shortcut: None,
                icon: "icon/ui/panel-right.svg",
            },
            CommandCapabilityRequirement::Outline,
            PaletteAction::Document(DocumentCommand::ShowDocumentOutline),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.export_html",
                label: if zh {
                    format!("{}为 {}", strings.menu_export, strings.menu_export_html)
                } else {
                    format!("{} as {}", strings.menu_export, strings.menu_export_html)
                },
                description: pick(
                    "将当前焦点文档导出为独立 HTML 文件",
                    "Export focused document to standalone HTML",
                ),
                keywords: "export html publish 导出",
                shortcut: None,
                icon: "icon/ui/file-output.svg",
            },
            CommandCapabilityRequirement::Exportable,
            PaletteAction::Document(DocumentCommand::ExportHtml),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.export_pdf",
                label: if zh {
                    format!("{}为 {}", strings.menu_export, strings.menu_export_pdf)
                } else {
                    format!("{} as {}", strings.menu_export, strings.menu_export_pdf)
                },
                description: pick(
                    "将当前焦点文档导出为 PDF 文件",
                    "Export focused document to PDF",
                ),
                keywords: "export pdf print 导出 打印",
                shortcut: None,
                icon: "icon/ui/file-output.svg",
            },
            CommandCapabilityRequirement::Exportable,
            PaletteAction::Document(DocumentCommand::ExportPdf),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.line_endings_lf",
                label: if zh {
                    format!(
                        "将{}统一为 {}",
                        strings.menu_line_endings, strings.menu_line_ending_lf
                    )
                } else {
                    format!(
                        "Normalize {} to {}",
                        strings.menu_line_endings, strings.menu_line_ending_lf
                    )
                },
                description: pick(
                    "将当前焦点文档的换行符转换为 LF",
                    "Convert line endings in the focused document to LF",
                ),
                keywords: "lf eol line endings unix 换行符",
                shortcut: None,
                icon: "icon/ui/type.svg",
            },
            CommandCapabilityRequirement::Editable,
            PaletteAction::Document(DocumentCommand::NormalizeLineEndings("lf".to_owned())),
        ),
        build_cmd(
            CommandMeta {
                id: "doc.line_endings_crlf",
                label: if zh {
                    format!(
                        "将{}统一为 {}",
                        strings.menu_line_endings, strings.menu_line_ending_crlf
                    )
                } else {
                    format!(
                        "Normalize {} to {}",
                        strings.menu_line_endings, strings.menu_line_ending_crlf
                    )
                },
                description: pick(
                    "将当前焦点文档的换行符转换为 CRLF",
                    "Convert line endings in the focused document to CRLF",
                ),
                keywords: "crlf eol line endings windows 换行符",
                shortcut: None,
                icon: "icon/ui/type.svg",
            },
            CommandCapabilityRequirement::Editable,
            PaletteAction::Document(DocumentCommand::NormalizeLineEndings("crlf".to_owned())),
        ),
        build_cmd(
            CommandMeta {
                id: "shell.split_right",
                label: strings.preferences_shortcut_split_right.clone(),
                description: pick(
                    "在右侧打开当前焦点文档的同源分屏视图",
                    "Open a sibling view of the focused document on the right",
                ),
                keywords: "split pane right horizontal 向右 拆分 分屏",
                shortcut: None,
                icon: "icon/ui/panel-right.svg",
            },
            CommandCapabilityRequirement::CanSplitSameDocument,
            PaletteAction::Shell(ShellChromeAction::SplitRight),
        ),
        build_cmd(
            CommandMeta {
                id: "shell.split_down",
                label: strings.preferences_shortcut_split_down.clone(),
                description: pick(
                    "在下方打开当前焦点文档的同源分屏视图",
                    "Open a sibling view of the focused document below",
                ),
                keywords: "split pane down vertical 向下 拆分 分屏",
                shortcut: None,
                icon: "icon/ui/panel-bottom.svg",
            },
            CommandCapabilityRequirement::CanSplitSameDocument,
            PaletteAction::Shell(ShellChromeAction::SplitDown),
        ),
        build_cmd(
            CommandMeta {
                id: "shell.balance_panes",
                label: strings.preferences_shortcut_balance_panes.clone(),
                description: pick(
                    "均分重置所有窗格拆分比例",
                    "Reset all pane split ratios evenly",
                ),
                keywords: "balance panes layout reset 平衡 窗格",
                shortcut: None,
                icon: "icon/ui/align-center.svg",
            },
            CommandCapabilityRequirement::Always,
            PaletteAction::Shell(ShellChromeAction::BalancePanes),
        ),
        build_cmd(
            CommandMeta {
                id: "shell.quick_open",
                label: strings.quick_open_title.clone(),
                description: pick(
                    "按文件名过滤并快速打开工作区文件",
                    "Filter and open a file from the workspace",
                ),
                keywords: "quick open file search 快速 打开 文件",
                shortcut: key(ShortcutCommand::QuickOpen),
                icon: "icon/ui/files.svg",
            },
            CommandCapabilityRequirement::Always,
            PaletteAction::Shell(ShellChromeAction::OpenQuickOpen),
        ),
        build_cmd(
            CommandMeta {
                id: "shell.open_safe_source",
                label: format!("{}…", strings.menu_open_safe_source),
                description: pick(
                    "以轻量分页安全源码模式打开大文件或疑难文件",
                    "Open a file directly in lightweight paged safe source mode",
                ),
                keywords: "open safe source large paged 安全 源码 打开 大文件",
                shortcut: None,
                icon: "icon/ui/files.svg",
            },
            CommandCapabilityRequirement::Always,
            PaletteAction::Shell(ShellChromeAction::Custom("shell:open_safe_source".into())),
        ),
        build_cmd(
            CommandMeta {
                id: "shell.check_updates",
                label: strings.menu_check_updates.clone(),
                description: pick(
                    "检查是否有可用的 GMark 新版本",
                    "Check whether a newer GMark release is available",
                ),
                keywords: "update release upgrade 检查 更新",
                shortcut: None,
                icon: "icon/ui/update.svg",
            },
            CommandCapabilityRequirement::Always,
            PaletteAction::Shell(ShellChromeAction::CheckUpdates),
        ),
    ]
}

struct CommandMeta {
    id: &'static str,
    label: String,
    description: String,
    keywords: &'static str,
    shortcut: Option<String>,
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
