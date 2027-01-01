// @author kongweiguang

//! BUG-01 回归与单标签关闭生命周期测试：
//! - 关闭同窗格非活动脏标签并选择丢弃时，严禁误伤活动脏标签；
//! - `can_detach` 在 `Saving` / `Reloading` / `ActiveIme` 下拦截关闭与跨窗格移动；
//! - 共享文档丢弃修改后向所有视图派发 `checkpoint_discarded_recovery`。

use crate::common;

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_workbench::{
    CloseRequestOutcome, CloseStepOutcome, DetachGuard, PaneError, PaneSplitDirection, Workbench,
};
use gpui::TestAppContext;
use tempfile::tempdir;

use common::{MockDocData, MockPaneItem, init_test_app};

#[gpui::test]
fn discard_inactive_dirty_tab_in_same_pane_preserves_active_dirty_tab(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let doc_active = MockDocData::new("active.md", "active", None, true);
    let doc_inactive = MockDocData::new("inactive.md", "inactive", None, true);

    let (pane_id, tab_active, tab_inactive, item_active, item_inactive) =
        visual_cx.update(|window, cx| {
            let item_a = MockPaneItem::create(
                FormatId::MARKDOWN,
                DocumentCapabilities::markdown(),
                doc_active.clone(),
                "live",
                None,
                cx,
            );
            let item_b = MockPaneItem::create(
                FormatId::MARKDOWN,
                DocumentCapabilities::markdown(),
                doc_inactive.clone(),
                "live",
                None,
                cx,
            );
            let (pane_id, tab_a, tab_b) = workbench.update(cx, |wb, cx| {
                let pane = wb.focused_pane_id();
                let tab_a = wb
                    .open_item_in_pane(pane, item_a.clone().into_any(), true, cx)
                    .expect("open active tab");
                let tab_b = wb
                    .open_item_in_pane(pane, item_b.clone().into_any(), false, cx)
                    .expect("open inactive tab");
                wb.set_active_tab(pane, tab_a, window, cx)
                    .expect("keep tab A active");
                (pane, tab_a, tab_b)
            });
            (pane_id, tab_a, tab_b, item_a, item_b)
        });

    visual_cx.update(|window, cx| {
        let outcome = workbench.update(cx, |wb, cx| {
            wb.request_close_tab(pane_id, tab_inactive, window, cx)
        });
        assert_eq!(
            outcome,
            CloseRequestOutcome::PromptingUser { dirty_count: 1 }
        );

        let step = workbench.update(cx, |wb, cx| wb.confirm_close_discard(window, cx));
        assert_eq!(step, CloseStepOutcome::Completed);

        workbench.read_with(cx, |wb, _| {
            let leaf = wb.pane_tree().pane(pane_id).expect("pane remains");
            assert_eq!(leaf.len(), 1);
            assert_eq!(leaf.active_tab_id(), Some(tab_active));
            assert!(leaf.tab(tab_inactive).is_none());
            assert!(leaf.tab(tab_active).is_some());
        });
    });

    let active_guard = doc_active.lock().expect("active doc lock");
    assert_eq!(active_guard.content, "active");
    assert!(active_guard.dirty, "active dirty tab must stay dirty");
    assert_eq!(active_guard.discard_count, 0);

    let inactive_guard = doc_inactive.lock().expect("inactive doc lock");
    assert!(!inactive_guard.dirty, "inactive tab must be discarded");
    assert_eq!(inactive_guard.discard_count, 1);

    assert_eq!(
        item_active
            .state
            .lock()
            .expect("state")
            .checkpoint_recovery_count,
        0
    );
    assert_eq!(
        item_inactive
            .state
            .lock()
            .expect("state")
            .checkpoint_recovery_count,
        1
    );
}

