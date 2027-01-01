// @author kongweiguang

use super::*;

/// Keep-original-encoding, cancellation, and focus switching must all leave the other panes completely unaffected.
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

            // Canceling the second request while focus is on B must not trigger any disk write.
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

            // Escape cancellation likewise only closes the dialog, touching neither focus-B nor the original target A.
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

/// When the body revision or path changes after the dialog opens, stale confirmations must be invalidated; only re-confirming after a revision-change refresh may write to disk.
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

    // If the path is rewritten after the dialog opens, stale confirmations must be rejected and must not write to the old path.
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

/// In the close flow, encoding confirmation must still save and close only the original target tab even after focus switches to another pane and revisions change.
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

/// When the host-picked Save-As path hits the encoding gate, it must bind to the original item and the newly picked path rather than the current focus.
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
