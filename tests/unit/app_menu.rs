// @author kongweiguang

use super::{applescript_string_literal, build_menus};
use crate::actions::{
    AddLanguageConfig, CheckForUpdates, CloseTab, CloseWindow, CommandPalette, CopyAsMarkdown, Cut,
    ExportPdf, FindInDocument, FindNext, FindPrevious, NewTab, NewWindow, NextTab, NoRecentFiles,
    OpenCrashReports, OpenFile, OpenPreferences, OpenPrivacyPolicy, OpenRecentFile, PreviousTab,
    QuickOpen, QuitApplication, ReopenClosedTab, ReplaceInDocument, SaveDocument, SelectLanguage,
    ShowAbout, ToggleViewMode, ToggleWorkspace, Undo,
};
use crate::i18n::I18nManager;
use crate::theme::ThemeManager;
use gpui::{Action, MenuItem};
use std::path::PathBuf;

fn action_name(item: &MenuItem) -> &str {
    match item {
        MenuItem::Action { name, .. } => name.as_ref(),
        _ => panic!("expected action menu item"),
    }
}

#[test]
fn fallback_menu_actions_use_semantic_local_icons() {
    assert_eq!(
        super::menu_action_icon(&SaveDocument),
        Some("icon/ui/save.svg")
    );
    assert_eq!(super::menu_action_icon(&Undo), Some("icon/ui/undo.svg"));
    assert_eq!(super::menu_action_icon(&Cut), Some("icon/ui/scissors.svg"));
    assert_eq!(
        super::menu_action_icon(&OpenPreferences),
        Some("icon/ui/sliders.svg")
    );
    assert_eq!(
        super::menu_action_icon(&ExportPdf),
        Some("icon/ui/file-output.svg")
    );
    assert_eq!(
        super::menu_action_icon(&OpenPrivacyPolicy),
        Some("icon/ui/shield.svg")
    );
    assert_eq!(
        super::menu_action_icon(&QuickOpen),
        Some("icon/ui/files.svg")
    );
    assert_eq!(
        super::menu_action_icon(&CommandPalette),
        Some("icon/ui/search.svg")
    );
    assert_eq!(
        super::menu_action_icon(&PreviousTab),
        Some("icon/ui/arrow-left.svg")
    );
    assert_eq!(
        super::menu_action_icon(&NextTab),
        Some("icon/ui/arrow-right.svg")
    );
    assert_eq!(
        super::menu_action_icon(&ToggleViewMode),
        Some("icon/ui/live.svg")
    );
}

fn submenu_named<'a>(menu: &'a gpui::Menu, name: &str) -> &'a gpui::Menu {
    menu.items
        .iter()
        .find_map(|item| match item {
            MenuItem::Submenu(submenu) if submenu.name.as_ref() == name => Some(submenu),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing submenu '{name}'"))
}

fn action_named<'a>(menu: &'a gpui::Menu, name: &str) -> &'a MenuItem {
    menu.items
            .iter()
            .find(|item| matches!(item, MenuItem::Action { name: item_name, .. } if item_name.as_ref() == name))
            .unwrap_or_else(|| panic!("missing action '{name}'"))
}

fn action_named_has_type<A: Action>(menu: &gpui::Menu, name: &str) -> bool {
    matches!(
        action_named(menu, name),
        MenuItem::Action { action, .. } if action.as_any().is::<A>()
    )
}

