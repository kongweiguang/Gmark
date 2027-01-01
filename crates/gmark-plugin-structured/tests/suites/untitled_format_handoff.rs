// @author kongweiguang

//! 未命名文档跨插件格式切换（Wave 3 Lane 3B）回归测试：
//! - `supports_shared_lease` 仅对 JSON / JSONL / CSV / TSV 返回 `true`；
//! - `create_item_from_shared_lease` 保留空文本（不注入 `"{}\n"`）、Unicode/CRLF/BOM、
//!   `DocumentId` 与撤销栈；
//! - `status_bar_contribution` 在全部 4 种模式下禁用语言选择器，且在纯投影模式下禁用源码专属控件；
//! - `SetSourceLanguage` 在全部 4 种模式下显式返回 `Unsupported`；
//! - `has_pending_inline_edit` 只读准确反映三种结构化子域的行内编辑状态。

use crate::common;

use gmark_document_core::{FormatId, SourceAnchor, SourceSelection};
use gmark_plugin_sdk::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, DocumentPluginFactory as _,
    PaneItemHandle as _,
};
use gmark_plugin_source::SharedSourceDocument;
use gmark_plugin_structured::{
    StructuredOpenOptions, StructuredPluginFactory, StructuredViewMode, TabularCellCoord,
};
use gpui::{App, TestAppContext};

use common::init_test_app;

fn read_all_bytes(doc: &SharedSourceDocument) -> Vec<u8> {
    let snap = doc.snapshot().expect("snapshot");
    snap.read_range(0..snap.len()).expect("read_all_bytes")
}

fn handle_document_id(
    handle: &gmark_document_runtime::DocumentHandle,
) -> gmark_document_runtime::DocumentId {
    handle.lock().expect("lock document handle").document_id()
}

fn read_handle_bytes(handle: &gmark_document_runtime::DocumentHandle) -> Vec<u8> {
    let controller = handle.lock().expect("lock document handle");
    let snap = controller.session().snapshot();
    snap.read_range(0..snap.len()).expect("read_all_bytes")
}

fn read_item_bytes(item: &gmark_plugin_sdk::AnyPaneItem, cx: &App) -> Vec<u8> {
    let handle = item.shared_text_handle(cx).expect("shared text handle");
    read_handle_bytes(&handle)
}

#[test]
fn supports_shared_lease_only_for_structured_formats() {
    let factory = StructuredPluginFactory::new(StructuredOpenOptions::default());
    for format in [
        FormatId::JSON,
        FormatId::JSON_LINES,
        FormatId::CSV,
        FormatId::TSV,
    ] {
        assert!(
            factory.supports_shared_lease(&format),
            "expected supports_shared_lease=true for {format}"
        );
    }
    for format in [FormatId::MARKDOWN, FormatId::PLAIN_TEXT] {
        assert!(
            !factory.supports_shared_lease(&format),
            "expected supports_shared_lease=false for {format}"
        );
    }
}

#[gpui::test]
fn create_item_from_shared_lease_preserves_empty_bytes_and_rejects_unsupported(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let factory = StructuredPluginFactory::new(StructuredOpenOptions::default());
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);

    visual_cx.update(|window, cx| {
        for format in [
            FormatId::JSON,
            FormatId::JSON_LINES,
            FormatId::CSV,
            FormatId::TSV,
        ] {
            let (source_doc, _) =
                SharedSourceDocument::new_untitled(FormatId::PLAIN_TEXT, "").expect("untitled");
            let doc_id = source_doc.document_id().expect("document id");
            let lease = source_doc.handle().lease();
            drop(source_doc);

            let item = factory
                .create_item_from_shared_lease(
                    DocumentOpenRequest::new_untitled(format.clone()),
                    lease,
                    window,
                    cx,
                )
                .expect("create item from shared lease");

            assert_eq!(item.shared_document_id(cx), Some(doc_id));
            assert_eq!(
                item.shared_text_handle(cx).map(|h| handle_document_id(&h)),
                Some(doc_id)
            );
            assert_eq!(
                read_item_bytes(&item, cx),
                b"",
                "must preserve empty bytes for {format} without injecting default body"
            );
        }

        // 不支持的格式必须显式返回 Err，避免静默丢弃租约。
        for unsupported in [FormatId::MARKDOWN, FormatId::PLAIN_TEXT] {
            let (source_doc, _) =
                SharedSourceDocument::new_untitled(FormatId::PLAIN_TEXT, "hello").expect("doc");
            let lease = source_doc.handle().lease();
            assert!(
                factory
                    .create_item_from_shared_lease(
                        DocumentOpenRequest::new_untitled(unsupported.clone()),
                        lease,
                        window,
                        cx,
                    )
                    .is_err(),
                "expected Err for unsupported format {unsupported}"
            );
        }
    });
}

