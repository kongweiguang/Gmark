// @author kongweiguang

use super::*;

/// 可编辑目标的合并与落盘不被同文档纯预览兄弟窗格阻断，但未确认编码/IME 仍保护合并。
#[gpui::test]
fn preview_sibling_allows_editable_target_while_encoding_and_ime_still_block_merge(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("shared-preview.md");
    let doc = MockDocData::new(
        "shared-preview.md",
        "alpha\nbeta\n",
        Some(path.clone()),
        true,
    );
    let document_id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeDiffHost::new(document_id, path, None));
    install_diff_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));

    let (editable, preview) = visual.update(|_window, cx| {
        let editable = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&doc),
            "live",
            None,
            cx,
        );
        let preview = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&doc),
            "preview",
            None,
            cx,
        );
        preview.state.lock().expect("state").edit_block = Some(DocumentEditBlock::ReadOnly);
        workbench.update(cx, |workbench, cx| {
            let pane = workbench.focused_pane_id();
            workbench
                .open_item_in_pane(pane, editable.clone().into_any(), true, cx)
                .expect("open editable");
            workbench
                .open_item_in_pane(pane, preview.clone().into_any(), false, cx)
                .expect("open preview");
        });
        (editable, preview)
    });
    open_external_conflict_event(&workbench, &editable, visual);
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let incoming = visual
        .debug_bounds("wb-diff-keep-incoming")
        .expect("keep incoming");
    visual.simulate_click(incoming.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });

    preview.state.lock().expect("state").edit_block = Some(DocumentEditBlock::EncodingLocked);
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let apply = visual.debug_bounds("wb-diff-apply").expect("apply");
    visual.simulate_click(apply.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert_eq!(host.apply_calls.load(Ordering::Acquire), 0);
        let (_, message) = workbench
            .read(cx)
            .last_notice()
            .cloned()
            .expect("encoding sibling notice");
        assert!(message.to_ascii_lowercase().contains("encoding"));
    });

    preview.state.lock().expect("state").edit_block = Some(DocumentEditBlock::ActiveIme);
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let apply = visual.debug_bounds("wb-diff-apply").expect("apply");
    visual.simulate_click(apply.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert_eq!(host.apply_calls.load(Ordering::Acquire), 0);
        let (_, message) = workbench
            .read(cx)
            .last_notice()
            .cloned()
            .expect("ime sibling notice");
        assert!(message.to_ascii_lowercase().contains("ime"));
    });

    preview.state.lock().expect("state").edit_block = Some(DocumentEditBlock::ReadOnly);
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let apply = visual.debug_bounds("wb-diff-apply").expect("enabled apply");
    visual.simulate_click(apply.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|_window, _cx| {
        assert_eq!(host.apply_calls.load(Ordering::Acquire), 1);
    });

    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let write = visual.debug_bounds("wb-diff-write").expect("enabled write");
    visual.simulate_click(write.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert_eq!(host.write_calls.load(Ordering::Acquire), 1);
        assert!(!workbench.read(cx).overlays().has_modal());
    });
}

/// 目标视图只读时即使同文档存在可编辑兄弟视图，合并与覆盖也必须被拒绝。
#[gpui::test]
fn readonly_target_blocks_merge_and_overwrite_even_with_editable_sibling(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("shared-readonly-target.md");
    let doc = MockDocData::new(
        "shared-readonly-target.md",
        "alpha\nbeta\n",
        Some(path.clone()),
        true,
    );
    let document_id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeDiffHost::new(document_id, path, None));
    install_diff_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));

    let (editable, readonly_target) = visual.update(|_window, cx| {
        let editable = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&doc),
            "live",
            None,
            cx,
        );
        let readonly_target = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&doc),
            "preview",
            None,
            cx,
        );
        readonly_target.state.lock().expect("state").edit_block = Some(DocumentEditBlock::ReadOnly);
        workbench.update(cx, |workbench, cx| {
            let pane = workbench.focused_pane_id();
            workbench
                .open_item_in_pane(pane, editable.clone().into_any(), true, cx)
                .expect("open editable");
            workbench
                .open_item_in_pane(pane, readonly_target.clone().into_any(), false, cx)
                .expect("open readonly target");
        });
        (editable, readonly_target)
    });
    open_external_conflict_event(&workbench, &readonly_target, visual);
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let incoming = visual
        .debug_bounds("wb-diff-keep-incoming")
        .expect("keep incoming");
    visual.simulate_click(incoming.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let apply = visual.debug_bounds("wb-diff-apply").expect("apply");
    visual.simulate_click(apply.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert_eq!(host.apply_calls.load(Ordering::Acquire), 0);
        let (_, message) = workbench
            .read(cx)
            .last_notice()
            .cloned()
            .expect("readonly target merge notice");
        assert!(message.to_ascii_lowercase().contains("read-only"));
        assert!(workbench.read(cx).overlays().modal().is_some());
    });

    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let overwrite = visual.debug_bounds("wb-diff-overwrite").expect("overwrite");
    visual.simulate_click(overwrite.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert_eq!(host.write_calls.load(Ordering::Acquire), 0);
        let (_, message) = workbench
            .read(cx)
            .last_notice()
            .cloned()
            .expect("readonly target overwrite notice");
        assert!(message.to_ascii_lowercase().contains("read-only"));
        assert!(workbench.read(cx).overlays().modal().is_some());
    });
    drop(editable);
}

