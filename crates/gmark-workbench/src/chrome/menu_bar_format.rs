// @author kongweiguang

//! Build a custom format menu for the top bar based on the current focused document `FormatId` or the plugin `DocumentMenuContribution`.
//!
//! Maintains a pure five-tier architecture: This module only processes `FormatId` and
//! `DocumentCapabilities`, as well as the declarative `DocumentMenuContribution` DTOs provided by
//! plugins. It does not rely on any `gmark-plugin-*`.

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
    CommandCapabilityRequirement as Req, PaletteAction, typst_export_i18n,
};
use crate::contracts::{DocumentCommand as Cmd, DocumentMenuContribution, DocumentMenuEntry};
use crate::i18n::is_chinese_strings;

use super::menu_bar_model::{MenuBarItem, TopLevelMenu};

macro_rules! fmt_items {
    ($($entry:tt),* $(,)?) => { vec![$(fmt_entry!($entry)),*] };
}

macro_rules! fmt_entry {
    (sep) => { MenuBarItem::Separator };
    ((doc $id:expr, $lbl:expr, $key:expr, $req:expr, $cmd:expr)) => {
        doc($id, $lbl, $key, $req, $cmd)
    };
    ((custom $id:expr, $lbl:expr, $cmd:expr)) => {
        custom_doc($id, $lbl, $cmd)
    };
    ((export $sfx:expr, $verb:expr, $tgt:expr, $req:expr, $cmd:expr)) => {
        export_item($sfx, $verb, $tgt, $req, $cmd)
    };
    ((sub $id:expr, $lbl:expr => [$($child:tt),* $(,)?])) => {
        MenuBarItem::Submenu { id: $id.into(), label: $lbl.into(), items: vec![$(fmt_entry!($child)),*] }
    };
    ((raw $expr:expr)) => { $expr };
}

fn canonical_format_key(format_id: &FormatId) -> &str {
    match format_id.as_str() {
        "jsonl" => "json_lines",
        other => other,
    }
}

/// Query the built-in plugin ID in the specified format (process-level cache, zero-duplication assembly).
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

/// The focus document format and the menu of available plugins are organized in a dedicated top-level menu located right before the "Help" section (default shortcut table).
///
/// When the document has no focus (`None`) or is focused on a non-document tool page
/// (`FormatId::SETTINGS` / `FormatId::OPEN_FAILURE`), `None` will be returned. Never forge an empty
/// "text" menu.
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

/// Construct the fourth top-level format menu based on the focus document format, plugin contributions, and user shortcut overrides.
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

