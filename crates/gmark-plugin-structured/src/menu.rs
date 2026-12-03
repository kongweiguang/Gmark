// @author kongweiguang

//! 结构化数据插件（JSON / JSONL / CSV / TSV）顶栏专属动态格式菜单贡献。

use std::sync::Arc;

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_plugin_sdk::{DocumentCommand, DocumentMenuContribution, DocumentMenuEntry};
use gmark_ui::i18n::{I18nManager, I18nStrings};
use gpui::App;

/// 按结构化文档格式与实时能力构造第 4 顶级格式菜单，使「导出选区」由 `exportable_selection` 真实门禁。
#[must_use]
pub(crate) fn build_structured_menu_contribution(
    format_id: &FormatId,
    caps: DocumentCapabilities,
    cx: &App,
) -> DocumentMenuContribution {
    let strings = current_i18n(cx);
    let zh = strings.menu_file == "文件";
    let mode_disabled = !caps.supports_view_modes;
    let export_sel_disabled = !caps.exportable_selection;

    let (id, label, mut items) = match format_id.as_str() {
        "json" => (
            "menu.format.json",
            "JSON",
            vec![
                action(
                    "menu.format.structure",
                    if zh { "实时编辑" } else { "Live" },
                    mode_disabled,
                    DocumentCommand::ShowStructureView,
                ),
                action(
                    "menu.format.inspector",
                    if zh { "检查器" } else { "Inspector" },
                    mode_disabled,
                    DocumentCommand::ShowStructuredInspector,
                ),
            ],
        ),
        "json_lines" | "jsonl" => (
            "menu.format.jsonl",
            "JSONL",
            vec![
                action(
                    "menu.format.records",
                    if zh { "实时编辑" } else { "Live" },
                    mode_disabled,
                    DocumentCommand::ShowStructureView,
                ),
                action(
                    "menu.format.filter",
                    if zh { "筛选" } else { "Filter" },
                    mode_disabled,
                    DocumentCommand::FocusStructuredFilter,
                ),
            ],
        ),
        "tsv" => (
            "menu.format.tsv",
            "TSV",
            delimited_items(zh, mode_disabled),
        ),
        _ => (
            "menu.format.csv",
            "CSV",
            delimited_items(zh, mode_disabled),
        ),
    };

    items.push(DocumentMenuEntry::Separator);
    items.push(action(
        "menu.format.export_selection",
        strings.shell.menu_export_selection.as_str(),
        export_sel_disabled,
        DocumentCommand::ExportSelection,
    ));
    items.push(DocumentMenuEntry::Separator);
    items.push(action(
        "menu.format.document_info",
        strings.document_sidebar_info.as_str(),
        false,
        DocumentCommand::ShowDocumentInfo,
    ));

    DocumentMenuContribution {
        id: id.into(),
        label: label.into(),
        items,
    }
}

fn delimited_items(zh: bool, mode_disabled: bool) -> Vec<DocumentMenuEntry> {
    vec![
        action(
            "menu.format.table",
            if zh { "实时编辑" } else { "Live" },
            mode_disabled,
            DocumentCommand::ShowStructureView,
        ),
        action(
            "menu.format.filter",
            if zh { "筛选" } else { "Filter" },
            mode_disabled,
            DocumentCommand::FocusStructuredFilter,
        ),
        action(
            "menu.format.columns",
            if zh { "列导航" } else { "Columns" },
            mode_disabled,
            DocumentCommand::FocusStructuredColumns,
        ),
    ]
}

fn action(
    id: &'static str,
    label: &str,
    disabled: bool,
    command: DocumentCommand,
) -> DocumentMenuEntry {
    DocumentMenuEntry::Action {
        id: id.into(),
        label: label.to_owned().into(),
        shortcut: None,
        checked: false,
        command,
        disabled,
    }
}

fn current_i18n(cx: &App) -> Arc<I18nStrings> {
    cx.try_global::<I18nManager>()
        .map(I18nManager::strings_arc)
        .unwrap_or_else(|| Arc::new(I18nStrings::en_us()))
}
