// @author kongweiguang

//! No path documents are transferred between plugins to Typst for shared lease handover, status bar language selection, and gate access and command rejection testing.

use gmark_config::VisualAccessibilityPreferences;
use gmark_document_core::{FormatId, SourceSelection};
use gmark_plugin_sdk::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, DocumentPluginFactory as _,
};
use gmark_plugin_typst::{TypstDocumentView, TypstPluginFactory, TypstViewMode};
use gmark_ui::{
    i18n::I18nManager, theme::ThemeManager, visual_preferences::VisualPreferencesManager,
};
use gpui::TestAppContext;

/// Initialize the minimum required theme, internationalization settings, and accessibility context for the headless GPUI testing.
fn init_test_app(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        ThemeManager::init(cx);
        I18nManager::init_with_language_id(cx, "en-US");
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
}

#[gpui::test]
fn supports_shared_lease_only_for_typst(_cx: &mut TestAppContext) {
    let factory = TypstPluginFactory::new();
    assert!(factory.supports_shared_lease(&FormatId::TYPST));
    assert!(!factory.supports_shared_lease(&FormatId::MARKDOWN));
}

#[gpui::test]
fn create_item_from_shared_lease_preserves_id_text_dirty_and_undo(cx: &mut TestAppContext) {
    init_test_app(cx);
    let factory = TypstPluginFactory::new();
    let (_, visual_cx) = cx.add_window_view(|_window, _cx| gpui::EmptyView);

    let (orig_id, orig_handle, expected_selection) = visual_cx.update(|window, cx| {
        let initial = factory
            .create_item(
                DocumentOpenRequest::new_untitled(FormatId::TYPST),
                window,
                cx,
            )
            .expect("create untitled typst item");
        let doc_entity = initial
            .view()
            .downcast::<TypstDocumentView>()
            .expect("TypstDocumentView");

        // Write a piece of Typst text to create a dirty state with an undoable history.
        let updated = doc_entity.update(cx, |doc, cx| {
            doc.source_view().update(cx, |src, cx| {
                let ok = src.replace_document_range(0..0, "= Heading\n\nBody", cx);
                assert!(ok, "replace_document_range should succeed");
                let sel = SourceSelection::from_range(2..9, false);
                let _ = src.document().set_selection(sel);
                src.current_source_selection()
            })
        });
        assert!(initial.is_dirty(cx), "edited untitled doc should be dirty");
        let handle = initial
            .shared_text_handle(cx)
            .expect("shared_text_handle must be exposed");
        let doc_id = initial
            .shared_document_id(cx)
            .expect("shared_document_id must exist");
        assert_eq!(doc_id, handle.lock().expect("lock handle").document_id());

        let expected_sel = updated.expect("selection should be readable");
        assert_eq!(initial.current_source_selection(cx), Some(expected_sel));

        (doc_id, handle, expected_sel)
    });

    visual_cx.update(|window, cx| {
        let lease = orig_handle.lease();
        let handoff = factory
            .create_item_from_shared_lease(
                DocumentOpenRequest::new_untitled(FormatId::TYPST),
                lease,
                window,
                cx,
            )
            .expect("create_item_from_shared_lease should succeed");

        assert_eq!(handoff.shared_document_id(cx), Some(orig_id));
        assert!(handoff.is_dirty(cx), "dirty state must survive handoff");

        handoff.restore_source_selection(expected_selection, cx);
        assert_eq!(
            handoff.current_source_selection(cx),
            Some(expected_selection)
        );

        let doc_entity = handoff
            .view()
            .downcast::<TypstDocumentView>()
            .expect("TypstDocumentView");
        let read_text = |doc_entity: &gpui::Entity<TypstDocumentView>, cx: &mut gpui::App| {
            let src = doc_entity.read(cx).source_view().read(cx);
            let bytes = src
                .document()
                .read_range(0..src.document().len())
                .expect("read typst source");
            String::from_utf8(bytes).expect("utf8 typst source")
        };

        let text_before_undo = read_text(&doc_entity, cx);
        assert_eq!(text_before_undo, "= Heading\n\nBody");

        // After the undo operation is performed, the content should return to the initial empty state, indicating that the undo stack is completely preserved.
        let undone = doc_entity.update(cx, |doc, cx| {
            doc.source_view()
                .update(cx, |src, _cx| src.document().undo())
                .expect("undo should succeed")
        });
        assert!(undone, "undo history must survive shared-lease handoff");
        let text_after_undo = read_text(&doc_entity, cx);
        assert_eq!(text_after_undo, "");
    });
}

#[gpui::test]
fn status_bar_and_set_source_language_disabled_across_all_modes(cx: &mut TestAppContext) {
    init_test_app(cx);
    let factory = TypstPluginFactory::new();
    let (_, visual_cx) = cx.add_window_view(|_window, _cx| gpui::EmptyView);

    let item = visual_cx.update(|window, cx| {
        factory
            .create_item(
                DocumentOpenRequest::new_untitled(FormatId::TYPST),
                window,
                cx,
            )
            .expect("create untitled typst item")
    });

    visual_cx.update(|window, cx| {
        for mode in [
            TypstViewMode::Source,
            TypstViewMode::Split,
            TypstViewMode::Preview,
        ] {
            let res = item.dispatch_command(
                DocumentCommand::SetViewMode(mode.as_str().to_owned()),
                window,
                cx,
            );
            assert!(
                matches!(res, CommandDispatchResult::Handled),
                "SetViewMode({mode:?}) should be handled"
            );

            let contrib = item.status_bar_contribution(cx);
            assert!(
                !contrib.can_pick_language,
                "can_pick_language must be false in {mode:?}"
            );

            let lang_res = item.dispatch_command(
                DocumentCommand::SetSourceLanguage("rust".to_owned()),
                window,
                cx,
            );
            assert!(
                matches!(lang_res, CommandDispatchResult::Unsupported(_)),
                "SetSourceLanguage must be Unsupported in {mode:?}, got {lang_res:?}"
            );
        }
    });
}
