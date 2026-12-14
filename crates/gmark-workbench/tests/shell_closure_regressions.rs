// @author kongweiguang

//! 壳层收口审查回归测试：覆盖非焦点未命名文档关闭 `PromptSaveAs`、非 UTF-8 编码弹窗真实读取、
//! 导出进度并发完成防误关与 Escape 取消、以及中文/英文状态栏视图模式选择器激活判定。

mod common;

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
        // 唤起原生 SaveAs 后必须立即收起底层 UnsavedChanges 弹窗，防止重复点击。
        assert!(!workbench.read(cx).overlays().has_modal());
    });

    // 对话框请求须先实际交给宿主，然后才能模拟用户选定路径。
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
            // 1. 导出 #1 取消后启动导出 #2；旧任务 #1 延迟收尾不得误关导出 #2。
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

            // 2. Escape 关闭可取消导出进度窗时同步置位取消令牌并提示取消。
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

/// 复现并覆盖跨窗格编码确认：请求、确认与切换焦点后都必须锁定原发起条目和路径。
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
            // 焦点已在 B 时收到 A 的延迟编码确认请求，弹窗必须记录 A 的身份与路径。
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

/// 保留原编码、取消与切换焦点都必须保持其他窗格完全不受影响。
#[gpui::test]
fn encoding_confirmation_keep_original_and_cancel_never_touch_focused_other_pane(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = tempdir().expect("tempdir");
    let path_a = dir.path().join("keep-a.txt");
    let path_b = dir.path().join("keep-b.txt");
    let doc_a = MockDocData::new("keep-a.txt", "alpha", Some(path_a.clone()), true);
    let doc_b = MockDocData::new("keep-b.txt", "beta", Some(path_b.clone()), true);
    doc_a.lock().expect("doc_a").encoding = TextEncoding::Legacy("gbk".to_owned());
    doc_b.lock().expect("doc_b").encoding = TextEncoding::Legacy("gbk".to_owned());

    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual_cx.update(|window, cx| {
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

            wb.focus_pane(left, window, cx).expect("focus A");
            wb.handle_item_event(
                PaneItemEvent::RequestOverlay {
                    item_id: item_a.item_id,
                    request: OverlayRequest::OpenCustomModal {
                        kind: "encoding_conversion".into(),
                        title: "Encoding".into(),
                        detail: String::new().into(),
                    },
                },
                window,
                cx,
            );
            wb.focus_pane(right, window, cx).expect("focus B");
            wb.handle_encoding_keep_original(window, cx);
            assert_eq!(
                doc_a.lock().expect("doc_a").saved_targets,
                vec![path_a.clone()]
            );
            assert_eq!(
                doc_a.lock().expect("doc_a").encoding,
                TextEncoding::Legacy("gbk".to_owned())
            );
            assert!(doc_b.lock().expect("doc_b").saved_targets.is_empty());

            // 第二次请求在 B 焦点下取消，不得触发任何落盘。
            wb.handle_item_event(
                PaneItemEvent::RequestOverlay {
                    item_id: item_a.item_id,
                    request: OverlayRequest::OpenCustomModal {
                        kind: "encoding_conversion".into(),
                        title: "Encoding".into(),
                        detail: String::new().into(),
                    },
                },
                window,
                cx,
            );
            assert!(matches!(
                wb.overlays().modal(),
                Some(ModalDialogState::EncodingConversion(_))
            ));
            assert!(wb.dispatch_modal_accessibility_action(0, window, cx));
            assert!(!wb.overlays().has_modal());

            // Escape 取消同样只关闭弹窗，不触碰焦点 B 或原目标 A。
            wb.handle_item_event(
                PaneItemEvent::RequestOverlay {
                    item_id: item_a.item_id,
                    request: OverlayRequest::OpenCustomModal {
                        kind: "encoding_conversion".into(),
                        title: "Encoding".into(),
                        detail: String::new().into(),
                    },
                },
                window,
                cx,
            );
            assert_eq!(
                wb.dismiss_escape(window, cx),
                OverlayDismissOutcome::DismissedModal
            );
            assert!(!wb.overlays().has_modal());
            assert_eq!(doc_a.lock().expect("doc_a").save_count, 1);
            assert_eq!(doc_b.lock().expect("doc_b").save_count, 0);
        });
    });
    assert_eq!(std::fs::read_to_string(&path_a).expect("read A"), "alpha");
    assert!(!path_b.exists());
}

