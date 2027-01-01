// @author kongweiguang

//! Shell wiring regression tests for Typst and the full export actions:
//! 1. The command palette applies fine-grained gating per `DocumentCapabilities::can_export_*` and fills in Image/Typst/SVG/Selection;
//! 2. The format-menu fallback precisely gates export targets under Markdown and Typst, filling in Typst's three modes/export menus;
//! 3. Workspace `.typ` file icons, automatic outline/info switching in the right document sidebar, and the status bar's Typst Live-disabled hint;
//! 4. `Workbench` routes all export commands (including `ExportTypst`/`ExportSvg`) correctly to the host callback.

use crate::common;

use std::path::Path;
use std::sync::{Arc, Mutex};

use gmark_document_core::{
    DocumentCapabilities, DocumentMode, DocumentModeCapabilities, DocumentModeOption,
    ExportTargetSet, FormatId,
};
use gmark_i18n::{BUILTIN_LANGUAGE_EN_US_ID, BUILTIN_LANGUAGE_ZH_CN_ID, I18nCatalog};
use gmark_plugin_sdk::{OutlineContribution, OutlineEntryContribution, StatusBarContribution};
use gmark_ui::i18n::I18nStrings;
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, Workbench,
    chrome::{
        ChromeSnapshot, CommandCapabilityRequirement, MenuBarItem, PaletteAction,
        build_format_top_level_menu, build_view_mode_picker_overlay_localized,
        default_command_palette_catalog_localized, resolve_palette_commands,
        resolve_palette_commands_for_format,
    },
    workspace::{document_sidebar_header, render::workspace_file_icon_for_path},
};
use gpui::TestAppContext;

use common::{MockDocData, MockPaneItem, init_test_app};

fn find_palette_enabled_for_format(
    capabilities: DocumentCapabilities,
    format_id: Option<&FormatId>,
    id: &str,
    strings: &I18nStrings,
) -> Option<bool> {
    let catalog = default_command_palette_catalog_localized(strings);
    let resolved = resolve_palette_commands_for_format(
        &catalog,
        capabilities,
        format_id,
        &std::collections::BTreeSet::new(),
    );
    resolved
        .into_iter()
        .find(|entry| entry.descriptor.id.as_ref() == id)
        .map(|entry| entry.enabled)
}

fn find_palette_enabled(
    capabilities: DocumentCapabilities,
    id: &str,
    strings: &I18nStrings,
) -> Option<bool> {
    let catalog = default_command_palette_catalog_localized(strings);
    let resolved = resolve_palette_commands(&catalog, capabilities);
    resolved
        .into_iter()
        .find(|entry| entry.descriptor.id.as_ref() == id)
        .map(|entry| entry.enabled)
}

fn find_menu_item<'a>(items: &'a [MenuBarItem], target_id: &str) -> Option<&'a MenuBarItem> {
    for item in items {
        match item {
            MenuBarItem::Action { id, .. } if id.as_ref() == target_id => return Some(item),
            MenuBarItem::Submenu { id, items, .. } => {
                if id.as_ref() == target_id {
                    return Some(item);
                }
                if let Some(found) = find_menu_item(items, target_id) {
                    return Some(found);
                }
            }
            _ => {}
        }
    }
    None
}

fn menu_item_enabled(items: &[MenuBarItem], target_id: &str, caps: DocumentCapabilities) -> bool {
    match find_menu_item(items, target_id)
        .unwrap_or_else(|| panic!("missing menu item '{target_id}'"))
    {
        MenuBarItem::Action { requirement, .. } => requirement.is_satisfied_by(caps),
        _ => panic!("expected action item for '{target_id}'"),
    }
}

