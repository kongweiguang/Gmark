// @author kongweiguang

//! 自绘菜单栏默认一级菜单（文件 / 编辑 / 视图 / 帮助）构建实现。

use std::collections::BTreeMap;
use std::path::PathBuf;

use gmark_ui::{
    actions::{ShortcutCommand, format_shortcut_for_display, resolved_shortcut_keys},
    i18n::I18nStrings,
    theme::ThemeAppearance,
};

use crate::chrome::command_palette_catalog::{
    CommandCapabilityRequirement, PaletteAction, ShellChromeAction,
};
use crate::contracts::DocumentCommand;

use super::menu_bar_model::{MenuBarItem, MenuBarRuntimeState, TopLevelMenu};

/// 从 `gmark-ui` 唯一快捷键真值结合用户自定义覆盖派生菜单项展示文本。
fn shortcut_label(
    overrides: &BTreeMap<String, Vec<String>>,
    command: ShortcutCommand,
) -> Option<String> {
    resolved_shortcut_keys(overrides, command)
        .first()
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
    state: &MenuBarRuntimeState,
) -> TopLevelMenu {
    let key = |cmd| shortcut_label(&state.shortcut_overrides, cmd);
    let reopen_req = if state.has_closed_tabs {
        CommandCapabilityRequirement::Always
    } else {
        CommandCapabilityRequirement::Never
    };

    TopLevelMenu {
        id: "menu.file".into(),
        label: strings.menu_file.clone().into(),
        items: vec![
            menu_custom_shell(
                "menu.file.new_tab",
                strings.menu_new_tab.clone(),
                key(ShortcutCommand::NewTab),
                "shell:new_tab",
            ),
            menu_custom_shell(
                "menu.file.new_window",
                strings.menu_new_window.clone(),
                key(ShortcutCommand::NewWindow),
                "shell:new_window",
            ),
            MenuBarItem::Separator,
            menu_custom_shell(
                "menu.file.open_file",
                format!("{}…", strings.menu_open_file),
                key(ShortcutCommand::OpenFile),
                "shell:open_file",
            ),
            menu_custom_shell(
                "menu.file.open_folder",
                format!("{}…", strings.menu_open_folder),
                key(ShortcutCommand::OpenFolder),
                "shell:open_folder",
            ),
            menu_shell_item(
                "menu.file.quick_open",
                strings.quick_open_title.clone(),
                key(ShortcutCommand::QuickOpen),
                false,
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
                key(ShortcutCommand::SaveDocument),
                CommandCapabilityRequirement::Saveable,
                DocumentCommand::Save,
            ),
            menu_doc_item(
                "menu.file.save_as",
                format!("{}…", strings.menu_save_as),
                key(ShortcutCommand::SaveDocumentAs),
                CommandCapabilityRequirement::Saveable,
                DocumentCommand::SaveAs,
            ),
            MenuBarItem::Separator,
            menu_shell_item(
                "menu.file.reopen_closed_tab",
                strings.menu_reopen_closed_tab.clone(),
                key(ShortcutCommand::ReopenClosedTab),
                false,
                reopen_req,
                ShellChromeAction::Custom("shell:reopen_closed_tab".into()),
            ),
            menu_custom_shell(
                "menu.file.close_tab",
                strings.menu_close_tab.clone(),
                key(ShortcutCommand::CloseTab),
                "shell:close_tab",
            ),
            menu_custom_shell(
                "menu.file.close_window",
                strings.menu_close_window.clone(),
                key(ShortcutCommand::CloseWindow),
                "shell:close_window",
            ),
            MenuBarItem::Separator,
            menu_shell_item(
                "menu.file.preferences",
                format!("{}…", strings.menu_preferences),
                key(ShortcutCommand::OpenPreferences),
                false,
                CommandCapabilityRequirement::Always,
                ShellChromeAction::OpenPreferences,
            ),
            menu_custom_shell(
                "menu.file.quit",
                strings.menu_quit.clone(),
                key(ShortcutCommand::QuitApplication),
                "shell:quit",
            ),
        ],
    }
}