/// 弹窗后正文修订或路径变化时旧确认必须失效；仅修订变化刷新后再次确认才允许落盘。
#[gpui::test]
fn encoding_confirmation_rechecks_revision_and_refreshes_before_write(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = tempdir().expect("tempdir");
    let path_a = dir.path().join("rev-a.txt");
    let path_b = dir.path().join("rev-b.txt");
    let path_moved = dir.path().join("moved-a.txt");
    let doc_a = MockDocData::new("rev-a.txt", "alpha", Some(path_a.clone()), true);
    let doc_b = MockDocData::new("rev-b.txt", "beta", Some(path_b.clone()), true);
    {
        let mut a = doc_a.lock().expect("doc_a");
        a.encoding = TextEncoding::Legacy("gbk".to_owned());
        a.revision = DocumentRevision(5);
    }
    doc_b.lock().expect("doc_b").encoding = TextEncoding::Legacy("gbk".to_owned());

    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual_cx.update(|window, cx| {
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
            wb.open_item_in_pane(right, item_b.into_any(), true, cx)
                .expect("open B");
            wb.focus_pane(left, window, cx).expect("focus A");
            wb.handle_item_event(
                PaneItemEvent::RequestOverlay {
                    item_id: item_a.item_id,
                    request: OverlayRequest::OpenCustomModal {
                        kind: "encoding_conversion".into(),
                        title: "Encoding".into(),
                        detail: String::new().into(),
                    },
                },
                window,
                cx,
            );
            wb.focus_pane(right, window, cx).expect("focus B");
            doc_a.lock().expect("doc_a").revision = DocumentRevision(6);
            wb.handle_encoding_convert_utf8(window, cx);
            assert_eq!(doc_a.lock().expect("doc_a").save_count, 0);
            assert!(matches!(
                wb.overlays().modal(),
                Some(ModalDialogState::EncodingConversion(modal))
                    if modal.target_path == path_a
            ));
            wb.handle_encoding_convert_utf8(window, cx);
            assert_eq!(doc_a.lock().expect("doc_a").save_count, 1);
            assert_eq!(
                doc_a.lock().expect("doc_a").saved_targets,
                vec![path_a.clone()]
            );
        });
    });

    // 路径在弹窗后被改写时必须拒绝旧确认，不能写入旧路径。
    let (workbench2, visual2) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let doc_a2 = MockDocData::new("rev-a.txt", "alpha", Some(path_a.clone()), true);
    doc_a2.lock().expect("doc_a2").encoding = TextEncoding::Legacy("gbk".to_owned());
    doc_a2.lock().expect("doc_a2").revision = DocumentRevision(2);
    visual2.update(|window, cx| {
        let item = MockPaneItem::create(
            FormatId::PLAIN_TEXT,
            DocumentCapabilities::source_text(),
            doc_a2.clone(),
            "source",
            None,
            cx,
        );
        workbench2.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, item.clone().into_any(), true, cx)
                .expect("open A2");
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
            doc_a2.lock().expect("doc_a2").file_path = Some(path_moved.clone());
            wb.handle_encoding_convert_utf8(window, cx);
            assert_eq!(doc_a2.lock().expect("doc_a2").save_count, 0);
            assert!(!wb.overlays().has_modal());
        });
    });
    assert_eq!(std::fs::read_to_string(&path_a).expect("read A"), "alpha");
    assert!(!path_moved.exists());
}

