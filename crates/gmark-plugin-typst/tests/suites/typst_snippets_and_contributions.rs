// @author kongweiguang

//! Integration tests for Typst user snippet menu entries, snippet forwarding to
//! `SourceSurfaceView`, and `TypstPluginFactory::command_contributions()`.

use std::sync::Arc;

use gmark_config::{SnippetEntry, SnippetScope, SnippetSpec, VisualAccessibilityPreferences};
use gmark_document_core::{DocumentCapabilities, FormatId, SourceSelection};
use gmark_plugin_sdk::{
    CommandDispatchResult, DocumentCommand, DocumentMenuEntry, DocumentOpenRequest,
    DocumentPluginFactory as _, PluginId,
};
use gmark_plugin_source::{SOURCE_INSERT_SNIPPET_COMMAND_PREFIX, SourceSnippetProvider};
use gmark_plugin_typst::menu::build_typst_menu_contribution_with_snippets;
use gmark_plugin_typst::{
    TYPST_PLUGIN_ID, TypstDocumentView, TypstPluginFactory, TypstViewMode,
    build_typst_menu_contribution,
};
use gmark_ui::{
    i18n::I18nManager, theme::ThemeManager, visual_preferences::VisualPreferencesManager,
};
use gpui::TestAppContext;

fn init_test_app(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        ThemeManager::init(cx);
        I18nManager::init_with_language_id(cx, "en-US");
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
}

fn make_typst_snippet(id: &str, title: &str, body: &str) -> SnippetEntry {
    SnippetEntry {
        pack_id: "academic".to_owned(),
        pack_name: "Academic".to_owned(),
        qualified_id: format!("academic/{id}"),
        spec: Arc::new(SnippetSpec {
            id: id.to_owned(),
            title: title.to_owned(),
            description: None,
            aliases: Vec::new(),
            scopes: vec![SnippetScope::Typst],
            languages: Vec::new(),
            body: body.to_owned(),
            icon: None,
        }),
    }
}

fn find_insert_items(menu: &gmark_plugin_sdk::DocumentMenuContribution) -> &[DocumentMenuEntry] {
    menu.items
        .iter()
        .find_map(|entry| match entry {
            DocumentMenuEntry::Submenu { id, items, .. } if id == "menu.format.typst_insert" => {
                Some(items.as_slice())
            }
            _ => None,
        })
        .expect("Insert submenu must exist")
}

#[gpui::test]
fn typst_menu_appends_user_snippets_under_separator(cx: &mut TestAppContext) {
    init_test_app(cx);
    let snippet = make_typst_snippet("theorem", "Theorem Box", "#theorem[${1:Statement}]");

    cx.update(|cx| {
        let caps = DocumentCapabilities::typst_document();
        let baseline = build_typst_menu_contribution(TypstViewMode::Split, true, false, caps, cx);
        let base_items = find_insert_items(&baseline);

        let with_snippets = build_typst_menu_contribution_with_snippets(
            TypstViewMode::Split,
            true,
            false,
            caps,
            std::slice::from_ref(&snippet),
            cx,
        );
        let items = find_insert_items(&with_snippets);
        assert_eq!(items.len(), base_items.len() + 2);
        assert!(matches!(
            items[base_items.len()],
            DocumentMenuEntry::Separator
        ));
        match &items[base_items.len() + 1] {
            DocumentMenuEntry::Action {
                id,
                label,
                command,
                disabled,
                ..
            } => {
                assert_eq!(
                    id.as_ref(),
                    "menu.format.typst_insert_snippet.academic/theorem"
                );
                assert_eq!(label.as_ref(), "Theorem Box");
                assert_eq!(
                    *command,
                    DocumentCommand::Custom(format!(
                        "{SOURCE_INSERT_SNIPPET_COMMAND_PREFIX}academic/theorem"
                    ))
                );
                assert!(!disabled);
            }
            other => panic!("expected Action menu entry, got {other:?}"),
        }

        // Default `build_typst_menu_contribution` reads SourceSnippetProvider automatically.
        SourceSnippetProvider::set_entries(vec![snippet.clone()], cx);
        let auto_menu =
            build_typst_menu_contribution(TypstViewMode::Preview, true, false, caps, cx);
        let auto_items = find_insert_items(&auto_menu);
        assert_eq!(auto_items.len(), base_items.len() + 2);
        match auto_items.last().expect("user snippet item") {
            DocumentMenuEntry::Action { disabled, .. } => {
                assert!(
                    disabled,
                    "snippet menu entry must be disabled in Preview mode"
                );
            }
            other => panic!("expected disabled Action, got {other:?}"),
        }
    });
}

