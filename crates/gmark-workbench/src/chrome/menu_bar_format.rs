// @author kongweiguang

//! 按当前焦点文档 `FormatId` 或插件 `DocumentMenuContribution` 构建顶栏专属格式菜单。
//!
//! 严格保持五层架构纯净：本模块只消费 `FormatId`、`DocumentCapabilities` 与插件声明式
//! `DocumentMenuContribution` DTO，不依赖任何 `gmark-plugin-*`。

use gmark_document_core::FormatId;
use gmark_ui::i18n::I18nStrings;
use gpui::SharedString;

use crate::chrome::command_palette_catalog::{
    CommandCapabilityRequirement, PaletteAction, ShellChromeAction,
};
use crate::contracts::{DocumentCommand, DocumentMenuContribution, DocumentMenuEntry};
use crate::i18n::is_chinese_strings;

use super::menu_bar_model::{MenuBarItem, TopLevelMenu};

/// 按焦点文档格式与可选插件菜单贡献构造紧贴在「帮助」之前的专属顶级菜单。
///
/// 当聚焦项为 `FormatId::SETTINGS`（非文档类工具标签）且无插件自定义菜单时返回 `None`，
/// 使顶栏保持「文件 / 编辑 / 视图 / 帮助」清洁结构，避免为设置页伪造「文本」菜单。
#[must_use]
pub fn build_format_top_level_menu(
    format_id: Option<FormatId>,
    custom: Option<&DocumentMenuContribution>,
    strings: &I18nStrings,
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

    let chinese = is_chinese_strings(strings);
    match format_id.as_ref().map(FormatId::as_str) {
        Some("settings") => None,
        Some("markdown") => Some(build_markdown_menu(strings, chinese)),
        Some("json") => Some(build_json_menu(strings, chinese)),
        Some("json_lines" | "jsonl") => Some(build_jsonl_menu(strings, chinese)),
        Some("csv") => Some(build_delimited_menu("menu.format.csv", "CSV", strings, chinese)),
        Some("tsv") => Some(build_delimited_menu("menu.format.tsv", "TSV", strings, chinese)),
        Some("svg") => Some(build_svg_menu(strings, chinese)),
        Some("image") => Some(build_image_menu(strings, chinese)),
        _ => Some(build_text_menu(strings, chinese)),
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
            command,
            disabled,
        } => MenuBarItem::Action {
            id: id.clone(),
            label: label.clone(),
            shortcut: shortcut.clone(),
            checked: false,
            requirement: if *disabled {
                CommandCapabilityRequirement::Never
            } else {
                CommandCapabilityRequirement::Always
            },
            action: PaletteAction::Document(command.clone()),
        },
    }
}

