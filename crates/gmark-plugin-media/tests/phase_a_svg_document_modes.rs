// @author kongweiguang

//! Phase A 外部测试：`gmark-plugin-media` 原生 SVG 三模式（`Source` / `Split` / `Preview`）、
//! `SplitViewHost` 比例持久化、单租约不变量与 `export_payload` 路由。

#[allow(dead_code)]
mod common;

use gmark_application::OpenEntryPoint;
use gmark_document_core::{DocumentMode, FormatId, SourceSelection};
use gmark_plugin_media::{MediaPluginFactory, SvgViewMode};
use gmark_plugin_sdk::{
    CommandDispatchResult, DetachGuard, DocumentCommand, DocumentOpenRequest,
    DocumentPluginFactory as _, ExportPayload, SPLIT_VIEW_MAX_RATIO,
};
use gpui::TestAppContext;

const SAMPLE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80" viewBox="0 0 120 80">
  <rect width="120" height="80" fill="#224466"/>
  <circle cx="60" cy="40" r="24" fill="#ffcc00"/>
</svg>
"##;

#[gpui::test]
fn svg_document_supports_three_modes_split_host_ratio_and_export_payload(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let svg_path = dir.path().join("diagram.svg");
    std::fs::write(&svg_path, SAMPLE_SVG).expect("write svg");

    let factory = MediaPluginFactory::new();
    let (_, visual_cx) = cx.add_window_view(|_window, _cx| gpui::EmptyView);

    let item = visual_cx.update(|window, cx| {
        factory
            .create_item(
                DocumentOpenRequest::for_path(
                    FormatId::SVG,
                    svg_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                window,
                cx,
            )
            .expect("open svg document item")
    });

    visual_cx.update(|window, cx| {
                // Default mode is Preview, exposing Source / Split / Preview via available_modes.
                assert_eq!(item.format_id(), FormatId::SVG);
                assert_eq!(item.active_mode(cx), Some(DocumentMode::Preview));
                let modes: Vec<DocumentMode> = item
                    .available_modes(cx)
                    .into_iter()
                    .map(|opt| opt.mode)
                    .collect();
                assert_eq!(
                    modes,
                    vec![
                        DocumentMode::Source,
                        DocumentMode::Split,
                        DocumentMode::Preview,
                    ]
                );

                // In Preview mode, export_payload returns None and editing is disabled.
                assert!(!item.capabilities(cx).editable);
                assert_eq!(item.export_payload(true, cx), None);
                assert_eq!(item.export_payload(false, cx), None);

                // Switch in-place to Split -> uses SplitViewHost with clamped ratio persistence.
                assert_eq!(
                    item.dispatch_command(
                        DocumentCommand::SetViewMode("split".to_owned()),
                        window,
                        cx,
                    ),
                    CommandDispatchResult::Handled
                );
                assert_eq!(item.active_mode(cx), Some(DocumentMode::Split));
                assert!(item.capabilities(cx).editable);

                let doc_entity = item
                    .view()
                    .downcast::<gmark_plugin_media::SvgDocumentView>()
                    .expect("SvgDocumentView");
                doc_entity.update(cx, |doc, cx| {
                    assert_eq!(doc.mode(), SvgViewMode::Split);
                    doc.set_split_ratio(0.92, cx);
                    assert!((doc.split_ratio(cx) - SPLIT_VIEW_MAX_RATIO).abs() < 0.001);
                    doc.set_split_ratio(0.62, cx);
                });
                let serialized = item.serialize_view_state(cx);
                assert_eq!(serialized.view_mode.as_deref(), Some("split"));
                assert!((serialized.split_ratio.expect("split ratio") - 0.62).abs() < 0.001);

                // Selecting text in Source/Split surfaces PlainText export_payload.
                let source_entity = doc_entity.read(cx).source_view().clone();
                source_entity.update(cx, |src, _cx| {
                    src.document()
                        .set_selection(SourceSelection::from_range(0..4, false))
                        .expect("select <svg");
                });
                assert_eq!(
                    item.export_payload(true, cx),
                    Some(ExportPayload::PlainText("<svg".to_owned()))
                );
                assert_eq!(item.export_payload(false, cx), None);

                // Switch to Source and cycle via ToggleViewMode.
                assert_eq!(
                    item.dispatch_command(
                        DocumentCommand::SetViewMode("source".to_owned()),
                        window,
                        cx,
                    ),
                    CommandDispatchResult::Handled
                );
                assert_eq!(item.active_mode(cx), Some(DocumentMode::Source));
                assert_eq!(item.can_detach(cx), DetachGuard::Allowed);

                assert_eq!(
                    item.dispatch_command(DocumentCommand::ToggleViewMode, window, cx),
                    CommandDispatchResult::Handled
                );
                assert_eq!(item.active_mode(cx), Some(DocumentMode::Split));

                // Forking preserves shared DocumentId and keeps independent per-view mode.
                let forked = item.fork_view(window, cx).expect("fork svg view");
                assert_eq!(forked.shared_document_id(cx), item.shared_document_id(cx));
                assert_eq!(forked.active_mode(cx), Some(DocumentMode::Split));
                assert_eq!(
                    forked.dispatch_command(
                        DocumentCommand::SetViewMode("preview".to_owned()),
                        window,
                        cx,
                    ),
                    CommandDispatchResult::Handled
                );
                assert_eq!(forked.active_mode(cx), Some(DocumentMode::Preview));
                assert_eq!(item.active_mode(cx), Some(DocumentMode::Split));
    });
}
