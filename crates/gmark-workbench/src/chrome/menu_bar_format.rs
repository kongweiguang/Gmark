// @author kongweiguang

//! 按当前焦点文档 `FormatId` 或插件 `DocumentMenuContribution` 构建顶栏专属格式菜单。
//!
//! 严格保持五层架构纯净：本模块只消费 `FormatId`、`DocumentCapabilities` 与插件声明式
//! `DocumentMenuContribution` DTO，不依赖任何 `gmark-plugin-*`。

use std::collections::BTreeMap;

use gmark_document_core::FormatId;
use gmark_ui::{
    actions::{ShortcutCommand, format_shortcut_for_display, resolved_shortcut_keys},
    i18n::I18nStrings,
};
use gpui::SharedString;

use crate::chrome::command_palette_catalog::{CommandCapabilityRequirement, PaletteAction};
use crate::contracts::{DocumentCommand, DocumentMenuContribution, DocumentMenuEntry};
use crate::i18n::is_chinese_strings;

use super::menu_bar_model::{MenuBarItem, TopLevelMenu};

/// 按焦点文档格式与可选插件菜单贡献构造紧贴在「帮助」之前的专属顶级菜单（默认快捷键表）。
///
/// 无焦点文档（`None`）或聚焦于非文档工具页（`FormatId::SETTINGS` / `FormatId::OPEN_FAILURE`）
/// 时返回 `None`，绝不伪造空洞的「文本」菜单。
#[must_use]
pub fn build_format_top_level_menu(
    format_id: Option<FormatId>,
    custom: Option<&DocumentMenuContribution>,
    strings: &I18nStrings,
) -> Option<TopLevelMenu> {
    build_format_top_level_menu_with_shortcuts(format_id, custom, strings, &BTreeMap::new())
}

/// 按焦点文档格式、插件贡献与用户快捷键覆盖构造第 4 顶级格式菜单。
#[must_use]
pub fn build_format_top_level_menu_with_shortcuts(
    format_id: Option<FormatId>,
    custom: Option<&DocumentMenuContribution>,
    strings: &I18nStrings,
    shortcut_overrides: &BTreeMap<String, Vec<String>>,
) -> Option<TopLevelMenu> {
    if let Some(contribution) = custom {
        return Some(TopLevelMenu {
            id: contribution.id.clone(),
            label: contribution.label.clone(),
            items: contribution
                .items
                .iter()
                .map(convert_plugin_menu_entry)
                .collect(),
        });
    }

    let format = format_id?;
    let chinese = is_chinese_strings(strings);
    match format.as_str() {
        "settings" | "open_failure" => None,
        "markdown" => Some(build_markdown_menu(strings, chinese, shortcut_overrides)),
        "json" => Some(build_json_menu(strings, chinese)),
        "json_lines" | "jsonl" => Some(build_jsonl_menu(strings, chinese)),
        "csv" => Some(build_delimited_menu("menu.format.csv", "CSV", strings, chinese)),
        "tsv" => Some(build_delimited_menu("menu.format.tsv", "TSV", strings, chinese)),
        "svg" => Some(build_svg_menu(strings, chinese)),
        "image" => Some(build_image_menu(strings, chinese)),
        _ => Some(build_text_menu(strings)),
    }
}

fn convert_plugin_menu_entry(entry: &DocumentMenuEntry) -> MenuBarItem {
    match entry {
        DocumentMenuEntry::Separator => MenuBarItem::Separator,
        DocumentMenuEntry::Submenu { id, label, items } => MenuBarItem::Submenu {
            id: id.clone(),
            label: label.clone(),
            items: items.iter().map(convert_plugin_menu_entry).collect(),
        },
        DocumentMenuEntry::Action {
            id,
            label,
            shortcut,
            checked,
            command,
            disabled,
        } => MenuBarItem::Action {
            id: id.clone(),
            label: label.clone(),
            shortcut: shortcut.clone(),
            checked: *checked,
            requirement: if *disabled {
                CommandCapabilityRequirement::Never
            } else {
                CommandCapabilityRequirement::Always
            },
            action: PaletteAction::Document(command.clone()),
        },
    }
}

fn shortcut_for(
    overrides: &BTreeMap<String, Vec<String>>,
    command: ShortcutCommand,
) -> Option<SharedString> {
    resolved_shortcut_keys(overrides, command)
        .first()
        .map(|raw| format_shortcut_for_display(raw).into())
}

