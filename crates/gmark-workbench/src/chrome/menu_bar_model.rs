// @author kongweiguang

//! 自绘菜单栏的数据模型与默认顶层菜单定义。

use gpui::SharedString;

use crate::chrome::command_palette_catalog::{
    CommandCapabilityRequirement, PaletteAction, ShellChromeAction,
};
use crate::contracts::DocumentCommand;

/// 菜单条目模型：命令项或分隔线。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuBarItem {
    Action {
        id: SharedString,
        label: SharedString,
        shortcut: Option<SharedString>,
        checked: bool,
        requirement: CommandCapabilityRequirement,
        action: PaletteAction,
    },
    Separator,
}

/// 一级菜单定义（如 File / Edit / View / Help）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopLevelMenu {
    pub id: SharedString,
    pub label: SharedString,
    pub items: Vec<MenuBarItem>,
}

/// 构造默认应用自绘菜单定义（File / Edit / View / Help）。
#[must_use]
pub fn default_top_level_menus() -> Vec<TopLevelMenu> {
    vec![
        TopLevelMenu {
            id: "menu.file".into(),
            label: "File".into(),
            items: vec![
                menu_shell_item(
                    "menu.file.quick_open",
                    "Quick Open...",
                    Some("Ctrl+P"),
                    CommandCapabilityRequirement::Always,
                    ShellChromeAction::OpenQuickOpen,
                ),
                MenuBarItem::Separator,
                menu_doc_item(
                    "menu.file.save",
                    "Save",
                    Some("Ctrl+S"),
                    CommandCapabilityRequirement::Saveable,
                    DocumentCommand::Save,
                ),
                menu_doc_item(
                    "menu.file.save_as",
                    "Save As...",
                    Some("Ctrl+Shift+S"),
                    CommandCapabilityRequirement::Saveable,
                    DocumentCommand::SaveAs,
                ),
                MenuBarItem::Separator,
                menu_doc_item(
                    "menu.file.export_html",
                    "Export HTML",
                    None,
                    CommandCapabilityRequirement::Exportable,
                    DocumentCommand::ExportHtml,
                ),
                menu_doc_item(
                    "menu.file.export_pdf",
                    "Export PDF",
                    None,
                    CommandCapabilityRequirement::Exportable,
                    DocumentCommand::ExportPdf,
                ),
            ],
        },
        TopLevelMenu {
            id: "menu.edit".into(),
            label: "Edit".into(),
            items: vec![
                menu_doc_item(
                    "menu.edit.undo",
                    "Undo",
                    Some("Ctrl+Z"),
                    CommandCapabilityRequirement::Editable,
                    DocumentCommand::Undo,
                ),
                menu_doc_item(
                    "menu.edit.redo",
                    "Redo",
                    Some("Ctrl+Y"),
                    CommandCapabilityRequirement::Editable,
                    DocumentCommand::Redo,
                ),
                MenuBarItem::Separator,
                menu_doc_item(
                    "menu.edit.find",
                    "Find",
                    Some("Ctrl+F"),
                    CommandCapabilityRequirement::Searchable,
                    DocumentCommand::Find,
                ),
                menu_doc_item(
                    "menu.edit.replace",
                    "Replace",
                    Some("Ctrl+H"),
                    CommandCapabilityRequirement::Replaceable,
                    DocumentCommand::Replace,
                ),
                menu_doc_item(
                    "menu.edit.format",
                    "Format Document",
                    None,
                    CommandCapabilityRequirement::SupportsFormatting,
                    DocumentCommand::FormatDocument,
                ),
            ],
        },
        TopLevelMenu {
            id: "menu.view".into(),
            label: "View".into(),
            items: vec![
                menu_doc_item(
                    "menu.view.toggle_mode",
                    "Toggle View Mode",
                    Some("Ctrl+/"),
                    CommandCapabilityRequirement::SupportsViewModes,
                    DocumentCommand::ToggleViewMode,
                ),
                menu_doc_item(
                    "menu.view.outline",
                    "Document Outline",
                    None,
                    CommandCapabilityRequirement::Outline,
                    DocumentCommand::ShowDocumentOutline,
                ),
                MenuBarItem::Separator,
                menu_shell_item(
                    "menu.view.split_right",
                    "Split Right",
                    None,
                    CommandCapabilityRequirement::CanSplitSameDocument,
                    ShellChromeAction::SplitRight,
                ),
                menu_shell_item(
                    "menu.view.balance",
                    "Balance Panes",
                    None,
                    CommandCapabilityRequirement::Always,
                    ShellChromeAction::BalancePanes,
                ),
            ],
        },
        TopLevelMenu {
            id: "menu.help".into(),
            label: "Help".into(),
            items: vec![menu_shell_item(
                "menu.help.updates",
                "Check for Updates...",
                None,
                CommandCapabilityRequirement::Always,
                ShellChromeAction::CheckUpdates,
            )],
        },
    ]
}

fn menu_doc_item(
    id: &'static str,
    label: &'static str,
    shortcut: Option<&'static str>,
    requirement: CommandCapabilityRequirement,
    command: DocumentCommand,
) -> MenuBarItem {
    MenuBarItem::Action {
        id: id.into(),
        label: label.into(),
        shortcut: shortcut.map(Into::into),
        checked: false,
        requirement,
        action: PaletteAction::Document(command),
    }
}

fn menu_shell_item(
    id: &'static str,
    label: &'static str,
    shortcut: Option<&'static str>,
    requirement: CommandCapabilityRequirement,
    action: ShellChromeAction,
) -> MenuBarItem {
    MenuBarItem::Action {
        id: id.into(),
        label: label.into(),
        shortcut: shortcut.map(Into::into),
        checked: false,
        requirement,
        action: PaletteAction::Shell(action),
    }
}