pub(super) fn build_edit_menu(strings: &I18nStrings, state: &MenuBarRuntimeState) -> TopLevelMenu {
    let key = |cmd| shortcut_label(&state.shortcut_overrides, cmd);

    TopLevelMenu {
        id: "menu.edit".into(),
        label: strings.menu_edit.clone().into(),
        items: vec![
            menu_doc_item(
                "menu.edit.undo",
                strings.preferences_shortcut_undo.clone(),
                key(ShortcutCommand::Undo),
                CommandCapabilityRequirement::Editable,
                DocumentCommand::Undo,
            ),
            menu_doc_item(
                "menu.edit.redo",
                strings.preferences_shortcut_redo.clone(),
                key(ShortcutCommand::Redo),
                CommandCapabilityRequirement::Editable,
                DocumentCommand::Redo,
            ),
            MenuBarItem::Separator,
            menu_shell_item(
                "menu.edit.cut",
                strings.preferences_shortcut_cut.clone(),
                key(ShortcutCommand::Cut),
                false,
                CommandCapabilityRequirement::Editable,
                ShellChromeAction::Custom("shell:cut".into()),
            ),
            menu_shell_item(
                "menu.edit.copy",
                strings.preferences_shortcut_copy.clone(),
                key(ShortcutCommand::Copy),
                false,
                CommandCapabilityRequirement::SelectableText,
                ShellChromeAction::Custom("shell:copy".into()),
            ),
            menu_shell_item(
                "menu.edit.paste",
                strings.preferences_shortcut_paste.clone(),
                key(ShortcutCommand::Paste),
                false,
                CommandCapabilityRequirement::Editable,
                ShellChromeAction::Custom("shell:paste".into()),
            ),
            menu_shell_item(
                "menu.edit.select_all",
                strings.preferences_shortcut_select_all.clone(),
                key(ShortcutCommand::SelectAll),
                false,
                CommandCapabilityRequirement::SelectableText,
                ShellChromeAction::Custom("shell:select_all".into()),
            ),
            MenuBarItem::Separator,
            menu_doc_item(
                "menu.edit.find",
                strings.preferences_shortcut_find_in_document.clone(),
                key(ShortcutCommand::FindInDocument),
                CommandCapabilityRequirement::Searchable,
                DocumentCommand::Find,
            ),
            menu_doc_item(
                "menu.edit.replace",
                strings.preferences_shortcut_replace_in_document.clone(),
                key(ShortcutCommand::ReplaceInDocument),
                CommandCapabilityRequirement::Replaceable,
                DocumentCommand::Replace,
            ),
            menu_doc_item(
                "menu.edit.find_next",
                strings.preferences_shortcut_find_next.clone(),
                key(ShortcutCommand::FindNext),
                CommandCapabilityRequirement::Searchable,
                DocumentCommand::FindNext,
            ),
            menu_doc_item(
                "menu.edit.find_previous",
                strings.preferences_shortcut_find_previous.clone(),
                key(ShortcutCommand::FindPrevious),
                CommandCapabilityRequirement::Searchable,
                DocumentCommand::FindPrevious,
            ),
            menu_doc_item(
                "menu.edit.go_to_line",
                strings.preferences_shortcut_go_to_line.clone(),
                key(ShortcutCommand::GoToLine),
                CommandCapabilityRequirement::GoToLine,
                DocumentCommand::GoToLine,
            ),
            MenuBarItem::Separator,
            menu_doc_item(
                "menu.edit.format",
                strings.shell.menu_format_document.clone(),
                key(ShortcutCommand::FormatDocument),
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
                        key(ShortcutCommand::CollapseFold),
                        CommandCapabilityRequirement::SupportsFolding,
                        DocumentCommand::CollapseFold,
                    ),
                    menu_doc_item(
                        "menu.edit.folding.expand",
                        strings.shell.menu_expand_fold.clone(),
                        key(ShortcutCommand::ExpandFold),
                        CommandCapabilityRequirement::SupportsFolding,
                        DocumentCommand::ExpandFold,
                    ),
                    MenuBarItem::Separator,
                    menu_doc_item(
                        "menu.edit.folding.collapse_all",
                        strings.shell.menu_collapse_all_folds.clone(),
                        key(ShortcutCommand::CollapseAllFolds),
                        CommandCapabilityRequirement::SupportsFolding,
                        DocumentCommand::CollapseAllFolds,
                    ),
                    menu_doc_item(
                        "menu.edit.folding.expand_all",
                        strings.shell.menu_expand_all_folds.clone(),
                        key(ShortcutCommand::ExpandAllFolds),
                        CommandCapabilityRequirement::SupportsFolding,
                        DocumentCommand::ExpandAllFolds,
                    ),
                ],
            },
        ],
    }
}