#[gpui::test]
fn can_detach_blocks_saving_reloading_and_active_ime(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let doc = MockDocData::new("guarded.md", "draft", None, true);
    let (pane_left, pane_right, tab_id, item) = visual_cx.update(|window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc.clone(),
            "live",
            None,
            cx,
        );
        let (left, right, tab) = workbench.update(cx, |wb, cx| {
            let left = wb.focused_pane_id();
            let tab = wb
                .open_item_in_pane(left, item.clone().into_any(), true, cx)
                .expect("open guarded tab");
            let (right, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
            (left, right, tab)
        });
        (left, right, tab, item)
    });

    for guard in [
        DetachGuard::Saving,
        DetachGuard::Reloading,
        DetachGuard::ActiveIme,
    ] {
        item.state.lock().expect("state").detach_guard = guard;

        visual_cx.update(|window, cx| {
            let close_tab = workbench.update(cx, |wb, cx| {
                wb.request_close_tab(pane_left, tab_id, window, cx)
            });
            assert_eq!(close_tab, CloseRequestOutcome::Blocked(guard));

            let close_window = workbench.update(cx, |wb, cx| wb.request_close_window(window, cx));
            assert_eq!(close_window, CloseRequestOutcome::Blocked(guard));

            let move_result =
                workbench.update(cx, |wb, cx| wb.move_tab(pane_left, pane_right, tab_id, cx));
            assert_eq!(move_result, Err(PaneError::DetachBlocked(guard)));

            workbench.read_with(cx, |wb, _| {
                assert!(wb.pane_tree().tab(pane_left, tab_id).is_some());
                assert!(!wb.overlays().has_modal());
            });
        });
    }
}

#[gpui::test]
fn discard_shared_document_notifies_checkpoint_across_all_views(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let shared_doc = MockDocData::new("shared.md", "unsaved shared text", None, true);
    let (first_item, second_item_view_count_check) = visual_cx.update(|window, cx| {
        let first = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            shared_doc.clone(),
            "live",
            None,
            cx,
        );
        let (pane_left, tab_left) = workbench.update(cx, |wb, cx| {
            let left = wb.focused_pane_id();
            let tab = wb
                .open_item_in_pane(left, first.clone().into_any(), true, cx)
                .expect("open shared tab");
            (left, tab)
        });
        // 通过 fork_view 拆分出共享同一文档的第二个视图。
        let (pane_right, tab_right) = workbench.update(cx, |wb, cx| {
            let (right, tab_right) = wb
                .split_focused(PaneSplitDirection::Right, true, None, window, cx)
                .expect("fork split right");
            (right, tab_right.expect("forked tab created"))
        });

        // 先尝试关闭单个视图：由于仍有另一个视图持有共享文档租约，应直接卸载且不丢弃未保存内容。
        let single_close = workbench.update(cx, |wb, cx| {
            wb.request_close_tab(pane_right, tab_right, window, cx)
        });
        assert_eq!(single_close, CloseRequestOutcome::ClosedImmediately);
        assert!(shared_doc.lock().expect("doc").dirty);

        // 恢复成双视图再触发整窗关闭并丢弃。
        shared_doc.lock().expect("doc").lease_count = 1;
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_left, window, cx).expect("focus left");
            let _ = wb
                .split_focused(PaneSplitDirection::Right, true, None, window, cx)
                .expect("re-fork right");
        });
        let total_views = workbench.read_with(cx, |wb, cx| {
            let doc_id = shared_doc.lock().expect("doc").document_id;
            wb.pane_tree().items_for_document(doc_id, cx).len()
        });
        assert_eq!(total_views, 2);

        let window_close = workbench.update(cx, |wb, cx| wb.request_close_window(window, cx));
        assert_eq!(
            window_close,
            CloseRequestOutcome::PromptingUser { dirty_count: 1 }
        );
        let step = workbench.update(cx, |wb, cx| wb.confirm_close_discard(window, cx));
        assert_eq!(step, CloseStepOutcome::Completed);

        let _ = tab_left;
        (first, total_views)
    });

    assert_eq!(second_item_view_count_check, 2);
    let doc = shared_doc.lock().expect("doc");
    assert!(!doc.dirty);
    assert_eq!(doc.discard_count, 1);
    assert_eq!(
        first_item
            .state
            .lock()
            .expect("state")
            .checkpoint_recovery_count,
        1
    );
}