#[test]
fn command_palette_gates_export_targets_per_format_capabilities() {
    let en = I18nStrings::en_us();
    let zh = I18nStrings::zh_cn();

    // Markdown: HTML, PDF, PNG, Typst, Selection enabled; SVG, ExportMarkdown, typst.recompile disabled.
    let md = DocumentCapabilities::markdown();
    assert_eq!(find_palette_enabled(md, "doc.export_html", &en), Some(true));
    assert_eq!(find_palette_enabled(md, "doc.export_pdf", &en), Some(true));
    assert_eq!(
        find_palette_enabled(md, "doc.export_image", &en),
        Some(true)
    );
    assert_eq!(
        find_palette_enabled(md, "doc.export_typst", &en),
        Some(true)
    );
    assert_eq!(find_palette_enabled(md, "doc.export_svg", &en), Some(false));
    assert_eq!(
        find_palette_enabled(md, "doc.export_markdown", &en),
        Some(false)
    );
    assert_eq!(
        find_palette_enabled_for_format(md, Some(&FormatId::MARKDOWN), "doc.export_markdown", &en),
        None
    );
    assert_eq!(
        find_palette_enabled_for_format(md, Some(&FormatId::MARKDOWN), "typst.recompile", &en),
        None
    );
    assert_eq!(
        find_palette_enabled_for_format(
            md,
            Some(&FormatId::MARKDOWN),
            "typst.jump_to_preview",
            &en
        ),
        None
    );
    assert_eq!(
        find_palette_enabled(md, "doc.export_selection", &en),
        Some(true)
    );

    // Typst: PDF, PNG, SVG, ExportMarkdown, typst.recompile, Selection enabled; HTML and ExportTypst NEVER enabled.
    let typst = DocumentCapabilities::typst_document();
    assert_eq!(
        find_palette_enabled(typst, "doc.export_html", &zh),
        Some(false)
    );
    assert_eq!(
        find_palette_enabled(typst, "doc.export_pdf", &zh),
        Some(true)
    );
    assert_eq!(
        find_palette_enabled(typst, "doc.export_image", &zh),
        Some(true)
    );
    assert_eq!(
        find_palette_enabled(typst, "doc.export_typst", &zh),
        Some(false)
    );
    assert_eq!(
        find_palette_enabled(typst, "doc.export_svg", &zh),
        Some(true)
    );
    assert_eq!(
        find_palette_enabled(typst, "doc.export_markdown", &zh),
        Some(true)
    );
    assert_eq!(
        find_palette_enabled_for_format(typst, Some(&FormatId::TYPST), "typst.recompile", &zh),
        Some(true)
    );
    assert_eq!(
        find_palette_enabled_for_format(
            typst,
            Some(&FormatId::TYPST),
            "typst.jump_to_preview",
            &zh
        ),
        Some(true)
    );
    // Paged `.typ` safe-source fallback disables view modes -> preview commands must be disabled.
    let paged_typst = DocumentCapabilities {
        supports_view_modes: false,
        ..typst
    };
    assert_eq!(
        find_palette_enabled_for_format(
            paged_typst,
            Some(&FormatId::TYPST),
            "typst.recompile",
            &zh
        ),
        Some(false)
    );
    assert_eq!(
        find_palette_enabled_for_format(
            paged_typst,
            Some(&FormatId::TYPST),
            "typst.jump_to_preview",
            &zh
        ),
        Some(false)
    );
    assert_eq!(
        find_palette_enabled(typst, "doc.export_selection", &zh),
        Some(true)
    );

    // Structured: only selection export enabled.
    let structured = DocumentCapabilities::structured();
    assert_eq!(
        find_palette_enabled(structured, "doc.export_html", &en),
        Some(false)
    );
    assert_eq!(
        find_palette_enabled(structured, "doc.export_pdf", &en),
        Some(false)
    );
    assert_eq!(
        find_palette_enabled(structured, "doc.export_image", &en),
        Some(false)
    );
    assert_eq!(
        find_palette_enabled(structured, "doc.export_typst", &en),
        Some(false)
    );
    assert_eq!(
        find_palette_enabled(structured, "doc.export_svg", &en),
        Some(false)
    );
    assert_eq!(
        find_palette_enabled(structured, "doc.export_markdown", &en),
        Some(false)
    );
    assert_eq!(
        find_palette_enabled_for_format(structured, Some(&FormatId::JSON), "typst.recompile", &en),
        None
    );
    assert_eq!(
        find_palette_enabled_for_format(
            structured,
            Some(&FormatId::JSON),
            "typst.jump_to_preview",
            &en
        ),
        None
    );
    assert_eq!(
        find_palette_enabled(structured, "doc.export_selection", &en),
        Some(true)
    );

    // Read-only media: all export entries disabled; typst-scoped commands hidden.
    let media = DocumentCapabilities::read_only_media();
    for id in [
        "doc.export_html",
        "doc.export_pdf",
        "doc.export_image",
        "doc.export_typst",
        "doc.export_svg",
        "doc.export_markdown",
        "doc.export_selection",
    ] {
        assert_eq!(find_palette_enabled(media, id, &en), Some(false), "{id}");
    }
    for id in ["typst.recompile", "typst.jump_to_preview"] {
        assert_eq!(
            find_palette_enabled_for_format(media, Some(&FormatId::IMAGE), id, &en),
            None,
            "{id}"
        );
    }

    // Master `exportable = false` must disable every per-target requirement even if bits are set.
    let paged_override = DocumentCapabilities {
        exportable: false,
        export_targets: ExportTargetSet {
            html: true,
            pdf: true,
            image: true,
            typst: true,
            svg: true,
            markdown: true,
        },
        ..DocumentCapabilities::markdown()
    };
    for req in [
        CommandCapabilityRequirement::ExportHtml,
        CommandCapabilityRequirement::ExportPdf,
        CommandCapabilityRequirement::ExportImage,
        CommandCapabilityRequirement::ExportTypst,
        CommandCapabilityRequirement::ExportSvg,
        CommandCapabilityRequirement::ExportMarkdown,
    ] {
        assert!(!req.is_satisfied_by(paged_override), "{req:?}");
    }

    // Verify localized labels/descriptions and real icon path on both en-US and zh-CN catalogs.
    for (strings, expected_md_label, expected_recompile_label) in [
        (&en, "Export Markdown (.md)", "Recompile Typst"),
        (&zh, "导出 Markdown (.md)", "重新编译 Typst"),
    ] {
        let catalog = default_command_palette_catalog_localized(strings);
        for (id, expected_cmd) in [
            ("doc.export_html", DocumentCommand::ExportHtml),
            ("doc.export_pdf", DocumentCommand::ExportPdf),
            ("doc.export_image", DocumentCommand::ExportImage),
            ("doc.export_typst", DocumentCommand::ExportTypst),
            ("doc.export_svg", DocumentCommand::ExportSvg),
            ("doc.export_markdown", DocumentCommand::ExportMarkdown),
            ("doc.export_selection", DocumentCommand::ExportSelection),
        ] {
            let entry = catalog
                .iter()
                .find(|cmd| cmd.id.as_ref() == id)
                .unwrap_or_else(|| panic!("missing command '{id}'"));
            assert!(!entry.label.trim().is_empty(), "{id} label empty");
            assert!(!entry.description.trim().is_empty(), "{id} desc empty");
            assert_eq!(entry.icon, "icon/ui/file-output.svg");
            assert_eq!(entry.action, PaletteAction::Document(expected_cmd));
            if id == "doc.export_markdown" {
                assert_eq!(entry.label.as_ref(), expected_md_label);
            }
        }
        let recompile = catalog
            .iter()
            .find(|cmd| cmd.id.as_ref() == "typst.recompile")
            .expect("missing typst.recompile");
        assert_eq!(recompile.label.as_ref(), expected_recompile_label);
        assert!(!recompile.description.trim().is_empty());
        assert_eq!(recompile.icon, "icon/ui/refresh.svg");
        assert_eq!(
            recompile.action,
            PaletteAction::Document(DocumentCommand::Custom("typst.recompile".to_owned()))
        );
        let expected_jump_shortcut = gmark_ui::actions::typst_jump_to_preview_shortcut_display();
        let jump_to_preview = catalog
            .iter()
            .find(|cmd| cmd.id.as_ref() == "typst.jump_to_preview")
            .expect("missing typst.jump_to_preview");
        assert_eq!(
            jump_to_preview.shortcut.as_deref(),
            Some(expected_jump_shortcut.as_str())
        );
    }
}

