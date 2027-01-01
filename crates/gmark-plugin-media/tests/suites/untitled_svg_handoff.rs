// @author kongweiguang

//! Regression tests for untitled SVG creation, shared-lease handoff (lossless cross-plugin switching), status-bar language-picker gating, and command rejection.

#[allow(dead_code)]
use crate::common;

use gmark_document_core::{
    DocumentViewId, FormatId, SourceAffinity, SourceAnchor, SourceSelection,
};
use gmark_plugin_media::{MediaPluginFactory, SvgDocumentView, SvgViewMode};
use gmark_plugin_sdk::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, DocumentPluginFactory,
};
use gmark_plugin_source::SharedSourceDocument;
use gmark_ui::i18n::I18nManager;
use gpui::TestAppContext;

fn read_handle_text(handle: &gmark_document_runtime::DocumentHandle) -> String {
    let controller = handle.lock().expect("lock document handle");
    let snap = controller.session().store.snapshot();
    let bytes = snap.read_range(0..snap.len()).expect("read snapshot bytes");
    String::from_utf8(bytes).expect("utf-8 document text")
}

#[test]
fn media_factory_supports_shared_lease_only_for_svg() {
    let factory = MediaPluginFactory::new();
    assert!(factory.supports_shared_lease(&FormatId::SVG));
    assert!(!factory.supports_shared_lease(&FormatId::IMAGE));
    assert!(!factory.supports_shared_lease(&FormatId::OPEN_FAILURE));
}

#[gpui::test]
async fn untitled_svg_creation_exposes_localized_title_and_shared_text_handle(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let factory = MediaPluginFactory::new();
    let (_, visual) = cx.add_window_view(|_, cx| {
        let _ = cx;
        gpui::EmptyView
    });

    visual.update(|window, cx| {
        let mut req = DocumentOpenRequest::new_untitled(FormatId::SVG);
        req.initial_view = Some(DocumentViewId::source());
        let item = factory
            .create_item(req, window, cx)
            .expect("create untitled SVG item");

        assert_eq!(item.format_id(), FormatId::SVG);
        assert_eq!(item.file_path(cx), None);
        assert_eq!(item.title(cx).as_ref(), "Untitled.svg");
        assert!(item.title(cx).contains(".svg"));
        assert!(!item.is_dirty(cx));
        assert!(!item.is_recovery_forced_save_as(cx));
        assert!(
            item.commit_recovery_format_rebind(&FormatId::SVG, None, "source", cx)
                .is_ok()
        );

        let doc = item
            .view()
            .downcast::<SvgDocumentView>()
            .expect("untitled SVG must create SvgDocumentView");
        assert_eq!(doc.read(cx).mode(), SvgViewMode::Source);

        let shared_handle = item
            .shared_text_handle(cx)
            .expect("untitled SVG must expose shared_text_handle");
        assert_eq!(
            item.shared_document_id(cx),
            Some(shared_handle.lock().expect("lock").document_id())
        );

        let selection = SourceSelection {
            anchor: SourceAnchor::new(0, SourceAffinity::Before),
            head: SourceAnchor::new(5, SourceAffinity::After),
        };
        let source = doc.read(cx).source_view().clone();
        source
            .read(cx)
            .document()
            .replace_range(0..0, "<svg></svg>")
            .expect("edit untitled SVG");
        assert!(item.is_dirty(cx));
        assert_eq!(read_handle_text(&shared_handle), "<svg></svg>");

        item.restore_source_selection(selection, cx);
        assert_eq!(item.current_source_selection(cx), Some(selection));

        // Switching to the Chinese locale localizes both the title and source-mode label.
        I18nManager::init_with_language_id(cx, "zh-CN");
        assert_eq!(item.title(cx).as_ref(), "未命名.svg");
        assert_eq!(
            item.status_bar_contribution(cx).mode_label.as_deref(),
            Some("源码")
        );
    });
}