#[gpui::test]
fn close_pane_aggregates_duplicate_shared_dirty_views_and_prompts_user(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = tempdir().expect("tempdir");
    let save_path = dir.path().join("pane-shared-save.md");

    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let still_shared_doc = MockDocData::new("still_shared.md", "keep dirty in left", None, true);
    still_shared_doc.lock().expect("doc").lease_count = 2;

    let pane_only_discard_doc = MockDocData::new(
        "pane_only_discard.md",
        "two views in right pane",
        None,
        true,
    );
    pane_only_discard_doc.lock().expect("doc").lease_count = 2;

    let (right_v1, right_v2) = visual_cx.update(|window, cx| {
        let left_shared = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            still_shared_doc.clone(),
            "live",
            None,
            cx,
        );
        let right_shared = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            still_shared_doc.clone(),
            "source",
            None,
            cx,
        );
        let right_v1 = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            pane_only_discard_doc.clone(),
            "live",
            None,
            cx,
        );
        let right_v2 = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            pane_only_discard_doc.clone(),
            "source",
            None,
            cx,
        );

        let pane_right = workbench.update(cx, |wb, cx| {
            let left = wb.focused_pane_id();
            wb.open_item_in_pane(left, left_shared.into_any(), true, cx)
                .expect("open shared on left");
            let (right, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
            wb.open_item_in_pane(right, right_shared.into_any(), false, cx)
                .expect("open shared copy on right");
            wb.open_item_in_pane(right, right_v1.clone().into_any(), true, cx)
                .expect("open pane-only shared view 1");
            wb.open_item_in_pane(right, right_v2.clone().into_any(), false, cx)
                .expect("open pane-only shared view 2");
            right
        });

        // 关闭右窗格：pane_only_discard_doc 聚合租约 2 >= 2 必须弹出确认，
        // 而 still_shared_doc 在左窗格仍有租约 (1 < 2) 不应被误提示或丢弃。
        let outcome = workbench.update(cx, |wb, cx| wb.request_close_pane(pane_right, window, cx));
        assert_eq!(
            outcome,
            CloseRequestOutcome::PromptingUser { dirty_count: 1 }
        );

        let step = workbench.update(cx, |wb, cx| wb.confirm_close_discard(window, cx));
        assert_eq!(step, CloseStepOutcome::Completed);

        workbench.read_with(cx, |wb, _| {
            assert_eq!(wb.pane_tree().pane_count(), 1);
            assert!(wb.pane_tree().pane(pane_right).is_none());
        });
        (right_v1, right_v2)
    });

    {
        let discarded = pane_only_discard_doc.lock().expect("discarded doc");
        assert!(!discarded.dirty);
        assert_eq!(discarded.discard_count, 1);
        assert_eq!(discarded.last_discard_expected_leases, Some(2));
        assert_eq!(
            right_v1.state.lock().expect("v1").checkpoint_recovery_count,
            1
        );
        assert_eq!(
            right_v2.state.lock().expect("v2").checkpoint_recovery_count,
            1
        );

        let kept = still_shared_doc.lock().expect("kept shared doc");
        assert!(
            kept.dirty,
            "sibling pane shared dirty doc must remain dirty"
        );
        assert_eq!(kept.discard_count, 0);
    }

    // 同步验证同窗格 2 个共享脏视图在关闭窗格时走“保存并关闭”路径只落盘 1 次。
    let pane_only_save_doc = MockDocData::new(
        "pane-shared-save.md",
        "# Saved Once",
        Some(save_path.clone()),
        true,
    );
    pane_only_save_doc.lock().expect("doc").lease_count = 2;

    visual_cx.update(|window, cx| {
        let sv1 = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            pane_only_save_doc.clone(),
            "live",
            None,
            cx,
        );
        let sv2 = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            pane_only_save_doc.clone(),
            "source",
            None,
            cx,
        );
        let pane_right = workbench.update(cx, |wb, cx| {
            let (right, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right for save test");
            wb.open_item_in_pane(right, sv1.into_any(), true, cx)
                .expect("open save view 1");
            wb.open_item_in_pane(right, sv2.into_any(), false, cx)
                .expect("open save view 2");
            right
        });

        let outcome = workbench.update(cx, |wb, cx| wb.request_close_pane(pane_right, window, cx));
        assert_eq!(
            outcome,
            CloseRequestOutcome::PromptingUser { dirty_count: 1 }
        );
        let step = workbench.update(cx, |wb, cx| wb.confirm_close_save(window, cx));
        assert_eq!(step, CloseStepOutcome::Completed);
    });

    assert_eq!(
        std::fs::read_to_string(&save_path).expect("read saved file"),
        "# Saved Once"
    );
    assert_eq!(pane_only_save_doc.lock().expect("save doc").save_count, 1);
}