#[test]
fn format_menus_gate_markdown_and_expose_typst_fallback_menu() {
    let en = I18nStrings::en_us();
    let zh = I18nStrings::zh_cn();
    let md_caps = DocumentCapabilities::markdown();
    let typst_caps = DocumentCapabilities::typst_document();

    // Markdown fallback menu includes Typst (.typ) export and gates each target via `can_export_*`.
    let md_menu =
        build_format_top_level_menu(Some(FormatId::MARKDOWN), None, &zh).expect("markdown menu");
    assert!(menu_item_enabled(
        &md_menu.items,
        "menu.format.export.html",
        md_caps
    ));
    assert!(menu_item_enabled(
        &md_menu.items,
        "menu.format.export.pdf",
        md_caps
    ));
    assert!(menu_item_enabled(
        &md_menu.items,
        "menu.format.export.image",
        md_caps
    ));
    assert!(menu_item_enabled(
        &md_menu.items,
        "menu.format.export.typst",
        md_caps
    ));
    assert!(menu_item_enabled(
        &md_menu.items,
        "menu.format.export_selection",
        md_caps
    ));
    assert!(!menu_item_enabled(
        &md_menu.items,
        "menu.format.export.html",
        typst_caps
    ));
    assert!(!menu_item_enabled(
        &md_menu.items,
        "menu.format.export.typst",
        typst_caps
    ));

    // Typst fallback menu provides Split/Source/Preview + PDF/PNG/SVG + Export Selection.
    for (strings, expected_modes) in [
        (&zh, ["分屏", "源码", "预览"]),
        (&en, ["Split", "Source", "Preview"]),
    ] {
        let typst_menu =
            build_format_top_level_menu(Some(FormatId::TYPST), None, strings).expect("typst menu");
        assert_eq!(typst_menu.id.as_ref(), "menu.format.typst");
        assert_eq!(typst_menu.label.as_ref(), "Typst");

        for ((item_id, mode_str), expected_label) in [
            ("menu.format.typst.mode_split", "split"),
            ("menu.format.typst.mode_source", "source"),
            ("menu.format.typst.mode_preview", "preview"),
        ]
        .into_iter()
        .zip(expected_modes)
        {
            match find_menu_item(&typst_menu.items, item_id).expect("mode item") {
                MenuBarItem::Action {
                    label,
                    requirement,
                    action,
                    ..
                } => {
                    assert_eq!(label.as_ref(), expected_label);
                    assert_eq!(
                        *requirement,
                        CommandCapabilityRequirement::SupportsViewModes
                    );
                    assert_eq!(
                        *action,
                        PaletteAction::Document(DocumentCommand::SetViewMode(mode_str.to_owned()))
                    );
                }
                _ => panic!("expected action"),
            }
        }

        assert!(menu_item_enabled(
            &typst_menu.items,
            "menu.format.typst.recompile",
            typst_caps
        ));
        assert!(menu_item_enabled(
            &typst_menu.items,
            "menu.format.typst.jump_to_preview",
            typst_caps
        ));
        let paged_typst_caps = DocumentCapabilities {
            supports_view_modes: false,
            ..typst_caps
        };
        assert!(!menu_item_enabled(
            &typst_menu.items,
            "menu.format.typst.recompile",
            paged_typst_caps
        ));
        assert!(!menu_item_enabled(
            &typst_menu.items,
            "menu.format.typst.jump_to_preview",
            paged_typst_caps
        ));
        let expected_jump_shortcut = gmark_ui::actions::typst_jump_to_preview_shortcut_display();
        match find_menu_item(&typst_menu.items, "menu.format.typst.jump_to_preview")
            .expect("jump_to_preview item")
        {
            MenuBarItem::Action { shortcut, .. } => {
                assert_eq!(shortcut.as_deref(), Some(expected_jump_shortcut.as_str()));
            }
            _ => panic!("expected action item for menu.format.typst.jump_to_preview"),
        }
        assert!(menu_item_enabled(
            &typst_menu.items,
            "menu.format.typst.next_error",
            typst_caps
        ));
        assert!(find_menu_item(&typst_menu.items, "menu.format.typst.insert").is_some());
        for insert_id in [
            "menu.format.typst.insert.heading",
            "menu.format.typst.insert.bold",
            "menu.format.typst.insert.italic",
            "menu.format.typst.insert.inline_math",
            "menu.format.typst.insert.display_math",
            "menu.format.typst.insert.code_block",
            "menu.format.typst.insert.table",
            "menu.format.typst.insert.image",
            "menu.format.typst.insert.outline",
            "menu.format.typst.insert.pagebreak",
        ] {
            assert!(
                menu_item_enabled(&typst_menu.items, insert_id, typst_caps),
                "expected insert item {insert_id}"
            );
        }
        assert!(menu_item_enabled(
            &typst_menu.items,
            "menu.format.export.markdown",
            typst_caps
        ));
        assert!(!menu_item_enabled(
            &typst_menu.items,
            "menu.format.export.markdown",
            md_caps
        ));
        assert!(menu_item_enabled(
            &typst_menu.items,
            "menu.format.export.pdf",
            typst_caps
        ));
        assert!(menu_item_enabled(
            &typst_menu.items,
            "menu.format.export.image",
            typst_caps
        ));
        assert!(menu_item_enabled(
            &typst_menu.items,
            "menu.format.export.svg",
            typst_caps
        ));
        assert!(menu_item_enabled(
            &typst_menu.items,
            "menu.format.export_selection",
            typst_caps
        ));
        assert!(!menu_item_enabled(
            &typst_menu.items,
            "menu.format.export.svg",
            md_caps
        ));
        assert!(find_menu_item(&typst_menu.items, "menu.format.export.html").is_none());
        assert!(find_menu_item(&typst_menu.items, "menu.format.export.typst").is_none());
        assert!(find_menu_item(&md_menu.items, "menu.format.export.markdown").is_none());
        assert!(find_menu_item(&typst_menu.items, "menu.format.document_info").is_some());
    }
}