#[gpui::test]
async fn create_item_from_shared_lease_preserves_identity_text_dirty_and_undo(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let factory = MediaPluginFactory::new();
    let (_, visual) = cx.add_window_view(|_, _cx| gpui::EmptyView);

    let (mut shared_doc, _probe) =
        SharedSourceDocument::new_untitled(FormatId::SVG, "<svg/>").expect("new untitled doc");
    shared_doc
        .replace_range(0..6, "<svg width=\"24\" height=\"24\"></svg>")
        .expect("apply edit to shared doc");
    let expected_doc_id = shared_doc.document_id().expect("document id");
    let expected_text = "<svg width=\"24\" height=\"24\"></svg>".to_owned();
    assert!(shared_doc.is_dirty());

    let (_handle, lease, _view_id) = shared_doc
        .take_detached_parts()
        .expect("detach shared lease");

    // Non-SVG formats must explicitly reject shared-lease takeover.
    let reject_lease = _handle.lease();
    visual.update(|window, cx| {
        let img_req = DocumentOpenRequest::new_untitled(FormatId::IMAGE);
        assert!(
            factory
                .create_item_from_shared_lease(img_req, reject_lease, window, cx)
                .is_err()
        );
    });

    visual.update(|window, cx| {
        let mut req = DocumentOpenRequest::new_untitled(FormatId::SVG);
        req.initial_view = Some(DocumentViewId::split());
        let item = factory
            .create_item_from_shared_lease(req, lease, window, cx)
            .expect("adopt shared lease as SVG document");

        assert_eq!(item.format_id(), FormatId::SVG);
        assert_eq!(item.shared_document_id(cx), Some(expected_doc_id));
        assert!(item.is_dirty(cx));
        let handle = item
            .shared_text_handle(cx)
            .expect("adopted SVG exposes shared text handle");
        assert_eq!(read_handle_text(&handle), expected_text);

        let doc = item
            .view()
            .downcast::<SvgDocumentView>()
            .expect("SvgDocumentView");
        assert_eq!(doc.read(cx).mode(), SvgViewMode::Split);

        // Verify the undo stack is fully preserved: one undo returns to the initial text and restores a clean state.
        let undone = doc
            .read(cx)
            .source_view()
            .read(cx)
            .document()
            .undo()
            .expect("undo on adopted lease");
        assert!(undone, "undo stack must survive shared-lease handoff");
        assert_eq!(read_handle_text(&handle), "<svg/>");
        assert!(!item.is_dirty(cx));
    });
}

#[gpui::test]
async fn svg_status_bar_and_set_source_language_are_locked_in_all_three_modes(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let factory = MediaPluginFactory::new();
    let (_, visual) = cx.add_window_view(|_, _cx| gpui::EmptyView);

    visual.update(|window, cx| {
        let item = factory
            .create_item(DocumentOpenRequest::new_untitled(FormatId::SVG), window, cx)
            .expect("create untitled SVG");

        for (mode_arg, expected_mode_label) in [
            ("source", "Source"),
            ("split", "Split"),
            ("preview", "SVG Preview"),
        ] {
            assert_eq!(
                item.dispatch_command(
                    DocumentCommand::SetViewMode(mode_arg.to_owned()),
                    window,
                    cx
                ),
                CommandDispatchResult::Handled
            );
            let status = item.status_bar_contribution(cx);
            assert!(
                !status.can_pick_language,
                "can_pick_language must be false in SVG {mode_arg} mode"
            );
            assert_eq!(
                status.mode_label.as_deref(),
                Some(expected_mode_label),
                "unexpected mode_label in SVG {mode_arg} mode"
            );
            let res = item.dispatch_command(
                DocumentCommand::SetSourceLanguage("rust".to_owned()),
                window,
                cx,
            );
            assert!(
                matches!(res, CommandDispatchResult::Unsupported(_)),
                "SetSourceLanguage must return Unsupported in SVG {mode_arg} mode, got {res:?}"
            );
        }
    });
}
