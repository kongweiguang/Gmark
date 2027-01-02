// @author kongweiguang

//! Native menu construction and installation (aligned with the redesigned workbench menu bar).

use std::collections::BTreeMap;

use gmark_ui::i18n::I18nStrings;
#[cfg(target_os = "macos")]
use gmark_workbench::chrome::CommandCapabilityRequirement;

use super::*;

#[cfg(target_os = "macos")]
fn item(
    name: impl Into<SharedString>,
    action: impl Action,
    enabled: bool,
    checked: bool,
) -> MenuItem {
    gated_menu_action(name, action, enabled, checked)
}

#[cfg(not(target_os = "macos"))]
fn item(
    name: impl Into<SharedString>,
    action: impl Action,
    _enabled: bool,
    _checked: bool,
) -> MenuItem {
    MenuItem::action(name, action)
}

/// Native menus and the self-drawn menu bar use the same brand spelling, keeping per-platform command semantics.
#[cfg(test)]
pub(super) fn build_menus(
    theme_manager: &ThemeManager,
    i18n_manager: &I18nManager,
    recent_files: &[PathBuf],
) -> Vec<Menu> {
    build_menus_with_context(
        theme_manager,
        i18n_manager,
        recent_files,
        &ActiveNativeMenuContext::default(),
        &BTreeMap::new(),
    )
}

