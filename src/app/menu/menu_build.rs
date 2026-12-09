// @author kongweiguang

//! Native menu construction and installation (aligned with the redesigned workbench menu bar).

use std::collections::BTreeMap;

use super::*;

/// 原生菜单与自绘顶栏使用相同的品牌拼写，并保持各平台的命令语义。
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

/// 按当前焦点文档上下文构造原生系统菜单；macOS 在「视图」与「窗口」之间按需插入
/// 与自绘顶栏共享单一事实源的动态格式专属菜单（Markdown/Typst/PDF/JSON/CSV/SVG 等）。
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

    #[cfg(target_os = "macos")]
    let zh = i18n_manager
        .current_language_id()
        .to_ascii_lowercase()
        .starts_with("zh");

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
    let app_menu = {
        let cli_installed = is_cli_symlink_current_app();
        let cli_item = if cli_installed {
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
        let services_label = if zh { "服务" } else { "Services" };
        let hide_label = if zh { "隐藏 Gmark" } else { "Hide Gmark" };
        let hide_others_label = if zh { "隐藏其他" } else { "Hide Others" };
        let show_all_label = if zh { "全部显示" } else { "Show All" };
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
                MenuItem::os_submenu(services_label, SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action(hide_label, HideApplication),
                MenuItem::action(hide_others_label, HideOtherApplications),
                MenuItem::action(show_all_label, ShowAllApplications),
                MenuItem::separator(),
                MenuItem::action(strings.menu_quit.clone(), QuitApplication),
            ],
        }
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

    let help_items = vec![MenuItem::action(
        strings.menu_open_crash_reports.clone(),
        OpenCrashReports,
    )];

    let mut edit_items = vec![
        MenuItem::action(strings.preferences_shortcut_undo.clone(), Undo),
        MenuItem::action(strings.preferences_shortcut_redo.clone(), Redo),
        MenuItem::separator(),
        MenuItem::action(strings.preferences_shortcut_cut.clone(), Cut),
        MenuItem::action(strings.preferences_shortcut_copy.clone(), Copy),
        MenuItem::action(strings.preferences_shortcut_paste.clone(), Paste),
    ];
    #[cfg(target_os = "macos")]
    edit_items.push(MenuItem::action(
        strings.preferences_shortcut_paste_as_plain_text.clone(),
        PasteAsPlainText,
    ));
    edit_items.extend([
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
                MenuItem::action(strings.shell.menu_expand_all_folds.clone(), ExpandAllFolds),
            ],
        }),
    ]);

    #[cfg(target_os = "macos")]
    let view_items = vec![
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
        checked_menu_action(
            strings.menu_toggle_workspace.clone(),
            ToggleWorkspace,
            context.workspace_sidebar_open,
        ),
        checked_menu_action(
            strings.menu_toggle_document_sidebar.clone(),
            ToggleDocumentSidebar,
            context.document_sidebar_open,
        ),
    ];

    #[cfg(not(target_os = "macos"))]
    let view_items = {
        let _ = (context, shortcut_overrides);
        vec![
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
        ]
    };

    #[cfg(target_os = "macos")]
    let format_menu = build_native_format_menu(context, &strings, shortcut_overrides);
    #[cfg(target_os = "macos")]
    let mut menus = vec![
        app_menu,
        Menu {
            name: strings.menu_file.into(),
            disabled: false,
            items: file_items,
        },
        Menu {
            name: strings.menu_edit.clone().into(),
            disabled: false,
            items: edit_items,
        },
        Menu {
            name: strings.menu_view.into(),
            disabled: false,
            items: view_items,
        },
    ];
    #[cfg(target_os = "macos")]
    {
        if let Some(format_menu) = format_menu {
            menus.push(format_menu);
        }
        let window_menu_name = if zh { "窗口" } else { "Window" };
        let minimize_label = if zh { "最小化" } else { "Minimize" };
        let zoom_label = if zh { "缩放" } else { "Zoom" };
        // macOS AppKit 会自动在「视图」菜单注入「进入/退出全屏幕」并在「窗口」菜单注入系统平铺与窗口列表，
        // 此处仅放标准 Minimize / Zoom，避免出现重复全屏菜单项。
        menus.push(Menu {
            name: window_menu_name.into(),
            disabled: false,
            items: vec![
                MenuItem::action(minimize_label, MinimizeWindow),
                MenuItem::action(zoom_label, ZoomWindow),
            ],
        });
        menus.push(Menu {
            name: strings.menu_help.into(),
            disabled: false,
            items: help_items,
        });
        menus
    }
    #[cfg(not(target_os = "macos"))]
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
            items: edit_items,
        },
        Menu {
            name: strings.menu_view.into(),
            disabled: false,
            items: view_items,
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
    #[cfg(target_os = "macos")]
    {
        sync_native_menus_inner(cx, &recent_files, true);
    }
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

/// 在 macOS 上单飞防抖地安排原生顶栏菜单同步；同帧多次 `Workbench` 状态通知合并为一次延迟检查，
/// 非 macOS 平台为空操作。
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