/// 关闭窗口内最后一个文档视图后必须清除差异恢复种子与路由。
#[gpui::test]
fn closing_last_tab_forgets_diff_recovery_state(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("recovery.md");
    let doc = MockDocData::new("recovery.md", "body\n", Some(path.clone()), false);
    let document_id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeDiffHost::new(document_id, path, None));
    install_diff_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let (pane_id, tab_id) = visual.update(|_window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            None,
            cx,
        );
        workbench.update(cx, |workbench, cx| {
            let pane = workbench.focused_pane_id();
            let tab = workbench
                .open_item_in_pane(pane, item.into_any(), true, cx)
                .expect("open item");
            (pane, tab)
        })
    });
    visual.update(|window, cx| {
        workbench.update(cx, |workbench, cx| {
            assert_eq!(
                workbench.request_close_tab(pane_id, tab_id, window, cx),
                CloseRequestOutcome::ClosedImmediately
            );
        });
    });
    assert_eq!(host.forget_calls.load(Ordering::Acquire), 1);
}

/// 捕获失败必须保留可重试失败态，且后台标签另存为始终指向冲突所属文档而非当前焦点。
#[gpui::test]
fn failed_capture_keeps_retry_and_save_as_targets_background_document(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let background_path = dir.path().join("background.md");
    let focused_path = dir.path().join("focused.md");
    let background_doc = MockDocData::new(
        "background.md",
        "alpha\nbeta\n",
        Some(background_path.clone()),
        true,
    );
    let focused_doc = MockDocData::new("focused.md", "other\n", Some(focused_path), false);
    let background_id = background_doc.lock().expect("background").document_id;
    let host = Arc::new(FakeDiffHost::new(
        background_id,
        background_path.clone(),
        Some("disk decode failed"),
    ));
    install_diff_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));

    let requests = Arc::new(std::sync::Mutex::new(Vec::<SaveAsPromptRequest>::new()));
    let background_item = visual.update(|_window, cx| {
        let background = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&background_doc),
            "live",
            None,
            cx,
        );
        let focused = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&focused_doc),
            "live",
            None,
            cx,
        );
        let log = Arc::clone(&requests);
        workbench.update(cx, |workbench, cx| {
            workbench.set_on_save_as_request(Arc::new(move |request, _, _| {
                log.lock().expect("requests").push(request);
            }));
            let pane = workbench.focused_pane_id();
            workbench
                .open_item_in_pane(pane, background.clone().into_any(), true, cx)
                .expect("open background");
            workbench
                .open_item_in_pane(pane, focused.into_any(), true, cx)
                .expect("open focused");
        });
        background
    });

    open_external_conflict_event(&workbench, &background_item, visual);
    visual.run_until_parked();
    assert_eq!(host.capture_calls.load(Ordering::Acquire), 1);
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(visual.debug_bounds("wb-diff-refresh").is_some());
    assert!(visual.debug_bounds("wb-diff-save-as").is_some());
    assert!(visual.debug_bounds("wb-diff-overwrite").is_some());

    let refresh = visual
        .debug_bounds("wb-diff-refresh")
        .expect("retry button");
    visual.simulate_click(refresh.center(), Modifiers::none());
    visual.run_until_parked();
    assert_eq!(host.capture_calls.load(Ordering::Acquire), 2);
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let save_as = visual
        .debug_bounds("wb-diff-save-as")
        .expect("save as in failed state");
    visual.simulate_click(save_as.center(), Modifiers::none());
    visual.run_until_parked();
    {
        let requests = requests.lock().expect("requests");
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].document_id, Some(background_id));
        assert_eq!(requests[0].target_item, background_item.item_id);
        assert_eq!(requests[0].suggested_name, "background.md");
    }

    // 旧 ExternalConflict 弹窗缺少 diff 状态时也必须按弹窗记录的文档定向另存为。
    visual.update(|_window, cx| {
        workbench.update(cx, |workbench, cx| {
            workbench.open_modal(
                ModalDialogState::ExternalConflict(ExternalConflictModal {
                    document_id: background_id,
                    target_path: background_path,
                    message: "changed on disk".into(),
                }),
                cx,
            );
        });
    });
    visual.update(|window, cx| {
        workbench.update(cx, |workbench, cx| {
            workbench.handle_external_conflict_save_as(window, cx);
        });
    });
    visual.run_until_parked();
    let requests = requests.lock().expect("requests");
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].document_id, Some(background_id));
    assert_eq!(requests[1].target_item, background_item.item_id);
}
