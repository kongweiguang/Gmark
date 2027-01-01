// @author kongweiguang

//! Integration tests for CommandPaletteView plugin contributions, disabled-plugin re-validation,
//! OpenPreferences entry, code-reading capability gates, snippet dispatch, and menu bar policy.

use crate::common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_plugin_sdk::{CommandContribution, CommandId, PluginContributionRegistry, PluginId};
use gmark_ui::i18n::I18nStrings;
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentMenuContribution, DocumentMenuEntry,
    PaneSplitDirection, Workbench,
    chrome::{
        CommandCapabilityRequirement, CommandPaletteExecution, CommandPaletteView, MenuBarItem,
        MenuBarRuntimeState, PaletteAction, PaletteCommandDescriptor, ShellChromeAction,
        build_format_top_level_menu_with_policy, default_command_palette_catalog_localized,
        default_top_level_menus_with_state_and_policy, resolve_palette_commands,
    },
};
use gpui::{AppContext, TestAppContext};

use common::{MockDocData, MockPaneItem, init_test_app};

fn sample_contribution_registry() -> Arc<PluginContributionRegistry> {
    let mut registry = PluginContributionRegistry::new();
    registry
        .register_command(CommandContribution {
            id: CommandId::from("typst.custom_compile"),
            plugin_id: Some(PluginId::from("gmark.typst")),
            title: "Custom Typst Compile".into(),
            category: Some("Typst".into()),
            shortcut: None,
            command: DocumentCommand::Custom("typst.custom_compile".to_owned()),
            format_ids: vec![FormatId::TYPST],
            capability: gmark_plugin_sdk::contributions::CommandCapability::Always,
        })
        .expect("register typst command");
    registry
        .register_command(CommandContribution {
            id: CommandId::from("global.plugin_status"),
            plugin_id: Some(PluginId::from("gmark.media")),
            title: "Media Inspector Status".into(),
            category: Some("Media".into()),
            shortcut: None,
            command: DocumentCommand::Custom("media.status".to_owned()),
            format_ids: Vec::new(),
            capability: gmark_plugin_sdk::contributions::CommandCapability::Always,
        })
        .expect("register global media command");
    Arc::new(registry)
}

#[gpui::test]
fn plugin_contributions_filter_by_format_and_disabled_plugins(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let registry = sample_contribution_registry();

    let typst_doc = MockDocData::new("paper.typ", "= Hello", None, false);
    let md_doc = MockDocData::new("notes.md", "# Notes", None, false);

    let (pane_typst, pane_md, palette) = visual_cx.update(|window, cx| {
        let typst_item = MockPaneItem::create(
            FormatId::TYPST,
            DocumentCapabilities::typst_document(),
            typst_doc,
            "split",
            None,
            cx,
        );
        let md_item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            md_doc,
            "live",
            None,
            cx,
        );
        let (pane_typst, pane_md) = workbench.update(cx, |wb, cx| {
            let pane_typst = wb.focused_pane_id();
            wb.open_item_in_pane(pane_typst, typst_item.into_any(), true, cx)
                .expect("open typst");
            let (pane_md, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
            wb.open_item_in_pane(pane_md, md_item.into_any(), true, cx)
                .expect("open md");
            (pane_typst, pane_md)
        });
        let palette = cx.new(|cx| {
            let mut view = CommandPaletteView::new(workbench.downgrade(), window, cx);
            view.set_contribution_registry(Arc::clone(&registry), cx);
            view
        });
        (pane_typst, pane_md, palette)
    });

    // Focused Typst pane sees both typst.custom_compile, typst.recompile, and global.plugin_status.
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_typst, window, cx).expect("focus typst");
        });
        assert!(palette.update(cx, |v, cx| v.open(window, cx)));
        palette.read_with(cx, |v, _| {
            assert_eq!(v.is_command_enabled("typst.custom_compile"), Some(true));
            assert_eq!(v.is_command_enabled("typst.recompile"), Some(true));
            assert_eq!(v.is_command_enabled("typst.jump_to_preview"), Some(true));
            assert_eq!(v.is_command_enabled("global.plugin_status"), Some(true));
        });

        // Disabling gmark.typst removes both contributed and built-in typst commands immediately.
        let mut disabled = BTreeSet::new();
        disabled.insert("gmark.typst".to_owned());
        palette.update(cx, |v, cx| v.set_disabled_plugins(disabled, cx));
        palette.read_with(cx, |v, _| {
            assert_eq!(v.is_command_enabled("typst.custom_compile"), None);
            assert_eq!(v.is_command_enabled("typst.recompile"), None);
            assert_eq!(v.is_command_enabled("typst.jump_to_preview"), None);
            assert_eq!(v.is_command_enabled("global.plugin_status"), Some(true));
        });

        // Re-enable typst, switch to Markdown: typst-scoped commands must not appear in Markdown.
        palette.update(cx, |v, cx| v.set_disabled_plugins(BTreeSet::new(), cx));
        assert!(palette.update(cx, |v, cx| v.close(window, cx)));
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_md, window, cx).expect("focus md");
        });
        assert!(palette.update(cx, |v, cx| v.open(window, cx)));
        palette.read_with(cx, |v, _| {
            assert_eq!(v.is_command_enabled("typst.custom_compile"), None);
            assert_eq!(v.is_command_enabled("typst.recompile"), None);
            assert_eq!(v.is_command_enabled("typst.jump_to_preview"), None);
            assert_eq!(v.is_command_enabled("global.plugin_status"), Some(true));
        });
    });
}