#[test]
fn typst_workspace_icon_outline_header_and_status_bar_hint() {
    let en = I18nStrings::en_us();
    let zh = I18nStrings::zh_cn();

    // 1. Workspace file icon for `.typ` (case-insensitive).
    assert_eq!(
        workspace_file_icon_for_path(Path::new("paper.typ")),
        "icon/ui/type.svg"
    );
    assert_eq!(
        workspace_file_icon_for_path(Path::new("THESIS.TYP")),
        "icon/ui/type.svg"
    );
    assert_eq!(
        workspace_file_icon_for_path(Path::new("notes.md")),
        "icon/workspace/markdown.svg"
    );

    // 2. Document sidebar header for Typst: switches cleanly between Outline and Document Info.
    let typst_with_headings = ChromeSnapshot {
        format_id: Some(FormatId::TYPST),
        outline: OutlineContribution {
            entries: vec![OutlineEntryContribution {
                id: "typst-h-1".into(),
                title: "Introduction".into(),
                level: 1,
                source_line: 3,
            }],
            active_entry_id: None,
        },
        ..ChromeSnapshot::default()
    };
    let heading_header = document_sidebar_header(&typst_with_headings, &zh);
    assert!(!heading_header.is_info_mode);
    assert_eq!(heading_header.icon, "icon/ui/outline.svg");
    assert_eq!(
        heading_header.title.as_ref(),
        zh.workspace_tab_outline.as_str()
    );

    let typst_without_headings = ChromeSnapshot {
        format_id: Some(FormatId::TYPST),
        outline: OutlineContribution {
            entries: vec![OutlineEntryContribution {
                id: "info:format".into(),
                title: "Format: TYPST".into(),
                level: 1,
                source_line: 0,
            }],
            active_entry_id: None,
        },
        ..ChromeSnapshot::default()
    };
    let info_header = document_sidebar_header(&typst_without_headings, &en);
    assert!(info_header.is_info_mode);
    assert_eq!(info_header.icon, "icon/ui/info.svg");
    assert_eq!(
        info_header.title.as_ref(),
        en.document_sidebar_info.as_str()
    );

    let typst_paged = ChromeSnapshot {
        status_bar: StatusBarContribution {
            mode_label: Some("Paged Source".into()),
            ..StatusBarContribution::default()
        },
        ..typst_with_headings
    };
    assert!(document_sidebar_header(&typst_paged, &en).is_info_mode);

    // 3. Status bar view mode picker disables Live on Typst with clear localized reason.
    let typst_modes: Vec<DocumentModeOption> = DocumentModeCapabilities::typst_three_mode()
        .supported
        .iter()
        .map(|mode| DocumentModeOption::new(*mode, mode.as_str()))
        .collect();
    let typst_snapshot = ChromeSnapshot {
        format_id: Some(FormatId::TYPST),
        active_mode: Some(DocumentMode::Split),
        available_modes: typst_modes,
        capabilities: DocumentCapabilities::typst_document(),
        ..ChromeSnapshot::default()
    };

    let zh_picker = build_view_mode_picker_overlay_localized(&typst_snapshot, &zh);
    assert_eq!(zh_picker.options.len(), 4);
    assert!(zh_picker.options[0].disabled);
    assert!(!zh_picker.options[1].disabled);
    assert!(!zh_picker.options[2].disabled);
    assert!(!zh_picker.options[3].disabled);
    let zh_reason = zh_picker.option_tooltips[0]
        .as_deref()
        .expect("zh live disabled reason");
    assert!(zh_reason.contains("Typst"), "got: {zh_reason}");
    assert!(zh_reason.contains("分屏"), "got: {zh_reason}");

    let en_picker = build_view_mode_picker_overlay_localized(&typst_snapshot, &en);
    let en_reason = en_picker.option_tooltips[0]
        .as_deref()
        .expect("en live disabled reason");
    assert!(en_reason.contains("Typst"), "got: {en_reason}");
    assert!(en_reason.contains("Split"), "got: {en_reason}");

    // 4. Verify `gmark-i18n` `typst_export` group exists symmetrically in en-US & zh-CN.
    let en_bundle = I18nCatalog::new_with_language_id(BUILTIN_LANGUAGE_EN_US_ID).strings_clone();
    let zh_bundle = I18nCatalog::new_with_language_id(BUILTIN_LANGUAGE_ZH_CN_ID).strings_clone();
    assert_eq!(
        en_bundle.groups()["typst_export"]
            .keys()
            .collect::<Vec<_>>(),
        zh_bundle.groups()["typst_export"]
            .keys()
            .collect::<Vec<_>>()
    );
    assert!(!en_bundle.groups()["typst_export"].is_empty());
}