fn build_markdown_menu(
    strings: &I18nStrings,
    chinese: bool,
    shortcut_overrides: &BTreeMap<String, Vec<String>>,
) -> TopLevelMenu {
    TopLevelMenu {
        id: "menu.format.markdown".into(),
        label: "Markdown".into(),
        items: vec![
            doc_item(
                "menu.format.insert_resource",
                if chinese {
                    "插入资源…"
                } else {
                    "Insert Resource…"
                },
                None,
                CommandCapabilityRequirement::Editable,
                DocumentCommand::InsertResource,
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.focus_mode",
                strings.menu_toggle_focus_mode.as_str(),
                shortcut_for(shortcut_overrides, ShortcutCommand::ToggleFocusMode),
                CommandCapabilityRequirement::Always,
                DocumentCommand::Custom("markdown:toggle_focus_mode".to_owned()),
            ),
            doc_item(
                "menu.format.typewriter_mode",
                strings.menu_toggle_typewriter_mode.as_str(),
                shortcut_for(shortcut_overrides, ShortcutCommand::ToggleTypewriterMode),
                CommandCapabilityRequirement::Always,
                DocumentCommand::Custom("markdown:toggle_typewriter_mode".to_owned()),
            ),
            MenuBarItem::Separator,
            MenuBarItem::Submenu {
                id: "menu.format.export".into(),
                label: strings.menu_export.clone().into(),
                items: vec![
                    doc_item(
                        "menu.format.export.html",
                        &format!("{} {}", strings.menu_export, strings.menu_export_html),
                        None,
                        CommandCapabilityRequirement::Exportable,
                        DocumentCommand::ExportHtml,
                    ),
                    doc_item(
                        "menu.format.export.pdf",
                        &format!("{} {}", strings.menu_export, strings.menu_export_pdf),
                        None,
                        CommandCapabilityRequirement::Exportable,
                        DocumentCommand::ExportPdf,
                    ),
                    doc_item(
                        "menu.format.export.image",
                        &format!("{} {}", strings.menu_export, strings.menu_export_image),
                        None,
                        CommandCapabilityRequirement::Exportable,
                        DocumentCommand::ExportImage,
                    ),
                ],
            },
            doc_item(
                "menu.format.export_selection",
                strings.shell.menu_export_selection.as_str(),
                None,
                CommandCapabilityRequirement::ExportableSelection,
                DocumentCommand::ExportSelection,
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.document_info",
                strings.document_sidebar_info.as_str(),
                None,
                CommandCapabilityRequirement::Always,
                DocumentCommand::ShowDocumentInfo,
            ),
        ],
    }
}

fn build_json_menu(strings: &I18nStrings, chinese: bool) -> TopLevelMenu {
    TopLevelMenu {
        id: "menu.format.json".into(),
        label: "JSON".into(),
        items: vec![
            doc_item(
                "menu.format.structure",
                if chinese { "实时编辑" } else { "Live" },
                None,
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::ShowStructureView,
            ),
            doc_item(
                "menu.format.inspector",
                if chinese { "检查器" } else { "Inspector" },
                None,
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::ShowStructuredInspector,
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.export_selection",
                strings.shell.menu_export_selection.as_str(),
                None,
                CommandCapabilityRequirement::ExportableSelection,
                DocumentCommand::ExportSelection,
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.document_info",
                strings.document_sidebar_info.as_str(),
                None,
                CommandCapabilityRequirement::Always,
                DocumentCommand::ShowDocumentInfo,
            ),
        ],
    }
}

fn build_jsonl_menu(strings: &I18nStrings, chinese: bool) -> TopLevelMenu {
    TopLevelMenu {
        id: "menu.format.jsonl".into(),
        label: "JSONL".into(),
        items: vec![
            doc_item(
                "menu.format.records",
                if chinese { "实时编辑" } else { "Live" },
                None,
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::ShowStructureView,
            ),
            doc_item(
                "menu.format.filter",
                if chinese { "筛选" } else { "Filter" },
                None,
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::FocusStructuredFilter,
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.export_selection",
                strings.shell.menu_export_selection.as_str(),
                None,
                CommandCapabilityRequirement::ExportableSelection,
                DocumentCommand::ExportSelection,
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.document_info",
                strings.document_sidebar_info.as_str(),
                None,
                CommandCapabilityRequirement::Always,
                DocumentCommand::ShowDocumentInfo,
            ),
        ],
    }
}

fn build_delimited_menu(
    id: &'static str,
    label: &'static str,
    strings: &I18nStrings,
    chinese: bool,
) -> TopLevelMenu {
    TopLevelMenu {
        id: id.into(),
        label: label.into(),
        items: vec![
            doc_item(
                "menu.format.table",
                if chinese { "实时编辑" } else { "Live" },
                None,
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::ShowStructureView,
            ),
            doc_item(
                "menu.format.filter",
                if chinese { "筛选" } else { "Filter" },
                None,
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::FocusStructuredFilter,
            ),
            doc_item(
                "menu.format.columns",
                if chinese { "列导航" } else { "Columns" },
                None,
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::FocusStructuredColumns,
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.export_selection",
                strings.shell.menu_export_selection.as_str(),
                None,
                CommandCapabilityRequirement::ExportableSelection,
                DocumentCommand::ExportSelection,
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.document_info",
                strings.document_sidebar_info.as_str(),
                None,
                CommandCapabilityRequirement::Always,
                DocumentCommand::ShowDocumentInfo,
            ),
        ],
    }
}