#[gpui::test]
fn create_item_from_shared_lease_preserves_unicode_crlf_bom_selection_and_undo(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let factory = StructuredPluginFactory::new(StructuredOpenOptions::default());
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);

    let initial = "\u{feff}{\"title\":\"初始\"}\r\n";
    let updated = "\u{feff}{\"title\":\"已修改\"}\r\n";

    visual_cx.update(|window, cx| {
        // 先以空文档创建再写入含 BOM + Unicode + CRLF 的原始字节，避免构造器归一化影响断言基线。
        let (source_doc, _) =
            SharedSourceDocument::new_untitled(FormatId::PLAIN_TEXT, "").expect("untitled");
        let original_id = source_doc.document_id().expect("document id");
        source_doc
            .replace_range(0..0, initial)
            .expect("insert initial bytes");
        let after_initial = read_all_bytes(&source_doc);
        assert_eq!(after_initial, initial.as_bytes());
        source_doc
            .replace_range(0..after_initial.len() as u64, updated)
            .expect("edit before handoff");
        assert_eq!(read_all_bytes(&source_doc), updated.as_bytes());
        let lease = source_doc.handle().lease();
        drop(source_doc);

        let item = factory
            .create_item_from_shared_lease(
                DocumentOpenRequest::new_untitled(FormatId::JSON),
                lease,
                window,
                cx,
            )
            .expect("handoff to json");

        assert_eq!(item.shared_document_id(cx), Some(original_id));
        assert_eq!(read_item_bytes(&item, cx), updated.as_bytes());

        // 选区恢复往返验证（含超出文档长度时的钳制安全性）。
        let target_selection = SourceSelection {
            anchor: SourceAnchor::new(3, gmark_document_core::SourceAffinity::After),
            head: SourceAnchor::new(10, gmark_document_core::SourceAffinity::After),
        };
        item.restore_source_selection(target_selection, cx);
        assert_eq!(item.current_source_selection(cx), Some(target_selection));

        // 撤销必须回退到交接前的原始 Unicode + CRLF + BOM 文本。
        let undo_result = item.dispatch_command(DocumentCommand::Undo, window, cx);
        assert_eq!(undo_result, CommandDispatchResult::Handled);
        assert_eq!(read_item_bytes(&item, cx), after_initial);
    });
}

#[gpui::test]
fn status_bar_and_set_source_language_are_blocked_in_all_four_modes(cx: &mut TestAppContext) {
    init_test_app(cx);
    let factory = StructuredPluginFactory::new(StructuredOpenOptions::default());
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);

    let all_modes = [
        StructuredViewMode::Live,
        StructuredViewMode::Source,
        StructuredViewMode::Split,
        StructuredViewMode::Preview,
    ];

    visual_cx.update(|window, cx| {
        let handle = factory
            .create_structured_handle(DocumentOpenRequest::new_untitled(FormatId::JSON), cx)
            .expect("open untitled json");

        for mode in all_modes {
            let set_res = handle.dispatch_command(
                DocumentCommand::SetViewMode(mode.as_str().to_owned()),
                window,
                cx,
            );
            assert_eq!(set_res, CommandDispatchResult::Handled);

            let status = handle.status_bar_contribution(cx);
            assert!(
                !status.can_pick_language,
                "can_pick_language must be false in {mode:?}"
            );
            if !matches!(mode, StructuredViewMode::Source | StructuredViewMode::Split) {
                assert!(
                    !status.can_toggle_soft_wrap,
                    "can_toggle_soft_wrap must be false in {mode:?}"
                );
                assert!(
                    !status.can_toggle_read_only,
                    "can_toggle_read_only must be false in {mode:?}"
                );
            }

            let lang_res = handle.dispatch_command(
                DocumentCommand::SetSourceLanguage("rust".to_owned()),
                window,
                cx,
            );
            assert!(
                matches!(lang_res, CommandDispatchResult::Unsupported(_)),
                "SetSourceLanguage must return Unsupported in {mode:?}, got {lang_res:?}"
            );
        }
    });
}