/// 关闭流程的编码确认在焦点切到其他窗格和修订变化后，仍只保存并关闭原目标标签。
#[gpui::test]
fn close_encoding_confirmation_rechecks_and_closes_original_tab_not_focused_pane(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = tempdir().expect("tempdir");
    let path_a = dir.path().join("close-a.txt");
    let path_b = dir.path().join("close-b.txt");
    let doc_a = MockDocData::new("close-a.txt", "alpha", Some(path_a.clone()), true);
    let doc_b = MockDocData::new("close-b.txt", "beta", Some(path_b.clone()), true);
    {
        let mut a = doc_a.lock().expect("doc_a");
        a.encoding = TextEncoding::Legacy("gbk".to_owned());
        a.revision = DocumentRevision(3);
    }
    doc_b.lock().expect("doc_b").encoding = TextEncoding::Legacy("gbk".to_owned());

    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual_cx.update(|window, cx| {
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
            let tab_a = wb
                .open_item_in_pane(left, item_a.into_any(), true, cx)
                .expect("open A");
            let (right, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
            wb.open_item_in_pane(right, item_b.into_any(), true, cx)
                .expect("open B");
            assert_eq!(
                wb.request_close_tab(left, tab_a, window, cx),
                CloseRequestOutcome::PromptingUser { dirty_count: 1 }
            );
            assert_eq!(
                wb.confirm_close_save(window, cx),
                CloseStepOutcome::AwaitingUserInput
            );
            wb.focus_pane(right, window, cx).expect("focus B");
            doc_a.lock().expect("doc_a").revision = DocumentRevision(4);
            wb.handle_encoding_convert_utf8(window, cx);
            assert_eq!(doc_a.lock().expect("doc_a").save_count, 0);
            assert!(matches!(
                wb.overlays().modal(),
                Some(ModalDialogState::EncodingConversion(modal))
                    if modal.target_path == path_a
            ));
            assert!(
                wb.pane_tree()
                    .pane(left)
                    .is_some_and(|pane| pane.tabs().len() == 1)
            );

            wb.handle_encoding_convert_utf8(window, cx);
            assert_eq!(doc_a.lock().expect("doc_a").save_count, 1);
            assert_eq!(
                doc_a.lock().expect("doc_a").saved_targets,
                vec![path_a.clone()]
            );
            assert_eq!(doc_b.lock().expect("doc_b").save_count, 0);
            assert!(wb.pane_tree().tab(left, tab_a).is_none());
            assert!(
                wb.pane_tree()
                    .pane(right)
                    .is_some_and(|pane| pane.tabs().len() == 1)
            );
        });
    });
    assert_eq!(std::fs::read_to_string(&path_a).expect("read A"), "alpha");
    assert!(!path_b.exists());
}

/// 宿主另存为路径选定后命中编码门禁时，必须绑定原条目与选定新路径而非当前焦点。
#[gpui::test]
fn save_as_encoding_confirmation_writes_original_item_to_selected_target(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = tempdir().expect("tempdir");
    let path_a = dir.path().join("sa-a.txt");
    let path_b = dir.path().join("sa-b.txt");
    let path_saved = dir.path().join("sa-new.txt");
    let doc_a = MockDocData::new("sa-a.txt", "alpha", Some(path_a), true);
    let doc_b = MockDocData::new("sa-b.txt", "beta", Some(path_b), true);
    {
        let mut a = doc_a.lock().expect("doc_a");
        a.encoding = TextEncoding::Legacy("gbk".to_owned());
        a.revision = DocumentRevision(2);
    }
    doc_b.lock().expect("doc_b").encoding = TextEncoding::Legacy("gbk".to_owned());

    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual_cx.update(|window, cx| {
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
            wb.open_item_in_pane(right, item_b.into_any(), true, cx)
                .expect("open B");
            wb.focus_pane(right, window, cx).expect("focus B");
            wb.open_encoding_confirmation_for_item(
                item_a.into_any(),
                path_saved.clone(),
                TextEncoding::Legacy("gbk".to_owned()),
                cx,
            );
            wb.handle_encoding_convert_utf8(window, cx);
        });
    });
    assert_eq!(
        doc_a.lock().expect("doc_a").saved_targets,
        vec![path_saved.clone()]
    );
    assert_eq!(
        doc_a.lock().expect("doc_a").encoding,
        TextEncoding::Utf8 { bom: false }
    );
    assert!(doc_b.lock().expect("doc_b").saved_targets.is_empty());
    assert_eq!(
        std::fs::read_to_string(&path_saved).expect("read saved"),
        "alpha"
    );
}