/// Build the native system menu per the currently focused document context; on macOS insert, as needed, between View and Window
/// the dynamic format-specific menu sharing a single source of truth with the self-drawn menu bar (Markdown/Typst/PDF/JSON/CSV/SVG, etc.).
pub(super) fn build_menus_with_context(
    _theme_manager: &ThemeManager,
    i18n_manager: &I18nManager,
    recent_files: &[PathBuf],
    context: &ActiveNativeMenuContext,
    shortcut_overrides: &BTreeMap<String, Vec<String>>,
) -> Vec<Menu> {
    let strings = i18n_manager.strings().clone();
    let folding_label = strings.shell.menu_folding.clone();

    let recent_items = if recent_files.is_empty() {
        vec![MenuItem::Action {
            name: strings.menu_no_recent_files.clone().into(),
            action: Box::new(NoRecentFiles),
            os_action: None,
            checked: false,
            disabled: true,
        }]
    } else {
        recent_files
            .iter()
            .map(|path| {
                let label = path.to_string_lossy().into_owned();
                MenuItem::action(label.clone(), OpenRecentFile { path: label })
            })
            .collect()
    };

    #[cfg(target_os = "macos")]
    let zh = i18n_manager
        .current_language_id()
        .to_ascii_lowercase()
        .starts_with("zh");

    #[cfg(target_os = "macos")]
    let (
        has_window,
        can_close_tab,
        can_reopen_tab,
        can_save,
        can_go_to_line,
        can_format,
        can_fold,
        can_toggle_view_mode,
        can_split,
        has_multi_pane,
        has_doc_sidebar,
        ws_open,
        doc_open,
    ) = {
        let w = context.has_window;
        let c = context.capabilities;
        (
            w,
            w && context.has_focused_item,
            w && context.has_closed_tabs,
            w && CommandCapabilityRequirement::Saveable.is_satisfied_by(c),
            w && CommandCapabilityRequirement::GoToLine.is_satisfied_by(c),
            w && CommandCapabilityRequirement::SupportsFormatting.is_satisfied_by(c),
            w && CommandCapabilityRequirement::SupportsFolding.is_satisfied_by(c),
            w && CommandCapabilityRequirement::SupportsViewModes.is_satisfied_by(c),
            w && CommandCapabilityRequirement::CanSplitSameDocument.is_satisfied_by(c),
            w && context.pane_count > 1,
            w && CommandCapabilityRequirement::HasDocumentSidebar.is_satisfied_by(c),
            context.workspace_sidebar_open,
            context.document_sidebar_open,
        )
    };
    #[cfg(not(target_os = "macos"))]
    let (
        has_window,
        can_close_tab,
        can_reopen_tab,
        can_save,
        can_go_to_line,
        can_format,
        can_fold,
        can_toggle_view_mode,
        can_split,
        has_multi_pane,
        has_doc_sidebar,
        ws_open,
        doc_open,
    ) = {
        let _ = (context, shortcut_overrides);
        (
            true, true, true, true, true, true, true, true, true, true, true, false, false,
        )
    };

    let file_items = vec![
        MenuItem::action(strings.menu_new_tab.clone(), NewTab),
        MenuItem::action(strings.menu_new_window.clone(), NewWindow),
        MenuItem::separator(),
        MenuItem::action(strings.menu_open_file.clone(), OpenFile),
        MenuItem::action(strings.menu_open_folder.clone(), OpenFolder),
        item(
            strings.quick_open_title.clone(),
            QuickOpen,
            has_window,
            false,
        ),
        MenuItem::submenu(Menu {
            name: strings.menu_open_recent_file.clone().into(),
            disabled: false,
            items: recent_items,
        }),
        MenuItem::separator(),
        item(strings.menu_save.clone(), SaveDocument, can_save, false),
        item(
            strings.menu_save_as.clone(),
            SaveDocumentAs,
            can_save,
            false,
        ),
        MenuItem::separator(),
        item(
            strings.menu_reopen_closed_tab.clone(),
            ReopenClosedTab,
            can_reopen_tab,
            false,
        ),
        item(
            strings.menu_close_tab.clone(),
            CloseTab,
            can_close_tab,
            false,
        ),
        item(
            strings.menu_close_window.clone(),
            CloseWindow,
            has_window,
            false,
        ),
    ];

    let mut edit_items = vec![
        item(
            strings.preferences_shortcut_undo.clone(),
            Undo,
            has_window,
            false,
        ),
        item(
            strings.preferences_shortcut_redo.clone(),
            Redo,
            has_window,
            false,
        ),
        MenuItem::separator(),
        item(
            strings.preferences_shortcut_cut.clone(),
            Cut,
            has_window,
            false,
        ),
        item(
            strings.preferences_shortcut_copy.clone(),
            Copy,
            has_window,
            false,
        ),
        item(
            strings.preferences_shortcut_paste.clone(),
            Paste,
            has_window,
            false,
        ),
    ];
    #[cfg(target_os = "macos")]
    edit_items.push(item(
        strings.preferences_shortcut_paste_as_plain_text.clone(),
        PasteAsPlainText,
        has_window,
        false,
    ));
    edit_items.extend([
        item(
            strings.preferences_shortcut_select_all.clone(),
            SelectAll,
            has_window,
            false,
        ),
        MenuItem::separator(),
        item(
            strings.preferences_shortcut_find_in_document.clone(),
            FindInDocument,
            has_window,
            false,
        ),
        item(
            strings.preferences_shortcut_replace_in_document.clone(),
            ReplaceInDocument,
            has_window,
            false,
        ),
        item(
            strings.preferences_shortcut_find_next.clone(),
            FindNext,
            has_window,
            false,
        ),
        item(
            strings.preferences_shortcut_find_previous.clone(),
            FindPrevious,
            has_window,
            false,
        ),
        item(
            strings.preferences_shortcut_go_to_line.clone(),
            GoToLine,
            can_go_to_line,
            false,
        ),
        MenuItem::separator(),
        item(
            strings.shell.menu_format_document.clone(),
            FormatDocument,
            can_format,
            false,
        ),
        MenuItem::submenu(Menu {
            name: folding_label.into(),
            disabled: cfg!(target_os = "macos") && !can_fold,
            items: vec![
                item(
                    strings.shell.menu_collapse_fold.clone(),
                    CollapseFold,
                    can_fold,
                    false,
                ),
                item(
                    strings.shell.menu_expand_fold.clone(),
                    ExpandFold,
                    can_fold,
                    false,
                ),
                MenuItem::separator(),
                item(
                    strings.shell.menu_collapse_all_folds.clone(),
                    CollapseAllFolds,
                    can_fold,
                    false,
                ),
                item(
                    strings.shell.menu_expand_all_folds.clone(),
                    ExpandAllFolds,
                    can_fold,
                    false,
                ),
            ],
        }),
    ]);

    let view_items = vec![
        item(
            strings.command_palette_title.clone(),
            CommandPalette,
            has_window,
            false,
        ),
        item(
            strings.preferences_shortcut_toggle_view_mode.clone(),
            ToggleViewMode,
            can_toggle_view_mode,
            false,
        ),
        MenuItem::separator(),
        item(
            strings.preferences_shortcut_split_right.clone(),
            SplitRight,
            can_split,
            false,
        ),
        item(
            strings.preferences_shortcut_split_down.clone(),
            SplitDown,
            can_split,
            false,
        ),
        item(
            strings.preferences_shortcut_close_pane.clone(),
            ClosePane,
            has_multi_pane,
            false,
        ),
        item(
            strings.preferences_shortcut_balance_panes.clone(),
            BalancePanes,
            has_multi_pane,
            false,
        ),
        MenuItem::separator(),
        item(
            strings.menu_toggle_workspace.clone(),
            ToggleWorkspace,
            has_window,
            ws_open,
        ),
        item(
            strings.menu_toggle_document_sidebar.clone(),
            ToggleDocumentSidebar,
            has_doc_sidebar,
            doc_open,
        ),
    ];

    let app_menu = build_app_menu(
        &strings,
        #[cfg(target_os = "macos")]
        zh,
    );
    let help_items = vec![MenuItem::action(
        strings.menu_open_crash_reports.clone(),
        OpenCrashReports,
    )];

    let mut menus = vec![
        app_menu,
        Menu {
            name: strings.menu_file.clone().into(),
            disabled: false,
            items: file_items,
        },
        Menu {
            name: strings.menu_edit.clone().into(),
            disabled: false,
            items: edit_items,
        },
        Menu {
            name: strings.menu_view.clone().into(),
            disabled: false,
            items: view_items,
        },
    ];
    #[cfg(target_os = "macos")]
    {
        if let Some(format_menu) = build_native_format_menu(context, &strings, shortcut_overrides) {
            menus.push(format_menu);
        }
        let (window_name, minimize, zoom) = if zh {
            ("窗口", "最小化", "缩放")
        } else {
            ("Window", "Minimize", "Zoom")
        };
        // macOS AppKit automatically injects full-screen and the window list; only Minimize / Zoom are kept here.
        menus.push(Menu {
            name: window_name.into(),
            disabled: false,
            items: vec![
                item(minimize, MinimizeWindow, has_window, false),
                item(zoom, ZoomWindow, has_window, false),
            ],
        });
    }
    menus.push(Menu {
        name: strings.menu_help.into(),
        disabled: false,
        items: help_items,
    });
    menus
}

