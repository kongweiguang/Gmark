// @author kongweiguang

use super::*;

/// 禁用步进按钮不进入 Tab 循环；聚焦按钮因状态刷新变为禁用时必须自动回退到安全取消。
#[gpui::test]
fn modal_focus_skips_disabled_buttons_and_repairs_after_refresh(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let doc = MockDocData::new("table.md", "", None, false);
    let item = visual_cx.update(|_window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&doc),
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
    let editor_focus = visual_cx.update(|window, cx| {
        let handle = item.view_entity.focus_handle(cx);
        window.focus(&handle, cx);
        window.draw(cx).clear(cx);
        handle
    });
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::TableInsert(TableInsertModal {
                    rows: 1,
                    columns: 1,
                }),
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    assert_eq!(focused_modal_control(&workbench, visual_cx), Some("cancel"));
    // 行减、列减在 1 时禁用：Shift+Tab 必须跳过列减落到列增。
    visual_cx.simulate_keystrokes("shift-tab");
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("table_cols_inc")
    );
    visual_cx.simulate_keystrokes("enter");
    visual_cx.update(|_window, cx| {
        let Some(ModalDialogState::TableInsert(data)) = workbench.read(cx).overlays().modal()
        else {
            panic!("missing table modal");
        };
        assert_eq!((data.rows, data.columns), (1, 2));
    });
    visual_cx.simulate_keystrokes("shift-tab");
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("table_cols_dec")
    );
    visual_cx.simulate_keystrokes("space");
    draw_modal_frame(visual_cx);
    // 列减回到 1 后禁用，焦点自动回到安全取消，避免留在不可用控件上。
    assert_eq!(focused_modal_control(&workbench, visual_cx), Some("cancel"));
    visual_cx.update(|_window, cx| {
        let Some(ModalDialogState::TableInsert(data)) = workbench.read(cx).overlays().modal()
        else {
            panic!("missing table modal");
        };
        assert_eq!((data.rows, data.columns), (1, 1));
    });
    visual_cx.simulate_keystrokes("escape");
    visual_cx.update(|window, cx| {
        assert!(!workbench.read(cx).overlays().has_modal());
        assert!(editor_focus.is_focused(window));
    });
}

/// 含输入框的资源标题弹窗保持输入焦点、Tab/Shift+Tab 在输入与按钮间循环，
/// 输入回车仍提交当前输入内容，Esc 取消并还原编辑器焦点。
#[gpui::test]
fn resource_title_modal_keeps_input_focus_and_cycles_tab(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let doc = MockDocData::new("title.md", "", None, false);
    let item = visual_cx.update(|_window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&doc),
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
    let editor_focus = visual_cx.update(|window, cx| {
        let handle = item.view_entity.focus_handle(cx);
        window.focus(&handle, cx);
        window.draw(cx).clear(cx);
        handle
    });
    let open_resource_modal = |workbench: &gpui::Entity<Workbench>, cx: &mut gpui::App| {
        workbench.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::ResourceTitle(ResourceTitleModal {
                    source_path: PathBuf::from("assets/flow.png"),
                    default_title: "Diagram".into(),
                }),
                cx,
            );
        });
    };
    visual_cx.update(|window, cx| {
        open_resource_modal(&workbench, cx);
        window.draw(cx).clear(cx);
    });
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("resource_input")
    );
    visual_cx.simulate_keystrokes("tab");
    draw_modal_frame(visual_cx);
    assert_eq!(focused_modal_control(&workbench, visual_cx), Some("cancel"));
    visual_cx.simulate_keystrokes("shift-tab");
    draw_modal_frame(visual_cx);
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("resource_input")
    );
    visual_cx.simulate_keystrokes("shift-tab");
    draw_modal_frame(visual_cx);
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("confirm")
    );
    visual_cx.simulate_keystrokes("tab");
    draw_modal_frame(visual_cx);
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("resource_input")
    );
    visual_cx.simulate_input("x");
    visual_cx.simulate_keystrokes("enter");
    visual_cx.run_until_parked();
    draw_modal_frame(visual_cx);
    visual_cx.update(|window, cx| {
        assert!(!workbench.read(cx).overlays().has_modal());
        assert!(editor_focus.is_focused(window));
    });
    let commands = item.state.lock().expect("state").received_commands.clone();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            DocumentCommand::Custom(raw)
                if raw.starts_with("markdown:insert_resource_with_title:")
                    && raw.ends_with('x')
        )),
        "Enter inside the focused input must submit its text, got {commands:?}"
    );

    visual_cx.update(|window, cx| {
        open_resource_modal(&workbench, cx);
        window.draw(cx).clear(cx);
    });
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("resource_input")
    );
    visual_cx.simulate_keystrokes("escape");
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        assert!(!workbench.read(cx).overlays().has_modal());
        assert!(editor_focus.is_focused(window));
    });
    assert_eq!(doc.lock().expect("doc").save_count, 0);
}
