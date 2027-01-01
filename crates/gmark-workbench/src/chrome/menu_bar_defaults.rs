// @author kongweiguang

//! The self-drawn menu bar is built based on a default level-1 menu structure (File / Edit / View / Help).

use std::collections::BTreeMap;
use std::path::PathBuf;

use gmark_ui::{
    actions::{ShortcutCommand as SC, format_shortcut_for_display, resolved_shortcut_keys},
    i18n::I18nStrings,
    theme::ThemeAppearance,
};

use crate::chrome::command_palette_catalog::{
    CommandCapabilityRequirement as Req, PaletteAction, ShellChromeAction as Shell,
};
use crate::contracts::DocumentCommand as Cmd;

use super::menu_bar_model::{MenuBarItem as Item, MenuBarRuntimeState, TopLevelMenu};

macro_rules! menu_items {
    ($($entry:tt),* $(,)?) => { vec![$(menu_entry!($entry)),*] };
}

macro_rules! menu_entry {
    (sep) => { Item::Separator };
    ((doc $id:expr, $lbl:expr, $key:expr, $req:expr, $cmd:expr)) => {
        Item::Action { id: $id.into(), label: $lbl.into(), shortcut: $key.map(Into::into), checked: false, requirement: $req, action: PaletteAction::Document($cmd) }
    };
    ((shell $id:expr, $lbl:expr, $key:expr, $chk:expr, $req:expr, $act:expr)) => {
        Item::Action { id: $id.into(), label: $lbl.into(), shortcut: $key.map(Into::into), checked: $chk, requirement: $req, action: PaletteAction::Shell($act) }
    };
    ((custom $id:expr, $lbl:expr, $key:expr, $cmd:expr)) => {
        menu_entry!((shell $id, $lbl, $key, false, Req::Always, Shell::Custom($cmd.into())))
    };
    ((sub $id:expr, $lbl:expr => $items:expr)) => {
        Item::Submenu { id: $id.into(), label: $lbl.into(), items: $items }
    };
}

fn shortcut_label(overrides: &BTreeMap<String, Vec<String>>, command: SC) -> Option<String> {
    resolved_shortcut_keys(overrides, command)
        .first()
        .map(|raw| format_shortcut_for_display(raw))
}

pub(super) fn build_recent_menu_items(
    strings: &I18nStrings,
    recent_files: &[PathBuf],
) -> Vec<Item> {
    if recent_files.is_empty() {
        return menu_items![
            (custom "menu.file.recent.empty", strings.menu_no_recent_files.clone(), None::<String>, "shell:noop"),
        ];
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
            Item::Action {
                id: format!("menu.file.recent.{index}").into(),
                label: display.into(),
                shortcut: None,
                checked: false,
                requirement: Req::Always,
                action: PaletteAction::Shell(Shell::Custom(
                    format!("shell:open_recent:{full}").into(),
                )),
            }
        })
        .collect()
}

pub(super) fn build_file_menu(
    strings: &I18nStrings,
    recent_items: Vec<Item>,
    state: &MenuBarRuntimeState,
) -> TopLevelMenu {
    let k = |cmd| shortcut_label(&state.shortcut_overrides, cmd);
    let reopen_req = if state.has_closed_tabs {
        Req::Always
    } else {
        Req::Never
    };
    top(
        "menu.file",
        &strings.menu_file,
        menu_items![
            (custom "menu.file.new_tab", strings.menu_new_tab.clone(), k(SC::NewTab), "shell:new_tab"),
            (custom "menu.file.new_window", strings.menu_new_window.clone(), k(SC::NewWindow), "shell:new_window"),
            sep,
            (custom "menu.file.open_file", format!("{}…", strings.menu_open_file), k(SC::OpenFile), "shell:open_file"),
            (custom "menu.file.open_folder", format!("{}…", strings.menu_open_folder), k(SC::OpenFolder), "shell:open_folder"),
            (shell "menu.file.quick_open", strings.quick_open_title.clone(), k(SC::QuickOpen), false, Req::Always, Shell::OpenQuickOpen),
            (sub "menu.file.recent", strings.menu_open_recent_file.clone() => recent_items),
            sep,
            (doc "menu.file.save", strings.menu_save.clone(), k(SC::SaveDocument), Req::Saveable, Cmd::Save),
            (doc "menu.file.save_as", format!("{}…", strings.menu_save_as), k(SC::SaveDocumentAs), Req::Saveable, Cmd::SaveAs),
            sep,
            (shell "menu.file.reopen_closed_tab", strings.menu_reopen_closed_tab.clone(), k(SC::ReopenClosedTab), false, reopen_req, Shell::Custom("shell:reopen_closed_tab".into())),
            (custom "menu.file.close_tab", strings.menu_close_tab.clone(), k(SC::CloseTab), "shell:close_tab"),
            (custom "menu.file.close_window", strings.menu_close_window.clone(), k(SC::CloseWindow), "shell:close_window"),
            sep,
            (shell "menu.file.preferences", format!("{}…", strings.menu_preferences), k(SC::OpenPreferences), false, Req::Always, Shell::OpenPreferences),
            (custom "menu.file.quit", strings.menu_quit.clone(), k(SC::QuitApplication), "shell:quit"),
        ],
    )
}