/// Construct the 4th top-level format menu based on the focus document format, plugin contributions, user shortcut settings, and enabled/disabled plugins.
///
/// If the current format belongs to the plugin in `disabled_plugins`, even if `custom` is `None` or
/// an old contribution is provided, `None` will be returned directly. In no case will it fall back
/// to the hardcoded format menu, causing any disabled plugin menus to remain unremoved.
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
    let zh = is_chinese_strings(strings);
    let pick = |z: &'static str, e: &'static str| if zh { z } else { e };
    let canonical = canonical_format_key(&format);
    let top = |id: &'static str, label: &str, items: Vec<MenuBarItem>| TopLevelMenu {
        id: id.into(),
        label: SharedString::from(label.to_owned()),
        items,
    };

    match canonical {
        id if id == FormatId::SETTINGS.as_str() || id == FormatId::OPEN_FAILURE.as_str() => None,
        id if id == FormatId::MARKDOWN.as_str() => {
            let key = |c| shortcut_for(shortcut_overrides, c);
            Some(top(
                "menu.format.markdown",
                "Markdown",
                fmt_items![
                    (doc "menu.format.insert_resource", pick("插入资源…", "Insert Resource…"), None, Req::Editable, Cmd::InsertResource),
                    sep,
                    (doc "menu.format.focus_mode", &strings.menu_toggle_focus_mode, key(ShortcutCommand::ToggleFocusMode), Req::Always, Cmd::Custom("markdown:toggle_focus_mode".into())),
                    (doc "menu.format.typewriter_mode", &strings.menu_toggle_typewriter_mode, key(ShortcutCommand::ToggleTypewriterMode), Req::Always, Cmd::Custom("markdown:toggle_typewriter_mode".into())),
                    sep,
                    (sub "menu.format.export", strings.menu_export.clone() => [
                        (export "html", &strings.menu_export, &strings.menu_export_html, Req::ExportHtml, Cmd::ExportHtml),
                        (export "pdf", &strings.menu_export, &strings.menu_export_pdf, Req::ExportPdf, Cmd::ExportPdf),
                        (export "image", &strings.menu_export, &strings.menu_export_image, Req::ExportImage, Cmd::ExportImage),
                        (export "typst", &strings.menu_export, &typst_export_i18n(strings, "menu_export_typst"), Req::ExportTypst, Cmd::ExportTypst),
                    ]),
                    (raw export_selection_item(strings)),
                    sep,
                    (raw doc_info_item(strings)),
                ],
            ))
        }
        id if id == FormatId::JSON.as_str() => Some(top(
            "menu.format.json",
            "JSON",
            with_footer(
                fmt_items![
                    (doc "menu.format.structure", pick("实时编辑", "Live"), None, Req::SupportsViewModes, Cmd::ShowStructureView),
                    (doc "menu.format.inspector", pick("检查器", "Inspector"), None, Req::SupportsViewModes, Cmd::ShowStructuredInspector),
                ],
                strings,
                true,
            ),
        )),
        id if id == FormatId::JSON_LINES.as_str() => Some(top(
            "menu.format.jsonl",
            "JSONL",
            with_footer(
                fmt_items![
                    (doc "menu.format.records", pick("实时编辑", "Live"), None, Req::SupportsViewModes, Cmd::ShowStructureView),
                    (doc "menu.format.filter", pick("筛选", "Filter"), None, Req::SupportsViewModes, Cmd::FocusStructuredFilter),
                ],
                strings,
                true,
            ),
        )),
        id if id == FormatId::CSV.as_str() || id == FormatId::TSV.as_str() => {
            let (menu_id, label) = if id == FormatId::CSV.as_str() {
                ("menu.format.csv", "CSV")
            } else {
                ("menu.format.tsv", "TSV")
            };
            Some(top(
                menu_id,
                label,
                with_footer(
                    fmt_items![
                        (doc "menu.format.table", pick("实时编辑", "Live"), None, Req::SupportsViewModes, Cmd::ShowStructureView),
                        (doc "menu.format.filter", pick("筛选", "Filter"), None, Req::SupportsViewModes, Cmd::FocusStructuredFilter),
                        (doc "menu.format.columns", pick("列导航", "Columns"), None, Req::SupportsViewModes, Cmd::FocusStructuredColumns),
                    ],
                    strings,
                    true,
                ),
            ))
        }
        id if id == FormatId::TYPST.as_str() => Some(build_typst_menu(&format, strings, zh)),
        id if id == FormatId::SVG.as_str() || id == FormatId::IMAGE.as_str() => {
            let (menu_id, prefix, label, with_export) = if id == FormatId::SVG.as_str() {
                ("menu.format.svg", "svg", "SVG", true)
            } else {
                ("menu.format.image", "image", pick("图片", "Image"), false)
            };
            let entries = [
                ("zoom_in", pick("放大", "Zoom In"), "media.zoom_in"),
                ("zoom_out", pick("缩小", "Zoom Out"), "media.zoom_out"),
                (
                    "zoom_reset",
                    pick("实际大小 (100%)", "Actual Size (100%)"),
                    "media.zoom_reset",
                ),
                ("fit", pick("适配视图", "Fit View"), "media.fit_width"),
            ]
            .into_iter()
            .map(|(suffix, text, cmd)| {
                custom_doc(format!("menu.format.{prefix}_{suffix}"), text, cmd)
            })
            .collect();
            Some(top(
                menu_id,
                label,
                with_footer(entries, strings, with_export),
            ))
        }
        id if id == FormatId::PDF.as_str() => Some(top(
            "menu.format.pdf",
            "PDF",
            fmt_items![
                (custom "menu.format.pdf_zoom_in", pick("放大", "Zoom In"), "pdf.zoom_in"),
                (custom "menu.format.pdf_zoom_out", pick("缩小", "Zoom Out"), "pdf.zoom_out"),
                (custom "menu.format.pdf_zoom_reset", pick("实际大小 (100%)", "Actual Size (100%)"), "pdf.zoom_reset"),
                (custom "menu.format.pdf_fit_width", pick("适配宽度", "Fit Width"), "pdf.fit_width"),
                (custom "menu.format.pdf_fit_page", pick("适配整页", "Fit Page"), "pdf.fit_page"),
                sep,
                (custom "menu.format.pdf_prev_page", pick("上一页", "Previous Page"), "pdf.prev_page"),
                (custom "menu.format.pdf_next_page", pick("下一页", "Next Page"), "pdf.next_page"),
                sep,
                (doc "menu.format.pdf_find", &strings.preferences_shortcut_find_in_document, None, Req::Searchable, Cmd::Find),
                (doc "menu.format.pdf_outline", &strings.workspace_tab_outline, None, Req::Outline, Cmd::ShowDocumentOutline),
                (raw doc_info_item(strings)),
            ],
        )),
        _ => Some(top(
            "menu.format.text",
            &strings.document_sidebar_text,
            fmt_items![(raw export_selection_item(strings)), sep, (raw doc_info_item(strings))],
        )),
    }
}