#[gpui::test]
fn execute_revalidates_disabled_plugins_after_palette_opens(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let registry = sample_contribution_registry();
    let disabled_state = Arc::new(Mutex::new(BTreeSet::<String>::new()));
    let provider_state = Arc::clone(&disabled_state);

    let typst_doc = MockDocData::new("thesis.typ", "= Thesis", None, false);
    let (typst_item, palette) = visual_cx.update(|window, cx| {
        let typst_item = MockPaneItem::create(
            FormatId::TYPST,
            DocumentCapabilities::typst_document(),
            typst_doc,
            "split",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, typst_item.clone().into_any(), true, cx)
                .expect("open typst");
        });
        let palette = cx.new(|cx| {
            let mut view = CommandPaletteView::new(workbench.downgrade(), window, cx);
            view.set_contribution_registry(Arc::clone(&registry), cx);
            view.set_disabled_plugins_provider(Arc::new(move |_cx| {
                provider_state
                    .lock()
                    .map(|guard| guard.clone())
                    .unwrap_or_default()
            }));
            view
        });
        (typst_item, palette)
    });

    visual_cx.update(|window, cx| {
        // Open while gmark.typst is enabled so typst.custom_compile is cached as enabled.
        assert!(palette.update(cx, |v, cx| v.open(window, cx)));
        assert_eq!(
            palette.read(cx).is_command_enabled("typst.custom_compile"),
            Some(true)
        );

        // Disable gmark.typst AFTER opening the palette without calling refresh.
        disabled_state
            .lock()
            .expect("lock disabled")
            .insert("gmark.typst".to_owned());

        let result = palette.update(cx, |v, cx| {
            v.execute_by_id("typst.custom_compile", window, cx)
        });
        assert_eq!(
            result,
            CommandPaletteExecution::Disabled("typst.custom_compile".into())
        );
        assert!(
            palette.read(cx).is_open(),
            "blocked execution must keep palette open"
        );
        assert_eq!(
            palette.read(cx).is_command_enabled("typst.custom_compile"),
            None,
            "blocked execution must refresh stale command list"
        );
    });

    assert!(
        typst_item
            .state
            .lock()
            .expect("typst state")
            .received_commands
            .is_empty(),
        "disabled plugin command must never dispatch to the pane"
    );
}

