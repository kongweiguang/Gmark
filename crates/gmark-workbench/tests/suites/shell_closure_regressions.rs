// @author kongweiguang

//! Shell-closure review regression tests: unfocused untitled-document close `PromptSaveAs`, real reads behind the non-UTF-8 encoding dialog,
//! export-progress concurrent-completion misclose prevention and Escape cancellation, plus Chinese/English status-bar view-mode picker activation detection.

use crate::common;

use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use gmark_document_core::{DocumentCapabilities, DocumentRevision, FormatId, TextEncoding};
use gmark_ui::i18n::I18nStrings;
use gmark_workbench::overlay::is_status_picker_entry_active;
use gmark_workbench::{
    CloseRequestOutcome, CloseStepOutcome, DocumentCommand, ModalDialogState,
    OverlayDismissOutcome, OverlayRequest, PaneItemEvent, PaneSplitDirection, SaveAsPromptRequest,
    Workbench,
};
use gpui::TestAppContext;
use tempfile::tempdir;

use common::{MockDocData, MockPaneItem, init_test_app};

#[gpui::test]
fn close_prompt_save_as_uses_target_document_metadata_and_closes_unsaved_modal(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = tempdir().expect("tempdir");
    let focused_md_path = dir.path().join("focused.md");
    let target_json_path = dir.path().join("draft-saved.json");

    let unfocused_json = MockDocData::new("DraftJson", "{\"a\":1}", None, true);
    let focused_md = MockDocData::new("focused.md", "# Clean", Some(focused_md_path), false);
    let save_as_requests: Arc<Mutex<Vec<SaveAsPromptRequest>>> = Arc::new(Mutex::new(Vec::new()));

    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    visual_cx.update(|window, cx| {
        let json_item = MockPaneItem::create(
            FormatId::JSON,
            DocumentCapabilities::structured(),
            unfocused_json.clone(),
            "source",
            None,
            cx,
        );
        let md_item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            focused_md.clone(),
            "live",
            None,
            cx,
        );
        let log = Arc::clone(&save_as_requests);
        workbench.update(cx, |wb, cx| {
            wb.set_on_save_as_request(Arc::new(move |req, _window, _cx| {
                log.lock().expect("save_as_requests").push(req);
            }));
            let left = wb.focused_pane_id();
            wb.open_item_in_pane(left, json_item.into_any(), true, cx)
                .expect("open unfocused untitled json");
            let (right, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
            wb.open_item_in_pane(right, md_item.into_any(), true, cx)
                .expect("open focused clean md");
            wb.focus_pane(right, window, cx).expect("focus right md");
        });

        let req = workbench.update(cx, |wb, cx| wb.request_close_window(window, cx));
        assert_eq!(req, CloseRequestOutcome::PromptingUser { dirty_count: 1 });
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::UnsavedChanges(_))
        ));

        let step = workbench.update(cx, |wb, cx| wb.confirm_close_save(window, cx));
        assert_eq!(step, CloseStepOutcome::AwaitingUserInput);
        // After invoking the native SaveAs, the underlying UnsavedChanges dialog must be dismissed immediately to prevent duplicate clicks.
        assert!(!workbench.read(cx).overlays().has_modal());
    });

    // The dialog request must actually be handed to the host before simulating the user picking a path.
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        let done = workbench.update(cx, |wb, cx| {
            wb.provide_close_save_as_path(target_json_path.clone(), window, cx)
        });
        assert_eq!(done, CloseStepOutcome::Completed);
    });

    let requests = save_as_requests.lock().expect("save_as_requests");
    assert_eq!(requests.len(), 1);
    assert!(requests[0].is_close_workflow);
    assert_eq!(requests[0].format_id, Some(FormatId::JSON));
    assert_eq!(requests[0].suggested_name, "DraftJson.json");
}