fn build_typst_menu(format: &FormatId, strings: &I18nStrings, zh: bool) -> TopLevelMenu {
    let pick = |z: &'static str, e: &'static str| if zh { z } else { e };
    let is_typst = format.as_str() == FormatId::TYPST.as_str();
    let typst_req = if is_typst { Req::Always } else { Req::Never };
    let preview_req = if is_typst {
        Req::SupportsViewModes
    } else {
        Req::Never
    };
    let ins = |sfx: &str, label: &str, cmd: &str| {
        doc(
            format!("menu.format.typst.insert.{sfx}"),
            label,
            None,
            Req::Editable,
            Cmd::Custom(cmd.into()),
        )
    };
    let mode_split = typst_export_i18n(strings, "format_menu_mode_split");
    let mode_source = typst_export_i18n(strings, "format_menu_mode_source");
    let mode_preview = typst_export_i18n(strings, "format_menu_mode_preview");
    let export_svg = typst_export_i18n(strings, "menu_export_svg");

    TopLevelMenu {
        id: "menu.format.typst".into(),
        label: typst_export_i18n(strings, "format_menu_typst_label").into(),
        items: fmt_items![
            (doc "menu.format.typst.mode_split", &mode_split, None, Req::SupportsViewModes, Cmd::SetViewMode("split".into())),
            (doc "menu.format.typst.mode_source", &mode_source, None, Req::SupportsViewModes, Cmd::SetViewMode("source".into())),
            (doc "menu.format.typst.mode_preview", &mode_preview, None, Req::SupportsViewModes, Cmd::SetViewMode("preview".into())),
            sep,
            (doc "menu.format.typst.recompile", pick("重新编译 Typst", "Recompile Typst"), None, preview_req, Cmd::Custom("typst.recompile".into())),
            (doc "menu.format.typst.jump_to_preview", &typst_export_i18n(strings, "action_jump_to_preview"), Some(typst_jump_to_preview_shortcut_display().into()), preview_req, Cmd::Custom("typst.jump_to_preview".into())),
            (doc "menu.format.typst.next_error", pick("下一个错误", "Next Error"), None, typst_req, Cmd::Custom("typst.next_error".into())),
            sep,
            (sub "menu.format.typst.insert", SharedString::from(pick("插入", "Insert")) => [
                (raw ins("heading", pick("标题", "Heading"), "typst.insert.heading")),
                (raw ins("bold", pick("粗体", "Bold"), "typst.insert.bold")),
                (raw ins("italic", pick("斜体", "Italic"), "typst.insert.italic")),
                sep,
                (raw ins("inline_math", pick("行内公式", "Inline Math"), "typst.insert.inline_math")),
                (raw ins("display_math", pick("块级公式", "Display Math"), "typst.insert.display_math")),
                (raw ins("code_block", pick("代码块", "Code Block"), "typst.insert.code_block")),
                sep,
                (raw ins("table", pick("表格", "Table"), "typst.insert.table")),
                (raw ins("image", pick("图片", "Image"), "typst.insert.image")),
                (raw ins("outline", pick("目录", "Table of Contents"), "typst.insert.outline")),
                (raw ins("pagebreak", pick("分页符", "Page Break"), "typst.insert.pagebreak")),
            ]),
            sep,
            (sub "menu.format.export", strings.menu_export.clone() => [
                (doc "menu.format.export.markdown", pick("导出 Markdown (.md)", "Export Markdown (.md)"), None, Req::ExportMarkdown, Cmd::ExportMarkdown),
                (export "pdf", &strings.menu_export, &strings.menu_export_pdf, Req::ExportPdf, Cmd::ExportPdf),
                (export "image", &strings.menu_export, &strings.menu_export_image, Req::ExportImage, Cmd::ExportImage),
                (export "svg", &strings.menu_export, &export_svg, Req::ExportSvg, Cmd::ExportSvg),
            ]),
            (raw export_selection_item(strings)),
            sep,
            (raw doc_info_item(strings)),
        ],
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
            requirement: if *disabled { Req::Never } else { Req::Always },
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

fn with_footer(
    mut items: Vec<MenuBarItem>,
    strings: &I18nStrings,
    with_export_selection: bool,
) -> Vec<MenuBarItem> {
    if with_export_selection {
        items.push(MenuBarItem::Separator);
        items.push(export_selection_item(strings));
    }
    items.push(MenuBarItem::Separator);
    items.push(doc_info_item(strings));
    items
}

fn export_item(suffix: &str, verb: &str, target: &str, req: Req, cmd: Cmd) -> MenuBarItem {
    doc(
        format!("menu.format.export.{suffix}"),
        &format!("{verb} {target}"),
        None,
        req,
        cmd,
    )
}

fn export_selection_item(strings: &I18nStrings) -> MenuBarItem {
    doc(
        "menu.format.export_selection",
        &strings.shell.menu_export_selection,
        None,
        Req::ExportableSelection,
        Cmd::ExportSelection,
    )
}

fn doc_info_item(strings: &I18nStrings) -> MenuBarItem {
    doc(
        "menu.format.document_info",
        &strings.document_sidebar_info,
        None,
        Req::Always,
        Cmd::ShowDocumentInfo,
    )
}

fn custom_doc(id: impl Into<SharedString>, label: &str, command: &str) -> MenuBarItem {
    doc(
        id,
        label,
        None,
        Req::Always,
        Cmd::Custom(command.to_owned()),
    )
}

fn doc(
    id: impl Into<SharedString>,
    label: &str,
    shortcut: Option<SharedString>,
    requirement: Req,
    command: Cmd,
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