#[test]
fn applescript_string_literal_escapes_special_characters() {
    assert_eq!(
        applescript_string_literal(r#"/Applications/gmark "Test".app/Contents/MacOS/gmark"#),
        r#""/Applications/gmark \"Test\".app/Contents/MacOS/gmark""#
    );
    assert_eq!(
        applescript_string_literal(r#"/Applications/O'Brien\gmark.app"#),
        r#""/Applications/O'Brien\\gmark.app""#
    );
}

// The first element on all platforms is the application menu; in Windows/Linux clients, the title bar renders it as menu icons.
const FILE_IDX: usize = 1;

const EDIT_IDX: usize = 2;

const VIEW_IDX: usize = 3;

#[cfg(target_os = "macos")]
const WINDOW_IDX: usize = 4;

#[cfg(target_os = "macos")]
const HELP_IDX: usize = 5;

#[cfg(not(target_os = "macos"))]
const HELP_IDX: usize = 4;

/// When the system language is not determined, the English menu will still use the standardized naming convention for menus.
#[test]
fn build_menus_uses_english_fallback_by_default() {
    let theme_manager = ThemeManager::default();
    let i18n_manager = I18nManager::default();
    let menus = build_menus(&theme_manager, &i18n_manager, &[]);

    let menu_names = menus
        .iter()
        .map(|menu| menu.name.to_string())
        .collect::<Vec<_>>();

    #[cfg(target_os = "macos")]
    assert_eq!(
        menu_names,
        vec!["Gmark", "File", "Edit", "View", "Window", "Help"]
    );
    #[cfg(not(target_os = "macos"))]
    assert_eq!(menu_names, vec!["Gmark", "File", "Edit", "View", "Help"]);

    // New Tab is the primary document action; New Window remains adjacent.
    #[cfg(target_os = "macos")]
    assert_eq!(action_name(&menus[1].items[0]), "New Tab");
    #[cfg(not(target_os = "macos"))]
    assert_eq!(action_name(&menus[1].items[0]), "New Tab");

    // Open Recent File submenu location differs by platform.
    assert_eq!(
        submenu_named(&menus[FILE_IDX], "Open Recent File")
            .name
            .to_string(),
        "Open Recent File"
    );

    let file_menu = &menus[FILE_IDX];
    assert!(action_named_has_type::<NewTab>(file_menu, "New Tab"));
    assert_eq!(
        action_name(action_named(file_menu, "Close Tab")),
        "Close Tab"
    );
    assert_eq!(
        action_name(action_named(file_menu, "Reopen Closed Tab")),
        "Reopen Closed Tab"
    );
    assert_eq!(
        action_name(action_named(file_menu, "Close Window")),
        "Close Window"
    );
    assert!(action_named_has_type::<CloseTab>(file_menu, "Close Tab"));
    assert!(action_named_has_type::<ReopenClosedTab>(
        file_menu,
        "Reopen Closed Tab"
    ));
    let edit_menu = &menus[EDIT_IDX];
    assert!(action_named_has_type::<FindInDocument>(
        edit_menu,
        "Find in Document"
    ));
    assert!(action_named_has_type::<ReplaceInDocument>(
        edit_menu,
        "Replace in Document"
    ));
    assert!(action_named_has_type::<FindNext>(edit_menu, "Find Next"));
    assert!(action_named_has_type::<FindPrevious>(
        edit_menu,
        "Find Previous"
    ));

    assert!(file_menu.items.iter().all(
        |item| !matches!(item, MenuItem::Submenu(submenu) if submenu.name.as_ref() == "Export" || submenu.name.as_ref() == "Line Endings")
    ));
    #[cfg(target_os = "macos")]
    {
        assert!(action_named_has_type::<ShowAbout>(&menus[0], "About"));
        assert!(action_named_has_type::<CheckForUpdates>(
            &menus[0],
            "Check for Updates"
        ));
        assert!(action_named_has_type::<OpenPreferences>(
            &menus[0],
            "Preferences"
        ));
        assert!(action_named_has_type::<QuitApplication>(&menus[0], "Quit"));
        assert_eq!(menus[WINDOW_IDX].name.as_ref(), "Window");
    }
    #[cfg(not(target_os = "macos"))]
    {
        assert_eq!(action_name(&menus[0].items[0]), "Preferences");
        assert!(action_named_has_type::<CheckForUpdates>(
            &menus[0],
            "Check for Updates"
        ));
        assert!(action_named_has_type::<ShowAbout>(&menus[0], "About"));
        assert!(action_named_has_type::<QuitApplication>(&menus[0], "Quit"));
    }
    let view_menu = &menus[VIEW_IDX];
    assert!(action_named_has_type::<ToggleWorkspace>(
        view_menu,
        "Toggle Workspace"
    ));
    assert!(menus.iter().all(|menu| menu.name.as_ref() != "Paragraph"));
    assert!(menus.iter().all(|menu| menu.name.as_ref() != "Format"));
}

/// Global menus are built without an editor target, so document-only commands stay contextual.
#[test]
fn navigation_keeps_only_global_non_editor_capabilities() {
    let theme_manager = ThemeManager::default();
    let i18n_manager = I18nManager::default();
    let menus = build_menus(&theme_manager, &i18n_manager, &[]);
    let menu_names = menus
        .iter()
        .map(|menu| menu.name.as_ref())
        .collect::<Vec<_>>();

    #[cfg(target_os = "macos")]
    assert_eq!(
        menu_names,
        vec!["Gmark", "File", "Edit", "View", "Window", "Help"]
    );
    #[cfg(not(target_os = "macos"))]
    assert_eq!(menu_names, vec!["Gmark", "File", "Edit", "View", "Help"]);
    let edit_menu = &menus[EDIT_IDX];
    assert!(edit_menu.items.iter().all(
        |item| !matches!(item, MenuItem::Action { action, .. } if action.as_any().is::<CopyAsMarkdown>())
    ));
    let view_menu = &menus[VIEW_IDX];
    assert!(view_menu.items.iter().any(
        |item| matches!(item, MenuItem::Action { action, .. } if action.as_any().is::<CommandPalette>())
    ));
    assert!(view_menu.items.iter().any(
        |item| matches!(item, MenuItem::Action { action, .. } if action.as_any().is::<ToggleViewMode>())
    ));
    assert!(view_menu.items.iter().all(
        |item| !matches!(item, MenuItem::Submenu(submenu) if submenu.name.as_ref() == "Language")
    ));
}

/// Language switching only affects the localized menu items, and does not change the application's brand spelling.
#[test]
fn build_menus_uses_chinese_language_when_selected() {
    let theme_manager = ThemeManager::default();
    let i18n_manager = I18nManager::new_with_language_id("zh-CN");
    let menus = build_menus(&theme_manager, &i18n_manager, &[]);

    assert_eq!(
        submenu_named(
            &menus[FILE_IDX],
            &i18n_manager.strings().menu_open_recent_file,
        )
        .name
        .to_string(),
        i18n_manager.strings().menu_open_recent_file.as_str()
    );

    let menu_names = menus
        .iter()
        .map(|menu| menu.name.to_string())
        .collect::<Vec<_>>();

    #[cfg(target_os = "macos")]
    assert_eq!(
        menu_names,
        vec!["Gmark", "文件", "编辑", "视图", "窗口", "帮助"]
    );
    #[cfg(not(target_os = "macos"))]
    assert_eq!(menu_names, vec!["Gmark", "文件", "编辑", "视图", "帮助"]);

    #[cfg(target_os = "macos")]
    assert_eq!(action_name(&menus[1].items[0]), "新建标签页");
    #[cfg(not(target_os = "macos"))]
    assert_eq!(action_name(&menus[1].items[0]), "新建标签页");
    let file_menu = &menus[FILE_IDX];
    assert!(file_menu.items.iter().all(
        |item| !matches!(item, MenuItem::Submenu(submenu) if submenu.name.as_ref() == "导出" || submenu.name.as_ref() == "换行符")
    ));
    let view_menu = &menus[VIEW_IDX];
    assert!(action_named_has_type::<ToggleWorkspace>(
        view_menu,
        "切换工作区"
    ));
}

#[test]
fn recent_files_submenu_uses_empty_state_when_history_is_empty() {
    let theme_manager = ThemeManager::default();
    let i18n_manager = I18nManager::default();
    let menus = build_menus(&theme_manager, &i18n_manager, &[]);

    // On macOS: File menu is index 1. Elsewhere it is index 0.
    let recent_menu = submenu_named(&menus[FILE_IDX], "Open Recent File");

    assert_eq!(recent_menu.name.to_string(), "Open Recent File");
    assert_eq!(recent_menu.items.len(), 1);
    assert_eq!(action_name(&recent_menu.items[0]), "No Recent Files");
    match &recent_menu.items[0] {
        MenuItem::Action {
            action, disabled, ..
        } => {
            assert!(action.as_any().is::<NoRecentFiles>());
            assert!(*disabled);
        }
        _ => panic!("expected empty recent-file action item"),
    }
}

#[test]
fn recent_files_submenu_dispatches_path_actions() {
    let theme_manager = ThemeManager::default();
    let i18n_manager = I18nManager::default();
    let recent_files = vec![
        PathBuf::from(r"C:\docs\one.md"),
        PathBuf::from(r"D:\notes\two.markdown"),
    ];
    let menus = build_menus(&theme_manager, &i18n_manager, &recent_files);

    let recent_menu = submenu_named(&menus[FILE_IDX], "Open Recent File");

    assert_eq!(recent_menu.items.len(), 2);
    assert_eq!(action_name(&recent_menu.items[0]), r"C:\docs\one.md");
    match &recent_menu.items[0] {
        MenuItem::Action { action, .. } => {
            let action = action
                .as_any()
                .downcast_ref::<OpenRecentFile>()
                .expect("recent file should dispatch OpenRecentFile");
            assert_eq!(action.path, r"C:\docs\one.md");
        }
        _ => panic!("expected recent-file action item"),
    }
}

#[test]
fn fallback_menu_routes_window_context_actions_without_app_defer() {
    assert!(super::is_window_context_menu_action(&NewTab));
    assert!(super::is_window_context_menu_action(&NewWindow));
    assert!(super::is_window_context_menu_action(&OpenFile));
    assert!(super::is_window_context_menu_action(&OpenPreferences));
    assert!(super::is_window_context_menu_action(&OpenRecentFile {
        path: "notes.md".into(),
    }));
    assert!(super::is_window_context_menu_action(&NoRecentFiles));
    assert!(super::is_window_context_menu_action(&AddLanguageConfig));
    assert!(super::is_window_context_menu_action(&OpenCrashReports));
    assert!(super::is_window_context_menu_action(&OpenPrivacyPolicy));
    assert!(super::is_window_context_menu_action(&SaveDocument));
    assert!(super::is_window_context_menu_action(&QuitApplication));
    assert!(super::is_window_context_menu_action(&CloseWindow));
    assert!(!super::is_window_context_menu_action(&SelectLanguage {
        language_id: "en-US".into(),
    }));
}

#[test]
#[cfg(target_os = "macos")]
fn macos_app_menu_follows_apple_hig_and_help_menu_exposes_diagnostics() {
    use crate::actions::{HideApplication, InstallCliTool, MinimizeWindow, ZoomWindow};

    let theme_manager = ThemeManager::default();
    let i18n_manager = I18nManager::default();
    let menus = build_menus(&theme_manager, &i18n_manager, &[]);
    let app_items = &menus[0].items;
    assert!(matches!(
        &app_items[0],
        MenuItem::Action { action, .. } if action.as_any().is::<ShowAbout>()
    ));
    assert!(matches!(
        &app_items[1],
        MenuItem::Action { action, .. } if action.as_any().is::<CheckForUpdates>()
    ));
    assert!(app_items.iter().any(|item| matches!(
        item,
        MenuItem::Action { action, .. } if action.as_any().is::<OpenPreferences>()
    )));
    assert!(app_items.iter().any(|item| matches!(
        item,
        MenuItem::Action { action, .. } if action.as_any().is::<InstallCliTool>()
    )));
    assert!(app_items.iter().any(|item| matches!(
        item,
        MenuItem::Action { action, .. } if action.as_any().is::<HideApplication>()
    )));
    assert!(app_items.iter().any(|item| matches!(
        item,
        MenuItem::Action { action, .. } if action.as_any().is::<QuitApplication>()
    )));

    // Window menu is placed right before Help on macOS with Minimize / Zoom (AppKit adds Full Screen to View).
    let window_items = &menus[HELP_IDX - 1].items;
    assert!(window_items.iter().any(|item| matches!(
        item,
        MenuItem::Action { action, .. } if action.as_any().is::<MinimizeWindow>()
    )));
    assert!(window_items.iter().any(|item| matches!(
        item,
        MenuItem::Action { action, .. } if action.as_any().is::<ZoomWindow>()
    )));

    // Help menu keeps diagnostics and omits broken PRIVACY.md link.
    let help_items = &menus[HELP_IDX].items;
    assert_eq!(help_items.len(), 1);
    assert!(matches!(
        &help_items[0],
        MenuItem::Action { action, .. } if action.as_any().is::<OpenCrashReports>()
    ));
}

#[test]
#[cfg(not(target_os = "macos"))]
fn help_menu_keeps_diagnostics_and_omits_broken_privacy_link() {
    let theme_manager = ThemeManager::default();
    let i18n_manager = I18nManager::default();
    let menus = build_menus(&theme_manager, &i18n_manager, &[]);
    let help_items = &menus[HELP_IDX].items;

    assert_eq!(help_items.len(), 1);
    match &help_items[0] {
        MenuItem::Action { action, .. } => {
            assert!(action.as_any().is::<OpenCrashReports>());
        }
        _ => panic!("expected crash reports action item"),
    }
}

/// Regression verification of the `OpenPreferences` action (triggered by the `Ctrl+,` /
/// `Ctrl+Alt+S` keys and the global `app_menu::init` route) results in the direct opening of the
/// single instance `Settings` tab in the current workbench within the real GPUI application. No
/// separate new window is displayed.
#[gpui::test]
fn open_preferences_action_and_ctrl_comma_shortcut_open_settings_tab(
    cx: &mut gpui::TestAppContext,
) {
    use std::collections::BTreeMap;

    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        ThemeManager::init(cx);
        gmark_ui::visual_preferences::VisualPreferencesManager::init(cx, Default::default());
        crate::theme::init_gpui_kit(cx);
        crate::preferences::EditorSettings::init_from_preferences(cx, &Default::default());
        crate::actions::init_with_keybindings(cx, &BTreeMap::new());
        super::init(cx);
    });
    let (wb, vcx) = cx.add_window_view(|_, cx| gmark_workbench::Workbench::new(cx));
    assert_eq!(vcx.update(|_, cx| cx.windows().len()), 1);

    // 1. Directly triggering the OpenPreferences action should open the single instance settings tab in the current workbench without creating a new window.
    vcx.update(|window, cx| window.dispatch_action(Box::new(OpenPreferences), cx));
    vcx.run_until_parked();
    assert_eq!(
        vcx.update(|_, cx| cx.windows().len()),
        1,
        "OpenPreferences must open an in-workbench settings tab instead of a popup window"
    );
    let first_tab_id = vcx.update(|_, cx| {
        let item = wb
            .read(cx)
            .focused_item()
            .expect("settings tab should be focused");
        assert_eq!(item.format_id(), gmark_document_core::FormatId::SETTINGS);
        assert_eq!(item.title(cx).as_ref(), "设置");
        item.item_id()
    });

    // 2. By using the platform shortcut (Windows/Linux: ctrl-,; macOS: cmd-), triggering it again will reuse the same settings tab.
    let key = if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    };
    vcx.simulate_keystrokes(key);
    vcx.run_until_parked();
    assert_eq!(vcx.update(|_, cx| cx.windows().len()), 1);
    vcx.update(|_, cx| {
        let item = wb
            .read(cx)
            .focused_item()
            .expect("settings tab should stay focused");
        assert_eq!(
            item.item_id(),
            first_tab_id,
            "shortcut '{key}' must focus the existing singleton settings tab"
        );
    });

    // 3. When the macOS native menu bar undergoes reentrancy and regression, global commands such
    // as ShowAbout must be executed in the currently active window. It is important to avoid
    // opening new windows due to failed reentrancy or borrowing attempts.
    vcx.update(|window, cx| window.dispatch_action(Box::new(ShowAbout), cx));
    vcx.run_until_parked();
    assert_eq!(
        vcx.update(|_, cx| cx.windows().len()),
        1,
        "ShowAbout dispatched through active window must not spawn a stray window"
    );
    vcx.update(|_, cx| {
        assert!(
            matches!(
                wb.read(cx).overlays().modal(),
                Some(gmark_workbench::ModalDialogState::Info(_))
            ),
            "ShowAbout must open Info modal on the active workbench window"
        );
    });
}

