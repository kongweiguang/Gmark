// @author kongweiguang

//! BUG-08 回归测试：窗口级唯一 `OverlayStack` 互斥与焦点恢复不变量。
//! - 瞬态浮层之间严格互斥；
//! - 模态弹窗打开时强制自动收起瞬态浮层，且模态激活期阻止瞬态覆盖；
//! - Escape 按“瞬态优先 -> 可取消模态”收起并在浮层栈清空时恢复原编辑器焦点；
//! - 失焦只收起瞬态浮层，不误伤模态弹窗；
//! - 多窗格渲染时全窗口仅存在单点弹窗层。

mod common;

use gmark_application::workflows::CloseTargetScope;
use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_workbench::{
    CommandPaletteOverlay, ContextMenuOverlay, ExportProgressModal, ModalDialogState,
    OverlayDismissOutcome, PaneSplitDirection, TransientOverlayState, UnsavedChangesModal,
    Workbench,
};
use gpui::{Focusable, TestAppContext};

use common::{MockDocData, MockPaneItem, init_test_app};

#[gpui::test]
fn overlay_stack_enforces_exclusivity_and_single_window_render(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let doc = MockDocData::new("doc.md", "# Title", None, true);
    visual_cx.update(|window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.into_any(), cx)
                .expect("open item");
            let _ = wb
                .split_focused(PaneSplitDirection::Right, true, None, window, cx)
                .expect("split right");

            // 1. 打开命令面板
            assert!(wb.open_transient(
                TransientOverlayState::CommandPalette(CommandPaletteOverlay {
                    query: "find".into(),
                    selected_index: 0,
                    commands: Vec::new(),
                }),
                cx,
            ));
            assert_eq!(
                wb.overlays()
                    .transient()
                    .map(TransientOverlayState::kind_name),
                Some("command_palette")
            );

            // 2. 再打开上下文菜单 -> 自动替换命令面板（瞬态互斥）
            assert!(wb.open_transient(
                TransientOverlayState::ContextMenu(ContextMenuOverlay {
                    title: None,
                    anchor_x: 40.0,
                    anchor_y: 80.0,
                    items: Vec::new(),
                }),
                cx,
            ));
            assert_eq!(
                wb.overlays()
                    .transient()
                    .map(TransientOverlayState::kind_name),
                Some("context_menu")
            );

            // 3. 打开未保存关闭模态 -> 自动收起上下文菜单
            wb.open_modal(
                ModalDialogState::UnsavedChanges(UnsavedChangesModal {
                    scope: CloseTargetScope::Window,
                    target_pane_tab: None,
                    dirty_count: 1,
                    summary: "Save changes?".into(),
                }),
                cx,
            );
            assert!(wb.overlays().has_modal());
            assert!(!wb.overlays().has_transient());

            // 4. 模态激活期禁止瞬态浮层叠加
            let rejected = wb.open_transient(
                TransientOverlayState::CommandPalette(CommandPaletteOverlay {
                    query: "".into(),
                    selected_index: 0,
                    commands: Vec::new(),
                }),
                cx,
            );
            assert!(!rejected);
            assert!(!wb.overlays().has_transient());
            assert_eq!(
                wb.overlays().modal().map(ModalDialogState::kind_name),
                Some("unsaved_changes")
            );

            // 5. 窗口无障碍快照暴露唯一模态动作集合
            let a11y = wb.accessibility_snapshot(cx);
            assert_eq!(a11y.close_actions, vec!["Save", "Discard", "Cancel"]);
        });
    });

    // 多窗格下执行完整渲染帧，确认单点窗口级浮层栈稳定渲染无 panic。
    visual_cx.run_until_parked();
}

#[gpui::test]
fn escape_and_blur_dismiss_overlays_and_restore_focus(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let doc = MockDocData::new("focus.md", "focus content", None, false);
    let focus_handle = visual_cx.update(|window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            None,
            cx,
        );
        let handle = item.view_entity.focus_handle(cx);
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.into_any(), cx)
                .expect("open item");
        });
        window.focus(&handle, cx);
        handle
    });
    visual_cx.run_until_parked();

    visual_cx.update(|window, cx| {
        assert!(focus_handle.is_focused(window));

        // 打开瞬态浮层，将焦点转给工作台根容器，再按 Escape 应恢复到原编辑器句柄。
        workbench.update(cx, |wb, cx| {
            assert!(wb.open_transient(
                TransientOverlayState::CommandPalette(CommandPaletteOverlay {
                    query: "go".into(),
                    selected_index: 0,
                    commands: Vec::new(),
                }),
                cx,
            ));
            assert!(wb.overlays().saved_focus().is_some());
        });

        let wb_handle = workbench.read_with(cx, gpui::Focusable::focus_handle);
        window.focus(&wb_handle, cx);
        assert!(!focus_handle.is_focused(window));

        let dismissed = workbench.update(cx, |wb, cx| wb.dismiss_escape(window, cx));
        assert_eq!(dismissed, OverlayDismissOutcome::DismissedTransient);
        assert!(
            focus_handle.is_focused(window),
            "closing last overlay via Escape must restore original editor focus"
        );

        // 打开不可取消的导出进度模态 -> Escape 被拦截且 blur 不会关闭模态。
        workbench.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::ExportProgress(ExportProgressModal {
                    label: "Exporting PDF".into(),
                    progress: Some(0.5),
                    cancellable: false,
                }),
                cx,
            );
            assert!(!wb.dismiss_on_blur(cx));
            assert_eq!(
                wb.dismiss_escape(window, cx),
                OverlayDismissOutcome::BlockedByNonDismissibleModal
            );
            assert!(wb.overlays().has_modal());
        });
    });
}