pub(super) fn build_edit_menu(strings: &I18nStrings, state: &MenuBarRuntimeState) -> TopLevelMenu {
    let k = |cmd| shortcut_label(&state.shortcut_overrides, cmd);
    let folding = menu_items![
        (doc "menu.edit.folding.collapse", strings.shell.menu_collapse_fold.clone(), k(SC::CollapseFold), Req::SupportsFolding, Cmd::CollapseFold),
        (doc "menu.edit.folding.expand", strings.shell.menu_expand_fold.clone(), k(SC::ExpandFold), Req::SupportsFolding, Cmd::ExpandFold),
        sep,
        (doc "menu.edit.folding.collapse_all", strings.shell.menu_collapse_all_folds.clone(), k(SC::CollapseAllFolds), Req::SupportsFolding, Cmd::CollapseAllFolds),
        (doc "menu.edit.folding.expand_all", strings.shell.menu_expand_all_folds.clone(), k(SC::ExpandAllFolds), Req::SupportsFolding, Cmd::ExpandAllFolds),
    ];
    top(
        "menu.edit",
        &strings.menu_edit,
        menu_items![
            (doc "menu.edit.undo", strings.preferences_shortcut_undo.clone(), k(SC::Undo), Req::Editable, Cmd::Undo),
            (doc "menu.edit.redo", strings.preferences_shortcut_redo.clone(), k(SC::Redo), Req::Editable, Cmd::Redo),
            sep,
            (shell "menu.edit.cut", strings.preferences_shortcut_cut.clone(), k(SC::Cut), false, Req::Editable, Shell::Custom("shell:cut".into())),
            (shell "menu.edit.copy", strings.preferences_shortcut_copy.clone(), k(SC::Copy), false, Req::SelectableText, Shell::Custom("shell:copy".into())),
            (shell "menu.edit.paste", strings.preferences_shortcut_paste.clone(), k(SC::Paste), false, Req::Editable, Shell::Custom("shell:paste".into())),
            (shell "menu.edit.select_all", strings.preferences_shortcut_select_all.clone(), k(SC::SelectAll), false, Req::SelectableText, Shell::Custom("shell:select_all".into())),
            sep,
            (doc "menu.edit.find", strings.preferences_shortcut_find_in_document.clone(), k(SC::FindInDocument), Req::Searchable, Cmd::Find),
            (doc "menu.edit.replace", strings.preferences_shortcut_replace_in_document.clone(), k(SC::ReplaceInDocument), Req::Replaceable, Cmd::Replace),
            (doc "menu.edit.find_next", strings.preferences_shortcut_find_next.clone(), k(SC::FindNext), Req::Searchable, Cmd::FindNext),
            (doc "menu.edit.find_previous", strings.preferences_shortcut_find_previous.clone(), k(SC::FindPrevious), Req::Searchable, Cmd::FindPrevious),
            (doc "menu.edit.go_to_line", strings.preferences_shortcut_go_to_line.clone(), k(SC::GoToLine), Req::GoToLine, Cmd::GoToLine),
            sep,
            (doc "menu.edit.format", strings.shell.menu_format_document.clone(), k(SC::FormatDocument), Req::SupportsFormatting, Cmd::FormatDocument),
            (sub "menu.edit.folding", strings.shell.menu_folding.clone() => folding),
        ],
    )
}

