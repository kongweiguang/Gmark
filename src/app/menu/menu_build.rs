// @author kongweiguang

//! Native menu construction and installation (aligned with the redesigned workbench menu bar).

use super::*;

/// 原生菜单与自绘顶栏使用相同的品牌拼写，并保持各平台的命令语义。
pub(super) fn build_menus(
    _theme_manager: &ThemeManager,
    i18n_manager: &I18nManager,
    recent_files: &[PathBuf],
) -> Vec<Menu> {
    let strings = i18n_manager.strings().clone();
    let folding_label = strings.shell.menu_folding.clone();

    let recent_items = if recent_files.is_empty() {
        vec![MenuItem::action(
            strings.menu_no_recent_files.clone(),
            NoRecentFiles,
        )]
    } else {
        recent_files
            .iter()
            .map(|path| {
                let label = path.to_string_lossy().into_owned();
                MenuItem::action(label.clone(), OpenRecentFile { path: label })
            })
            .collect()
    };

    let file_items = vec![
        MenuItem::action(strings.menu_new_tab.clone(), NewTab),
        MenuItem::action(strings.menu_new_window.clone(), NewWindow),
        MenuItem::separator(),
        MenuItem::action(strings.menu_open_file.clone(), OpenFile),
        MenuItem::action(strings.menu_open_folder.clone(), OpenFolder),
        MenuItem::action(strings.quick_open_title.clone(), QuickOpen),
        MenuItem::submenu(Menu {
            name: strings.menu_open_recent_file.clone().into(),
            disabled: false,
            items: recent_items,
        }),
        MenuItem::separator(),
        MenuItem::action(strings.menu_save.clone(), SaveDocument),
        MenuItem::action(strings.menu_save_as.clone(), SaveDocumentAs),
        MenuItem::separator(),
        MenuItem::action(strings.menu_reopen_closed_tab.clone(), ReopenClosedTab),
        MenuItem::action(strings.menu_close_tab.clone(), CloseTab),
        MenuItem::action(strings.menu_close_window.clone(), CloseWindow),
    ];

    #[cfg(target_os = "macos")]
    let app_menu = Menu {
        name: "Gmark".into(),
        disabled: false,
        items: vec![
            MenuItem::action(strings.menu_preferences.clone(), OpenPreferences),
            MenuItem::separator(),
            MenuItem::action(strings.menu_quit.clone(), QuitApplication),
        ],
    };

    #[cfg(not(target_os = "macos"))]
    let app_menu = Menu {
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
    };

    #[cfg(target_os = "macos")]
    let help_items = {
        let cli_installed = is_cli_symlink_current_app();
        let mut items = vec![
            MenuItem::action(strings.menu_check_updates.clone(), CheckForUpdates),
            MenuItem::separator(),
        ];
        if cli_installed {
            items.push(MenuItem::action(
                SharedString::new(strings.menu_uninstall_cli_tool.as_str()),
                UninstallCliTool,
            ));
        } else {
            items.push(MenuItem::action(
                SharedString::new(strings.menu_install_cli_tool.as_str()),
                InstallCliTool,
            ));
        }
        items.push(MenuItem::separator());
        items.push(MenuItem::action(
            strings.menu_open_crash_reports.clone(),
            OpenCrashReports,
        ));
        items.push(MenuItem::separator());
        items.push(MenuItem::action(strings.menu_about.clone(), ShowAbout));
        items
    };
    #[cfg(not(target_os = "macos"))]
    let help_items = vec![MenuItem::action(
        strings.menu_open_crash_reports.clone(),
        OpenCrashReports,
    )];

    vec![
        app_menu,
        Menu {
            name: strings.menu_file.into(),
            disabled: false,
            items: file_items,
        },
        Menu {
            name: strings.menu_edit.clone().into(),
            disabled: false,
            items: vec![
                MenuItem::action(strings.preferences_shortcut_undo.clone(), Undo),
                MenuItem::action(strings.preferences_shortcut_redo.clone(), Redo),
                MenuItem::separator(),
                MenuItem::action(strings.preferences_shortcut_cut.clone(), Cut),
                MenuItem::action(strings.preferences_shortcut_copy.clone(), Copy),
                MenuItem::action(strings.preferences_shortcut_paste.clone(), Paste),
                MenuItem::action(strings.preferences_shortcut_select_all.clone(), SelectAll),
                MenuItem::separator(),
                MenuItem::action(
                    strings.preferences_shortcut_find_in_document.clone(),
                    FindInDocument,
                ),
                MenuItem::action(
                    strings.preferences_shortcut_replace_in_document.clone(),
                    ReplaceInDocument,
                ),
                MenuItem::action(strings.preferences_shortcut_find_next.clone(), FindNext),
                MenuItem::action(
                    strings.preferences_shortcut_find_previous.clone(),
                    FindPrevious,
                ),
                MenuItem::action(strings.preferences_shortcut_go_to_line.clone(), GoToLine),
                MenuItem::separator(),
                MenuItem::action(strings.shell.menu_format_document.clone(), FormatDocument),
                MenuItem::submenu(Menu {
                    name: folding_label.into(),
                    disabled: false,
                    items: vec![
                        MenuItem::action(strings.shell.menu_collapse_fold.clone(), CollapseFold),
                        MenuItem::action(strings.shell.menu_expand_fold.clone(), ExpandFold),
                        MenuItem::separator(),
                        MenuItem::action(
                            strings.shell.menu_collapse_all_folds.clone(),
                            CollapseAllFolds,
                        ),
                        MenuItem::action(
                            strings.shell.menu_expand_all_folds.clone(),
                            ExpandAllFolds,
                        ),
                    ],
                }),
            ],
        },
        Menu {
            name: strings.menu_view.into(),
            disabled: false,
            items: vec![
                MenuItem::action(strings.command_palette_title.clone(), CommandPalette),
                MenuItem::action(
                    strings.preferences_shortcut_toggle_view_mode.clone(),
                    ToggleViewMode,
                ),
                MenuItem::separator(),
                MenuItem::action(strings.preferences_shortcut_split_right.clone(), SplitRight),
                MenuItem::action(strings.preferences_shortcut_split_down.clone(), SplitDown),
                MenuItem::action(strings.preferences_shortcut_close_pane.clone(), ClosePane),
                MenuItem::action(
                    strings.preferences_shortcut_balance_panes.clone(),
                    BalancePanes,
                ),
                MenuItem::separator(),
                MenuItem::action(strings.menu_toggle_workspace.clone(), ToggleWorkspace),
                MenuItem::action(
                    strings.menu_toggle_document_sidebar.clone(),
                    ToggleDocumentSidebar,
                ),
            ],
        },
        Menu {
            name: strings.menu_help.into(),
            disabled: false,
            items: help_items,
        },
    ]
}

pub(crate) fn install_menus(cx: &mut App) {
    // 测试和窗口级重装菜单可能早于应用启动钩子；菜单快照必须能独立初始化。
    if cx.try_global::<AppMenuState>().is_none() {
        cx.set_global(AppMenuState::default());
    }
    let recent_files = cx.global::<AppMenuState>().recent_files.clone();
    install_menus_with_recent_files(cx, recent_files);
}

/// 用后台读取完成的历史快照重建菜单，避免菜单动作再次同步访问配置目录。
pub(crate) fn install_menus_with_recent_files(cx: &mut App, recent_files: Vec<PathBuf>) {
    if cx.try_global::<AppMenuState>().is_none() {
        cx.set_global(AppMenuState::default());
    }
    cx.global_mut::<AppMenuState>().recent_files = recent_files.clone();
    let menus = build_menus(
        cx.global::<ThemeManager>(),
        cx.global::<I18nManager>(),
        &recent_files,
    );
    cx.set_menus(menus);
}
