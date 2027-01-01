// @author kongweiguang

//! BUG-05 与 BUG-07 回归测试及 `window.defer` 防重入事件通道测试：
//! - `Find` / `Replace` / `GoToLine` 精准路由到当前焦点窗格，对非焦点窗格零副作用（BUG-05）；
//! - 双 Markdown 分屏通过 `fork_view` 共享文档但在多次渲染与焦点切换后保持各自独立 `view_mode`（BUG-07）；
//! - 子视图经 `Workbench::enqueue_item_event` 通过 `window.defer` 异步联动壳层。

use crate::common;

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, NoticeLevel, OverlayRequest, PaneItemEvent,
    PaneSplitDirection, Workbench,
};
use gpui::TestAppContext;

use common::{MockDocData, MockPaneItem, init_test_app};

#[gpui::test]
fn multi_pane_find_replace_and_go_to_line_route_to_focused_host_pane(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let left_doc = MockDocData::new("notes.md", "# Notes", None, false);
    let right_doc = MockDocData::new("data.json", "{\"a\": 1}", None, false);

    let (pane_left, pane_right, left_item, right_item) = visual_cx.update(|window, cx| {
        let left_item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            left_doc,
            "live",
            None,
            cx,
        );
        let right_item = MockPaneItem::create(
            FormatId::JSON,
            DocumentCapabilities::structured(),
            right_doc,
            "source",
            None,
            cx,
        );

        let (left, right) = workbench.update(cx, |wb, cx| {
            let left = wb.focused_pane_id();
            wb.open_item_in_pane(left, left_item.clone().into_any(), true, cx)
                .expect("open left markdown");
            let (right, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
            wb.open_item_in_pane(right, right_item.clone().into_any(), true, cx)
                .expect("open right json");
            (left, right)
        });
        (left, right, left_item, right_item)
    });

    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_right, window, cx).expect("focus right");
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Find, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Replace, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::GoToLine, window, cx),
                CommandDispatchResult::Handled
            );
        });
    });

    {
        let right_state = right_item.state.lock().expect("right state");
        assert!(right_state.find_open);
        assert!(right_state.replace_open);
        assert!(right_state.go_to_line_open);
        assert_eq!(
            right_state.received_commands,
            vec![
                DocumentCommand::Find,
                DocumentCommand::Replace,
                DocumentCommand::GoToLine
            ]
        );

        let left_state = left_item.state.lock().expect("left state");
        assert!(!left_state.find_open);
        assert!(!left_state.replace_open);
        assert!(!left_state.go_to_line_open);
        assert!(left_state.received_commands.is_empty());
    }

    // 切回左窗格再派发 Find，仅命中左窗格。
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_left, window, cx).expect("focus left");
            let _ = wb.dispatch_document_command(DocumentCommand::Find, window, cx);
        });
    });
    assert!(left_item.state.lock().expect("left state").find_open);
    assert_eq!(
        right_item
            .state
            .lock()
            .expect("right state")
            .received_commands
            .len(),
        3
    );
}

#[gpui::test]
fn markdown_panes_keep_independent_view_modes_across_renders(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let shared_doc = MockDocData::new("spec.md", "# Shared Spec", None, false);

    let (pane_left, pane_right, left_item) = visual_cx.update(|window, cx| {
        let left_item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            shared_doc.clone(),
            "source",
            None,
            cx,
        );
        let (left, right) = workbench.update(cx, |wb, cx| {
            let left = wb.focused_pane_id();
            wb.open_item_in_pane(left, left_item.clone().into_any(), true, cx)
                .expect("open left");
            let (right, _) = wb
                .split_focused(PaneSplitDirection::Right, true, None, window, cx)
                .expect("fork right");
            // 右窗格独立切换到 Live，左窗格保持 Source。
            let _ = wb.dispatch_document_command(
                DocumentCommand::SetViewMode("live".to_owned()),
                window,
                cx,
            );
            (left, right)
        });
        (left, right, left_item)
    });

    // 触发真实渲染帧与多次焦点来回切换，验证绝不互相广播覆盖 view_mode。
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_left, window, cx).expect("focus left");
            assert_eq!(
                wb.chrome_snapshot(cx)
                    .status_bar
                    .mode_label
                    .as_ref()
                    .map(AsRef::as_ref),
                Some("source")
            );
            assert_eq!(wb.chrome_snapshot(cx).shared_views_for_focused_document, 2);
        });
    });
    visual_cx.run_until_parked();

    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_right, window, cx).expect("focus right");
            assert_eq!(
                wb.chrome_snapshot(cx)
                    .status_bar
                    .mode_label
                    .as_ref()
                    .map(AsRef::as_ref),
                Some("live")
            );
            let right_state = wb
                .focused_item()
                .expect("right focused item")
                .serialize_view_state(cx);
            assert_eq!(right_state.view_mode.as_deref(), Some("live"));
        });
    });
    visual_cx.run_until_parked();

    assert_eq!(
        left_item.state.lock().expect("left state").view_mode,
        "source"
    );
}

#[gpui::test]
fn deferred_item_event_updates_workbench_without_reentrancy(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let doc = MockDocData::new("event.md", "body", None, false);
    let item = visual_cx.update(|_window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.clone().into_any(), cx)
                .expect("open item");
        });
        item
    });

    visual_cx.update(|window, cx| {
        let weak = workbench.downgrade();
        Workbench::enqueue_item_event(
            weak.clone(),
            PaneItemEvent::Notice {
                item_id: item.item_id,
                level: NoticeLevel::Info,
                message: "Saved asynchronously".into(),
            },
            window,
            cx,
        );
        Workbench::enqueue_item_event(
            weak,
            PaneItemEvent::RequestOverlay {
                item_id: item.item_id,
                request: OverlayRequest::OpenInfoModal {
                    title: "Export".into(),
                    body: "Completed".into(),
                },
            },
            window,
            cx,
        );
    });
    visual_cx.run_until_parked();

    visual_cx.update(|_window, cx| {
        workbench.read_with(cx, |wb, _| {
            assert_eq!(
                wb.last_notice(),
                Some(&(NoticeLevel::Info, "Saved asynchronously".into()))
            );
            assert!(wb.overlays().has_modal());
        });
    });
}
