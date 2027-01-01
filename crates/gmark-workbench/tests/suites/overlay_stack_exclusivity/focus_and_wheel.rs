// @author kongweiguang

use super::*;

/// Disabled stepper buttons must not enter the Tab cycle; when a focused button becomes disabled due to a state refresh, focus must automatically fall back to the safe Cancel.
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
    // Row-decrement and column-decrement are disabled at 1: Shift+Tab must skip column-decrement and land on column-increment.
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
    // Once column-decrement becomes disabled again at 1, focus automatically returns to the safe Cancel instead of staying on an unusable control.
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

/// The asset-caption dialog containing an input field keeps input focus; Tab/Shift+Tab cycles between the input and the buttons,
/// Enter in the input still submits the current input content, and Esc cancels and restores editor focus.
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
