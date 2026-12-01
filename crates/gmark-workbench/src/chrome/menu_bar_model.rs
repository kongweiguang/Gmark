// @author kongweiguang

//! 自绘菜单栏的数据模型与默认顶层菜单定义（统一消费 `I18nStrings`）。

use gmark_ui::i18n::I18nStrings;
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

/// 一级菜单定义（如 File / Edit / View / Help 或 文件 / 编辑 / 视图 / 帮助）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopLevelMenu {
    pub id: SharedString,
    pub label: SharedString,
    pub items: Vec<MenuBarItem>,
}

/// 使用默认英文文案构造应用自绘菜单定义（File / Edit / View / Help）。
#[must_use]
pub fn default_top_level_menus() -> Vec<TopLevelMenu> {
    default_top_level_menus_localized(&I18nStrings::en_us())
}

/// 按当前 `I18nStrings` 构造本地化应用自绘菜单定义，消除中文环境下的中英混排。
#[must_use]
pub fn default_top_level_menus_localized(strings: &I18nStrings) -> Vec<TopLevelMenu> {
    vec![
        TopLevelMenu {
            id: "menu.file".into(),
            label: strings.menu_file.clone().into(),
            items: vec![
                menu_shell_item(
                    "menu.file.quick_open",
                    strings.quick_open_title.clone(),
                    Some("Ctrl+P"),
                    CommandCapabilityRequirement::Always,
                    ShellChromeAction::OpenQuickOpen,
                ),
                MenuBarItem::Separator,
                menu_doc_item(
                    "menu.file.save",
                    strings.menu_save.clone(),
                    Some("Ctrl+S"),
                    CommandCapabilityRequirement::Saveable,
                    DocumentCommand::Save,
                ),
                menu_doc_item(
                    "menu.file.save_as",
                    strings.menu_save_as.clone(),
                    Some("Ctrl+Shift+S"),
                    CommandCapabilityRequirement::Saveable,
                    DocumentCommand::SaveAs,
                ),
                MenuBarItem::Separator,
                menu_doc_item(
                    "menu.file.export_html",
                    format!("{} {}", strings.menu_export, strings.menu_export_html),
                    None,
                    CommandCapabilityRequirement::Exportable,
                    DocumentCommand::ExportHtml,
                ),
                menu_doc_item(
                    "menu.file.export_pdf",
                    format!("{} {}", strings.menu_export, strings.menu_export_pdf),
                    None,
                    CommandCapabilityRequirement::Exportable,
                    DocumentCommand::ExportPdf,
                ),
                MenuBarItem::Separator,
                menu_shell_item(
                    "menu.file.preferences",
                    strings.menu_preferences.clone(),
                    Some(if cfg!(target_os = "macos") {
                        "Cmd+,"
                    } else {
                        "Ctrl+,"
                    }),
                    CommandCapabilityRequirement::Always,
                    ShellChromeAction::OpenPreferences,
                ),
            ],
        },
        TopLevelMenu {
            id: "menu.edit".into(),
            label: strings.menu_edit.clone().into(),
            items: vec![
                menu_doc_item(
                    "menu.edit.undo",
                    strings.preferences_shortcut_undo.clone(),
                    Some("Ctrl+Z"),
                    CommandCapabilityRequirement::Editable,
                    DocumentCommand::Undo,
                ),
                menu_doc_item(
                    "menu.edit.redo",
                    strings.preferences_shortcut_redo.clone(),
                    Some("Ctrl+Y"),
                    CommandCapabilityRequirement::Editable,
                    DocumentCommand::Redo,
                ),
                MenuBarItem::Separator,
                menu_doc_item(
                    "menu.edit.find",
                    strings.preferences_shortcut_find_in_document.clone(),
                    Some("Ctrl+F"),
                    CommandCapabilityRequirement::Searchable,
                    DocumentCommand::Find,
                ),
                menu_doc_item(
                    "menu.edit.replace",
                    strings.preferences_shortcut_replace_in_document.clone(),
                    Some("Ctrl+H"),
                    CommandCapabilityRequirement::Replaceable,
                    DocumentCommand::Replace,
                ),
                menu_doc_item(
                    "menu.edit.format",
                    strings.menu_format.clone(),
                    None,
                    CommandCapabilityRequirement::SupportsFormatting,
                    DocumentCommand::FormatDocument,
                ),
            ],
        },
        TopLevelMenu {
            id: "menu.view".into(),
            label: strings.menu_view.clone().into(),
            items: vec![
                menu_doc_item(
                    "menu.view.toggle_mode",
                    strings.preferences_shortcut_toggle_view_mode.clone(),
                    Some("Ctrl+/"),
                    CommandCapabilityRequirement::SupportsViewModes,
                    DocumentCommand::ToggleViewMode,
                ),
                menu_doc_item(
                    "menu.view.outline",
                    strings.workspace_tab_outline.clone(),
                    None,
                    CommandCapabilityRequirement::Outline,
                    DocumentCommand::ShowDocumentOutline,
                ),
                MenuBarItem::Separator,
                menu_shell_item(
                    "menu.view.split_right",
                    strings.preferences_shortcut_split_right.clone(),
                    None,
                    CommandCapabilityRequirement::CanSplitSameDocument,
                    ShellChromeAction::SplitRight,
                ),
                menu_shell_item(
                    "menu.view.balance",
                    strings.preferences_shortcut_balance_panes.clone(),
                    None,
                    CommandCapabilityRequirement::Always,
                    ShellChromeAction::BalancePanes,
                ),
            ],
        },
        TopLevelMenu {
            id: "menu.help".into(),
            label: strings.menu_help.clone().into(),
            items: vec![menu_shell_item(
                "menu.help.updates",
                strings.menu_check_updates.clone(),
                None,
                CommandCapabilityRequirement::Always,
                ShellChromeAction::CheckUpdates,
            )],
        },
    ]
}

fn menu_doc_item(
    id: &'static str,
    label: String,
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
    label: String,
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