fn build_markdown_menu(strings: &I18nStrings, chinese: bool) -> TopLevelMenu {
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
                CommandCapabilityRequirement::Editable,
                DocumentCommand::InsertResource,
            ),
            MenuBarItem::Separator,
            MenuBarItem::Action {
                id: "menu.format.outline".into(),
                label: SharedString::from(if chinese { "显示大纲" } else { "Show Outline" }),
                shortcut: None,
                checked: false,
                requirement: CommandCapabilityRequirement::Outline,
                action: PaletteAction::Shell(ShellChromeAction::ToggleDocumentSidebar),
            },
            doc_item(
                "menu.format.document_info",
                strings.document_sidebar_info.as_str(),
                CommandCapabilityRequirement::Always,
                DocumentCommand::ShowDocumentInfo,
            ),
            MenuBarItem::Separator,
            MenuBarItem::Submenu {
                id: "menu.format.export".into(),
                label: strings.menu_export.clone().into(),
                items: vec![
                    doc_item(
                        "menu.format.export.html",
                        strings.menu_export_html.as_str(),
                        CommandCapabilityRequirement::Exportable,
                        DocumentCommand::ExportHtml,
                    ),
                    doc_item(
                        "menu.format.export.image",
                        strings.menu_export_image.as_str(),
                        CommandCapabilityRequirement::Exportable,
                        DocumentCommand::ExportImage,
                    ),
                    doc_item(
                        "menu.format.export.pdf",
                        strings.menu_export_pdf.as_str(),
                        CommandCapabilityRequirement::Exportable,
                        DocumentCommand::ExportPdf,
                    ),
                ],
            },
            doc_item(
                "menu.format.export_selection",
                strings.shell.menu_export_selection.as_str(),
                CommandCapabilityRequirement::Exportable,
                DocumentCommand::ExportSelection,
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
                if chinese {
                    "结构视图"
                } else {
                    "Structure View"
                },
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::ShowStructureView,
            ),
            doc_item(
                "menu.format.inspector",
                if chinese { "检查器" } else { "Inspector" },
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::ShowStructuredInspector,
            ),
            doc_item(
                "menu.format.document_info",
                strings.document_sidebar_info.as_str(),
                CommandCapabilityRequirement::Always,
                DocumentCommand::ShowDocumentInfo,
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.export_selection",
                strings.shell.menu_export_selection.as_str(),
                CommandCapabilityRequirement::Exportable,
                DocumentCommand::ExportSelection,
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
                if chinese {
                    "记录视图"
                } else {
                    "Records View"
                },
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::ShowStructureView,
            ),
            doc_item(
                "menu.format.filter",
                if chinese { "筛选" } else { "Filter" },
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::FocusStructuredFilter,
            ),
            doc_item(
                "menu.format.document_info",
                strings.document_sidebar_info.as_str(),
                CommandCapabilityRequirement::Always,
                DocumentCommand::ShowDocumentInfo,
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.export_selection",
                strings.shell.menu_export_selection.as_str(),
                CommandCapabilityRequirement::Exportable,
                DocumentCommand::ExportSelection,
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
                if chinese { "表格视图" } else { "Table View" },
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::ShowStructureView,
            ),
            doc_item(
                "menu.format.filter",
                if chinese { "筛选" } else { "Filter" },
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::FocusStructuredFilter,
            ),
            doc_item(
                "menu.format.columns",
                if chinese { "列导航" } else { "Columns" },
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::FocusStructuredColumns,
            ),
            doc_item(
                "menu.format.document_info",
                strings.document_sidebar_info.as_str(),
                CommandCapabilityRequirement::Always,
                DocumentCommand::ShowDocumentInfo,
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.export_selection",
                strings.shell.menu_export_selection.as_str(),
                CommandCapabilityRequirement::Exportable,
                DocumentCommand::ExportSelection,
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
                "menu.format.svg_toggle_mode",
                if chinese {
                    "切换源码 / 预览"
                } else {
                    "Toggle Source / Preview"
                },
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::ToggleViewMode,
            ),
            doc_item(
                "menu.format.svg_fit",
                if chinese { "适配视图" } else { "Fit View" },
                CommandCapabilityRequirement::Always,
                DocumentCommand::Custom("media.fit_width".to_owned()),
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.save",
                strings.menu_save.as_str(),
                CommandCapabilityRequirement::Saveable,
                DocumentCommand::Save,
            ),
            doc_item(
                "menu.format.save_as",
                &format!("{}…", strings.menu_save_as),
                CommandCapabilityRequirement::Saveable,
                DocumentCommand::SaveAs,
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.document_info",
                strings.document_sidebar_info.as_str(),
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
                "menu.format.image_fit",
                if chinese { "适配视图" } else { "Fit View" },
                CommandCapabilityRequirement::Always,
                DocumentCommand::Custom("media.fit_width".to_owned()),
            ),
            doc_item(
                "menu.format.document_info",
                strings.document_sidebar_info.as_str(),
                CommandCapabilityRequirement::Always,
                DocumentCommand::ShowDocumentInfo,
            ),
        ],
    }
}

fn build_text_menu(strings: &I18nStrings, _chinese: bool) -> TopLevelMenu {
    TopLevelMenu {
        id: "menu.format.text".into(),
        label: strings.document_sidebar_text.clone().into(),
        items: vec![
            doc_item(
                "menu.format.document_info",
                strings.document_sidebar_info.as_str(),
                CommandCapabilityRequirement::Always,
                DocumentCommand::ShowDocumentInfo,
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.export_selection",
                strings.shell.menu_export_selection.as_str(),
                CommandCapabilityRequirement::Exportable,
                DocumentCommand::ExportSelection,
            ),
        ],
    }
}

fn doc_item(
    id: &'static str,
    label: &str,
    requirement: CommandCapabilityRequirement,
    command: DocumentCommand,
) -> MenuBarItem {
    MenuBarItem::Action {
        id: id.into(),
        label: SharedString::from(label.to_owned()),
        shortcut: None,
        checked: false,
        requirement,
        action: PaletteAction::Document(command),
    }
}
