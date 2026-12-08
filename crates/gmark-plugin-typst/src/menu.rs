// @author kongweiguang

//! Localized (`zh-CN` / `en-US`) top-level Typst format menu contribution for `Workbench`.

use gmark_document_core::DocumentCapabilities;
use gmark_plugin_sdk::{DocumentCommand, DocumentMenuContribution, DocumentMenuEntry};
use gpui::{App, SharedString};

use crate::document::TypstViewMode;
use crate::i18n::TypstStrings;

/// Builds the top-level `"Typst"` menu with View Modes, Preview Zoom, Export (`PDF`/`PNG`/`SVG`/`Selection`),
/// and Document Navigation entries.
#[must_use]
pub fn build_typst_menu_contribution(
    active_mode: TypstViewMode,
    can_preview: bool,
    caps: DocumentCapabilities,
    cx: &App,
) -> DocumentMenuContribution {
    let strings = TypstStrings::for_app(cx);
    let base = strings.base();

    let mode_item = |id: &'static str, label: SharedString, mode: TypstViewMode| {
        let disabled = mode != TypstViewMode::Source && !can_preview;
        DocumentMenuEntry::Action {
            id: id.into(),
            label,
            shortcut: None,
            checked: active_mode == mode,
            command: DocumentCommand::SetViewMode(mode.as_str().to_owned()),
            disabled,
        }
    };

    let custom_item = |id: &'static str, label: SharedString, cmd: &'static str, disabled: bool| {
        DocumentMenuEntry::Action {
            id: id.into(),
            label,
            shortcut: None,
            checked: false,
            command: DocumentCommand::Custom(cmd.to_owned()),
            disabled,
        }
    };

    let export_item =
        |id: &'static str, label: SharedString, command: DocumentCommand, enabled: bool| {
            DocumentMenuEntry::Action {
                id: id.into(),
                label,
                shortcut: None,
                checked: false,
                command,
                disabled: !enabled,
            }
        };

    let zoom_disabled = !can_preview || active_mode == TypstViewMode::Source;

    DocumentMenuContribution {
        id: "menu.format.typst".into(),
        label: "Typst".into(),
        items: vec![
            mode_item(
                "menu.format.typst_mode_split",
                strings.mode_split_label(),
                TypstViewMode::Split,
            ),
            mode_item(
                "menu.format.typst_mode_source",
                strings.mode_source_label(),
                TypstViewMode::Source,
            ),
            mode_item(
                "menu.format.typst_mode_preview",
                strings.mode_preview_label(),
                TypstViewMode::Preview,
            ),
            DocumentMenuEntry::Separator,
            custom_item(
                "menu.format.typst_zoom_in",
                strings.zoom_in_label(),
                "typst.zoom_in",
                zoom_disabled,
            ),
            custom_item(
                "menu.format.typst_zoom_out",
                strings.zoom_out_label(),
                "typst.zoom_out",
                zoom_disabled,
            ),
            custom_item(
                "menu.format.typst_zoom_reset",
                strings.actual_size_label(),
                "typst.zoom_reset",
                zoom_disabled,
            ),
            custom_item(
                "menu.format.typst_fit_width",
                strings.fit_width_label(),
                "typst.fit_width",
                zoom_disabled,
            ),
            custom_item(
                "menu.format.typst_fit_page",
                strings.fit_page_label(),
                "typst.fit_page",
                zoom_disabled,
            ),
            DocumentMenuEntry::Separator,
            export_item(
                "menu.format.typst_export_pdf",
                strings.menu_export_pdf(),
                DocumentCommand::ExportPdf,
                caps.can_export_pdf(),
            ),
            export_item(
                "menu.format.typst_export_png",
                strings.menu_export_png(),
                DocumentCommand::ExportImage,
                caps.can_export_image(),
            ),
            export_item(
                "menu.format.typst_export_svg",
                strings.menu_export_svg(),
                DocumentCommand::ExportSvg,
                caps.can_export_svg(),
            ),
            export_item(
                "menu.format.typst_export_selection",
                strings.menu_export_selection(),
                DocumentCommand::ExportSelection,
                caps.exportable_selection,
            ),
            DocumentMenuEntry::Separator,
            DocumentMenuEntry::Action {
                id: "menu.format.typst_outline".into(),
                label: base.workspace_tab_outline.clone().into(),
                shortcut: None,
                checked: false,
                command: DocumentCommand::ShowDocumentOutline,
                disabled: !caps.outline,
            },
            DocumentMenuEntry::Action {
                id: "menu.format.document_info".into(),
                label: base.document_sidebar_info.clone().into(),
                shortcut: None,
                checked: false,
                command: DocumentCommand::ShowDocumentInfo,
                disabled: false,
            },
        ],
    }
}
