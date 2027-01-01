// @author kongweiguang

//! The "Markdown" top-bar dynamic format menu contribution exclusive to `MarkdownView` (including live focus/typewriter check states and single-point export).

use std::sync::Arc;

use gmark_plugin_sdk::{DocumentCommand, DocumentMenuContribution, DocumentMenuEntry};
use gmark_ui::{
    actions::{ShortcutCommand, format_shortcut_for_display, resolved_active_shortcut_keys},
    i18n::{I18nManager, I18nStrings},
};
use gpui::{App, SharedString};

use super::MarkdownView;

impl MarkdownView {
    /// Build the top-bar menu exclusive to the current Markdown view, reflecting live editing capability, export gating, and focus/typewriter check states.
    #[must_use]
    pub fn document_menu_contribution(&self, cx: &App) -> DocumentMenuContribution {
        let strings = current_i18n(cx);
        let zh = crate::i18n::is_chinese(cx);
        let caps = self.capabilities();
        let editable = caps.editable && !caps.read_only_forced;

        let focus_shortcut = active_shortcut(cx, ShortcutCommand::ToggleFocusMode);
        let typewriter_shortcut = active_shortcut(cx, ShortcutCommand::ToggleTypewriterMode);

        DocumentMenuContribution {
            id: "menu.format.markdown".into(),
            label: "Markdown".into(),
            items: vec![
                action(
                    "menu.format.insert_resource",
                    if zh {
                        "插入资源…".to_owned()
                    } else {
                        "Insert Resource…".to_owned()
                    },
                    None,
                    false,
                    !editable,
                    DocumentCommand::InsertResource,
                ),
                DocumentMenuEntry::Separator,
                action(
                    "menu.format.focus_mode",
                    strings.menu_toggle_focus_mode.clone(),
                    focus_shortcut,
                    self.is_focus_mode(),
                    false,
                    DocumentCommand::Custom("markdown:toggle_focus_mode".to_owned()),
                ),
                action(
                    "menu.format.typewriter_mode",
                    strings.menu_toggle_typewriter_mode.clone(),
                    typewriter_shortcut,
                    self.is_typewriter_mode(),
                    false,
                    DocumentCommand::Custom("markdown:toggle_typewriter_mode".to_owned()),
                ),
                DocumentMenuEntry::Separator,
                DocumentMenuEntry::Submenu {
                    id: "menu.format.export".into(),
                    label: strings.menu_export.clone().into(),
                    items: vec![
                        action(
                            "menu.format.export.html",
                            format!("{} {}", strings.menu_export, strings.menu_export_html),
                            None,
                            false,
                            !caps.can_export_html(),
                            DocumentCommand::ExportHtml,
                        ),
                        action(
                            "menu.format.export.pdf",
                            format!("{} {}", strings.menu_export, strings.menu_export_pdf),
                            None,
                            false,
                            !caps.can_export_pdf(),
                            DocumentCommand::ExportPdf,
                        ),
                        action(
                            "menu.format.export.image",
                            format!("{} {}", strings.menu_export, strings.menu_export_image),
                            None,
                            false,
                            !caps.can_export_image(),
                            DocumentCommand::ExportImage,
                        ),
                        action(
                            "menu.format.export.typst",
                            format!("{} Typst (.typ)", strings.menu_export),
                            None,
                            false,
                            !caps.can_export_typst(),
                            DocumentCommand::ExportTypst,
                        ),
                    ],
                },
                action(
                    "menu.format.export_selection",
                    strings.shell.menu_export_selection.clone(),
                    None,
                    false,
                    !caps.exportable_selection,
                    DocumentCommand::ExportSelection,
                ),
                DocumentMenuEntry::Separator,
                action(
                    "menu.format.document_info",
                    strings.document_sidebar_info.clone(),
                    None,
                    false,
                    false,
                    DocumentCommand::ShowDocumentInfo,
                ),
            ],
        }
    }
}

fn action(
    id: &'static str,
    label: String,
    shortcut: Option<SharedString>,
    checked: bool,
    disabled: bool,
    command: DocumentCommand,
) -> DocumentMenuEntry {
    DocumentMenuEntry::Action {
        id: id.into(),
        label: label.into(),
        shortcut,
        checked,
        command,
        disabled,
    }
}

fn active_shortcut(cx: &App, command: ShortcutCommand) -> Option<SharedString> {
    resolved_active_shortcut_keys(cx, command)
        .first()
        .map(|raw| format_shortcut_for_display(raw).into())
}

fn current_i18n(cx: &App) -> Arc<I18nStrings> {
    cx.try_global::<I18nManager>()
        .map(I18nManager::strings_arc)
        .unwrap_or_else(|| Arc::new(I18nStrings::en_us()))
}
