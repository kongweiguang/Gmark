// @author kongweiguang

//! Contribution to the exclusive "Text" dynamic format menu at the top of the text and source plugins (only available when the text/source documents are actually opened).

use std::sync::Arc;

use gmark_document_core::DocumentCapabilities;
use gmark_plugin_sdk::{DocumentCommand, DocumentMenuContribution, DocumentMenuEntry};
use gmark_ui::i18n::{I18nManager, I18nStrings};
use gpui::App;

/// Construct a "Text" top-level menu for the current source/source text view, supporting the export of actual selections and document information.
#[must_use]
pub(crate) fn build_source_menu_contribution(
    caps: DocumentCapabilities,
    cx: &App,
) -> DocumentMenuContribution {
    let strings = current_i18n(cx);
    DocumentMenuContribution {
        id: "menu.format.text".into(),
        label: strings.document_sidebar_text.clone().into(),
        items: vec![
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
    }
}

fn current_i18n(cx: &App) -> Arc<I18nStrings> {
    cx.try_global::<I18nManager>()
        .map(I18nManager::strings_arc)
        .unwrap_or_else(|| Arc::new(I18nStrings::en_us()))
}