#[cfg(target_os = "macos")]
fn build_app_menu(strings: &I18nStrings, zh: bool) -> Menu {
    let cli_item = if is_cli_symlink_current_app() {
        MenuItem::action(
            SharedString::new(strings.menu_uninstall_cli_tool.as_str()),
            UninstallCliTool,
        )
    } else {
        MenuItem::action(
            SharedString::new(strings.menu_install_cli_tool.as_str()),
            InstallCliTool,
        )
    };
    let (services, hide, hide_others, show_all) = if zh {
        ("服务", "隐藏 Gmark", "隐藏其他", "全部显示")
    } else {
        ("Services", "Hide Gmark", "Hide Others", "Show All")
    };
    Menu {
        name: "Gmark".into(),
        disabled: false,
        items: vec![
            MenuItem::action(strings.menu_about.clone(), ShowAbout),
            MenuItem::action(strings.menu_check_updates.clone(), CheckForUpdates),
            MenuItem::separator(),
            MenuItem::action(strings.menu_preferences.clone(), OpenPreferences),
            MenuItem::separator(),
            cli_item,
            MenuItem::separator(),
            MenuItem::os_submenu(services, SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action(hide, HideApplication),
            MenuItem::action(hide_others, HideOtherApplications),
            MenuItem::action(show_all, ShowAllApplications),
            MenuItem::separator(),
            MenuItem::action(strings.menu_quit.clone(), QuitApplication),
        ],
    }
}

#[cfg(not(target_os = "macos"))]
fn build_app_menu(strings: &I18nStrings) -> Menu {
    Menu {
        name: "Gmark".into(),
        disabled: false,
        items: vec![
            MenuItem::action(strings.menu_preferences.clone(), OpenPreferences),
            MenuItem::separator(),
            MenuItem::action(strings.menu_check_updates.clone(), CheckForUpdates),
            MenuItem::separator(),
            MenuItem::action(strings.menu_about.clone(), ShowAbout),
            MenuItem::action(strings.menu_quit.clone(), QuitApplication),
        ],
    }
}

pub(crate) fn install_menus(cx: &mut App) {
    if cx.try_global::<AppMenuState>().is_none() {
        cx.set_global(AppMenuState::default());
    }
    let recent_files = cx.global::<AppMenuState>().recent_files.clone();
    install_menus_with_recent_files(cx, recent_files);
}

/// Rebuild menus from the background-read history snapshot, avoiding menu actions accessing the config directory synchronously again.
pub(crate) fn install_menus_with_recent_files(cx: &mut App, recent_files: Vec<PathBuf>) {
    if cx.try_global::<AppMenuState>().is_none() {
        cx.set_global(AppMenuState::default());
    }
    cx.global_mut::<AppMenuState>().recent_files = recent_files.clone();
    #[cfg(target_os = "macos")]
    sync_native_menus_inner(cx, &recent_files, true);
    #[cfg(not(target_os = "macos"))]
    {
        let menus = build_menus_with_context(
            cx.global::<ThemeManager>(),
            cx.global::<I18nManager>(),
            &recent_files,
            &ActiveNativeMenuContext::default(),
            &BTreeMap::new(),
        );
        cx.set_menus(menus);
    }
}

/// Schedule native menu-bar syncing on macOS single-flight debounced; multiple `Workbench` state notifications in the same frame merge into one delayed check,
/// a no-op on non-macOS platforms.
pub(crate) fn schedule_native_menu_sync(cx: &mut App) {
    #[cfg(target_os = "macos")]
    {
        if cx.try_global::<AppMenuState>().is_none() {
            return;
        }
        let state = cx.global_mut::<AppMenuState>();
        if state.sync_scheduled {
            return;
        }
        state.sync_scheduled = true;
        cx.defer(|cx| {
            if cx.try_global::<AppMenuState>().is_some() {
                cx.global_mut::<AppMenuState>().sync_scheduled = false;
            }
            if cx.try_global::<ThemeManager>().is_none() || cx.try_global::<I18nManager>().is_none()
            {
                return;
            }
            let recent_files = cx
                .try_global::<AppMenuState>()
                .map(|state| state.recent_files.clone())
                .unwrap_or_default();
            sync_native_menus_inner(cx, &recent_files, false);
        });
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = cx;
    }
}

#[cfg(target_os = "macos")]
fn sync_native_menus_inner(cx: &mut App, recent_files: &[PathBuf], force: bool) {
    let context = collect_active_native_menu_context(cx);
    let shortcut_overrides = gmark_ui::actions::active_shortcut_overrides(cx);
    let fingerprint = {
        let i18n = cx.global::<I18nManager>();
        let strings = i18n.strings();
        let format_menu = build_native_format_menu(&context, strings, &shortcut_overrides);
        native_menu_sync_fingerprint(
            i18n.current_language_id(),
            is_cli_symlink_current_app(),
            recent_files,
            &shortcut_overrides,
            &context,
            format_menu.as_ref(),
        )
    };
    if !force
        && cx.global::<AppMenuState>().last_sync_fingerprint.as_deref()
            == Some(fingerprint.as_str())
    {
        return;
    }
    cx.global_mut::<AppMenuState>().last_sync_fingerprint = Some(fingerprint);
    let menus = build_menus_with_context(
        cx.global::<ThemeManager>(),
        cx.global::<I18nManager>(),
        recent_files,
        &context,
        &shortcut_overrides,
    );
    cx.set_menus(menus);
}
