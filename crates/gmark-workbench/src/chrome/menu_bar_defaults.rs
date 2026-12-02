// @author kongweiguang

//! 自绘菜单栏默认一级菜单（文件 / 编辑 / 视图 / 帮助）构建实现。

use std::collections::BTreeMap;
use std::path::PathBuf;

use gmark_ui::{
    actions::{ShortcutCommand, format_shortcut_for_display, resolved_shortcut_keys},
    i18n::I18nStrings,
};

use crate::chrome::command_palette_catalog::{
    CommandCapabilityRequirement, PaletteAction, ShellChromeAction,
};
use crate::contracts::DocumentCommand;

use super::menu_bar_model::{MenuBarItem, TopLevelMenu};

/// 从 `gmark-ui` 唯一快捷键真值派生菜单项展示文本，彻底杜绝平台差异与错标。
fn shortcut_label(command: ShortcutCommand) -> Option<String> {
    shortcut_label_at(command, 0)
}

fn shortcut_label_at(command: ShortcutCommand, index: usize) -> Option<String> {
    let keys = resolved_shortcut_keys(&BTreeMap::new(), command);
    keys.get(index)
        .or_else(|| keys.first())
        .map(|raw| format_shortcut_for_display(raw))
}

pub(super) fn build_recent_menu_items(
    strings: &I18nStrings,
    recent_files: &[PathBuf],
) -> Vec<MenuBarItem> {
    if recent_files.is_empty() {
        return vec![MenuBarItem::Action {
            id: "menu.file.recent.empty".into(),
            label: strings.menu_no_recent_files.clone().into(),
            shortcut: None,
            checked: false,
            requirement: CommandCapabilityRequirement::Always,
            action: PaletteAction::Shell(ShellChromeAction::Custom("shell:noop".into())),
        }];
    }
    recent_files
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let full = path.to_string_lossy().into_owned();
            let display = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| full.clone());
            MenuBarItem::Action {
                id: format!("menu.file.recent.{index}").into(),
                label: display.into(),
                shortcut: None,
                checked: false,
                requirement: CommandCapabilityRequirement::Always,
                action: PaletteAction::Shell(ShellChromeAction::Custom(
                    format!("shell:open_recent:{full}").into(),
                )),
            }
        })
        .collect()
}