#[gpui::test]
fn encoding_conversion_custom_modal_reads_real_item_encoding(cx: &mut TestAppContext) {
    init_test_app(cx);
    let doc = MockDocData::new(
        "legacy.txt",
        "hello",
        Some(PathBuf::from("legacy.txt")),
        true,
    );
    doc.lock().expect("doc").encoding = TextEncoding::Legacy("GBK".to_owned());

    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual_cx.update(|window, cx| {
        let item = MockPaneItem::create(
            FormatId::PLAIN_TEXT,
            DocumentCapabilities::source_text(),
            doc.clone(),
            "source",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, item.clone().into_any(), true, cx)
                .expect("open legacy item");
            wb.handle_item_event(
                PaneItemEvent::RequestOverlay {
                    item_id: item.item_id,
                    request: OverlayRequest::OpenCustomModal {
                        kind: "encoding_conversion".into(),
                        title: "Encoding".into(),
                        detail: String::new().into(),
                    },
                },
                window,
                cx,
            );
            match wb.overlays().modal() {
                Some(ModalDialogState::EncodingConversion(modal)) => {
                    assert_eq!(modal.encoding, TextEncoding::Legacy("GBK".to_owned()));
                }
                other => panic!("expected EncodingConversion modal, got {other:?}"),
            }
        });
    });
}

#[gpui::test]
fn export_progress_prevents_stale_finish_race_and_cancels_on_escape(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let flag1 = Arc::new(AtomicBool::new(false));
    let flag2 = Arc::new(AtomicBool::new(false));
    let flag3 = Arc::new(AtomicBool::new(false));

    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            // 1. After export #1 is canceled, export #2 starts; the delayed teardown of old task #1 must not wrongly close export #2.
            wb.begin_export_progress("Export 1", Arc::clone(&flag1), cx);
            wb.cancel_active_export(window, cx);
            assert!(flag1.load(Ordering::Acquire));

            wb.begin_export_progress("Export 2", Arc::clone(&flag2), cx);
            assert!(!wb.finish_export_progress(&flag1, window, cx));
            assert!(matches!(
                wb.overlays().modal(),
                Some(ModalDialogState::ExportProgress(_))
            ));
            assert!(!flag2.load(Ordering::Acquire));

            assert!(wb.finish_export_progress(&flag2, window, cx));
            assert!(!wb.overlays().has_modal());

            // 2. When Escape closes the cancelable export-progress window, the cancel token is set synchronously and cancellation is reported.
            wb.begin_export_progress("Export 3", Arc::clone(&flag3), cx);
            let outcome = wb.dismiss_escape(window, cx);
            assert_eq!(outcome, OverlayDismissOutcome::DismissedModal);
            assert!(flag3.load(Ordering::Acquire));
            assert!(!wb.overlays().has_modal());
        });
    });
}

#[test]
fn status_picker_active_detection_supports_both_zh_cn_and_en_us_mode_labels() {
    let zh = I18nStrings::zh_cn();
    let en = I18nStrings::en_us();

    assert!(is_status_picker_entry_active(
        "view_mode",
        "mode-live",
        Some("实时"),
        None,
        &zh
    ));
    assert!(is_status_picker_entry_active(
        "view_mode",
        "mode-source",
        Some("源码"),
        None,
        &zh
    ));
    assert!(is_status_picker_entry_active(
        "view_mode",
        "mode-source",
        Some("分页源码"),
        None,
        &zh
    ));
    assert!(is_status_picker_entry_active(
        "view_mode",
        "mode-split",
        Some("分屏"),
        None,
        &zh
    ));
    assert!(is_status_picker_entry_active(
        "view_mode",
        "mode-split",
        Some("源码与预览"),
        None,
        &zh
    ));
    assert!(is_status_picker_entry_active(
        "view_mode",
        "mode-preview",
        Some("SVG 预览"),
        None,
        &zh
    ));
    assert!(is_status_picker_entry_active(
        "view_mode",
        "mode-structure",
        Some("表格"),
        None,
        &zh
    ));
    assert!(is_status_picker_entry_active(
        "view_mode",
        "mode-structure",
        Some("JSON 图谱"),
        None,
        &zh
    ));
    assert!(is_status_picker_entry_active(
        "view_mode",
        "mode-structure",
        Some("JSONL"),
        None,
        &zh
    ));
    assert!(!is_status_picker_entry_active(
        "view_mode",
        "mode-live",
        Some("源码"),
        None,
        &zh
    ));

    assert!(is_status_picker_entry_active(
        "view_mode",
        "mode-live",
        Some("Live"),
        None,
        &en
    ));
    assert!(is_status_picker_entry_active(
        "view_mode",
        "mode-source",
        Some("Paged Source"),
        None,
        &en
    ));
    assert!(is_status_picker_entry_active(
        "view_mode",
        "mode-split",
        Some("Split"),
        None,
        &en
    ));
    assert!(is_status_picker_entry_active(
        "view_mode",
        "mode-preview",
        Some("SVG Preview"),
        None,
        &en
    ));
    assert!(is_status_picker_entry_active(
        "view_mode",
        "mode-structure",
        Some("Table"),
        None,
        &en
    ));
    assert!(is_status_picker_entry_active(
        "line_ending",
        "line-ending-crlf",
        None,
        Some("CRLF"),
        &zh
    ));
}

