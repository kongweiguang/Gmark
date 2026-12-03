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
    ChromeSnapshot, CommandDispatchResult, DocumentCommand, GlobalEditorSettings,
    PaneSplitDirection, StatusBarContribution, TransientOverlayState, Workbench, WorkbenchEvent,
    chrome::{
        ShellChromeAction, StandardChromeSlot, StatusBarConfig, UpdatePanelAction,
        UpdatePanelState, UpdatePanelView, open_status_overflow_picker, open_view_mode_picker,
        partition_status_bar_overflow, summarize_status_bar_localized,
    },
    workspace::{WorkspaceSidebarSlot, WorkspaceSidebarView},
};
use gpui::{AppContext as _, Modifiers, MouseButton, TestAppContext, point, px, size};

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
