// @author kongweiguang

//! Top-bar dynamic format menu contributions specific to media items (SVG / bitmap images / open-failure pages).

use std::sync::Arc;

use gmark_document_core::DocumentCapabilities;
use gmark_plugin_sdk::{DocumentCommand, DocumentMenuContribution, DocumentMenuEntry};
use gmark_ui::i18n::{I18nManager, I18nStrings};
use gpui::App;

use super::MediaPaneItemKind;

/// Build the fourth top-level format menu from media item type and live capabilities; open-failure pages return `None` instead of faking a format menu.
#[must_use]
pub(super) fn build_media_menu_contribution(
    kind: &MediaPaneItemKind,
    caps: DocumentCapabilities,
    cx: &App,
) -> Option<DocumentMenuContribution> {
    let strings = current_i18n(cx);
    let zh = crate::i18n::current_locale(cx).is_zh();
    match kind {
        MediaPaneItemKind::OpenFailure(_) => None,
        MediaPaneItemKind::Svg(_) | MediaPaneItemKind::SvgDocument { .. } => {
            Some(DocumentMenuContribution {
                id: "menu.format.svg".into(),
                label: "SVG".into(),
                items: vec![
                    zoom_action(
                        "menu.format.svg_zoom_in",
                        if zh { "放大" } else { "Zoom In" },
                        "media.zoom_in",
                    ),
                    zoom_action(
                        "menu.format.svg_zoom_out",
                        if zh { "缩小" } else { "Zoom Out" },
                        "media.zoom_out",
                    ),
                    zoom_action(
                        "menu.format.svg_zoom_reset",
                        if zh {
                            "实际大小 (100%)"
                        } else {
                            "Actual Size (100%)"
                        },
                        "media.zoom_reset",
                    ),
                    zoom_action(
                        "menu.format.svg_fit",
                        if zh { "适配视图" } else { "Fit View" },
                        "media.fit_width",
                    ),
                    DocumentMenuEntry::Separator,
                    DocumentMenuEntry::Action {
                        id: "menu.format.export_selection".into(),
                        label: strings.shell.menu_export_selection.clone().into(),
                        shortcut: None,
                        checked: false,
                        command: DocumentCommand::ExportSelection,
                        disabled: !caps.exportable_selection,
                    },
                    DocumentMenuEntry::Separator,
                    DocumentMenuEntry::Action {
                        id: "menu.format.document_info".into(),
                        label: strings.document_sidebar_info.clone().into(),
                        shortcut: None,
                        checked: false,
                        command: DocumentCommand::ShowDocumentInfo,
                        disabled: false,
                    },
                ],
            })
        }
        MediaPaneItemKind::Image(_) => Some(DocumentMenuContribution {
            id: "menu.format.image".into(),
            label: if zh { "图片" } else { "Image" }.into(),
            items: vec![
                zoom_action(
                    "menu.format.image_zoom_in",
                    if zh { "放大" } else { "Zoom In" },
                    "media.zoom_in",
                ),
                zoom_action(
                    "menu.format.image_zoom_out",
                    if zh { "缩小" } else { "Zoom Out" },
                    "media.zoom_out",
                ),
                zoom_action(
                    "menu.format.image_zoom_reset",
                    if zh {
                        "实际大小 (100%)"
                    } else {
                        "Actual Size (100%)"
                    },
                    "media.zoom_reset",
                ),
                zoom_action(
                    "menu.format.image_fit",
                    if zh { "适配视图" } else { "Fit View" },
                    "media.fit_width",
                ),
                DocumentMenuEntry::Separator,
                DocumentMenuEntry::Action {
                    id: "menu.format.document_info".into(),
                    label: strings.document_sidebar_info.clone().into(),
                    shortcut: None,
                    checked: false,
                    command: DocumentCommand::ShowDocumentInfo,
                    disabled: false,
                },
            ],
        }),
    }
}

fn zoom_action(
    id: &'static str,
    label: &'static str,
    custom_cmd: &'static str,
) -> DocumentMenuEntry {
    DocumentMenuEntry::Action {
        id: id.into(),
        label: label.into(),
        shortcut: None,
        checked: false,
        command: DocumentCommand::Custom(custom_cmd.to_owned()),
        disabled: false,
    }
}

fn current_i18n(cx: &App) -> Arc<I18nStrings> {
    cx.try_global::<I18nManager>()
        .map(I18nManager::strings_arc)
        .unwrap_or_else(|| Arc::new(I18nStrings::en_us()))
}