#[test]
fn native_format_menu_projects_all_formats_custom_contributions_and_disabled_guards() {
    use super::{
        ActiveNativeMenuContext, DispatchFormatDocumentCommand, build_native_format_menu,
        decode_format_document_command,
    };
    use gmark_document_core::{DocumentCapabilities, FormatId};
    use gmark_workbench::{DocumentCommand, DocumentMenuContribution, DocumentMenuEntry};
    use std::collections::BTreeMap;

    let i18n = I18nManager::default();
    let strings = i18n.strings();
    let overrides = BTreeMap::new();

    // 1. Settings & None omit format menu completely.
    assert!(
        build_native_format_menu(&ActiveNativeMenuContext::default(), strings, &overrides)
            .is_none()
    );
    let settings_ctx = ActiveNativeMenuContext {
        format_id: Some(FormatId::SETTINGS),
        ..ActiveNativeMenuContext::default()
    };
    assert!(build_native_format_menu(&settings_ctx, strings, &overrides).is_none());

    // 2. Markdown exposes Export submenu, Focus/Typewriter Mode, and disables unavailable Export Selection with NoAction.
    let md_ctx = ActiveNativeMenuContext {
        format_id: Some(FormatId::MARKDOWN),
        capabilities: DocumentCapabilities::markdown(),
        ..ActiveNativeMenuContext::default()
    };
    let md_menu = build_native_format_menu(&md_ctx, strings, &overrides)
        .expect("Markdown must build dynamic format menu");
    assert_eq!(md_menu.name.as_ref(), "Markdown");
    assert!(md_menu.items.iter().any(|item| matches!(
        item,
        MenuItem::Action { action, disabled: false, .. } if action.as_any().is::<crate::actions::ToggleFocusMode>()
    )));
    assert!(md_menu.items.iter().any(|item| matches!(
        item,
        MenuItem::Submenu(sub) if sub.name.as_ref() == strings.menu_export.as_str()
    )));
    // Read-only Markdown disables Insert Resource using NoAction so AppKit validateMenuItem grays it out.
    let mut readonly_md = md_ctx.clone();
    readonly_md.capabilities.editable = false;
    let readonly_menu = build_native_format_menu(&readonly_md, strings, &overrides)
        .expect("read-only Markdown menu");
    assert!(matches!(
        &readonly_menu.items[0],
        MenuItem::Action { action, disabled: true, .. } if action.as_any().is::<gpui::NoAction>()
    ));

    // 3. Typst, PDF, JSON, CSV, SVG each produce their exact format menu.
    for (format_id, expected_name) in [
        (FormatId::TYPST, "Typst"),
        (FormatId::PDF, "PDF"),
        (FormatId::JSON, "JSON"),
        (FormatId::CSV, "CSV"),
        (FormatId::SVG, "SVG"),
    ] {
        let ctx = ActiveNativeMenuContext {
            format_id: Some(format_id),
            capabilities: DocumentCapabilities::markdown(),
            ..ActiveNativeMenuContext::default()
        };
        let menu = build_native_format_menu(&ctx, strings, &overrides)
            .expect("format should produce native menu");
        assert_eq!(menu.name.as_ref(), expected_name);
    }

    // 4. Plugin custom DocumentMenuContribution preserves checked/disabled and decodes parameterized commands.
    let custom_ctx = ActiveNativeMenuContext {
        format_id: Some(FormatId::TYPST),
        custom_menu: Some(DocumentMenuContribution {
            id: "menu.custom.typst".into(),
            label: "Typst".into(),
            items: vec![
                DocumentMenuEntry::Action {
                    id: "mode.split".into(),
                    label: "Split".into(),
                    shortcut: None,
                    checked: true,
                    command: DocumentCommand::SetViewMode("split".to_owned()),
                    disabled: false,
                },
                DocumentMenuEntry::Action {
                    id: "find.loading".into(),
                    label: "Find".into(),
                    shortcut: None,
                    checked: false,
                    command: DocumentCommand::Find,
                    disabled: true,
                },
            ],
        }),
        ..ActiveNativeMenuContext::default()
    };
    let custom_menu = build_native_format_menu(&custom_ctx, strings, &overrides)
        .expect("custom contribution should convert");
    match &custom_menu.items[0] {
        MenuItem::Action {
            action,
            checked,
            disabled,
            ..
        } => {
            assert!(*checked);
            assert!(!*disabled);
            let cmd = action
                .as_any()
                .downcast_ref::<DispatchFormatDocumentCommand>()
                .expect("SetViewMode should map to DispatchFormatDocumentCommand");
            assert_eq!(
                decode_format_document_command(cmd),
                Some(DocumentCommand::SetViewMode("split".to_owned()))
            );
        }
        _ => panic!("expected action item"),
    }
    assert!(matches!(
        &custom_menu.items[1],
        MenuItem::Action { action, disabled: true, .. } if action.as_any().is::<gpui::NoAction>()
    ));
}