#[test]
fn open_preferences_exists_in_default_catalog_en_and_zh() {
    for strings in [I18nStrings::en_us(), I18nStrings::zh_cn()] {
        let catalog = default_command_palette_catalog_localized(&strings);
        let entry = catalog
            .iter()
            .find(|cmd| cmd.action == PaletteAction::Shell(ShellChromeAction::OpenPreferences))
            .expect("OpenPreferences must exist in default command palette catalog");
        assert_eq!(entry.id.as_ref(), "shell.open_preferences");
        assert_eq!(entry.requirement, CommandCapabilityRequirement::Always);
        assert!(
            entry.shortcut.is_some(),
            "OpenPreferences command should expose its shortcut hint"
        );
    }
}

#[test]
fn code_reading_commands_are_disabled_on_image_pdf_settings_and_empty() {
    let catalog = default_command_palette_catalog_localized(&I18nStrings::en_us());
    let gated_ids = [
        "doc.toggle_read_only",
        "doc.toggle_soft_wrap",
        "doc.change_language",
        "doc.navigate_back",
        "doc.navigate_forward",
    ];

    for (label, caps) in [
        ("empty/settings", DocumentCapabilities::default()),
        ("image", DocumentCapabilities::read_only_media()),
        ("pdf", DocumentCapabilities::read_only_pdf()),
    ] {
        let resolved = resolve_palette_commands(&catalog, caps);
        for id in gated_ids {
            let enabled = resolved
                .iter()
                .find(|entry| entry.descriptor.id.as_ref() == id)
                .map(|entry| entry.enabled);
            assert_eq!(
                enabled,
                Some(false),
                "command '{id}' must be disabled on {label}"
            );
        }
    }

    for (label, caps) in [
        ("source", DocumentCapabilities::source_text()),
        ("markdown", DocumentCapabilities::markdown()),
        ("typst", DocumentCapabilities::typst_document()),
        ("structured", DocumentCapabilities::structured()),
    ] {
        let resolved = resolve_palette_commands(&catalog, caps);
        for id in gated_ids {
            let enabled = resolved
                .iter()
                .find(|entry| entry.descriptor.id.as_ref() == id)
                .map(|entry| entry.enabled);
            assert_eq!(
                enabled,
                Some(true),
                "command '{id}' must be enabled on {label}"
            );
        }
    }
}