#[gpui::test]
fn has_pending_inline_edit_reflects_each_structured_domain(cx: &mut TestAppContext) {
    init_test_app(cx);
    let factory = StructuredPluginFactory::new(StructuredOpenOptions::default());
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);

    visual_cx.update(|window, cx| {
        // 1. JSON Graph
        let (json_doc, _) =
            SharedSourceDocument::new_untitled(FormatId::JSON, "{\"k\":\"v\"}\n").expect("json");
        let json_lease = json_doc.handle().lease();
        let json_any = factory
            .create_item_from_shared_lease(
                DocumentOpenRequest::new_untitled(FormatId::JSON),
                json_lease,
                window,
                cx,
            )
            .expect("json handoff");
        assert!(!json_any.has_pending_inline_edit(cx));
        let json_view = json_any
            .view()
            .downcast::<gmark_plugin_structured::StructuredSurfaceView>()
            .expect("structured surface view");
        let first_node_id = json_view
            .read(cx)
            .json_graph_state()
            .expect("json graph state")
            .nodes()
            .first()
            .expect("root node")
            .id
            .clone();
        json_view.update(cx, |view, cx| {
            view.begin_json_graph_edit_for(&first_node_id, Some(window), cx);
        });
        assert!(json_any.has_pending_inline_edit(cx));
        // 再次探测不得自动提交或取消。
        assert!(json_any.has_pending_inline_edit(cx));
        json_view.update(cx, |view, cx| {
            view.cancel_json_graph_edit(cx);
        });
        assert!(!json_any.has_pending_inline_edit(cx));
        drop(json_doc);

        // 2. Tabular (CSV)
        let (csv_doc, _) =
            SharedSourceDocument::new_untitled(FormatId::CSV, "a,b\n1,2\n").expect("csv doc");
        let csv_lease = csv_doc.handle().lease();
        let csv_any = factory
            .create_item_from_shared_lease(
                DocumentOpenRequest::new_untitled(FormatId::CSV),
                csv_lease,
                window,
                cx,
            )
            .expect("csv handoff");
        assert!(!csv_any.has_pending_inline_edit(cx));
        let csv_view = csv_any
            .view()
            .downcast::<gmark_plugin_structured::StructuredSurfaceView>()
            .expect("structured surface view");
        csv_view.update(cx, |view, cx| {
            assert!(view.begin_tabular_cell_edit(
                TabularCellCoord {
                    record: Some(0),
                    column: 0,
                },
                Some(window),
                cx,
            ));
        });
        assert!(csv_any.has_pending_inline_edit(cx));
        assert!(csv_any.has_pending_inline_edit(cx));
        csv_view.update(cx, |view, cx| {
            view.set_view_mode(StructuredViewMode::Preview, cx);
        });
        assert!(!csv_any.has_pending_inline_edit(cx));
        drop(csv_doc);

        // 3. JSON Lines
        let (jsonl_doc, _) =
            SharedSourceDocument::new_untitled(FormatId::JSON_LINES, "{\"id\":1}\n")
                .expect("jsonl doc");
        let jsonl_lease = jsonl_doc.handle().lease();
        let jsonl_any = factory
            .create_item_from_shared_lease(
                DocumentOpenRequest::new_untitled(FormatId::JSON_LINES),
                jsonl_lease,
                window,
                cx,
            )
            .expect("jsonl handoff");
        assert!(!jsonl_any.has_pending_inline_edit(cx));
        let jsonl_view = jsonl_any
            .view()
            .downcast::<gmark_plugin_structured::StructuredSurfaceView>()
            .expect("structured surface view");
        jsonl_view.update(cx, |view, cx| {
            assert!(view.begin_jsonl_record_edit(0, Some(window), cx));
        });
        assert!(jsonl_any.has_pending_inline_edit(cx));
        assert!(jsonl_any.has_pending_inline_edit(cx));
        jsonl_view.update(cx, |view, cx| {
            view.set_view_mode(StructuredViewMode::Preview, cx);
        });
        assert!(!jsonl_any.has_pending_inline_edit(cx));
        drop(jsonl_doc);
    });
}