/// Reproduce and cover cross-pane encoding confirmation: request, confirmation, and post-focus-switch must all stay locked to the original initiating item and path.
#[gpui::test]
fn encoding_confirmation_request_and_convert_write_only_to_original_pane_target(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = tempdir().expect("tempdir");
    let path_a = dir.path().join("legacy-a.txt");
    let path_b = dir.path().join("legacy-b.txt");
    let doc_a = MockDocData::new("legacy-a.txt", "alpha", Some(path_a.clone()), true);
    let doc_b = MockDocData::new("legacy-b.txt", "beta", Some(path_b.clone()), true);
    {
        let mut a = doc_a.lock().expect("doc_a");
        a.encoding = TextEncoding::Legacy("gbk".to_owned());
        a.revision = DocumentRevision(7);
    }
    {
        let mut b = doc_b.lock().expect("doc_b");
        b.encoding = TextEncoding::Legacy("gbk".to_owned());
        b.revision = DocumentRevision(11);
    }

    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let (item_a, item_b) = visual_cx.update(|window, cx| {
        let item_a = MockPaneItem::create(
            FormatId::PLAIN_TEXT,
            DocumentCapabilities::source_text(),
            doc_a.clone(),
            "source",
            None,
            cx,
        );
        let item_b = MockPaneItem::create(
            FormatId::PLAIN_TEXT,
            DocumentCapabilities::source_text(),
            doc_b.clone(),
            "source",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            let left = wb.focused_pane_id();
            wb.open_item_in_pane(left, item_a.clone().into_any(), true, cx)
                .expect("open A");
            let (right, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
            wb.open_item_in_pane(right, item_b.clone().into_any(), true, cx)
                .expect("open B");
            wb.focus_pane(right, window, cx).expect("focus B");
            // When A's deferred encoding-confirmation request arrives while focus is already on B, the dialog must record A's identity and path.
            wb.handle_item_event(
                PaneItemEvent::RequestOverlay {
                    item_id: item_a.item_id,
                    request: OverlayRequest::OpenCustomModal {
                        kind: "encoding_conversion".into(),
                        title: "Encoding".into(),
                        detail: path_a.display().to_string().into(),
                    },
                },
                window,
                cx,
            );
            match wb.overlays().modal() {
                Some(ModalDialogState::EncodingConversion(modal)) => {
                    assert_eq!(modal.target_path, path_a);
                    assert_eq!(modal.document_id, doc_a.lock().expect("doc_a").document_id);
                    assert_eq!(modal.encoding, TextEncoding::Legacy("gbk".to_owned()));
                }
                other => panic!("expected EncodingConversion modal, got {other:?}"),
            }
            wb.handle_encoding_convert_utf8(window, cx);
        });
        (item_a, item_b)
    });

    visual_cx.read(|_| {
        assert_eq!(
            doc_a.lock().expect("doc_a").saved_targets,
            vec![path_a.clone()]
        );
        assert_eq!(doc_a.lock().expect("doc_a").save_count, 1);
        assert!(doc_b.lock().expect("doc_b").saved_targets.is_empty());
        assert_eq!(doc_b.lock().expect("doc_b").save_count, 0);
        assert_eq!(
            doc_b.lock().expect("doc_b").encoding,
            TextEncoding::Legacy("gbk".to_owned())
        );
        let commands_a = item_a
            .state
            .lock()
            .expect("state")
            .received_commands
            .clone();
        let commands_b = item_b
            .state
            .lock()
            .expect("state")
            .received_commands
            .clone();
        assert!(commands_a.contains(&DocumentCommand::Custom(
            "document:convert_encoding_utf8".to_owned()
        )));
        assert!(!commands_b.contains(&DocumentCommand::Custom(
            "document:convert_encoding_utf8".to_owned()
        )));
    });
    assert_eq!(std::fs::read_to_string(&path_a).expect("read A"), "alpha");
    assert!(!path_b.exists());
}

#[path = "shell_closure_regressions/encoding.rs"]
mod encoding;