#[test]
fn menu_bar_format_suppresses_hardcoded_and_stale_menus_when_plugin_disabled() {
    let en = I18nStrings::en_us();
    let state = MenuBarRuntimeState::default();
    let stale_custom = DocumentMenuContribution {
        id: "menu.custom.typst".into(),
        label: "Typst".into(),
        items: vec![DocumentMenuEntry::Action {
            id: "stale.action".into(),
            label: "Stale".into(),
            shortcut: None,
            checked: false,
            command: DocumentCommand::Custom("typst.recompile".to_owned()),
            disabled: false,
        }],
    };

    for (plugin_id, format) in [
        ("gmark.typst", FormatId::TYPST),
        ("gmark.media", FormatId::SVG),
        ("gmark.media", FormatId::IMAGE),
        ("gmark.pdf", FormatId::PDF),
        ("gmark.structured", FormatId::JSON_LINES),
        ("gmark.structured", FormatId::from_owned("jsonl".to_owned())),
    ] {
        let mut disabled = BTreeSet::new();
        disabled.insert(plugin_id.to_owned());

        // Neither custom=None fallback nor stale custom=Some may produce a format menu.
        assert!(
            build_format_top_level_menu_with_policy(
                Some(format.clone()),
                None,
                &en,
                &BTreeMap::new(),
                &disabled,
            )
            .is_none(),
            "disabled '{plugin_id}' must suppress fallback format menu for '{}'",
            format.as_str()
        );
        assert!(
            build_format_top_level_menu_with_policy(
                Some(format.clone()),
                Some(&stale_custom),
                &en,
                &BTreeMap::new(),
                &disabled,
            )
            .is_none(),
            "disabled '{plugin_id}' must suppress stale custom format menu for '{}'",
            format.as_str()
        );

        let menus = default_top_level_menus_with_state_and_policy(
            &en,
            &[],
            Some(format.clone()),
            None,
            &state,
            &disabled,
        );
        assert_eq!(
            menus.len(),
            4,
            "disabled '{plugin_id}' must leave only File/Edit/View/Help for '{}'",
            format.as_str()
        );
    }

    // When gmark.typst is enabled, Typst fallback menu exposes recompile/jump_to_preview/next_error
    // gated by format check rather than ExportMarkdown proxy.
    let typst_menu = build_format_top_level_menu_with_policy(
        Some(FormatId::TYPST),
        None,
        &en,
        &BTreeMap::new(),
        &BTreeSet::new(),
    )
    .expect("typst menu enabled");
    for id in [
        "menu.format.typst.recompile",
        "menu.format.typst.jump_to_preview",
        "menu.format.typst.next_error",
    ] {
        let req = typst_menu
            .items
            .iter()
            .find_map(|item| match item {
                MenuBarItem::Action {
                    id: item_id,
                    requirement,
                    ..
                } if item_id.as_ref() == id => Some(*requirement),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing item '{id}'"));
        assert_ne!(
            req,
            CommandCapabilityRequirement::ExportMarkdown,
            "'{id}' must not use ExportMarkdown proxy gate"
        );
        assert!(req.is_satisfied_by(DocumentCapabilities::typst_document()));
    }
}

#[gpui::test]
fn snippet_commands_appear_and_dispatch_cleanly(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let src_doc = MockDocData::new("main.rs", "fn main() {}", None, false);
    let (src_item, palette) = visual_cx.update(|window, cx| {
        let src_item = MockPaneItem::create(
            FormatId::PLAIN_TEXT,
            DocumentCapabilities::source_text(),
            src_doc,
            "source",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, src_item.clone().into_any(), true, cx)
                .expect("open source");
        });
        let snippet_cmd = PaletteCommandDescriptor {
            id: "snippet.user.header".into(),
            label: "Insert File Header".into(),
            description: "User snippet".into(),
            keywords: "snippet header license".into(),
            shortcut: None,
            icon: "icon/ui/code.svg",
            requirement: CommandCapabilityRequirement::Editable,
            action: PaletteAction::Document(DocumentCommand::Custom(
                "source:insert_snippet:user.header".to_owned(),
            )),
            danger: false,
            plugin_id: None,
            format_ids: vec![FormatId::PLAIN_TEXT],
        };
        let palette = cx.new(|cx| {
            let mut view = CommandPaletteView::new(workbench.downgrade(), window, cx);
            view.set_snippet_commands(vec![snippet_cmd], cx);
            view
        });
        (src_item, palette)
    });

    visual_cx.update(|window, cx| {
        assert!(palette.update(cx, |v, cx| v.open(window, cx)));
        assert_eq!(
            palette.read(cx).is_command_enabled("snippet.user.header"),
            Some(true)
        );
        let exec = palette.update(cx, |v, cx| {
            v.set_query("Insert File Header", cx);
            v.execute_selected(window, cx)
        });
        assert_eq!(
            exec,
            CommandPaletteExecution::DispatchedDocument(CommandDispatchResult::Handled)
        );
    });

    assert_eq!(
        src_item
            .state
            .lock()
            .expect("src state")
            .received_commands
            .as_slice(),
        &[DocumentCommand::Custom(
            "source:insert_snippet:user.header".to_owned()
        )]
    );
}

