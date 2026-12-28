// @author kongweiguang

//! 按当前焦点文档 `FormatId` 或插件 `DocumentMenuContribution` 构建顶栏专属格式菜单。
//!
//! 严格保持五层架构纯净：本模块只消费 `FormatId`、`DocumentCapabilities` 与插件声明式
//! `DocumentMenuContribution` DTO，不依赖任何 `gmark-plugin-*`。

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use gmark_application::DocumentPluginRegistry;
use gmark_document_core::FormatId;
use gmark_ui::{
    actions::{
        ShortcutCommand, format_shortcut_for_display, resolved_shortcut_keys,
        typst_jump_to_preview_shortcut_display,
    },
    i18n::I18nStrings,
};
use gpui::SharedString;

use crate::chrome::command_palette_catalog::{
    CommandCapabilityRequirement, PaletteAction, typst_export_i18n,
};
use crate::contracts::{DocumentCommand, DocumentMenuContribution, DocumentMenuEntry};
use crate::i18n::is_chinese_strings;

use super::menu_bar_model::{MenuBarItem, TopLevelMenu};

/// 将历史 `"jsonl"` 别名归一到规范的 `FormatId::JSON_LINES` 字符串标识。
fn canonical_format_key(format_id: &FormatId) -> &str {
    match format_id.as_str() {
        "jsonl" => "json_lines",
        other => other,
    }
}

/// 查询声明指定格式的内置所属插件 ID（进程级缓存，零重复装配）。
pub(crate) fn owning_plugin_id_for_format(format_id: &FormatId) -> Option<&'static str> {
    static REGISTRY: OnceLock<DocumentPluginRegistry> = OnceLock::new();
    let registry = REGISTRY.get_or_init(DocumentPluginRegistry::builtin_default);
    let canonical = canonical_format_key(format_id);
    registry
        .plugin_for_format(canonical)
        .and_then(|descriptor| match descriptor.id {
            Cow::Borrowed(id) => Some(id),
            Cow::Owned(_) => None,
        })
}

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
    build_format_top_level_menu_with_policy(
        format_id,
        custom,
        strings,
        &BTreeMap::new(),
        &BTreeSet::new(),
    )
}

/// 按焦点文档格式、插件贡献与用户快捷键覆盖构造第 4 顶级格式菜单。
#[must_use]
pub fn build_format_top_level_menu_with_shortcuts(
    format_id: Option<FormatId>,
    custom: Option<&DocumentMenuContribution>,
    strings: &I18nStrings,
    shortcut_overrides: &BTreeMap<String, Vec<String>>,
) -> Option<TopLevelMenu> {
    build_format_top_level_menu_with_policy(
        format_id,
        custom,
        strings,
        shortcut_overrides,
        &BTreeSet::new(),
    )
}

