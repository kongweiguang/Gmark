// @author kongweiguang

//! Wave B 壳层交互、偏好同步、拖拽调宽、标签栏操作与开发态更新提示回归测试。

mod common;

use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use gmark_application::EditorSettingsState;
use gmark_config::{AppPreferences, StatusBarButton};
use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_ui::i18n::{I18nManager, I18nStrings};
use gmark_workbench::{
    ChromeSnapshot, CommandDispatchResult, DocumentCommand, GlobalEditorSettings, InfoModal,
    ModalDialogState, PaneSplitDirection, StatusBarContribution, TransientOverlayState, Workbench,
    WorkbenchEvent,
    chrome::{
        ShellChromeAction, StandardChromeSlot, StatusBarConfig, UpdatePanelAction,
        UpdatePanelState, UpdatePanelView, open_status_overflow_picker, open_view_mode_picker,
        partition_status_bar_overflow, summarize_status_bar_localized,
    },
    workspace::{WorkspaceSidebarSlot, WorkspaceSidebarView},
};
use gpui::{
    AppContext as _, Focusable as _, Modifiers, MouseButton, MouseDownEvent, TestAppContext,
    VisualTestContext, point, px, size,
};

use common::{MockDocData, MockPaneItem, init_test_app};

#[gpui::test]
fn status_bar_selection_without_word_count_custom_buttons_overflow_and_global_settings(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    cx.update(|cx| {
        let prefs = AppPreferences {
            editor_font_family: "JetBrains Mono".to_owned(),
            code_folding: false,
            format_on_save: true,
            ..AppPreferences::default()
        };
        GlobalEditorSettings::set(EditorSettingsState::from_preferences(&prefs), cx);
        let read = GlobalEditorSettings::current(cx);
        assert_eq!(read.editor_font_family, "JetBrains Mono");
        assert!(!read.code_folding);
        assert!(read.format_on_save);
    });

    // 1. word_count == None 时只要 selection_chars > 0 仍正确展示选中字符数（中英文）。
    let snap = ChromeSnapshot {
        format_id: Some(FormatId::PLAIN_TEXT),
        capabilities: DocumentCapabilities::source_text(),
        status_bar: StatusBarContribution {
            mode_label: Some("source".into()),
            encoding_label: Some("UTF-8".into()),
            language_label: Some("Rust".into()),
            line_ending_label: Some("LF".into()),
            cursor_line: Some(12),
            cursor_column: Some(5),
            word_count: None,
            selection_chars: Some(7),
            ..StatusBarContribution::default()
        },
        ..ChromeSnapshot::default()
    };
    let en = I18nStrings::en_us();
    let zh = I18nStrings::zh_cn();
    assert_eq!(
        summarize_status_bar_localized(&snap, &en)
            .word_count_text
            .as_deref(),
        Some("7 selected")
    );
    assert_eq!(
        summarize_status_bar_localized(&snap, &zh)
            .word_count_text
            .as_deref(),
        Some("已选 7 个字符")
    );

    // 2. 窄屏溢出分段：>=900 不折叠，<900 折叠次要段与自定义按钮，<760 再折叠行列与选区。
    let custom_btn = StatusBarButton {
        id: "fmt".to_owned(),
        label: "Format".to_owned(),
        action_id: "shell:custom_fmt".to_owned(),
    };
    cx.update(|cx| {
        let summary = summarize_status_bar_localized(&snap, &en);
        let wide_cfg = StatusBarConfig {
            custom_buttons: vec![custom_btn.clone()],
            viewport_width: Some(1100.0),
            ..StatusBarConfig::default()
        };
        let wide = partition_status_bar_overflow(&snap, &summary, &wide_cfg, cx);
        assert!(!wide.fold_secondary && !wide.fold_metrics && wide.overflow_entries.is_empty());

        let medium_cfg = StatusBarConfig {
            custom_buttons: vec![custom_btn.clone()],
            viewport_width: Some(840.0),
            ..StatusBarConfig::default()
        };
        let medium = partition_status_bar_overflow(&snap, &summary, &medium_cfg, cx);
        assert!(medium.fold_secondary && !medium.fold_metrics);
        assert!(
            medium
                .overflow_entries
                .iter()
                .any(|e| e.id.as_ref() == "overflow-encoding")
        );
        assert!(
            medium
                .overflow_entries
                .iter()
                .any(|e| e.id.as_ref() == "overflow-btn-fmt")
        );
        assert!(
            !medium
                .overflow_entries
                .iter()
                .any(|e| e.id.as_ref() == "overflow-cursor")
        );

        let compact_cfg = StatusBarConfig {
            custom_buttons: vec![custom_btn.clone()],
            viewport_width: Some(680.0),
            ..StatusBarConfig::default()
        };
        let compact = partition_status_bar_overflow(&snap, &summary, &compact_cfg, cx);
        assert!(compact.fold_secondary && compact.fold_metrics);
        assert!(
            compact
                .overflow_entries
                .iter()
                .any(|e| e.id.as_ref() == "overflow-cursor")
        );
        assert!(
            compact
                .overflow_entries
                .iter()
                .any(|e| e.id.as_ref() == "overflow-word-count")
        );
    });

    // 3. 溢出菜单走 OverlayStack::StatusPicker，触发自定义按钮命令回派给壳层动作钩子。
    let triggered: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let triggered_cb = Arc::clone(&triggered);
    let (wb, vcx) = cx.add_window_view(move |_window, cx| {
        let mut wb = Workbench::new(cx);
        wb.set_on_shell_action(Arc::new(move |action, _window, _cx| {
            if let ShellChromeAction::Custom(cmd) = action {
                triggered_cb.lock().expect("lock").push(cmd.to_string());
            }
        }));
        wb
    });
    vcx.update(|window, cx| {
        let summary = summarize_status_bar_localized(&snap, &en);
        let compact_cfg = StatusBarConfig {
            custom_buttons: vec![custom_btn],
            viewport_width: Some(680.0),
            ..StatusBarConfig::default()
        };
        let entries = partition_status_bar_overflow(&snap, &summary, &compact_cfg, cx).overflow_entries;
        let cmd = entries
            .iter()
            .find(|e| e.id.as_ref() == "overflow-btn-fmt")
            .and_then(|e| e.command.clone())
            .expect("custom button command");
        wb.update(cx, |wb, cx| {
            assert!(open_status_overflow_picker(wb, entries, cx));
            assert!(matches!(
                wb.overlays().transient(),
                Some(TransientOverlayState::StatusPicker(p)) if p.category.as_ref() == "status_overflow"
            ));
            assert_eq!(
                wb.dispatch_document_command(cmd, window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
    assert_eq!(
        triggered.lock().expect("lock").as_slice(),
        &["shell:custom_fmt"]
    );
}

#[gpui::test]
fn three_resize_handles_adjust_sidebars_and_split_ratio(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(true, 240.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(1200.0), px(800.0)));
    vcx.update(|window, cx| {
        let doc_a = MockDocData::new("a.md", "# A", None, false);
        let doc_b = MockDocData::new("b.md", "# B", None, false);
        let item_a = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc_a,
            "live",
            None,
            cx,
        );
        let item_b = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc_b,
            "live",
            None,
            cx,
        );
        wb.update(cx, |wb, cx| {
            let p1 = wb.focused_pane_id();
            wb.open_item_in_pane(p1, item_a.into_any(), true, cx)
                .expect("open a");
            let (p2, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split");
            wb.open_item_in_pane(p2, item_b.into_any(), true, cx)
                .expect("open b");
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 1. 左侧工作区侧栏拖拽调宽。
    let ws_before = sidebar.read_with(vcx, |s, _| s.width());
    let ws_handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws resize handle");
    vcx.simulate_mouse_down(ws_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_move(
        point(ws_handle.center().x + px(40.0), ws_handle.center().y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        point(ws_handle.center().x + px(40.0), ws_handle.center().y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(sidebar.read_with(vcx, |s, _| s.width()) > ws_before + 20.0);

    // 2. 右侧文档导航侧栏拖拽调宽（向左拖变宽）。
    let doc_before = wb.read_with(vcx, |w, cx| {
        w.serialize_session(cx)
            .document_sidebar_width
            .unwrap_or(0.0)
    });
    let doc_handle = vcx
        .debug_bounds("wb-document-sidebar-resize-handle")
        .expect("doc sidebar resize handle");
    vcx.simulate_mouse_down(doc_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_move(
        point(doc_handle.center().x - px(45.0), doc_handle.center().y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        point(doc_handle.center().x - px(45.0), doc_handle.center().y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let doc_after = wb.read_with(vcx, |w, cx| {
        w.serialize_session(cx)
            .document_sidebar_width
            .unwrap_or(0.0)
    });
    assert!(doc_after > doc_before + 20.0);

    // 3. 多窗格拆分线拖拽调比。
    let split_handle = vcx
        .debug_bounds("wb-pane-split-handle-root")
        .expect("pane split resize handle");
    vcx.simulate_mouse_down(split_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_move(
        point(split_handle.center().x + px(90.0), split_handle.center().y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        point(split_handle.center().x + px(90.0), split_handle.center().y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let ratio = wb.read_with(vcx, |w, _| match w.pane_tree().root() {
        gmark_workbench::PaneNode::Split { ratio, .. } => *ratio,
        _ => panic!("expected split root"),
    });
    assert!(
        ratio > 0.55,
        "split ratio should increase after dragging right, got {ratio}"
    );
}

#[gpui::test]
fn tab_middle_click_context_menu_reorder_cross_pane_move_and_last_tab_close(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let outline_toggles = Arc::new(AtomicUsize::new(0));
    let outline_cb = Arc::clone(&outline_toggles);
    let closed_window = Arc::new(AtomicBool::new(false));
    let closed_flag = Arc::clone(&closed_window);

    let (wb, vcx) = cx.add_window_view(move |_window, cx| {
        let mut wb = Workbench::new(cx);
        wb.set_on_shell_action(Arc::new(move |action, _window, _cx| {
            if matches!(action, ShellChromeAction::ToggleDocumentSidebar) {
                outline_cb.fetch_add(1, Ordering::SeqCst);
            }
        }));
        wb
    });
    vcx.update(|window, cx| {
        window
            .subscribe(&wb, cx, move |_, event, _, _| {
                if matches!(event, WorkbenchEvent::WindowCloseCompleted) {
                    closed_flag.store(true, Ordering::SeqCst);
                }
            })
            .detach();
    });
    vcx.simulate_resize(size(px(1100.0), px(700.0)));

    let (pane_id, t1, t2, t3) = vcx.update(|_window, cx| {
        let mk = |name: &str, cx: &mut gpui::App| {
            let doc = MockDocData::new(
                name,
                "# Doc",
                Some(PathBuf::from(format!("/tmp/{name}"))),
                false,
            );
            MockPaneItem::create(
                FormatId::MARKDOWN,
                DocumentCapabilities::markdown(),
                doc,
                "live",
                None,
                cx,
            )
        };
        let i1 = mk("one.md", cx);
        let i2 = mk("two.md", cx);
        let i3 = mk("three.md", cx);
        wb.update(cx, |wb, cx| {
            let p = wb.focused_pane_id();
            let t1 = wb
                .open_item_in_pane(p, i1.into_any(), true, cx)
                .expect("t1");
            let t2 = wb
                .open_item_in_pane(p, i2.into_any(), true, cx)
                .expect("t2");
            let t3 = wb
                .open_item_in_pane(p, i3.into_any(), true, cx)
                .expect("t3");
            (p, t1, t2, t3)
        })
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // ShowDocumentOutline 真实驱动壳层 ToggleDocumentSidebar。
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::ShowDocumentOutline, window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
    assert_eq!(outline_toggles.load(Ordering::SeqCst), 1);

    // 同窗格重排 t3 -> 0。
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_tab_drop(pane_id, t3, pane_id, Some(0), window, cx);
            let ids: Vec<_> = wb
                .pane_tree()
                .pane(pane_id)
                .unwrap()
                .tabs()
                .iter()
                .map(|t| t.tab_id)
                .collect();
            assert_eq!(ids, vec![t3, t1, t2]);
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 右键打开标签上下文菜单，包含 6 个标准动作并执行“关闭右侧标签”关掉 t2。
    let tab1_bounds = vcx.debug_bounds("ui-tab-1").expect("ui-tab-1");
    vcx.simulate_mouse_down(tab1_bounds.center(), MouseButton::Right, Modifiers::none());
    vcx.update(|window, cx| {
        let close_right_cmd = wb.read_with(cx, |wb, _| match wb.overlays().transient() {
            Some(TransientOverlayState::ContextMenu(menu)) => {
                assert_eq!(menu.items.len(), 6);
                menu.items
                    .iter()
                    .find(|i| i.id.as_ref() == "tab-ctx-close-right")
                    .and_then(|i| i.command.clone())
            }
            other => panic!("expected ContextMenu, got {other:?}"),
        });
        wb.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(close_right_cmd.expect("close right cmd"), window, cx),
                CommandDispatchResult::Handled
            );
            assert!(wb.pane_tree().tab(pane_id, t2).is_none());
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 中键关闭 ui-tab-0 (t3)，剩余 t1。
    let tab0_bounds = vcx.debug_bounds("ui-tab-0").expect("ui-tab-0");
    vcx.simulate_mouse_down(tab0_bounds.center(), MouseButton::Middle, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(wb.read_with(vcx, |wb, _| wb.pane_tree().tab(pane_id, t3).is_none()));
    assert!(!closed_window.load(Ordering::SeqCst));

    // 关闭单窗格最后一个标签 t1 时绝不发射 WindowCloseCompleted，而是进入空态欢迎页并隐藏空 Tab 栏。
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            let _ = wb.request_close_tab(pane_id, t1, window, cx);
            assert!(wb.pane_tree().all_tabs().is_empty());
            assert_eq!(wb.pane_tree().pane_count(), 1);
            assert!(!wb.window_close_completed());
        });
    });
    assert!(!closed_window.load(Ordering::SeqCst));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("wb-empty-state").is_some());
    assert!(vcx.debug_bounds("ui-tab-0").is_none());
}

#[gpui::test]
fn unconfigured_dev_build_update_panel_is_localized_and_has_no_retry_button(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    cx.update(|cx| I18nManager::init_with_language_id(cx, "zh-CN"));
    let (panel, vcx) = cx.add_window_view(|_window, cx| {
        let mut view = UpdatePanelView::new(cx);
        view.set_state(UpdatePanelState::UnconfiguredDevBuild, cx);
        view
    });
    let state = panel.read_with(vcx, |v, _| v.state().clone());
    assert!(state.is_visible());
    assert_eq!(state.button_slots(), (false, true));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("wb-update-ok").is_some());
    assert!(vcx.debug_bounds("wb-update-retry").is_none());
    let zh = I18nStrings::zh_cn();
    assert!(zh.shell.update_panel_unconfigured_key.contains("开发构建"));
    let en = I18nStrings::en_us();
    assert!(
        en.shell
            .update_panel_unconfigured_key
            .contains("development build")
    );
    let _ = UpdatePanelAction::Dismiss;
}

#[gpui::test]
fn mode_switch_suppresses_hover_tooltip_while_mode_picker_is_open(cx: &mut TestAppContext) {
    init_test_app(cx);
    cx.update(|cx| I18nManager::init_with_language_id(cx, "zh-CN"));
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    vcx.update(|_window, cx| {
        let slot = StandardChromeSlot::for_workbench(wb.downgrade());
        let doc = MockDocData::new("demo.md", "# Demo", None, false);
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            None,
            cx,
        );
        wb.update(cx, |wb, cx| {
            wb.set_chrome_slot(Box::new(slot), cx);
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, item.into_any(), true, cx)
                .expect("insert md tab");
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 1. 模式选择器关闭时：mode_picker_open == false，状态栏模式按钮保留规范本地化 tooltip ("实时编辑")。
    let zh = I18nStrings::zh_cn();
    vcx.read(|cx| {
        let snap = wb.read(cx).chrome_snapshot(cx);
        assert!(!snap.mode_picker_open);
        let summary = summarize_status_bar_localized(&snap, &zh);
        assert_eq!(summary.mode_label.as_deref(), Some("实时编辑"));
        assert_eq!(summary.mode_tooltip.as_deref(), Some("实时编辑"));
    });

    // 2. 打开右下角模式选择器：mode_picker_open == true 且 mode_tooltip == None，不再叠挂 hover tooltip。
    vcx.update(|_window, cx| {
        wb.update(cx, |wb, cx| {
            assert!(open_view_mode_picker(wb, cx));
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    vcx.read(|cx| {
        let snap = wb.read(cx).chrome_snapshot(cx);
        assert!(snap.mode_picker_open);
        let summary = summarize_status_bar_localized(&snap, &zh);
        assert_eq!(summary.mode_label.as_deref(), Some("实时编辑"));
        assert_eq!(
            summary.mode_tooltip, None,
            "hover tooltip must be suppressed while mode picker overlay is open"
        );
    });
    assert!(
        vcx.debug_bounds("wb-status-mode-switch").is_some(),
        "mode switch button must remain rendered"
    );

    // 3. 按 Escape 关闭模式选择器后：mode_picker_open 恢复 false，mode_tooltip 恢复 "实时编辑"。
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            let _ = wb.dismiss_escape(window, cx);
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    vcx.read(|cx| {
        let snap = wb.read(cx).chrome_snapshot(cx);
        assert!(!snap.mode_picker_open);
        assert_eq!(
            summarize_status_bar_localized(&snap, &zh)
                .mode_tooltip
                .as_deref(),
            Some("实时编辑")
        );
    });
}

/// Phase B/C1: 宽窗下从调宽手柄外侧（编辑器侧）半区发起拖拽不被 pane 容器遮挡，
/// 拖拽提交后持久化偏好与渲染宽度一致，且编辑区 400px 最小宽度始终受保护。
#[gpui::test]
fn wide_drag_respects_editor_minimum_and_outer_handle_half_is_not_occluded(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(true, 248.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(1800.0), px(800.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 1. 从左侧栏边界外侧 +2px（8px 手柄的编辑器侧 4px 半区内）按下，证明未被遮挡。
    let ws_sidebar_bounds = vcx
        .debug_bounds("wb-workspace-sidebar")
        .expect("ws sidebar");
    let drag_start = point(
        ws_sidebar_bounds.right() + px(2.0),
        ws_sidebar_bounds.center().y,
    );
    vcx.simulate_mouse_down(drag_start, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "drag backdrop must appear when pressing the outer editor-side half of the handle"
    );

    // 向右拖拽 500px，使左侧栏超过 700px 后松手提交。
    let drag_target = point(drag_start.x + px(500.0), drag_start.y);
    vcx.simulate_mouse_move(drag_target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(drag_target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let persisted_ws = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        persisted_ws >= 700.0,
        "persisted workspace width should be >= 700, got {persisted_ws}"
    );
    let rendered_ws = vcx
        .debug_bounds("wb-workspace-sidebar")
        .expect("ws sidebar after drag");
    assert!(
        (f32::from(rendered_ws.size.width) - persisted_ws).abs() <= 1.0,
        "rendered width {} should match persisted {persisted_ws}",
        f32::from(rendered_ws.size.width)
    );

    // 2. 右侧文档栏向左拖拽使其超过 600px，编辑区保持 >= 399px（400px 最小值含 1px 容差）。
    let doc_handle = vcx
        .debug_bounds("wb-document-sidebar-resize-handle")
        .expect("doc handle");
    vcx.simulate_mouse_down(doc_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let doc_target = point(doc_handle.center().x - px(400.0), doc_handle.center().y);
    vcx.simulate_mouse_move(doc_target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(doc_target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let persisted_doc = wb.read_with(vcx, |w, cx| {
        w.serialize_session(cx)
            .document_sidebar_width
            .unwrap_or(0.0)
    });
    assert!(
        persisted_doc >= 600.0,
        "persisted document width should be >= 600, got {persisted_doc}"
    );
    let pane_container = vcx
        .debug_bounds("wb-pane-tree-container")
        .expect("pane container");
    assert!(
        f32::from(pane_container.size.width) >= 399.0,
        "editor width should stay >= 399 (400px min, 1px tolerance), got {}",
        f32::from(pane_container.size.width)
    );

    // 3. 极限拖拽：把左侧栏手柄拖到屏幕外，编辑区宽度绝不跌破 399px。
    let ws_handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_mouse_down(ws_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let extreme = point(px(10_000.0), ws_handle.center().y);
    vcx.simulate_mouse_move(extreme, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(extreme, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let pane_after = vcx
        .debug_bounds("wb-pane-tree-container")
        .expect("pane container after extreme drag");
    assert!(
        f32::from(pane_after.size.width) >= 399.0,
        "editor minimum must hold at extreme drag, got {}",
        f32::from(pane_after.size.width)
    );
}

/// Phase B: 双击调宽手柄精准重置——侧栏回到默认值、拆分线只重置当前节点不波及兄弟节点。
#[gpui::test]
fn double_click_resets_sidebars_and_targeted_split_only(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(true, 248.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(2400.0), px(800.0)));

    // 先把两个侧栏拖离默认值。
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            let doc_a = MockDocData::new("a.md", "# A", None, false);
            let item_a = MockPaneItem::create(
                FormatId::MARKDOWN,
                DocumentCapabilities::markdown(),
                doc_a,
                "live",
                None,
                cx,
            );
            let p1 = wb.focused_pane_id();
            wb.open_item_in_pane(p1, item_a.into_any(), true, cx)
                .expect("open a");
            let _ = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split 1");
            let _ = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split 2");
        });
        sidebar.update(cx, |s, cx| s.set_width(500.0, cx));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 1. 双击左侧栏手柄 -> 回到默认 256px，且不残留拖拽遮罩。
    let ws_handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_event(MouseDownEvent {
        position: ws_handle.center(),
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let ws_after = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        (ws_after - 256.0).abs() < 0.01,
        "double-click should reset workspace sidebar to 256, got {ws_after}"
    );
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "no drag backdrop should remain after double-click reset"
    );

    // 2. 双击右侧栏手柄 -> 回到默认 248px。
    let doc_handle = vcx
        .debug_bounds("wb-document-sidebar-resize-handle")
        .expect("doc handle");
    vcx.simulate_event(MouseDownEvent {
        position: doc_handle.center(),
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let doc_after = wb.read_with(vcx, |w, cx| {
        w.serialize_session(cx)
            .document_sidebar_width
            .unwrap_or(0.0)
    });
    assert!(
        (doc_after - 248.0).abs() < 0.01,
        "double-click should reset document sidebar to 248, got {doc_after}"
    );
    assert!(vcx.debug_bounds("wb-resize-drag-backdrop").is_none());

    // 3. 三窗格树：先把根拆分和嵌套拆分都拖离 0.5，再双击根手柄，仅根重置。
    // 根拆分柄：wb-pane-split-handle-root；嵌套拆分柄（根的 second 子节点）：wb-pane-split-handle-1。
    let root_handle = vcx
        .debug_bounds("wb-pane-split-handle-root")
        .expect("root split handle");
    vcx.simulate_mouse_down(root_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let root_drag = point(root_handle.center().x + px(120.0), root_handle.center().y);
    vcx.simulate_mouse_move(root_drag, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(root_drag, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let nested_handle = vcx
        .debug_bounds("wb-pane-split-handle-1")
        .expect("nested split handle");
    vcx.simulate_mouse_down(nested_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let nested_drag = point(
        nested_handle.center().x - px(80.0),
        nested_handle.center().y,
    );
    vcx.simulate_mouse_move(nested_drag, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(nested_drag, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let (root_before, nested_before) = wb.read_with(vcx, |w, _| {
        let root_ratio = match w.pane_tree().root() {
            gmark_workbench::PaneNode::Split { ratio, .. } => *ratio,
            _ => panic!("expected split root"),
        };
        let nested_ratio = match w.pane_tree().root() {
            gmark_workbench::PaneNode::Split { second, .. } => match second.as_ref() {
                gmark_workbench::PaneNode::Split { ratio, .. } => *ratio,
                _ => panic!("expected nested split"),
            },
            _ => panic!("expected split root"),
        };
        (root_ratio, nested_ratio)
    });
    assert!(
        (root_before - 0.5).abs() > 0.01,
        "root ratio should have been dragged away from 0.5, got {root_before}"
    );
    assert!(
        (nested_before - 0.5).abs() > 0.01,
        "nested ratio should have been dragged away from 0.5, got {nested_before}"
    );

    // 双击根拆分柄：仅根重置为 0.5，嵌套拆分保持原比例。
    let root_handle2 = vcx
        .debug_bounds("wb-pane-split-handle-root")
        .expect("root split handle again");
    vcx.simulate_event(MouseDownEvent {
        position: root_handle2.center(),
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let (root_after, nested_after) = wb.read_with(vcx, |w, _| {
        let root_ratio = match w.pane_tree().root() {
            gmark_workbench::PaneNode::Split { ratio, .. } => *ratio,
            _ => panic!("expected split root"),
        };
        let nested_ratio = match w.pane_tree().root() {
            gmark_workbench::PaneNode::Split { second, .. } => match second.as_ref() {
                gmark_workbench::PaneNode::Split { ratio, .. } => *ratio,
                _ => panic!("expected nested split"),
            },
            _ => panic!("expected split root"),
        };
        (root_ratio, nested_ratio)
    });
    assert!(
        (root_after - 0.5).abs() < 0.001,
        "double-click should reset only the root split to 0.5, got {root_after}"
    );
    assert!(
        (nested_after - nested_before).abs() < 0.001,
        "sibling nested split must keep its ratio {nested_before}, got {nested_after}"
    );
    assert!(vcx.debug_bounds("wb-resize-drag-backdrop").is_none());
}

/// Phase B: Escape干净取消进行中的侧栏拖拽与拆分拖拽，预览值不提交、偏好不被覆盖。
#[gpui::test]
fn escape_cancels_active_sidebar_and_split_drags_cleanly(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(true, 248.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(1400.0), px(800.0)));
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            let doc_a = MockDocData::new("a.md", "# A", None, false);
            let item_a = MockPaneItem::create(
                FormatId::MARKDOWN,
                DocumentCapabilities::markdown(),
                doc_a,
                "live",
                None,
                cx,
            );
            let p1 = wb.focused_pane_id();
            wb.open_item_in_pane(p1, item_a.into_any(), true, cx)
                .expect("open a");
            let _ = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split");
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 1. 侧栏拖拽：按下、移动 +200px（出现遮罩且预览变宽），然后 Escape 取消。
    let ws_before = sidebar.read_with(vcx, |s, _| s.width());
    let ws_handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_mouse_down(ws_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let moved = point(ws_handle.center().x + px(200.0), ws_handle.center().y);
    vcx.simulate_mouse_move(moved, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "backdrop should be visible during active drag"
    );
    let preview_bounds = vcx
        .debug_bounds("wb-workspace-sidebar")
        .expect("ws sidebar during drag");
    assert!(
        f32::from(preview_bounds.size.width) > ws_before + 50.0,
        "visual preview should widen during drag"
    );

    vcx.simulate_keystrokes("escape");
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "backdrop must be gone after Escape"
    );
    let ws_after_escape = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        (ws_after_escape - ws_before).abs() < 0.01,
        "preferred width must be unchanged after Escape: before={ws_before} after={ws_after_escape}"
    );
    let rendered_after = vcx
        .debug_bounds("wb-workspace-sidebar")
        .expect("ws sidebar after escape");
    assert!(
        (f32::from(rendered_after.size.width) - ws_before).abs() <= 1.0,
        "rendered width must revert to pre-drag value"
    );

    // 2. 拆分拖拽：按下根拆分柄、移动、Escape，比例回退。
    let ratio_before = wb.read_with(vcx, |w, _| match w.pane_tree().root() {
        gmark_workbench::PaneNode::Split { ratio, .. } => *ratio,
        _ => panic!("expected split root"),
    });
    let split_handle = vcx
        .debug_bounds("wb-pane-split-handle-root")
        .expect("split handle");
    vcx.simulate_mouse_down(split_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let split_moved = point(split_handle.center().x + px(150.0), split_handle.center().y);
    vcx.simulate_mouse_move(split_moved, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("wb-resize-drag-backdrop").is_some());

    vcx.simulate_keystrokes("escape");
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("wb-resize-drag-backdrop").is_none());
    let ratio_after = wb.read_with(vcx, |w, _| match w.pane_tree().root() {
        gmark_workbench::PaneNode::Split { ratio, .. } => *ratio,
        _ => panic!("expected split root"),
    });
    assert!(
        (ratio_after - ratio_before).abs() < 0.001,
        "split ratio must revert after Escape: before={ratio_before} after={ratio_after}"
    );
}

/// Phase B: 无位移的按下-松开不会把被窗口压缩的有效宽度写回偏好，拉宽后偏好完整恢复。
#[gpui::test]
fn noop_click_preserves_compressed_preferred_width(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (_wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        // 右侧栏关闭，简化预算模型。
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(false, 248.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let sidebar = sidebar_out.expect("sidebar");

    // 在 1920px 宽窗下把偏好宽度设为 700px。
    vcx.simulate_resize(size(px(1920.0), px(800.0)));
    vcx.update(|_window, cx| {
        sidebar.update(cx, |s, cx| s.set_width(700.0, cx));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let preferred_initial = sidebar.read_with(vcx, |s, _| s.width());
    assert!((preferred_initial - 700.0).abs() < 0.01);

    // 缩小到 1000px：有效宽度被压缩，但偏好仍是 700px。
    vcx.simulate_resize(size(px(1000.0), px(800.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let compressed_rendered = vcx
        .debug_bounds("wb-workspace-sidebar")
        .expect("ws sidebar compressed");
    let compressed_width = f32::from(compressed_rendered.size.width);
    assert!(
        compressed_width < 700.0,
        "effective width should compress below preferred on narrow window, got {compressed_width}"
    );
    let preferred_compressed = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        (preferred_compressed - 700.0).abs() < 0.01,
        "preferred width must stay 700 while compressed, got {preferred_compressed}"
    );

    // 在调宽手柄上按下后不移动直接松开（no-op click）。
    let handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 偏好仍不应被 no-op click 覆盖。
    let preferred_after_click = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        (preferred_after_click - 700.0).abs() < 0.01,
        "no-op click must not overwrite compressed preferred width, got {preferred_after_click}"
    );

    // 拉回 1920px：渲染宽度与偏好都恢复为 700px。
    vcx.simulate_resize(size(px(1920.0), px(800.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let restored_rendered = vcx
        .debug_bounds("wb-workspace-sidebar")
        .expect("ws sidebar restored");
    assert!(
        (f32::from(restored_rendered.size.width) - 700.0).abs() <= 1.0,
        "rendered width should restore to 700, got {}",
        f32::from(restored_rendered.size.width)
    );
    let preferred_restored = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        (preferred_restored - 700.0).abs() < 0.01,
        "preferred width should still be 700 after restore, got {preferred_restored}"
    );
}

/// Phase B: 拖拽调宽全程不抢占键盘焦点，侧栏内焦点保持不变。
#[gpui::test]
fn keyboard_focus_is_preserved_during_resize_drag(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (_wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(true, 248.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let _sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(1400.0), px(800.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 聚焦侧栏视图并确认焦点生效。
    let sidebar_focus = _sidebar.read_with(vcx, |s, cx| s.focus_handle(cx));
    vcx.update(|window, cx| {
        window.focus(&sidebar_focus, cx);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|window, _cx| {
        assert!(
            sidebar_focus.is_focused(window),
            "sidebar focus handle should be focused before drag"
        );
    });

    // 拖拽调宽手柄。
    let handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let target = point(handle.center().x + px(80.0), handle.center().y);
    vcx.simulate_mouse_move(target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 焦点仍在侧栏上，未被拖拽逻辑抢占。
    vcx.update(|window, _cx| {
        assert!(
            sidebar_focus.is_focused(window),
            "sidebar focus must survive resize drag"
        );
    });
}

/// Phase B: 拖拽进行中窗口缩小到紧凑断点以下时，活动拖拽被清除、调宽手柄隐藏、抽屉不溢出。
#[gpui::test]
fn compact_transition_clears_active_drag_and_hides_handles(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (_wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(true, 248.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    vcx.simulate_resize(size(px(1200.0), px(800.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 开始拖拽左侧栏并移动，确认遮罩出现。
    let handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let target = point(handle.center().x + px(100.0), handle.center().y);
    vcx.simulate_mouse_move(target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "backdrop should be present during drag on wide window"
    );

    // 将窗口缩小到 820px（< 900px 紧凑断点）。
    vcx.simulate_resize(size(px(820.0), px(800.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 活动拖拽被清除：遮罩与两个调宽手柄全部消失。
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "drag backdrop must be cleared on compact transition"
    );
    assert!(
        vcx.debug_bounds("wb-workspace-resize-handle").is_none(),
        "workspace resize handle must be hidden in compact mode"
    );
    assert!(
        vcx.debug_bounds("wb-document-sidebar-resize-handle")
            .is_none(),
        "document resize handle must be hidden in compact mode"
    );

    // 紧凑抽屉在视口内且不溢出。
    let drawer = vcx
        .debug_bounds("wb-compact-workspace-drawer")
        .expect("compact workspace drawer");
    assert!(
        f32::from(drawer.size.width) <= 820.0,
        "drawer width {} must fit inside 820px viewport",
        f32::from(drawer.size.width)
    );
    assert!(
        drawer.left() >= px(0.0) && drawer.right() <= px(820.0),
        "drawer must stay within viewport bounds: {drawer:?}"
    );
}

/// Phase C1: 三窗格水平拆分在极端拖拽下仍尊重像素最小值，所有窗格保持可见。
#[gpui::test]
fn nested_three_pane_split_respects_pixel_minimums_at_extremes(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    vcx.simulate_resize(size(px(1000.0), px(800.0)));
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            for name in ["a.md", "b.md", "c.md"] {
                let doc = MockDocData::new(name, "# Doc", None, false);
                let item = MockPaneItem::create(
                    FormatId::MARKDOWN,
                    DocumentCapabilities::markdown(),
                    doc,
                    "live",
                    None,
                    cx,
                );
                let pane = wb.focused_pane_id();
                wb.open_item_in_pane(pane, item.into_any(), true, cx)
                    .expect("open item");
                if name != "c.md" {
                    let _ = wb
                        .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                        .expect("split");
                }
            }
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(wb.read_with(vcx, |w, _| w.pane_tree().pane_count()), 3);

    // 收集三个叶子的 debug selector（测试代码，允许泄漏以获得 'static 引用）。
    let leaf_selectors: Vec<&'static str> = wb.read_with(vcx, |w, _| {
        fn collect(node: &gmark_workbench::PaneNode, out: &mut Vec<String>) {
            match node {
                gmark_workbench::PaneNode::Leaf(id) => {
                    out.push(format!("wb-pane-leaf-{}", id.as_uuid()));
                }
                gmark_workbench::PaneNode::Split { first, second, .. } => {
                    collect(first, out);
                    collect(second, out);
                }
            }
        }
        let mut out = Vec::new();
        collect(w.pane_tree().root(), &mut out);
        out.into_iter()
            .map(|s| Box::leak(s.into_boxed_str()) as &'static str)
            .collect()
    });
    assert_eq!(leaf_selectors.len(), 3);

    // 把根拆分柄极限向右拖。
    let root_handle = vcx
        .debug_bounds("wb-pane-split-handle-root")
        .expect("root handle");
    vcx.simulate_mouse_down(root_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let extreme_right = point(px(10_000.0), root_handle.center().y);
    vcx.simulate_mouse_move(extreme_right, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(extreme_right, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 三个叶子仍然可见且宽度非零。
    for selector in &leaf_selectors {
        let bounds = vcx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("leaf {selector} should remain visible"));
        assert!(
            f32::from(bounds.size.width) > 0.0,
            "leaf {selector} must have non-zero width at extreme right drag"
        );
    }

    // 再极限向左拖。
    let root_handle2 = vcx
        .debug_bounds("wb-pane-split-handle-root")
        .expect("root handle again");
    vcx.simulate_mouse_down(root_handle2.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let extreme_left = point(px(-5_000.0), root_handle2.center().y);
    vcx.simulate_mouse_move(extreme_left, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(extreme_left, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    for selector in &leaf_selectors {
        let bounds = vcx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("leaf {selector} should remain visible"));
        assert!(
            f32::from(bounds.size.width) > 0.0,
            "leaf {selector} must have non-zero width at extreme left drag"
        );
    }
}

/// Pi-A2 回归 3：无 Chrome（NoopChromeSlot）下垂直拆分手柄中心 Y 与物理边界对齐（≤1.5px）。
#[gpui::test]
fn vertical_split_handle_aligns_with_physical_boundary_no_chrome(cx: &mut TestAppContext) {
    init_test_app(cx);
    // Workbench::new 默认使用 NoopChromeSlot：无标题栏、无状态栏。
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    vcx.simulate_resize(size(px(1000.0), px(800.0)));
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            let doc_a = MockDocData::new("a.md", "# A", None, false);
            let item_a = MockPaneItem::create(
                FormatId::MARKDOWN,
                DocumentCapabilities::markdown(),
                doc_a,
                "live",
                None,
                cx,
            );
            let p1 = wb.focused_pane_id();
            wb.open_item_in_pane(p1, item_a.into_any(), true, cx)
                .expect("open a");
            // 向下拆分 -> SplitAxis::Vertical（上下结构）。
            let _ = wb
                .split_focused(PaneSplitDirection::Down, false, None, window, cx)
                .expect("split down");
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 收集两个叶子的 debug selector。
    let leaf_selectors: Vec<&'static str> = wb.read_with(vcx, |w, _| {
        fn collect(node: &gmark_workbench::PaneNode, out: &mut Vec<String>) {
            match node {
                gmark_workbench::PaneNode::Leaf(id) => {
                    out.push(format!("wb-pane-leaf-{}", id.as_uuid()));
                }
                gmark_workbench::PaneNode::Split { first, second, .. } => {
                    collect(first, out);
                    collect(second, out);
                }
            }
        }
        let mut out = Vec::new();
        collect(w.pane_tree().root(), &mut out);
        out.into_iter()
            .map(|s| Box::leak(s.into_boxed_str()) as &'static str)
            .collect()
    });
    assert_eq!(leaf_selectors.len(), 2);

    let top_leaf = vcx.debug_bounds(leaf_selectors[0]).expect("top leaf");
    let bottom_leaf = vcx.debug_bounds(leaf_selectors[1]).expect("bottom leaf");
    let handle = vcx
        .debug_bounds("wb-pane-split-handle-root")
        .expect("vertical split handle");

    // 手柄中心 Y 应与「上叶子底边 + 下叶子顶边」的中点对齐（1px 分隔线居中）。
    let boundary_y = (f32::from(top_leaf.bottom()) + f32::from(bottom_leaf.top())) / 2.0;
    let handle_center_y = f32::from(handle.center().y);
    assert!(
        (handle_center_y - boundary_y).abs() <= 1.5,
        "handle center Y {handle_center_y} must align with physical boundary {boundary_y} within 1.5px (top.bottom={}, bottom.top={})",
        f32::from(top_leaf.bottom()),
        f32::from(bottom_leaf.top())
    );
}

/// Pi-A2 回归 4：多窗格外半区手柄拖拽不抢焦点（`.occlude()` 阻止穿透）。
#[gpui::test]
fn multi_pane_outer_half_handle_drag_does_not_steal_focus(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    vcx.simulate_resize(size(px(1200.0), px(800.0)));
    let left_pane = vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            let doc_a = MockDocData::new("a.md", "# A", None, false);
            let item_a = MockPaneItem::create(
                FormatId::MARKDOWN,
                DocumentCapabilities::markdown(),
                doc_a,
                "live",
                None,
                cx,
            );
            let p1 = wb.focused_pane_id();
            wb.open_item_in_pane(p1, item_a.into_any(), true, cx)
                .expect("open a");
            let (p2, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
            let doc_b = MockDocData::new("b.md", "# B", None, false);
            let item_b = MockPaneItem::create(
                FormatId::MARKDOWN,
                DocumentCapabilities::markdown(),
                doc_b,
                "live",
                None,
                cx,
            );
            wb.open_item_in_pane(p2, item_b.into_any(), true, cx)
                .expect("open b");
            // 聚焦左窗格。
            let _ = wb.focus_pane(p1, window, cx);
            p1
        })
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(wb.read_with(vcx, |w, _| w.focused_pane_id()), left_pane);

    // 按下拆分手柄的右半区（+2px，进入未聚焦的右窗格一侧）并拖拽。
    let handle = vcx
        .debug_bounds("wb-pane-split-handle-root")
        .expect("split handle");
    let press = point(handle.center().x + px(2.0), handle.center().y);
    vcx.simulate_mouse_down(press, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let drag = point(press.x + px(30.0), press.y);
    vcx.simulate_mouse_move(drag, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(drag, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 焦点必须仍在左窗格，未被右窗格的 capture_any_mouse_down 抢走。
    assert_eq!(
        wb.read_with(vcx, |w, _| w.focused_pane_id()),
        left_pane,
        "focus must stay on left pane after dragging the right (outer) half of the split handle"
    );
}

/// Pi-A2 回归 5：完整 click1 -> click2 -> click3 序列（武装/重置/忽略）。
#[gpui::test]
fn full_click_sequence_arm_reset_ignore(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (_wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(false, 248.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(1400.0), px(800.0)));
    vcx.update(|_window, cx| {
        sidebar.update(cx, |s, cx| s.set_width(500.0, cx));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");

    // Click 1（click_count=1）：down 武装拖拽，up 无位移结束 -> 不提交，宽度不变。
    vcx.simulate_event(MouseDownEvent {
        position: handle.center(),
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 1,
        first_mouse: false,
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        (sidebar.read_with(vcx, |s, _| s.width()) - 500.0).abs() < 0.01,
        "click 1 with no movement must not change width"
    );

    // Click 2（click_count=2）：重置为默认值 256，且不残留拖拽遮罩。
    vcx.simulate_event(MouseDownEvent {
        position: handle.center(),
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        (sidebar.read_with(vcx, |s, _| s.width()) - 256.0).abs() < 0.01,
        "click 2 must reset to default 256"
    );
    assert!(vcx.debug_bounds("wb-resize-drag-backdrop").is_none());

    // 恢复到 500 以验证 click 3 被忽略。
    vcx.update(|_window, cx| {
        sidebar.update(cx, |s, cx| s.set_width(500.0, cx));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // Click 3（click_count=3）：忽略（stop_propagation），不重置、不武装。
    vcx.simulate_event(MouseDownEvent {
        position: handle.center(),
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 3,
        first_mouse: false,
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        (sidebar.read_with(vcx, |s, _| s.width()) - 500.0).abs() < 0.01,
        "click 3 must be ignored (width stays 500, no reset)"
    );
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "click 3 must not leave a drag backdrop"
    );
}

/// Pi-A2 回归 6：停靠态拖拽进行中窗口缩放（仍停靠）时活动拖拽被取消、编辑区达标。
#[gpui::test]
fn window_resize_during_active_docked_drag_cancels_cleanly(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (_wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(false, 248.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let _sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(1800.0), px(800.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 开始左侧栏拖拽并移动，确认遮罩出现。
    let handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let target = point(handle.center().x + px(100.0), handle.center().y);
    vcx.simulate_mouse_move(target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "backdrop should be present during active drag"
    );

    // 窗口缩放到 1000x800（仍 >900px 断点，保持停靠态）。
    vcx.simulate_resize(size(px(1000.0), px(800.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 活动拖拽被生命周期校验取消：遮罩消失。
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "drag backdrop must be cleared when window resizes during active docked drag"
    );
    // 编辑区宽度仍满足 >= 399px（400px 最小值含 1px 容差）。
    let pane_container = vcx
        .debug_bounds("wb-pane-tree-container")
        .expect("pane container");
    assert!(
        f32::from(pane_container.size.width) >= 399.0,
        "editor width must stay >= 399 after window resize during drag, got {}",
        f32::from(pane_container.size.width)
    );
}

/// Pi-A2 回归 8：运行时 setter 传入 NaN 时保留既有宽度。
#[gpui::test]
fn runtime_setter_nan_preserves_existing_width(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (_wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    vcx.simulate_resize(size(px(1400.0), px(800.0)));

    // WorkspaceSidebarView::set_width：NaN 保留 700。
    let sidebar = vcx.update(|_window, cx| cx.new(WorkspaceSidebarView::new));
    vcx.update(|_window, cx| {
        sidebar.update(cx, |s, cx| {
            s.set_width(700.0, cx);
            assert!((s.width() - 700.0).abs() < 0.01);
            s.set_width(f32::NAN, cx);
            assert!(
                (s.width() - 700.0).abs() < 0.01,
                "WorkspaceSidebarView::set_width(NAN) must preserve existing width 700, got {}",
                s.width()
            );
            s.set_width(f32::INFINITY, cx);
            assert!(
                (s.width() - 700.0).abs() < 0.01,
                "WorkspaceSidebarView::set_width(INFINITY) must preserve existing width 700, got {}",
                s.width()
            );
        });
    });

    // OutlineSidebarState::set_width：NaN 保留 600。
    let mut outline_state = gmark_workbench::workspace::OutlineSidebarState::default();
    outline_state.set_width(600.0);
    assert!((outline_state.width - 600.0).abs() < 0.01);
    outline_state.set_width(f32::NAN);
    assert!(
        (outline_state.width - 600.0).abs() < 0.01,
        "OutlineSidebarState::set_width(NAN) must preserve existing width 600, got {}",
        outline_state.width
    );
    outline_state.set_width(f32::NEG_INFINITY);
    assert!(
        (outline_state.width - 600.0).abs() < 0.01,
        "OutlineSidebarState::set_width(NEG_INFINITY) must preserve existing width 600, got {}",
        outline_state.width
    );
}

/// Pi-Fix-WB 回归 1：拖拽可见侧栏时，已关闭（Hidden）的对侧侧栏偏好宽度绝不被腐蚀。
///
/// 场景：右侧大纲偏好宽度设为 600px 但处于关闭态（effective=0），拖拽左侧栏从 256px
/// 到 420px 并松手。旧实现会在提交时把 `opposite_effective_width`（0）写回右侧偏好，
/// 被钳制为最小值 160px；修复后必须保持 600px 不变。
#[gpui::test]
fn hidden_opposite_sidebar_width_never_corrupted_when_dragging_visible_sidebar(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        // 右侧大纲：偏好宽度 600px，但处于关闭态（open=false）。
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(false, 600.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(1600.0), px(800.0)));
    vcx.update(|_window, cx| {
        sidebar.update(cx, |s, cx| s.set_width(256.0, cx));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 确认右侧偏好宽度确实是 600px（关闭态不影响持久化偏好）。
    let doc_before = wb.read_with(vcx, |w, cx| {
        w.serialize_session(cx)
            .document_sidebar_width
            .unwrap_or(0.0)
    });
    assert!(
        (doc_before - 600.0).abs() < 0.01,
        "document sidebar preferred width must be 600 before drag, got {doc_before}"
    );

    // 拖拽左侧栏从 256px 向右拖 164px 到 420px 并松手。
    let ws_handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws resize handle");
    vcx.simulate_mouse_down(ws_handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let target = point(ws_handle.center().x + px(164.0), ws_handle.center().y);
    vcx.simulate_mouse_move(target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_mouse_up(target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 左侧栏宽度确实变了（拖拽生效）。
    let ws_after = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        ws_after > 256.0 + 100.0,
        "workspace sidebar should have widened, got {ws_after}"
    );

    // 关键断言：右侧已关闭侧栏的偏好宽度必须仍为 600px，绝不能被覆盖为 160px。
    let doc_after = wb.read_with(vcx, |w, cx| {
        w.serialize_session(cx)
            .document_sidebar_width
            .unwrap_or(0.0)
    });
    assert!(
        (doc_after - 600.0).abs() < 0.01,
        "hidden document sidebar preferred width must stay 600 after dragging visible sidebar, got {doc_after}"
    );
}

/// Pi-Fix-WB 回归 2：侧栏手柄快速 down+up 且中间没有 draw 时，绝不残留陈旧拖拽。
///
/// 旧实现的侧栏手柄没有 `on_mouse_up`/`on_mouse_up_out`，快速点击时 down 武装拖拽、
/// up 在下一帧背景重绘前到达，导致拖拽状态残留。修复后 down+up 后 backdrop 必须为 None。
#[gpui::test]
fn sidebar_quick_down_up_without_draw_leaves_no_stale_drag(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (_wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(false, 248.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let _sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(1400.0), px(800.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");

    // 关键：mouse_down 后立即 mouse_up，中间绝不调用 draw。
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(handle.center(), MouseButton::Left, Modifiers::none());

    // 现在才 draw：backdrop 必须为 None（零陈旧拖拽）。
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "quick down+up without intervening draw must not leave a stale drag backdrop"
    );
}

/// Pi-Fix-WB 回归 3：拖拽进行中打开模态会同步取消拖拽，松手时绝不提交。
#[gpui::test]
fn modal_open_during_drag_cancels_synchronously_and_release_does_not_commit(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(false, 248.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(1400.0), px(800.0)));
    vcx.update(|_window, cx| {
        sidebar.update(cx, |s, cx| s.set_width(300.0, cx));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let ws_before = sidebar.read_with(vcx, |s, _| s.width());

    // 开始拖拽左侧栏并移动 +150px。
    let handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let moved = point(handle.center().x + px(150.0), handle.center().y);
    vcx.simulate_mouse_move(moved, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "backdrop should be active during drag"
    );

    // 拖拽进行中打开模态：必须同步取消拖拽。
    vcx.update(|_window, cx| {
        wb.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::Info(InfoModal {
                    title: "Test".into(),
                    body: "modal opened during drag".into(),
                    warning: false,
                }),
                cx,
            );
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "backdrop must be gone immediately after modal opens during drag"
    );

    // 此时松手：绝不能提交之前的预览值。
    vcx.simulate_mouse_up(moved, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let ws_after = sidebar.read_with(vcx, |s, _| s.width());
    assert!(
        (ws_after - ws_before).abs() < 0.01,
        "width must not commit after modal-cancelled drag: before={ws_before} after={ws_after}"
    );
}

/// Pi-Fix-WB 回归 4：侧栏拖拽嵌套窗格拆分时编辑区宽度 1:1 跟随（无符号错误/无累积漂移）。
///
/// 旧实现对 `last_pane_tree_bounds` 累加 delta 且 Workspace 方向符号错误，
/// 导致多次中间移动后渲染宽度与 `pane_tree_container_size` 严重偏离。
#[gpui::test]
fn sidebar_drag_with_nested_split_keeps_editor_width_one_to_one(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(false, 248.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let _sidebar = sidebar_out.expect("sidebar");
    vcx.simulate_resize(size(px(1600.0), px(800.0)));
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            let doc_a = MockDocData::new("a.md", "# A", None, false);
            let item_a = MockPaneItem::create(
                FormatId::MARKDOWN,
                DocumentCapabilities::markdown(),
                doc_a,
                "live",
                None,
                cx,
            );
            let p1 = wb.focused_pane_id();
            wb.open_item_in_pane(p1, item_a.into_any(), true, cx)
                .expect("open a");
            // 打开 2 个水平窗格（根拆分 + 嵌套拆分）。
            let _ = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split 1");
            let _ = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split 2");
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 开始拖拽左侧栏，分 3 次中间移动共 +120px，每步验证渲染宽度与计算宽度一致。
    let handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let start_x = handle.center().x;
    for step in [40.0_f32, 80.0, 120.0] {
        let target = point(start_x + px(step), handle.center().y);
        vcx.simulate_mouse_move(target, MouseButton::Left, Modifiers::none());
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        // 渲染的 pane 容器宽度。
        let rendered = vcx
            .debug_bounds("wb-pane-tree-container")
            .expect("pane container");
        let rendered_w = f32::from(rendered.size.width);

        // 核心断言：渲染宽度必须 > 0 且随拖拽单调变化，不出现符号翻转或累积漂移。
        assert!(
            rendered_w > 1.0,
            "pane container width must stay positive at step {step}, got {rendered_w}"
        );

        // 验证渲染宽度与「内容宽度 - 左侧栏当前渲染宽度」一致（1:1 跟随，无漂移）。
        let ws_rendered = vcx
            .debug_bounds("wb-workspace-sidebar")
            .expect("ws sidebar during drag");
        let ws_rendered_w = f32::from(ws_rendered.size.width);
        let expected_pane_w = (1600.0_f32 - ws_rendered_w).max(1.0);
        assert!(
            (rendered_w - expected_pane_w).abs() <= 1.5,
            "pane container width {rendered_w} must match content({}) - sidebar({ws_rendered_w}) = {expected_pane_w} within 1.5px at step {step}",
            1600.0_f32
        );
    }

    // 松手提交。
    let final_target = point(start_x + px(120.0), handle.center().y);
    vcx.simulate_mouse_up(final_target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 提交后渲染宽度与持久化宽度一致（零 release jump）。
    let persisted_ws = _sidebar.read_with(vcx, |s, _| s.width());
    let rendered_ws = vcx
        .debug_bounds("wb-workspace-sidebar")
        .expect("ws sidebar after drag");
    assert!(
        (f32::from(rendered_ws.size.width) - persisted_ws).abs() <= 1.5,
        "rendered width {} must match persisted {persisted_ws} within 1.5px after release",
        f32::from(rendered_ws.size.width)
    );
}

/// Pi-Fix-WB 回归 5：Escape 拦截器限定到发起拖拽的窗口，跨窗口 Escape 绝不误取消。
#[gpui::test]
fn cross_window_escape_isolation(cx: &mut TestAppContext) {
    init_test_app(cx);

    // 创建两个独立窗口。
    let wb1_handle = cx.add_window(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(false, 248.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        wb
    });
    let wb2_handle = cx.add_window(|_window, cx| Workbench::new(cx));

    // 为两个窗口分别创建 VisualTestContext（各自持有克隆的 TestAppContext）。
    let cx_clone = cx.clone();
    let mut vcx1 = VisualTestContext::from_window(*wb1_handle, &cx_clone);
    let mut vcx2 = VisualTestContext::from_window(*wb2_handle, &cx_clone);

    vcx1.simulate_resize(size(px(1400.0), px(800.0)));
    vcx2.simulate_resize(size(px(1400.0), px(800.0)));
    vcx1.update(|window, cx| window.draw(cx).clear(cx));
    vcx2.update(|window, cx| window.draw(cx).clear(cx));

    // 在 wb1 中开始侧栏拖拽。
    let handle = vcx1
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle in wb1");
    vcx1.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx1.update(|window, cx| window.draw(cx).clear(cx));
    let moved = point(handle.center().x + px(80.0), handle.center().y);
    vcx1.simulate_mouse_move(moved, MouseButton::Left, Modifiers::none());
    vcx1.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx1.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "wb1 drag backdrop should be active"
    );

    // 在 wb2 中 dispatch Escape：wb1 的拖拽必须仍然活跃（跨窗口隔离）。
    cx.simulate_keystrokes(*wb2_handle, "escape");
    vcx1.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx1.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "wb1 drag must survive Escape dispatched in wb2 (cross-window isolation)"
    );

    // 在 wb1 中 dispatch Escape：wb1 的拖拽必须被取消。
    cx.simulate_keystrokes(*wb1_handle, "escape");
    vcx1.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx1.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "wb1 drag must be cancelled by Escape dispatched in wb1"
    );
}

/// Pi-Fix-WB 第三轮回归 1：紧凑窗口（<900px）内必须允许拖拽窗格拆分线。
///
/// 旧实现在 `validate_resize_drag_lifecycle` 中只要 `layout.is_compact` 就取消
/// PaneSplit 拖拽，导致紧凑窗口内拆分线完全无法拖拽。修复后仅在紧凑状态
/// 相对拖拽起点发生翻转时才取消。
#[gpui::test]
fn compact_window_pane_split_drag_succeeds(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    // 820px < 900px 紧凑断点。
    vcx.simulate_resize(size(px(820.0), px(700.0)));
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            let doc_a = MockDocData::new("a.md", "# A", None, false);
            let item_a = MockPaneItem::create(
                FormatId::MARKDOWN,
                DocumentCapabilities::markdown(),
                doc_a,
                "live",
                None,
                cx,
            );
            let p1 = wb.focused_pane_id();
            wb.open_item_in_pane(p1, item_a.into_any(), true, cx)
                .expect("open a");
            let _ = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let ratio_before = wb.read_with(vcx, |w, _| match w.pane_tree().root() {
        gmark_workbench::PaneNode::Split { ratio, .. } => *ratio,
        _ => panic!("expected split root"),
    });

    // 在紧凑窗口内拖拽根拆分线 +80px。
    let handle = vcx
        .debug_bounds("wb-pane-split-handle-root")
        .expect("split handle in compact window");
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "backdrop must appear when starting split drag in compact window"
    );
    let target = point(handle.center().x + px(80.0), handle.center().y);
    vcx.simulate_mouse_move(target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "backdrop must persist during split drag move in compact window"
    );
    vcx.simulate_mouse_up(target, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let ratio_after = wb.read_with(vcx, |w, _| match w.pane_tree().root() {
        gmark_workbench::PaneNode::Split { ratio, .. } => *ratio,
        _ => panic!("expected split root"),
    });
    assert!(
        (ratio_after - ratio_before).abs() > 0.01,
        "split ratio must change after dragging in compact window: before={ratio_before} after={ratio_after}"
    );
}

/// Pi-Fix-WB 第三轮回归 2：拖拽中关闭被压缩的对侧侧栏必须取消拖拽且不腐蚀偏好宽度。
///
/// 场景：1000x800 窗口，左右偏好 (700, 600) 被压缩为有效 (300, 300)。
/// 开始拖拽左侧栏、移动 -40px，然后中途关闭右侧文档侧栏，再松手。
/// 修复后：validate 检测到 opposite_docked变化 → 取消拖拽；
/// 序列化的 document_sidebar_width 必须仍为 600.0。
#[gpui::test]
fn hiding_compressed_opposite_sidebar_mid_drag_cancels_and_preserves_preference(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let mut sidebar_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let weak_wb = cx.entity().downgrade();
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let ws_slot = WorkspaceSidebarSlot::new(sidebar.clone(), cx);
        // 右侧文档侧栏：打开状态，偏好宽度 600px。
        let chrome = StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(true, 600.0);
        wb.set_workspace_slot(Box::new(ws_slot), cx);
        wb.set_chrome_slot(Box::new(chrome), cx);
        sidebar_out = Some(sidebar);
        wb
    });
    let sidebar = sidebar_out.expect("sidebar");
    // 1000x800：内容宽度 1000，编辑区最小保留 400，双侧栏预算 600，
    // 偏好 (700, 600) 总和 1300 > 600 → 被压缩。
    vcx.simulate_resize(size(px(1000.0), px(800.0)));
    vcx.update(|_window, cx| {
        sidebar.update(cx, |s, cx| s.set_width(700.0, cx));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    //确认右侧偏好宽度是 600px。
    let doc_before = wb.read_with(vcx, |w, cx| {
        w.serialize_session(cx)
            .document_sidebar_width
            .unwrap_or(0.0)
    });
    assert!(
        (doc_before - 600.0).abs() < 0.01,
        "document sidebar preferred width must be 600 before drag, got {doc_before}"
    );

    // 开始拖拽左侧栏并向左移动 -40px（缩小左侧栏）。
    let handle = vcx
        .debug_bounds("wb-workspace-resize-handle")
        .expect("ws handle");
    vcx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let moved = point(handle.center().x - px(40.0), handle.center().y);
    vcx.simulate_mouse_move(moved, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_some(),
        "backdrop should be active during drag"
    );

    // 拖拽中途关闭右侧文档侧栏：替换 chrome slot 为关闭态（保留相同偏好宽度 600）。
    // set_chrome_slot 触发 notify → 下一帧 render 时 validate_resize_drag_lifecycle
    // 检测到 opposite_docked 从 true 变为 false → 同步取消拖拽。
    vcx.update(|_window, cx| {
        wb.update(cx, |wb, cx| {
            let weak_wb = cx.entity().downgrade();
            let chrome =
                StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(false, 600.0);
            wb.set_chrome_slot(Box::new(chrome), cx);
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 关键断言 1：渲染后拖拽必须已被同步取消（backdrop 消失），
    // 旧实现缺少 opposite_docked 变化检查，此处 backdrop 仍会残留。
    assert!(
        vcx.debug_bounds("wb-resize-drag-backdrop").is_none(),
        "backdrop must be gone immediately after opposite sidebar is closed mid-drag"
    );

    // 此时松手：拖拽已取消，finish_resize_drag 应为 no-op，绝不提交陈旧预览值。
    vcx.simulate_mouse_up(moved, MouseButton::Left, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 关键断言 2：右侧文档侧栏的偏好宽度必须仍为 600px。
    // 旧实现会在松手时把陈旧的 opposite_effective_width（压缩值约 300）
    // 写入新插槽，将偏好从 600 覆盖为 300。
    let doc_after = wb.read_with(vcx, |w, cx| {
        w.serialize_session(cx)
            .document_sidebar_width
            .unwrap_or(0.0)
    });
    assert!(
        (doc_after - 600.0).abs() < 0.01,
        "document sidebar preferred width must stay 600 after mid-drag close, got {doc_after}"
    );
}