pub(super) fn build_view_menu(strings: &I18nStrings, state: &MenuBarRuntimeState) -> TopLevelMenu {
    let k = |cmd| shortcut_label(&state.shortcut_overrides, cmd);
    let multi = if state.pane_count > 1 {
        Req::Always
    } else {
        Req::Never
    };
    let appearance = menu_items![
        (shell "menu.view.theme_system", strings.preferences_follow_system_theme.clone(), None::<String>, state.theme_appearance == ThemeAppearance::System, Req::Always, Shell::Custom("shell:theme_system".into())),
        (shell "menu.view.theme_light", strings.preferences_theme_light.clone(), None::<String>, state.theme_appearance == ThemeAppearance::Light, Req::Always, Shell::Custom("shell:theme_light".into())),
        (shell "menu.view.theme_dark", strings.preferences_theme_dark.clone(), None::<String>, state.theme_appearance == ThemeAppearance::Dark, Req::Always, Shell::Custom("shell:theme_dark".into())),
    ];
    top(
        "menu.view",
        &strings.menu_view,
        menu_items![
            (custom "menu.view.command_palette", strings.command_palette_title.clone(), k(SC::CommandPalette), "shell:command_palette"),
            (shell "menu.view.compare_files", crate::i18n::document_diff_compare_files_label(strings), None::<String>, false, Req::Always, Shell::Custom("shell:compare_files".into())),
            (doc "menu.view.toggle_mode", strings.preferences_shortcut_toggle_view_mode.clone(), k(SC::ToggleViewMode), Req::SupportsViewModes, Cmd::ToggleViewMode),
            sep,
            (shell "menu.view.split_right", strings.preferences_shortcut_split_right.clone(), k(SC::SplitRight), false, Req::CanSplitSameDocument, Shell::SplitRight),
            (shell "menu.view.split_down", strings.preferences_shortcut_split_down.clone(), k(SC::SplitDown), false, Req::CanSplitSameDocument, Shell::SplitDown),
            (shell "menu.view.close_pane", strings.preferences_shortcut_close_pane.clone(), k(SC::ClosePane), false, multi, Shell::Custom("shell:close_pane".into())),
            (shell "menu.view.balance", strings.preferences_shortcut_balance_panes.clone(), k(SC::BalancePanes), false, multi, Shell::BalancePanes),
            sep,
            (shell "menu.view.toggle_workspace", strings.menu_toggle_workspace.clone(), k(SC::ToggleWorkspace), state.workspace_sidebar_open, Req::Always, Shell::ToggleWorkspaceSidebar),
            (shell "menu.view.outline", strings.menu_toggle_document_sidebar.clone(), k(SC::ToggleDocumentSidebar), state.document_sidebar_open, Req::HasDocumentSidebar, Shell::ToggleDocumentSidebar),
            sep,
            (sub "menu.view.appearance", strings.preferences_theme_appearance.clone() => appearance),
        ],
    )
}

pub(super) fn build_help_menu(strings: &I18nStrings) -> TopLevelMenu {
    top(
        "menu.help",
        &strings.menu_help,
        menu_items![
            (shell "menu.help.updates", strings.menu_check_updates.clone(), None::<String>, false, Req::Always, Shell::CheckUpdates),
            (custom "menu.help.crash_reports", strings.menu_open_crash_reports.clone(), None::<String>, "shell:open_crash_reports"),
            sep,
            (custom "menu.help.about", strings.help_about_title.clone(), None::<String>, "shell:about"),
        ],
    )
}

fn top(id: &'static str, label: &str, items: Vec<Item>) -> TopLevelMenu {
    TopLevelMenu {
        id: id.into(),
        label: label.to_owned().into(),
        items,
    }
}
