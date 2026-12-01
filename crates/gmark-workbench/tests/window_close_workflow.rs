// @author kongweiguang

//! BUG-02 回归与窗口级关闭保存工作流测试：
//! - 多窗格含重复共享文档时按 `DocumentId` 精确去重落盘，每份脏文档只保存一次；
//! - 覆盖未命名文档另存为、非 UTF-8 编码确认与外部磁盘冲突决策分支。

mod common;

use gmark_application::workflows::{EncodingConversionDecision, ExternalConflictDecision};
use gmark_document_core::{DocumentCapabilities, FormatId, TextEncoding};
use gmark_workbench::{
    CloseRequestOutcome, CloseStepOutcome, ModalDialogState, PaneSplitDirection, Workbench,
};
use gpui::TestAppContext;
use tempfile::tempdir;

use common::{MockDocData, MockPaneItem, init_test_app};

#[gpui::test]
fn window_save_and_close_saves_all_dirty_pane_tabs_and_closes_window(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = tempdir().expect("tempdir");
    let path_a = dir.path().join("alpha.md");
    let path_b = dir.path().join("beta.md");

    let doc_a = MockDocData::new("alpha.md", "# Alpha updated", Some(path_a.clone()), true);
    let doc_b = MockDocData::new("beta.md", "# Beta updated", Some(path_b.clone()), true);

    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    visual_cx.update(|window, cx| {
        let item_a = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc_a.clone(),
            "live",
            None,
            cx,
        );
        let item_b = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc_b.clone(),
            "source",
            None,
            cx,
        );

        workbench.update(cx, |wb, cx| {
            let left = wb.focused_pane_id();
            wb.open_item_in_pane(left, item_a.into_any(), true, cx)
                .expect("open alpha on left");
            // 拆分出右窗格并 fork alpha 形成重复共享文档视图，再在右窗格打开 beta。
            let (right, _) = wb
                .split_focused(PaneSplitDirection::Right, true, None, window, cx)
                .expect("split right with forked alpha");
            wb.open_item_in_pane(right, item_b.into_any(), true, cx)
                .expect("open beta on right");
        });

        let req = workbench.update(cx, |wb, cx| wb.request_close_window(window, cx));
        // 整棵树共有 3 个脏标签（左 alpha + 右 alpha 副本 + 右 beta），按 DocumentId 去重后应为 2。
        assert_eq!(req, CloseRequestOutcome::PromptingUser { dirty_count: 2 });
        workbench.read_with(cx, |wb, _| {
            assert_eq!(wb.pending_close_dirty_count(), 2);
            assert!(matches!(
                wb.overlays().modal(),
                Some(ModalDialogState::UnsavedChanges(_))
            ));
        });

        let step = workbench.update(cx, |wb, cx| wb.confirm_close_save(window, cx));
        assert_eq!(step, CloseStepOutcome::Completed);

        workbench.read_with(cx, |wb, _| {
            assert!(wb.window_close_completed());
            assert!(!wb.overlays().has_modal());
        });
    });

    assert_eq!(
        std::fs::read_to_string(&path_a).expect("read alpha"),
        "# Alpha updated"
    );
    assert_eq!(
        std::fs::read_to_string(&path_b).expect("read beta"),
        "# Beta updated"
    );
    assert_eq!(doc_a.lock().expect("doc_a").save_count, 1);
    assert_eq!(doc_b.lock().expect("doc_b").save_count, 1);
    assert!(!doc_a.lock().expect("doc_a").dirty);
    assert!(!doc_b.lock().expect("doc_b").dirty);
}

#[gpui::test]
fn window_close_handles_save_as_encoding_and_external_conflict_gates(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = tempdir().expect("tempdir");
    let save_as_path = dir.path().join("untitled-saved.md");
    let legacy_path = dir.path().join("legacy.txt");

    let doc_untitled = MockDocData::new("Untitled", "new draft", None, true);
    let doc_legacy = MockDocData::new("legacy.txt", "gbk content", Some(legacy_path.clone()), true);
    {
        let mut legacy = doc_legacy.lock().expect("legacy lock");
        legacy.encoding = TextEncoding::Legacy("gb18030".to_owned());
        legacy.has_external_conflict = true;
    }

    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    visual_cx.update(|window, cx| {
        let item_untitled = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc_untitled.clone(),
            "live",
            None,
            cx,
        );
        let item_legacy = MockPaneItem::create(
            FormatId::PLAIN_TEXT,
            DocumentCapabilities::source_text(),
            doc_legacy.clone(),
            "source",
            None,
            cx,
        );

        workbench.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, item_untitled.into_any(), true, cx)
                .expect("open untitled");
            wb.open_item_in_pane(pane, item_legacy.into_any(), false, cx)
                .expect("open legacy");
        });

        let req = workbench.update(cx, |wb, cx| wb.request_close_window(window, cx));
        assert_eq!(req, CloseRequestOutcome::PromptingUser { dirty_count: 2 });

        // 第 1 份未命名文档要求先提供 Save As 路径。
        let step1 = workbench.update(cx, |wb, cx| wb.confirm_close_save(window, cx));
        assert_eq!(step1, CloseStepOutcome::AwaitingUserInput);

        // 提供 Save As 路径后，第 1 份落盘并停在第 2 份的外部冲突确认。
        let step2 = workbench.update(cx, |wb, cx| {
            wb.provide_close_save_as_path(save_as_path.clone(), window, cx)
        });
        assert_eq!(step2, CloseStepOutcome::AwaitingUserInput);
        workbench.read_with(cx, |wb, _| {
            assert!(matches!(
                wb.overlays().modal(),
                Some(ModalDialogState::ExternalConflict(_))
            ));
        });

        // 确认覆盖外部变更后，再进入非 UTF-8 编码转换确认。
        let step3 = workbench.update(cx, |wb, cx| {
            wb.resolve_close_external_conflict(ExternalConflictDecision::OverwriteDisk, window, cx)
        });
        assert_eq!(step3, CloseStepOutcome::AwaitingUserInput);
        workbench.read_with(cx, |wb, _| {
            assert!(matches!(
                wb.overlays().modal(),
                Some(ModalDialogState::EncodingConversion(_))
            ));
        });

        // 确认转换为 UTF-8，完成第 2 份落盘并结束整窗关闭。
        let step4 = workbench.update(cx, |wb, cx| {
            wb.confirm_close_encoding_conversion(
                EncodingConversionDecision::ConvertToUtf8,
                window,
                cx,
            )
        });
        assert_eq!(step4, CloseStepOutcome::Completed);
        workbench.read_with(cx, |wb, _| {
            assert!(wb.window_close_completed());
        });
    });

    assert_eq!(
        std::fs::read_to_string(&save_as_path).expect("read saved untitled"),
        "new draft"
    );
    assert_eq!(
        std::fs::read_to_string(&legacy_path).expect("read saved legacy"),
        "gbk content"
    );
    assert_eq!(
        doc_legacy.lock().expect("legacy").encoding,
        TextEncoding::Utf8 { bom: false }
    );
}