pub(super) fn build_file_menu(
    strings: &I18nStrings,
    recent_items: Vec<MenuBarItem>,
) -> TopLevelMenu {
    TopLevelMenu {
        id: "menu.file".into(),
        label: strings.menu_file.clone().into(),
        items: vec![
            menu_custom_shell(
                "menu.file.new_file",
                strings.shell.menu_new_file.clone(),
                shortcut_label_at(ShortcutCommand::NewTab, 0),
                "shell:new_file",
            ),
            menu_custom_shell(
                "menu.file.new_tab",
                strings.menu_new_tab.clone(),
                shortcut_label_at(ShortcutCommand::NewTab, 1),
                "shell:new_tab",
            ),
            menu_custom_shell(
                "menu.file.new_window",
                strings.menu_new_window.clone(),
                shortcut_label(ShortcutCommand::NewWindow),
                "shell:new_window",
            ),
            MenuBarItem::Separator,
            menu_custom_shell(
                "menu.file.open_file",
                format!("{}…", strings.menu_open_file),
                shortcut_label(ShortcutCommand::OpenFile),
                "shell:open_file",
            ),
            menu_custom_shell(
                "menu.file.open_safe_source",
                format!("{}…", strings.menu_open_safe_source),
                None,
                "shell:open_safe_source",
            ),
            menu_custom_shell(
                "menu.file.open_folder",
                format!("{}…", strings.menu_open_folder),
                shortcut_label(ShortcutCommand::OpenFolder),
                "shell:open_folder",
            ),
            menu_shell_item(
                "menu.file.quick_open",
                strings.quick_open_title.clone(),
                shortcut_label(ShortcutCommand::QuickOpen),
                CommandCapabilityRequirement::Always,
                ShellChromeAction::OpenQuickOpen,
            ),
            MenuBarItem::Submenu {
                id: "menu.file.recent".into(),
                label: strings.menu_open_recent_file.clone().into(),
                items: recent_items,
            },
            MenuBarItem::Separator,
            menu_doc_item(
                "menu.file.save",
                strings.menu_save.clone(),
                shortcut_label(ShortcutCommand::SaveDocument),
                CommandCapabilityRequirement::Saveable,
                DocumentCommand::Save,
            ),
            menu_doc_item(
                "menu.file.save_as",
                format!("{}…", strings.menu_save_as),
                shortcut_label(ShortcutCommand::SaveDocumentAs),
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
            menu_doc_item(
                "menu.file.export_image",
                format!("{} {}", strings.menu_export, strings.menu_export_image),
                None,
                CommandCapabilityRequirement::Exportable,
                DocumentCommand::ExportImage,
            ),
            menu_doc_item(
                "menu.file.export_selection",
                strings.shell.menu_export_selection.clone(),
                None,
                CommandCapabilityRequirement::Exportable,
                DocumentCommand::ExportSelection,
            ),
            MenuBarItem::Separator,
            menu_custom_shell(
                "menu.file.close_tab",
                strings.menu_close_tab.clone(),
                shortcut_label(ShortcutCommand::CloseTab),
                "shell:close_tab",
            ),
            menu_custom_shell(
                "menu.file.close_window",
                strings.menu_close_window.clone(),
                shortcut_label(ShortcutCommand::CloseWindow),
                "shell:close_window",
            ),
            menu_custom_shell(
                "menu.file.reopen_closed_tab",
                strings.menu_reopen_closed_tab.clone(),
                shortcut_label(ShortcutCommand::ReopenClosedTab),
                "shell:reopen_closed_tab",
            ),
            MenuBarItem::Separator,
            menu_shell_item(
                "menu.file.preferences",
                format!("{}…", strings.menu_preferences),
                shortcut_label(ShortcutCommand::OpenPreferences),
                CommandCapabilityRequirement::Always,
                ShellChromeAction::OpenPreferences,
            ),
            menu_custom_shell(
                "menu.file.quit",
                strings.menu_quit.clone(),
                shortcut_label(ShortcutCommand::QuitApplication),
                "shell:quit",
            ),
        ],
    }
}

pub(super) fn build_edit_menu(strings: &I18nStrings) -> TopLevelMenu {
    TopLevelMenu {
        id: "menu.edit".into(),
        label: strings.menu_edit.clone().into(),
        items: vec![
            menu_doc_item(
                "menu.edit.undo",
                strings.preferences_shortcut_undo.clone(),
                shortcut_label(ShortcutCommand::Undo),
                CommandCapabilityRequirement::Editable,
                DocumentCommand::Undo,
            ),
            menu_doc_item(
                "menu.edit.redo",
                strings.preferences_shortcut_redo.clone(),
                shortcut_label(ShortcutCommand::Redo),
                CommandCapabilityRequirement::Editable,
                DocumentCommand::Redo,
            ),
            MenuBarItem::Separator,
            menu_shell_item(
                "menu.edit.cut",
                strings.preferences_shortcut_cut.clone(),
                shortcut_label(ShortcutCommand::Cut),
                CommandCapabilityRequirement::Editable,
                ShellChromeAction::Custom("shell:cut".into()),
            ),
            menu_custom_shell(
                "menu.edit.copy",
                strings.preferences_shortcut_copy.clone(),
                shortcut_label(ShortcutCommand::Copy),
                "shell:copy",
            ),
            menu_shell_item(
                "menu.edit.paste",
                strings.preferences_shortcut_paste.clone(),
                shortcut_label(ShortcutCommand::Paste),
                CommandCapabilityRequirement::Editable,
                ShellChromeAction::Custom("shell:paste".into()),
            ),
            menu_custom_shell(
                "menu.edit.select_all",
                strings.preferences_shortcut_select_all.clone(),
                shortcut_label(ShortcutCommand::SelectAll),
                "shell:select_all",
            ),
            MenuBarItem::Separator,
            menu_doc_item(
                "menu.edit.find",
                strings.preferences_shortcut_find_in_document.clone(),
                shortcut_label(ShortcutCommand::FindInDocument),
                CommandCapabilityRequirement::Searchable,
                DocumentCommand::Find,
            ),
            menu_doc_item(
                "menu.edit.replace",
                strings.preferences_shortcut_replace_in_document.clone(),
                shortcut_label(ShortcutCommand::ReplaceInDocument),
                CommandCapabilityRequirement::Replaceable,
                DocumentCommand::Replace,
            ),
            menu_doc_item(
                "menu.edit.find_next",
                strings.preferences_shortcut_find_next.clone(),
                shortcut_label(ShortcutCommand::FindNext),
                CommandCapabilityRequirement::Searchable,
                DocumentCommand::FindNext,
            ),
            menu_doc_item(
                "menu.edit.find_previous",
                strings.preferences_shortcut_find_previous.clone(),
                shortcut_label(ShortcutCommand::FindPrevious),
                CommandCapabilityRequirement::Searchable,
                DocumentCommand::FindPrevious,
            ),
            menu_doc_item(
                "menu.edit.go_to_line",
                strings.preferences_shortcut_go_to_line.clone(),
                shortcut_label(ShortcutCommand::GoToLine),
                CommandCapabilityRequirement::GoToLine,
                DocumentCommand::GoToLine,
            ),
            MenuBarItem::Separator,
            menu_doc_item(
                "menu.edit.format",
                strings.shell.menu_format_document.clone(),
                shortcut_label(ShortcutCommand::FormatDocument),
                CommandCapabilityRequirement::SupportsFormatting,
                DocumentCommand::FormatDocument,
            ),
            MenuBarItem::Submenu {
                id: "menu.edit.folding".into(),
                label: strings.shell.menu_folding.clone().into(),
                items: vec![
                    menu_doc_item(
                        "menu.edit.folding.collapse",
                        strings.shell.menu_collapse_fold.clone(),
                        shortcut_label(ShortcutCommand::CollapseFold),
                        CommandCapabilityRequirement::SupportsFolding,
                        DocumentCommand::CollapseFold,
                    ),
                    menu_doc_item(
                        "menu.edit.folding.expand",
                        strings.shell.menu_expand_fold.clone(),
                        shortcut_label(ShortcutCommand::ExpandFold),
                        CommandCapabilityRequirement::SupportsFolding,
                        DocumentCommand::ExpandFold,
                    ),
                    MenuBarItem::Separator,
                    menu_doc_item(
                        "menu.edit.folding.collapse_all",
                        strings.shell.menu_collapse_all_folds.clone(),
                        shortcut_label(ShortcutCommand::CollapseAllFolds),
                        CommandCapabilityRequirement::SupportsFolding,
                        DocumentCommand::CollapseAllFolds,
                    ),
                    menu_doc_item(
                        "menu.edit.folding.expand_all",
                        strings.shell.menu_expand_all_folds.clone(),
                        shortcut_label(ShortcutCommand::ExpandAllFolds),
                        CommandCapabilityRequirement::SupportsFolding,
                        DocumentCommand::ExpandAllFolds,
                    ),
                ],
            },
        ],
    }
}

pub(super) fn build_view_menu(strings: &I18nStrings) -> TopLevelMenu {
    TopLevelMenu {
        id: "menu.view".into(),
        label: strings.menu_view.clone().into(),
        items: vec![
            menu_doc_item(
                "menu.view.toggle_mode",
                strings.preferences_shortcut_toggle_view_mode.clone(),
                shortcut_label(ShortcutCommand::ToggleViewMode),
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::ToggleViewMode,
            ),
            MenuBarItem::Separator,
            menu_shell_item(
                "menu.view.split_right",
                strings.preferences_shortcut_split_right.clone(),
                shortcut_label(ShortcutCommand::SplitRight),
                CommandCapabilityRequirement::CanSplitSameDocument,
                ShellChromeAction::SplitRight,
            ),
            menu_shell_item(
                "menu.view.split_down",
                strings.preferences_shortcut_split_down.clone(),
                shortcut_label(ShortcutCommand::SplitDown),
                CommandCapabilityRequirement::CanSplitSameDocument,
                ShellChromeAction::SplitDown,
            ),
            menu_custom_shell(
                "menu.view.close_pane",
                strings.preferences_shortcut_close_pane.clone(),
                shortcut_label(ShortcutCommand::ClosePane),
                "shell:close_pane",
            ),
            menu_shell_item(
                "menu.view.balance",
                strings.preferences_shortcut_balance_panes.clone(),
                shortcut_label(ShortcutCommand::BalancePanes),
                CommandCapabilityRequirement::Always,
                ShellChromeAction::BalancePanes,
            ),
            MenuBarItem::Separator,
            menu_shell_item(
                "menu.view.toggle_workspace",
                strings.menu_toggle_workspace.clone(),
                shortcut_label(ShortcutCommand::ToggleWorkspace),
                CommandCapabilityRequirement::Always,
                ShellChromeAction::ToggleWorkspaceSidebar,
            ),
            menu_shell_item(
                "menu.view.outline",
                strings.menu_toggle_document_sidebar.clone(),
                shortcut_label(ShortcutCommand::ToggleDocumentSidebar),
                CommandCapabilityRequirement::Outline,
                ShellChromeAction::ToggleDocumentSidebar,
            ),
            MenuBarItem::Separator,
            menu_doc_item(
                "menu.view.focus_mode",
                strings.menu_toggle_focus_mode.clone(),
                shortcut_label(ShortcutCommand::ToggleFocusMode),
                CommandCapabilityRequirement::Always,
                DocumentCommand::Custom("markdown:toggle_focus_mode".to_owned()),
            ),
            menu_doc_item(
                "menu.view.typewriter_mode",
                strings.menu_toggle_typewriter_mode.clone(),
                shortcut_label(ShortcutCommand::ToggleTypewriterMode),
                CommandCapabilityRequirement::Always,
                DocumentCommand::Custom("markdown:toggle_typewriter_mode".to_owned()),
            ),
            MenuBarItem::Separator,
            menu_custom_shell(
                "menu.view.theme_light",
                strings.preferences_theme_light.clone(),
                None,
                "shell:theme_light",
            ),
            menu_custom_shell(
                "menu.view.theme_dark",
                strings.preferences_theme_dark.clone(),
                None,
                "shell:theme_dark",
            ),
        ],
    }
}

pub(super) fn build_help_menu(strings: &I18nStrings) -> TopLevelMenu {
    TopLevelMenu {
        id: "menu.help".into(),
        label: strings.menu_help.clone().into(),
        items: vec![
            menu_shell_item(
                "menu.help.updates",
                strings.menu_check_updates.clone(),
                None,
                CommandCapabilityRequirement::Always,
                ShellChromeAction::CheckUpdates,
            ),
            menu_custom_shell(
                "menu.help.crash_reports",
                strings.menu_open_crash_reports.clone(),
                None,
                "shell:open_crash_reports",
            ),
            menu_custom_shell(
                "menu.help.privacy_policy",
                strings.menu_privacy_policy.clone(),
                None,
                "shell:open_privacy_policy",
            ),
            MenuBarItem::Separator,
            menu_custom_shell(
                "menu.help.about",
                strings.help_about_title.clone(),
                None,
                "shell:about",
            ),
        ],
    }
}

fn menu_doc_item(
    id: &'static str,
    label: String,
    shortcut: Option<String>,
    requirement: CommandCapabilityRequirement,
    command: DocumentCommand,
) -> MenuBarItem {
    MenuBarItem::Action { id: id.into(), label: label.into(), shortcut: shortcut.map(Into::into), checked: false, requirement, action: PaletteAction::Document(command) }
}

fn menu_shell_item(
    id: &'static str,
    label: String,
    shortcut: Option<String>,
    requirement: CommandCapabilityRequirement,
    action: ShellChromeAction,
) -> MenuBarItem {
    MenuBarItem::Action { id: id.into(), label: label.into(), shortcut: shortcut.map(Into::into), checked: false, requirement, action: PaletteAction::Shell(action) }
}

fn menu_custom_shell(id: &'static str, label: String, shortcut: Option<String>, command: &'static str) -> MenuBarItem {
    menu_shell_item(id, label, shortcut, CommandCapabilityRequirement::Always, ShellChromeAction::Custom(command.into()))
}
