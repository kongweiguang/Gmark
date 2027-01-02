// @author kongweiguang

//! Wave B shell interaction, preference sync, tab-bar operations, and dev-mode update-notice regression tests.

use crate::common;
#[path = "waveb_shell_interactions/resize_geometry.rs"]
mod resize_geometry;
#[path = "waveb_shell_interactions/resize_handles.rs"]
mod resize_handles;
#[path = "waveb_shell_interactions/resize_lifecycle.rs"]
mod resize_lifecycle;
#[path = "waveb_shell_interactions/resize_ownership.rs"]
mod resize_ownership;
#[path = "waveb_shell_interactions/resize_transactions.rs"]
mod resize_transactions;

use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use gmark_config::{AppPreferences, EditorSettingsState, StatusBarButton};
use gmark_document::{DocumentCapabilities, FormatId};
use gmark_ui::i18n::{I18nManager, I18nStrings};
use gmark_workbench::{
    ChromeSnapshot, CommandDispatchResult, DocumentCommand, GlobalEditorSettings,
    StatusBarContribution, TransientOverlayState, Workbench, WorkbenchEvent,
    chrome::{
        ShellChromeAction, StandardChromeSlot, StatusBarConfig, UpdatePanelAction,
        UpdatePanelState, UpdatePanelView, open_status_overflow_picker, open_view_mode_picker,
        partition_status_bar_overflow, summarize_status_bar_localized,
    },
};
use gpui::{Modifiers, MouseButton, TestAppContext, px, size};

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

    // 1. When word_count == None, as long as selection_chars > 0 the selected character count is still shown correctly (Chinese and English).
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

    // 2. Narrow-screen overflow segmentation: no collapse at >=900, secondary segments and custom buttons collapse at <900, line/column and selection collapse further at <760.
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

    // 3. The overflow menu goes through OverlayStack::StatusPicker, and triggered custom-button commands are dispatched back to the shell action hook.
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

    // ShowDocumentOutline genuinely drives the shell's ToggleDocumentSidebar.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::ShowDocumentOutline, window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
    assert_eq!(outline_toggles.load(Ordering::SeqCst), 1);

    // Reorder t3 -> 0 within the same pane.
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

    // Right-click opens the tab context menu with the 6 standard actions, and executing "Close tabs to the right" closes t2.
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

    // Middle-click closes ui-tab-0 (t3), leaving t1.
    let tab0_bounds = vcx.debug_bounds("ui-tab-0").expect("ui-tab-0");
    vcx.simulate_mouse_down(tab0_bounds.center(), MouseButton::Middle, Modifiers::none());
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(wb.read_with(vcx, |wb, _| wb.pane_tree().tab(pane_id, t3).is_none()));
    assert!(!closed_window.load(Ordering::SeqCst));

    // Closing the last tab t1 of a single pane never emits WindowCloseCompleted; instead it enters the empty-state welcome page and hides the empty tab bar.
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
    vcx.update(|window, cx| {
        gpui_kit::base::test_support::begin_frame(window);
        window.draw(cx).clear(cx);
    });
    vcx.run_until_parked();
    let _ = vcx.refresh();
    vcx.run_until_parked();
    let has_ok = vcx.update(|window, _| {
        gpui_kit::base::test_support::find(window, &[], &gpui::ElementId::from("kong-upd-ok"))
            .is_some()
    });
    let has_retry = vcx.update(|window, _| {
        gpui_kit::base::test_support::find(window, &[], &gpui::ElementId::from("kong-upd-retry"))
            .is_some()
    });
    assert!(
        has_ok,
        "expected kong-upd-ok button in UnconfiguredDevBuild"
    );
    assert!(!has_retry, "must not show kong-upd-retry in dev build");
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

    // 1. When the mode picker is closed: mode_picker_open == false, and the status-bar mode button keeps the canonical localized tooltip (Live Edit).
    let zh = I18nStrings::zh_cn();
    vcx.read(|cx| {
        let snap = wb.read(cx).chrome_snapshot(cx);
        assert!(!snap.mode_picker_open);
        let summary = summarize_status_bar_localized(&snap, &zh);
        assert_eq!(summary.mode_label.as_deref(), Some("实时编辑"));
        assert_eq!(summary.mode_tooltip.as_deref(), Some("实时编辑"));
    });

    // 2. Open the bottom-right mode picker: mode_picker_open == true and mode_tooltip == None, no longer stacking a hover tooltip.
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

    // 3. After pressing Escape to close the mode picker: mode_picker_open returns to false and mode_tooltip is restored.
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