#[gpui::test]
fn workbench_forwards_typst_and_svg_export_commands_to_host_handler(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let recorded = Arc::new(Mutex::new(Vec::<DocumentCommand>::new()));
    let recorded_cb = Arc::clone(&recorded);

    visual_cx.update(|window, cx| {
        let item = MockPaneItem::create(
            FormatId::TYPST,
            DocumentCapabilities::typst_document(),
            MockDocData::new("paper.typ", "= Hello", None, false),
            "split",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            wb.set_on_export_request(Arc::new(move |cmd, _item, _window, _cx| {
                if let Ok(mut guard) = recorded_cb.lock() {
                    guard.push(cmd);
                }
            }));
            wb.open_item_in_focused_pane(item.into_any(), cx)
                .expect("open typst");
            for cmd in [
                DocumentCommand::ExportImage,
                DocumentCommand::ExportTypst,
                DocumentCommand::ExportSvg,
                DocumentCommand::ExportMarkdown,
                DocumentCommand::ExportSelection,
            ] {
                assert_eq!(
                    wb.dispatch_document_command(cmd, window, cx),
                    CommandDispatchResult::Handled
                );
            }
        });
    });
    visual_cx.run_until_parked();

    assert_eq!(
        recorded.lock().expect("recorded").as_slice(),
        &[
            DocumentCommand::ExportImage,
            DocumentCommand::ExportTypst,
            DocumentCommand::ExportSvg,
            DocumentCommand::ExportMarkdown,
            DocumentCommand::ExportSelection,
        ]
    );
}
