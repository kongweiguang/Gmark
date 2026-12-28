// @author kongweiguang

//! Localized (`zh-CN` / `en-US`) top-level Typst format menu contribution for `Workbench`.

use gmark_config::{SnippetEntry, SnippetScope};
use gmark_document_core::DocumentCapabilities;
use gmark_plugin_sdk::{DocumentCommand, DocumentMenuContribution, DocumentMenuEntry};
use gmark_plugin_source::{SOURCE_INSERT_SNIPPET_COMMAND_PREFIX, SourceSnippetProvider};
use gmark_ui::actions::typst_jump_to_preview_shortcut_display;
use gpui::{App, SharedString};

use crate::document::TypstViewMode;
use crate::i18n::TypstStrings;

/// Builds the top-level `"Typst"` menu with View & Compile, Insert submenu, Zoom & Page submenu,
/// Convert & Export (`Markdown`/`PDF`/`PNG`/`SVG`/`Selection`), Outline, and Document Info.
///
/// Automatically appends any Typst-scoped snippets registered in [`SourceSnippetProvider`].
#[must_use]
pub fn build_typst_menu_contribution(
    active_mode: TypstViewMode,
    can_preview: bool,
    has_diagnostics: bool,
    caps: DocumentCapabilities,
    cx: &App,
) -> DocumentMenuContribution {
    let user_snippets = SourceSnippetProvider::entries_for_scope(SnippetScope::Typst, None, cx);
    build_typst_menu_contribution_with_snippets(
        active_mode,
        can_preview,
        has_diagnostics,
        caps,
        &user_snippets,
        cx,
    )
}

/// Builds the top-level `"Typst"` menu with optional declarative user Typst snippets appended
/// under a separator in the Insert submenu.
#[must_use]
pub fn build_typst_menu_contribution_with_snippets(
    active_mode: TypstViewMode,
    can_preview: bool,
    has_diagnostics: bool,
    caps: DocumentCapabilities,
    user_snippets: &[SnippetEntry],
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

    let preview_disabled = !can_preview || active_mode == TypstViewMode::Source;
    let insert_disabled = active_mode == TypstViewMode::Preview || !caps.editable;

    let mut insert_items = vec![
        custom_item(
            "menu.format.typst_insert_heading",
            strings.menu_insert_heading(),
            "typst.insert.heading",
            insert_disabled,
        ),
        custom_item(
            "menu.format.typst_insert_bold",
            strings.menu_insert_bold(),
            "typst.insert.bold",
            insert_disabled,
        ),
        custom_item(
            "menu.format.typst_insert_italic",
            strings.menu_insert_italic(),
            "typst.insert.italic",
            insert_disabled,
        ),
        DocumentMenuEntry::Separator,
        custom_item(
            "menu.format.typst_insert_inline_math",
            strings.menu_insert_inline_math(),
            "typst.insert.inline_math",
            insert_disabled,
        ),
        custom_item(
            "menu.format.typst_insert_display_math",
            strings.menu_insert_display_math(),
            "typst.insert.display_math",
            insert_disabled,
        ),
        custom_item(
            "menu.format.typst_insert_code_block",
            strings.menu_insert_code_block(),
            "typst.insert.code_block",
            insert_disabled,
        ),
        DocumentMenuEntry::Separator,
        custom_item(
            "menu.format.typst_insert_table",
            strings.menu_insert_table(),
            "typst.insert.table",
            insert_disabled,
        ),
        custom_item(
            "menu.format.typst_insert_image",
            strings.menu_insert_image(),
            "typst.insert.image",
            insert_disabled,
        ),
        custom_item(
            "menu.format.typst_insert_outline",
            strings.menu_insert_outline(),
            "typst.insert.outline",
            insert_disabled,
        ),
        custom_item(
            "menu.format.typst_insert_pagebreak",
            strings.menu_insert_pagebreak(),
            "typst.insert.pagebreak",
            insert_disabled,
        ),
    ];
    if !user_snippets.is_empty() {
        insert_items.push(DocumentMenuEntry::Separator);
        for entry in user_snippets {
            insert_items.push(DocumentMenuEntry::Action {
                id: format!("menu.format.typst_insert_snippet.{}", entry.qualified_id).into(),
                label: entry.spec.title.clone().into(),
                shortcut: None,
                checked: false,
                command: DocumentCommand::Custom(format!(
                    "{SOURCE_INSERT_SNIPPET_COMMAND_PREFIX}{}",
                    entry.qualified_id
                )),
                disabled: insert_disabled,
            });
        }
    }

    let insert_submenu = DocumentMenuEntry::Submenu {
        id: "menu.format.typst_insert".into(),
        label: strings.menu_insert_submenu(),
        items: insert_items,
    };

    let preview_submenu = DocumentMenuEntry::Submenu {
        id: "menu.format.typst_preview".into(),
        label: strings.menu_preview_submenu(),
        items: vec![
            custom_item(
                "menu.format.typst_zoom_in",
                strings.zoom_in_label(),
                "typst.zoom_in",
                preview_disabled,
            ),
            custom_item(
                "menu.format.typst_zoom_out",
                strings.zoom_out_label(),
                "typst.zoom_out",
                preview_disabled,
            ),
            custom_item(
                "menu.format.typst_zoom_reset",
                strings.actual_size_label(),
                "typst.zoom_reset",
                preview_disabled,
            ),
            DocumentMenuEntry::Separator,
            custom_item(
                "menu.format.typst_fit_width",
                strings.fit_width_label(),
                "typst.fit_width",
                preview_disabled,
            ),
            custom_item(
                "menu.format.typst_fit_page",
                strings.fit_page_label(),
                "typst.fit_page",
                preview_disabled,
            ),
            DocumentMenuEntry::Separator,
            custom_item(
                "menu.format.typst_prev_page",
                strings.prev_page_label(),
                "typst.prev_page",
                preview_disabled,
            ),
            custom_item(
                "menu.format.typst_next_page",
                strings.next_page_label(),
                "typst.next_page",
                preview_disabled,
            ),
        ],
    };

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
                "menu.format.typst_recompile",
                strings.recompile_label(),
                "typst.recompile",
                !can_preview,
            ),
            DocumentMenuEntry::Action {
                id: "menu.format.typst_jump_to_preview".into(),
                label: strings.jump_to_preview_label(),
                shortcut: Some(typst_jump_to_preview_shortcut_display().into()),
                checked: false,
                command: DocumentCommand::Custom("typst.jump_to_preview".to_owned()),
                disabled: !can_preview || active_mode == TypstViewMode::Preview,
            },
            custom_item(
                "menu.format.typst_next_error",
                strings.next_error_label(),
                "typst.next_error",
                !has_diagnostics,
            ),
            DocumentMenuEntry::Separator,
            insert_submenu,
            preview_submenu,
            DocumentMenuEntry::Separator,
            export_item(
                "menu.format.typst_export_markdown",
                strings.menu_export_markdown(),
                DocumentCommand::ExportMarkdown,
                caps.can_export_markdown(),
            ),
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