#[test]
fn contribution_to_descriptor_preserves_command_capability() {
    use gmark_plugin_sdk::contributions::CommandCapability;
    use gmark_workbench::chrome::contribution_to_descriptor;

    let edit_desc = contribution_to_descriptor(&CommandContribution {
        id: CommandId::from("markdown:insert_resource"),
        plugin_id: Some(PluginId::from("gmark.markdown")),
        title: "Insert Resource".into(),
        category: Some("Markdown".into()),
        shortcut: None,
        command: DocumentCommand::InsertResource,
        format_ids: vec![FormatId::MARKDOWN],
        capability: CommandCapability::Editable,
    });
    assert_eq!(
        edit_desc.requirement,
        CommandCapabilityRequirement::Editable
    );
    assert!(
        !edit_desc
            .requirement
            .is_satisfied_by(DocumentCapabilities::read_only_media())
    );
    assert!(
        edit_desc
            .requirement
            .is_satisfied_by(DocumentCapabilities::markdown())
    );

    let select_desc = contribution_to_descriptor(&CommandContribution {
        id: CommandId::from("pdf.copy_selection"),
        plugin_id: Some(PluginId::from("gmark.pdf")),
        title: "Copy Selection".into(),
        category: Some("PDF".into()),
        shortcut: None,
        command: DocumentCommand::Custom("pdf.copy_selection".to_owned()),
        format_ids: vec![FormatId::PDF],
        capability: CommandCapability::SelectableText,
    });
    assert_eq!(
        select_desc.requirement,
        CommandCapabilityRequirement::SelectableText
    );
    assert!(
        !select_desc
            .requirement
            .is_satisfied_by(DocumentCapabilities::read_only_media())
    );
    assert!(
        select_desc
            .requirement
            .is_satisfied_by(DocumentCapabilities::read_only_pdf())
    );
}

#[gpui::test]
fn menu_bar_closes_open_format_dropdown_when_plugin_is_disabled_live(cx: &mut TestAppContext) {
    use gmark_workbench::chrome::MenuBarView;
    use gpui::{Context, Entity, IntoElement, ParentElement, Render, Window, div};

    struct MenuBarHost(Entity<MenuBarView>);
    impl Render for MenuBarHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().child(self.0.clone())
        }
    }

    init_test_app(cx);
    let disabled_state = Arc::new(Mutex::new(BTreeSet::<String>::new()));
    let provider_state = Arc::clone(&disabled_state);
    let typst_doc = MockDocData::new("paper.typ", "= Paper", None, false);

    let (workbench, wb_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    wb_cx.update(|_window, cx| {
        let typst_item = MockPaneItem::create(
            FormatId::TYPST,
            DocumentCapabilities::typst_document(),
            typst_doc,
            "split",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(typst_item.into_any(), cx)
                .expect("open typst");
        });
    });

    let wb_weak = workbench.downgrade();
    let (host, bar_cx) = cx.add_window_view(move |_window, cx| {
        let menu_bar = cx.new(|cx| {
            let mut view = MenuBarView::new(wb_weak, cx);
            view.set_disabled_plugins_provider(Arc::new(move |_cx| {
                provider_state.lock().map(|g| g.clone()).unwrap_or_default()
            }));
            view
        });
        MenuBarHost(menu_bar)
    });
    let menu_bar = bar_cx.read(|cx| host.read(cx).0.clone());

    // Draw once while gmark.typst is enabled so Typst format menu is populated at index 3.
    bar_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        menu_bar.update(cx, |bar, cx| {
            assert_eq!(bar.menus().len(), 5);
            bar.toggle_menu(3, cx);
            assert_eq!(bar.open_menu_index(), Some(3));
            assert_eq!(
                bar.open_menu_id().map(|id| id.as_ref()),
                Some("menu.format.typst")
            );
        });
        window.draw(cx).clear(cx);
    });

    // Disable gmark.typst live -> top-level menus shrink from 5 to 4; index 3 would become Help.
    // MenuBarView must detect the menu id mismatch and close the dropdown instead of morphing.
    disabled_state
        .lock()
        .expect("lock disabled")
        .insert("gmark.typst".to_owned());
    bar_cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
        menu_bar.read_with(cx, |bar, _| {
            assert_eq!(bar.menus().len(), 4);
            assert_eq!(bar.open_menu_index(), None);
            assert_eq!(bar.open_menu_id(), None);
        });
    });
}