fn build_svg_menu(strings: &I18nStrings, chinese: bool) -> TopLevelMenu {
    TopLevelMenu {
        id: "menu.format.svg".into(),
        label: "SVG".into(),
        items: vec![
            doc_item(
                "menu.format.svg_zoom_in",
                if chinese { "放大" } else { "Zoom In" },
                None,
                CommandCapabilityRequirement::Always,
                DocumentCommand::Custom("media.zoom_in".to_owned()),
            ),
            doc_item(
                "menu.format.svg_zoom_out",
                if chinese { "缩小" } else { "Zoom Out" },
                None,
                CommandCapabilityRequirement::Always,
                DocumentCommand::Custom("media.zoom_out".to_owned()),
            ),
            doc_item(
                "menu.format.svg_zoom_reset",
                if chinese {
                    "实际大小 (100%)"
                } else {
                    "Actual Size (100%)"
                },
                None,
                CommandCapabilityRequirement::Always,
                DocumentCommand::Custom("media.zoom_reset".to_owned()),
            ),
            doc_item(
                "menu.format.svg_fit",
                if chinese { "适配视图" } else { "Fit View" },
                None,
                CommandCapabilityRequirement::Always,
                DocumentCommand::Custom("media.fit_width".to_owned()),
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.export_selection",
                strings.shell.menu_export_selection.as_str(),
                None,
                CommandCapabilityRequirement::ExportableSelection,
                DocumentCommand::ExportSelection,
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.document_info",
                strings.document_sidebar_info.as_str(),
                None,
                CommandCapabilityRequirement::Always,
                DocumentCommand::ShowDocumentInfo,
            ),
        ],
    }
}

fn build_image_menu(strings: &I18nStrings, chinese: bool) -> TopLevelMenu {
    TopLevelMenu {
        id: "menu.format.image".into(),
        label: SharedString::from(if chinese { "图片" } else { "Image" }),
        items: vec![
            doc_item(
                "menu.format.image_zoom_in",
                if chinese { "放大" } else { "Zoom In" },
                None,
                CommandCapabilityRequirement::Always,
                DocumentCommand::Custom("media.zoom_in".to_owned()),
            ),
            doc_item(
                "menu.format.image_zoom_out",
                if chinese { "缩小" } else { "Zoom Out" },
                None,
                CommandCapabilityRequirement::Always,
                DocumentCommand::Custom("media.zoom_out".to_owned()),
            ),
            doc_item(
                "menu.format.image_zoom_reset",
                if chinese {
                    "实际大小 (100%)"
                } else {
                    "Actual Size (100%)"
                },
                None,
                CommandCapabilityRequirement::Always,
                DocumentCommand::Custom("media.zoom_reset".to_owned()),
            ),
            doc_item(
                "menu.format.image_fit",
                if chinese { "适配视图" } else { "Fit View" },
                None,
                CommandCapabilityRequirement::Always,
                DocumentCommand::Custom("media.fit_width".to_owned()),
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.document_info",
                strings.document_sidebar_info.as_str(),
                None,
                CommandCapabilityRequirement::Always,
                DocumentCommand::ShowDocumentInfo,
            ),
        ],
    }
}

fn build_text_menu(strings: &I18nStrings) -> TopLevelMenu {
    TopLevelMenu {
        id: "menu.format.text".into(),
        label: strings.document_sidebar_text.clone().into(),
        items: vec![
            doc_item(
                "menu.format.export_selection",
                strings.shell.menu_export_selection.as_str(),
                None,
                CommandCapabilityRequirement::ExportableSelection,
                DocumentCommand::ExportSelection,
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.document_info",
                strings.document_sidebar_info.as_str(),
                None,
                CommandCapabilityRequirement::Always,
                DocumentCommand::ShowDocumentInfo,
            ),
        ],
    }
}

fn doc_item(
    id: &'static str,
    label: &str,
    shortcut: Option<SharedString>,
    requirement: CommandCapabilityRequirement,
    command: DocumentCommand,
) -> MenuBarItem {
    MenuBarItem::Action {
        id: id.into(),
        label: SharedString::from(label.to_owned()),
        shortcut,
        checked: false,
        requirement,
        action: PaletteAction::Document(command),
    }
}