pub(super) fn build_view_menu(strings: &I18nStrings, state: &MenuBarRuntimeState) -> TopLevelMenu {
    let key = |cmd| shortcut_label(&state.shortcut_overrides, cmd);
    let multi_pane_req = if state.pane_count > 1 {
        CommandCapabilityRequirement::Always
    } else {
        CommandCapabilityRequirement::Never
    };

    TopLevelMenu {
        id: "menu.view".into(),
        label: strings.menu_view.clone().into(),
        items: vec![
            menu_custom_shell(
                "menu.view.command_palette",
                strings.command_palette_title.clone(),
                key(ShortcutCommand::CommandPalette),
                "shell:command_palette",
            ),
            menu_shell_item(
                "menu.view.compare_files",
                crate::i18n::document_diff_compare_files_label(strings),
                None,
                false,
                CommandCapabilityRequirement::Always,
                ShellChromeAction::Custom("shell:compare_files".into()),
            ),
            menu_doc_item(
                "menu.view.toggle_mode",
                strings.preferences_shortcut_toggle_view_mode.clone(),
                key(ShortcutCommand::ToggleViewMode),
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::ToggleViewMode,
            ),
            MenuBarItem::Separator,
            menu_shell_item(
                "menu.view.split_right",
                strings.preferences_shortcut_split_right.clone(),
                key(ShortcutCommand::SplitRight),
                false,
                CommandCapabilityRequirement::CanSplitSameDocument,
                ShellChromeAction::SplitRight,
            ),
            menu_shell_item(
                "menu.view.split_down",
                strings.preferences_shortcut_split_down.clone(),
                key(ShortcutCommand::SplitDown),
                false,
                CommandCapabilityRequirement::CanSplitSameDocument,
                ShellChromeAction::SplitDown,
            ),
            menu_shell_item(
                "menu.view.close_pane",
                strings.preferences_shortcut_close_pane.clone(),
                key(ShortcutCommand::ClosePane),
                false,
                multi_pane_req,
                ShellChromeAction::Custom("shell:close_pane".into()),
            ),
            menu_shell_item(
                "menu.view.balance",
                strings.preferences_shortcut_balance_panes.clone(),
                key(ShortcutCommand::BalancePanes),
                false,
                multi_pane_req,
                ShellChromeAction::BalancePanes,
            ),
            MenuBarItem::Separator,
            menu_shell_item(
                "menu.view.toggle_workspace",
                strings.menu_toggle_workspace.clone(),
                key(ShortcutCommand::ToggleWorkspace),
                state.workspace_sidebar_open,
                CommandCapabilityRequirement::Always,
                ShellChromeAction::ToggleWorkspaceSidebar,
            ),
            menu_shell_item(
                "menu.view.outline",
                strings.menu_toggle_document_sidebar.clone(),
                key(ShortcutCommand::ToggleDocumentSidebar),
                state.document_sidebar_open,
                CommandCapabilityRequirement::HasDocumentSidebar,
                ShellChromeAction::ToggleDocumentSidebar,
            ),
            MenuBarItem::Separator,
            MenuBarItem::Submenu {
                id: "menu.view.appearance".into(),
                label: strings.preferences_theme_appearance.clone().into(),
                items: vec![
                    menu_shell_item(
                        "menu.view.theme_system",
                        strings.preferences_follow_system_theme.clone(),
                        None,
                        state.theme_appearance == ThemeAppearance::System,
                        CommandCapabilityRequirement::Always,
                        ShellChromeAction::Custom("shell:theme_system".into()),
                    ),
                    menu_shell_item(
                        "menu.view.theme_light",
                        strings.preferences_theme_light.clone(),
                        None,
                        state.theme_appearance == ThemeAppearance::Light,
                        CommandCapabilityRequirement::Always,
                        ShellChromeAction::Custom("shell:theme_light".into()),
                    ),
                    menu_shell_item(
                        "menu.view.theme_dark",
                        strings.preferences_theme_dark.clone(),
                        None,
                        state.theme_appearance == ThemeAppearance::Dark,
                        CommandCapabilityRequirement::Always,
                        ShellChromeAction::Custom("shell:theme_dark".into()),
                    ),
                ],
            },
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
                false,
                CommandCapabilityRequirement::Always,
                ShellChromeAction::CheckUpdates,
            ),
            menu_custom_shell(
                "menu.help.crash_reports",
                strings.menu_open_crash_reports.clone(),
                None,
                "shell:open_crash_reports",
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
    shortcut: Option<String>,
    checked: bool,
    requirement: CommandCapabilityRequirement,
    action: ShellChromeAction,
) -> MenuBarItem {
    MenuBarItem::Action {
        id: id.into(),
        label: label.into(),
        shortcut: shortcut.map(Into::into),
        checked,
        requirement,
        action: PaletteAction::Shell(action),
    }
}

fn menu_custom_shell(
    id: &'static str,
    label: String,
    shortcut: Option<String>,
    command: &'static str,
) -> MenuBarItem {
    menu_shell_item(
        id,
        label,
        shortcut,
        false,
        CommandCapabilityRequirement::Always,
        ShellChromeAction::Custom(command.into()),
    )
}