#[gpui::test]
fn typst_forwards_source_insert_snippet_and_guards_preview_mode(cx: &mut TestAppContext) {
    init_test_app(cx);
    let factory = TypstPluginFactory::new();
    let snippet = make_typst_snippet("callout", "Callout", "#callout[${1:Note}]: $SELECTION");

    let (_, visual_cx) = cx.add_window_view(|_window, _cx| gpui::EmptyView);
    let item = visual_cx.update(|window, cx| {
        SourceSnippetProvider::set_entries(vec![snippet], cx);
        factory
            .create_item(
                DocumentOpenRequest::new_untitled(FormatId::TYPST),
                window,
                cx,
            )
            .expect("create untitled typst doc")
    });

    visual_cx.update(|window, cx| {
        let doc = item
            .view()
            .downcast::<TypstDocumentView>()
            .expect("TypstDocumentView");

        // Seed text and select part of it inside the embedded SourceSurfaceView.
        let src = doc.read(cx).source_view().clone();
        src.update(cx, |src, cx| {
            assert!(src.replace_document_range(0..0, "说明文字", cx));
            let end = "说明文字".len() as u64;
            src.document()
                .set_selection(SourceSelection::from_range(0..end, false))
                .expect("select chinese text");
        });

        // Forward `source:insert_snippet:*` command through Typst pane handle.
        let cmd = format!("{SOURCE_INSERT_SNIPPET_COMMAND_PREFIX}academic/callout");
        assert_eq!(
            item.dispatch_command(DocumentCommand::Custom(cmd.clone()), window, cx),
            CommandDispatchResult::Handled
        );

        let (text, selected) = src.read_with(cx, |src, cx| {
            let bytes = src
                .document()
                .read_range(0..src.document().len())
                .expect("read typst source");
            let text = String::from_utf8(bytes).expect("utf8 typst source");
            let selected = src.selected_text_snapshot(cx).unwrap_or_default();
            (text, selected)
        });
        assert_eq!(text, "#callout[Note]: 说明文字");
        assert_eq!(selected, "Note");

        // Reject snippet insertion while in Preview mode.
        doc.update(cx, |doc, cx| {
            doc.set_mode(TypstViewMode::Preview, Some(window), cx);
        });
        assert!(matches!(
            item.dispatch_command(DocumentCommand::Custom(cmd), window, cx),
            CommandDispatchResult::Unsupported(_)
        ));
    });
}

#[test]
fn typst_factory_command_contributions_are_scoped_to_typst() {
    let factory = TypstPluginFactory::new();
    let contributions = factory.command_contributions();
    let ids: Vec<&str> = contributions.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "typst.recompile",
            "typst.jump_to_preview",
            "typst.next_error",
        ]
    );
    for contrib in contributions {
        assert_eq!(contrib.plugin_id, Some(PluginId::new(TYPST_PLUGIN_ID)));
        assert_eq!(contrib.format_ids, vec![FormatId::TYPST]);
        assert_eq!(
            contrib.command,
            DocumentCommand::Custom(contrib.id.as_str().to_owned())
        );
    }
}

#[gpui::test]
fn typst_rejects_markdown_only_snippet_and_checks_builtin_budget(cx: &mut TestAppContext) {
    init_test_app(cx);
    let factory = TypstPluginFactory::new();
    let md_only = SnippetEntry {
        pack_id: "notes".to_owned(),
        pack_name: "Notes".to_owned(),
        qualified_id: "notes.md_only".to_owned(),
        spec: Arc::new(SnippetSpec {
            id: "md_only".to_owned(),
            title: "MD Only".to_owned(),
            description: None,
            aliases: Vec::new(),
            scopes: vec![SnippetScope::Markdown],
            languages: Vec::new(),
            body: "## Heading".to_owned(),
            icon: None,
        }),
    };

    let (_, visual_cx) = cx.add_window_view(|_window, _cx| gpui::EmptyView);
    let item = visual_cx.update(|window, cx| {
        SourceSnippetProvider::set_entries(vec![md_only], cx);
        factory
            .create_item(
                DocumentOpenRequest::new_untitled(FormatId::TYPST),
                window,
                cx,
            )
            .expect("create untitled typst doc")
    });

    visual_cx.update(|window, cx| {
        let cmd = format!("{SOURCE_INSERT_SNIPPET_COMMAND_PREFIX}notes.md_only");
        assert!(matches!(
            item.dispatch_command(DocumentCommand::Custom(cmd), window, cx),
            CommandDispatchResult::Unsupported(_)
        ));
    });

    let err = gmark_plugin_typst::document::TypstSnippetKind::Bold.try_expand("abcdef", 4);
    assert!(err.is_err(), "built-in Typst snippet must enforce budget");
}