/// 按焦点文档格式、插件贡献、用户快捷键覆盖与禁用插件集合构造第 4 顶级格式菜单。
///
/// 若当前格式所属插件在 `disabled_plugins` 中，即使 `custom` 为 `None` 或传入了旧贡献，
/// 均直接返回 `None`，绝不回退到硬编码格式菜单导致已禁用插件菜单残留。
#[must_use]
pub fn build_format_top_level_menu_with_policy(
    format_id: Option<FormatId>,
    custom: Option<&DocumentMenuContribution>,
    strings: &I18nStrings,
    shortcut_overrides: &BTreeMap<String, Vec<String>>,
    disabled_plugins: &BTreeSet<String>,
) -> Option<TopLevelMenu> {
    if let Some(format) = format_id.as_ref()
        && owning_plugin_id_for_format(format).is_some_and(|pid| disabled_plugins.contains(pid))
    {
        return None;
    }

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
    let canonical = canonical_format_key(&format);
    match canonical {
        id if id == FormatId::SETTINGS.as_str() || id == FormatId::OPEN_FAILURE.as_str() => None,
        id if id == FormatId::MARKDOWN.as_str() => {
            Some(build_markdown_menu(strings, chinese, shortcut_overrides))
        }
        id if id == FormatId::JSON.as_str() => Some(build_json_menu(strings, chinese)),
        id if id == FormatId::JSON_LINES.as_str() => Some(build_jsonl_menu(strings, chinese)),
        id if id == FormatId::CSV.as_str() => Some(build_delimited_menu(
            "menu.format.csv",
            "CSV",
            strings,
            chinese,
        )),
        id if id == FormatId::TSV.as_str() => Some(build_delimited_menu(
            "menu.format.tsv",
            "TSV",
            strings,
            chinese,
        )),
        id if id == FormatId::SVG.as_str() => Some(build_svg_menu(strings, chinese)),
        id if id == FormatId::TYPST.as_str() => Some(build_typst_menu(&format, strings, chinese)),
        id if id == FormatId::IMAGE.as_str() => Some(build_image_menu(strings, chinese)),
        id if id == FormatId::PDF.as_str() => Some(build_pdf_menu(strings, chinese)),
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
                        CommandCapabilityRequirement::ExportHtml,
                        DocumentCommand::ExportHtml,
                    ),
                    doc_item(
                        "menu.format.export.pdf",
                        &format!("{} {}", strings.menu_export, strings.menu_export_pdf),
                        None,
                        CommandCapabilityRequirement::ExportPdf,
                        DocumentCommand::ExportPdf,
                    ),
                    doc_item(
                        "menu.format.export.image",
                        &format!("{} {}", strings.menu_export, strings.menu_export_image),
                        None,
                        CommandCapabilityRequirement::ExportImage,
                        DocumentCommand::ExportImage,
                    ),
                    doc_item(
                        "menu.format.export.typst",
                        &format!(
                            "{} {}",
                            strings.menu_export,
                            typst_export_i18n(strings, "menu_export_typst")
                        ),
                        None,
                        CommandCapabilityRequirement::ExportTypst,
                        DocumentCommand::ExportTypst,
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

/// 构造 Typst 专属回退顶级菜单：覆盖三模式、编译/错误导航、插入子菜单与 Markdown/PDF/PNG/SVG/选区导出。
fn build_typst_menu(format: &FormatId, strings: &I18nStrings, chinese: bool) -> TopLevelMenu {
    let pick = |zh, en| if chinese { zh } else { en };
    let typst_req = if format.as_str() == FormatId::TYPST.as_str() {
        CommandCapabilityRequirement::Always
    } else {
        CommandCapabilityRequirement::Never
    };
    let typst_preview_req = if format.as_str() == FormatId::TYPST.as_str() {
        CommandCapabilityRequirement::SupportsViewModes
    } else {
        CommandCapabilityRequirement::Never
    };
    let mode_split = typst_export_i18n(strings, "format_menu_mode_split");
    let mode_source = typst_export_i18n(strings, "format_menu_mode_source");
    let mode_preview = typst_export_i18n(strings, "format_menu_mode_preview");
    let export_svg = typst_export_i18n(strings, "menu_export_svg");
    let insert_item = |id: &'static str, label: &str, cmd: &str| {
        doc_item(
            id,
            label,
            None,
            CommandCapabilityRequirement::Editable,
            DocumentCommand::Custom(cmd.to_owned()),
        )
    };
    TopLevelMenu {
        id: "menu.format.typst".into(),
        label: typst_export_i18n(strings, "format_menu_typst_label").into(),
        items: vec![
            doc_item(
                "menu.format.typst.mode_split",
                &mode_split,
                None,
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::SetViewMode("split".to_owned()),
            ),
            doc_item(
                "menu.format.typst.mode_source",
                &mode_source,
                None,
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::SetViewMode("source".to_owned()),
            ),
            doc_item(
                "menu.format.typst.mode_preview",
                &mode_preview,
                None,
                CommandCapabilityRequirement::SupportsViewModes,
                DocumentCommand::SetViewMode("preview".to_owned()),
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.typst.recompile",
                pick("重新编译 Typst", "Recompile Typst"),
                None,
                typst_preview_req,
                DocumentCommand::Custom("typst.recompile".to_owned()),
            ),
            doc_item(
                "menu.format.typst.jump_to_preview",
                &typst_export_i18n(strings, "action_jump_to_preview"),
                Some(typst_jump_to_preview_shortcut_display().into()),
                typst_preview_req,
                DocumentCommand::Custom("typst.jump_to_preview".to_owned()),
            ),
            doc_item(
                "menu.format.typst.next_error",
                pick("下一个错误", "Next Error"),
                None,
                typst_req,
                DocumentCommand::Custom("typst.next_error".to_owned()),
            ),
            MenuBarItem::Separator,
            MenuBarItem::Submenu {
                id: "menu.format.typst.insert".into(),
                label: SharedString::from(pick("插入", "Insert")),
                items: vec![
                    insert_item(
                        "menu.format.typst.insert.heading",
                        pick("标题", "Heading"),
                        "typst.insert.heading",
                    ),
                    insert_item(
                        "menu.format.typst.insert.bold",
                        pick("粗体", "Bold"),
                        "typst.insert.bold",
                    ),
                    insert_item(
                        "menu.format.typst.insert.italic",
                        pick("斜体", "Italic"),
                        "typst.insert.italic",
                    ),
                    MenuBarItem::Separator,
                    insert_item(
                        "menu.format.typst.insert.inline_math",
                        pick("行内公式", "Inline Math"),
                        "typst.insert.inline_math",
                    ),
                    insert_item(
                        "menu.format.typst.insert.display_math",
                        pick("块级公式", "Display Math"),
                        "typst.insert.display_math",
                    ),
                    insert_item(
                        "menu.format.typst.insert.code_block",
                        pick("代码块", "Code Block"),
                        "typst.insert.code_block",
                    ),
                    MenuBarItem::Separator,
                    insert_item(
                        "menu.format.typst.insert.table",
                        pick("表格", "Table"),
                        "typst.insert.table",
                    ),
                    insert_item(
                        "menu.format.typst.insert.image",
                        pick("图片", "Image"),
                        "typst.insert.image",
                    ),
                    insert_item(
                        "menu.format.typst.insert.outline",
                        pick("目录", "Table of Contents"),
                        "typst.insert.outline",
                    ),
                    insert_item(
                        "menu.format.typst.insert.pagebreak",
                        pick("分页符", "Page Break"),
                        "typst.insert.pagebreak",
                    ),
                ],
            },
            MenuBarItem::Separator,
            MenuBarItem::Submenu {
                id: "menu.format.export".into(),
                label: strings.menu_export.clone().into(),
                items: vec![
                    doc_item(
                        "menu.format.export.markdown",
                        pick("导出 Markdown (.md)", "Export Markdown (.md)"),
                        None,
                        CommandCapabilityRequirement::ExportMarkdown,
                        DocumentCommand::ExportMarkdown,
                    ),
                    doc_item(
                        "menu.format.export.pdf",
                        &format!("{} {}", strings.menu_export, strings.menu_export_pdf),
                        None,
                        CommandCapabilityRequirement::ExportPdf,
                        DocumentCommand::ExportPdf,
                    ),
                    doc_item(
                        "menu.format.export.image",
                        &format!("{} {}", strings.menu_export, strings.menu_export_image),
                        None,
                        CommandCapabilityRequirement::ExportImage,
                        DocumentCommand::ExportImage,
                    ),
                    doc_item(
                        "menu.format.export.svg",
                        &format!("{} {export_svg}", strings.menu_export),
                        None,
                        CommandCapabilityRequirement::ExportSvg,
                        DocumentCommand::ExportSvg,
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

fn build_svg_menu(strings: &I18nStrings, chinese: bool) -> TopLevelMenu {
    let pick = |zh, en| if chinese { zh } else { en };
    TopLevelMenu {
        id: "menu.format.svg".into(),
        label: "SVG".into(),
        items: vec![
            custom_doc_item(
                "menu.format.svg_zoom_in",
                pick("放大", "Zoom In"),
                "media.zoom_in",
            ),
            custom_doc_item(
                "menu.format.svg_zoom_out",
                pick("缩小", "Zoom Out"),
                "media.zoom_out",
            ),
            custom_doc_item(
                "menu.format.svg_zoom_reset",
                pick("实际大小 (100%)", "Actual Size (100%)"),
                "media.zoom_reset",
            ),
            custom_doc_item(
                "menu.format.svg_fit",
                pick("适配视图", "Fit View"),
                "media.fit_width",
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
    let pick = |zh, en| if chinese { zh } else { en };
    TopLevelMenu {
        id: "menu.format.image".into(),
        label: SharedString::from(pick("图片", "Image")),
        items: vec![
            custom_doc_item(
                "menu.format.image_zoom_in",
                pick("放大", "Zoom In"),
                "media.zoom_in",
            ),
            custom_doc_item(
                "menu.format.image_zoom_out",
                pick("缩小", "Zoom Out"),
                "media.zoom_out",
            ),
            custom_doc_item(
                "menu.format.image_zoom_reset",
                pick("实际大小 (100%)", "Actual Size (100%)"),
                "media.zoom_reset",
            ),
            custom_doc_item(
                "menu.format.image_fit",
                pick("适配视图", "Fit View"),
                "media.fit_width",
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

/// 构造 PDF 专属顶级菜单，覆盖缩放、翻页、查找与书签大纲/文档信息，避免无贡献时退回「文本」菜单。
fn build_pdf_menu(strings: &I18nStrings, chinese: bool) -> TopLevelMenu {
    let pick = |zh, en| if chinese { zh } else { en };
    TopLevelMenu {
        id: "menu.format.pdf".into(),
        label: "PDF".into(),
        items: vec![
            custom_doc_item(
                "menu.format.pdf_zoom_in",
                pick("放大", "Zoom In"),
                "pdf.zoom_in",
            ),
            custom_doc_item(
                "menu.format.pdf_zoom_out",
                pick("缩小", "Zoom Out"),
                "pdf.zoom_out",
            ),
            custom_doc_item(
                "menu.format.pdf_zoom_reset",
                pick("实际大小 (100%)", "Actual Size (100%)"),
                "pdf.zoom_reset",
            ),
            custom_doc_item(
                "menu.format.pdf_fit_width",
                pick("适配宽度", "Fit Width"),
                "pdf.fit_width",
            ),
            custom_doc_item(
                "menu.format.pdf_fit_page",
                pick("适配整页", "Fit Page"),
                "pdf.fit_page",
            ),
            MenuBarItem::Separator,
            custom_doc_item(
                "menu.format.pdf_prev_page",
                pick("上一页", "Previous Page"),
                "pdf.prev_page",
            ),
            custom_doc_item(
                "menu.format.pdf_next_page",
                pick("下一页", "Next Page"),
                "pdf.next_page",
            ),
            MenuBarItem::Separator,
            doc_item(
                "menu.format.pdf_find",
                strings.preferences_shortcut_find_in_document.as_str(),
                None,
                CommandCapabilityRequirement::Searchable,
                DocumentCommand::Find,
            ),
            doc_item(
                "menu.format.pdf_outline",
                strings.workspace_tab_outline.as_str(),
                None,
                CommandCapabilityRequirement::Outline,
                DocumentCommand::ShowDocumentOutline,
            ),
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

/// 构造始终可用、通过 `DocumentCommand::Custom` 路由的格式专属菜单动作项，减少重复样板代码。
fn custom_doc_item(id: &'static str, label: &str, command: &str) -> MenuBarItem {
    doc_item(
        id,
        label,
        None,
        CommandCapabilityRequirement::Always,
        DocumentCommand::Custom(command.to_owned()),
    )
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
