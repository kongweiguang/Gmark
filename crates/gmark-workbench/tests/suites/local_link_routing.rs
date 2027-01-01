// @author kongweiguang

//! `PaneItemEvent::RequestOpenLocalLink` 工作台事件路由与 `on_open_local_link` 钩子回归测试。
//!
//! 验证：
//! - 多窗格分屏下，即使焦点已切走，`RequestOpenLocalLink` 仍精准定位发起项所属 `pane_id`；
//! - 回调经 `window.defer` 异步触发（零重入）并透传完整 `(pane_id, path, anchor)`；
//! - `Workbench::build_jump_heading_anchor_command` 与 `gmark-plugin-sdk` 协议一致；
//! - 未注册 `on_open_local_link` 时保持安全空操作。

use crate::common;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_workbench::{PaneId, PaneItemEvent, PaneItemHandle as _, PaneSplitDirection, Workbench};
use gpui::TestAppContext;

use common::{MockDocData, MockPaneItem, init_test_app};

type RecordedLocalLink = (PaneId, PathBuf, Option<String>);

/// 分屏场景下，左侧非焦点窗格发出的 `RequestOpenLocalLink` 必须精准路由回左侧发起窗格并透传路径与锚点。
#[gpui::test]
fn request_open_local_link_routes_to_originating_pane_even_when_other_pane_focused(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let recorded: Arc<Mutex<Vec<RecordedLocalLink>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded_hook = Arc::clone(&recorded);

    let left_doc = MockDocData::new("index.md", "# Index", None, false);
    let right_doc = MockDocData::new("notes.md", "# Notes", None, false);

    let (pane_left, pane_right, left_item_id) = visual_cx.update(|window, cx| {
        let left_item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            left_doc,
            "live",
            None,
            cx,
        );
        let right_item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            right_doc,
            "live",
            None,
            cx,
        );
        let left_item_id = left_item.item_id();

        let (left, right) = workbench.update(cx, |wb, cx| {
            wb.set_on_open_local_link(Arc::new(move |pane_id, path, anchor, _window, _cx| {
                recorded_hook
                    .lock()
                    .expect("lock recorded local link")
                    .push((pane_id, path, anchor));
            }));
            let left = wb.focused_pane_id();
            wb.open_item_in_pane(left, left_item.into_any(), true, cx)
                .expect("open left");
            let (right, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
            wb.open_item_in_pane(right, right_item.into_any(), true, cx)
                .expect("open right");
            wb.focus_pane(right, window, cx).expect("focus right");
            (left, right)
        });
        (left, right, left_item_id)
    });

    assert_ne!(pane_left, pane_right);
    let target_path = PathBuf::from("/workspace/docs/02-code.md");
    let target_anchor = Some("行内代码".to_owned());

    visual_cx.update(|window, cx| {
        Workbench::enqueue_item_event(
            workbench.downgrade(),
            PaneItemEvent::RequestOpenLocalLink {
                item_id: left_item_id,
                path: target_path.clone(),
                anchor: target_anchor.clone(),
            },
            window,
            cx,
        );
    });
    visual_cx.run_until_parked();

    let events = recorded.lock().expect("lock recorded events");
    assert_eq!(
        events.as_slice(),
        &[(pane_left, target_path, target_anchor)]
    );

    let cmd = Workbench::build_jump_heading_anchor_command("行内代码");
    assert_eq!(
        gmark_plugin_sdk::workspace_commands::parse_jump_heading_anchor_command(&cmd),
        Some("行内代码")
    );
}

/// 未注册 `on_open_local_link` 回调的无头单测环境下，消费 `RequestOpenLocalLink` 不应 panic 或破坏状态。
#[gpui::test]
fn request_open_local_link_without_hook_is_safe_noop(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let doc = MockDocData::new("index.md", "# Index", None, false);
    let item_id = visual_cx.update(|_window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            None,
            cx,
        );
        let id = item.item_id();
        workbench.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, item.into_any(), true, cx)
                .expect("open item");
        });
        id
    });

    visual_cx.update(|window, cx| {
        Workbench::enqueue_item_event(
            workbench.downgrade(),
            PaneItemEvent::RequestOpenLocalLink {
                item_id,
                path: PathBuf::from("/workspace/other.md"),
                anchor: None,
            },
            window,
            cx,
        );
    });
    visual_cx.run_until_parked();

    visual_cx.read(|cx| {
        assert_eq!(workbench.read(cx).pane_tree().all_tabs().len(), 1);
    });
}