#[test]
#[cfg(target_os = "macos")]
fn macos_native_menu_bar_inserts_dynamic_format_menu_between_view_and_window() {
    use super::{ActiveNativeMenuContext, build_menus_with_context};
    use gmark_document_core::{DocumentCapabilities, FormatId};
    use std::collections::BTreeMap;

    let theme_manager = ThemeManager::default();
    let i18n_manager = I18nManager::default();
    let md_ctx = ActiveNativeMenuContext {
        format_id: Some(FormatId::MARKDOWN),
        capabilities: DocumentCapabilities::markdown(),
        workspace_sidebar_open: true,
        document_sidebar_open: false,
        ..ActiveNativeMenuContext::default()
    };
    let menus = build_menus_with_context(
        &theme_manager,
        &i18n_manager,
        &[],
        &md_ctx,
        &BTreeMap::new(),
    );
    let names: Vec<&str> = menus.iter().map(|m| m.name.as_ref()).collect();
    assert_eq!(
        names,
        vec![
            "Gmark", "File", "Edit", "View", "Markdown", "Window", "Help"
        ]
    );

    let settings_ctx = ActiveNativeMenuContext {
        format_id: Some(FormatId::SETTINGS),
        ..ActiveNativeMenuContext::default()
    };
    let settings_menus = build_menus_with_context(
        &theme_manager,
        &i18n_manager,
        &[],
        &settings_ctx,
        &BTreeMap::new(),
    );
    let settings_names: Vec<&str> = settings_menus.iter().map(|m| m.name.as_ref()).collect();
    assert_eq!(
        settings_names,
        vec!["Gmark", "File", "Edit", "View", "Window", "Help"]
    );
}

#[test]
#[cfg(target_os = "macos")]
fn macos_native_menu_bar_enforces_zero_window_and_capability_gating() {
    use super::{ActiveNativeMenuContext, build_menus_with_context};
    use gmark_document_core::{DocumentCapabilities, FormatId};
    use std::collections::BTreeMap;

    let is_disabled_noop = |menu: &gpui::Menu, label: &str| {
        matches!(
            action_named(menu, label),
            MenuItem::Action { action, disabled: true, .. } if action.as_any().is::<gpui::NoAction>()
        )
    };
    let is_enabled = |menu: &gpui::Menu, label: &str| {
        matches!(
            action_named(menu, label),
            MenuItem::Action {
                disabled: false,
                ..
            }
        )
    };

    let theme_manager = ThemeManager::default();
    let i18n_manager = I18nManager::default();

    // 1. Zero-window Dock-resident state: global creation/open/prefs/quit stay enabled;
    //    window & document actions are cleanly disabled with NoAction.
    let zero_menus = build_menus_with_context(
        &theme_manager,
        &i18n_manager,
        &[],
        &ActiveNativeMenuContext::no_window(),
        &BTreeMap::new(),
    );
    assert_eq!(
        zero_menus
            .iter()
            .map(|m| m.name.as_ref())
            .collect::<Vec<_>>(),
        vec!["Gmark", "File", "Edit", "View", "Window", "Help"]
    );
    assert!(is_enabled(&zero_menus[FILE_IDX], "New Tab"));
    assert!(is_enabled(&zero_menus[FILE_IDX], "New Window"));
    assert!(is_enabled(&zero_menus[FILE_IDX], "Open File"));
    assert!(is_enabled(&zero_menus[FILE_IDX], "Open Folder"));
    assert!(is_disabled_noop(&zero_menus[FILE_IDX], "Quick Open"));
    assert!(is_disabled_noop(&zero_menus[FILE_IDX], "Save"));
    assert!(is_disabled_noop(&zero_menus[FILE_IDX], "Save As"));
    assert!(is_disabled_noop(&zero_menus[FILE_IDX], "Reopen Closed Tab"));
    assert!(is_disabled_noop(&zero_menus[FILE_IDX], "Close Tab"));
    assert!(is_disabled_noop(&zero_menus[FILE_IDX], "Close Window"));
    assert!(is_disabled_noop(&zero_menus[EDIT_IDX], "Format Document"));
    assert!(submenu_named(&zero_menus[EDIT_IDX], "Folding").disabled);
    assert!(is_disabled_noop(&zero_menus[VIEW_IDX], "Command Palette"));
    assert!(is_disabled_noop(&zero_menus[VIEW_IDX], "Toggle Workspace"));
    assert!(is_disabled_noop(&zero_menus[WINDOW_IDX], "Minimize"));
    assert!(is_disabled_noop(&zero_menus[WINDOW_IDX], "Zoom"));

    // 2. Single-pane PDF window without closed tabs: non-applicable commands disabled.
    let pdf_ctx = ActiveNativeMenuContext {
        format_id: Some(FormatId::PDF),
        capabilities: DocumentCapabilities::read_only_pdf(),
        has_window: true,
        has_focused_item: true,
        has_closed_tabs: false,
        pane_count: 1,
        workspace_sidebar_open: false,
        document_sidebar_open: true,
        custom_menu: None,
    };
    let pdf_menus = build_menus_with_context(
        &theme_manager,
        &i18n_manager,
        &[],
        &pdf_ctx,
        &BTreeMap::new(),
    );
    assert!(is_disabled_noop(&pdf_menus[FILE_IDX], "Save"));
    assert!(is_disabled_noop(&pdf_menus[FILE_IDX], "Reopen Closed Tab"));
    assert!(is_enabled(&pdf_menus[FILE_IDX], "Close Tab"));
    assert!(is_disabled_noop(&pdf_menus[EDIT_IDX], "Format Document"));
    assert!(submenu_named(&pdf_menus[EDIT_IDX], "Folding").disabled);
    assert!(is_disabled_noop(&pdf_menus[VIEW_IDX], "Toggle View Mode"));
    assert!(is_disabled_noop(&pdf_menus[VIEW_IDX], "Close Pane"));
    assert!(is_disabled_noop(&pdf_menus[VIEW_IDX], "Balance Panes"));
    assert!(is_enabled(&pdf_menus[VIEW_IDX], "Toggle Workspace"));
    assert!(is_enabled(
        &pdf_menus[VIEW_IDX],
        "Toggle Document Navigator"
    ));
}

#[path = "app/menu/launch_inputs.rs"]
mod launch_inputs;
