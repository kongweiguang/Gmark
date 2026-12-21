// @author kongweiguang

use super::*;

#[gpui::test]
fn definition_picker_keyboard_and_hover_select_and_dispatch_generation_checked_jumps(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("tempdir");
    let root = normalize_workspace_path(temp.path());
    let origin_path = root.join("origin.rs");
    let first_path = root.join("a.rs");
    let second_path = root.join("b.rs");
    fs::write(&origin_path, "target();\n").expect("origin");
    fs::write(&first_path, "fn target() {}\n").expect("first");
    fs::write(&second_path, "pub fn target() {}\n").expect("second");
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let (origin, second) = vcx.update(|window, cx| {
        let origin = item(&origin_path, cx);
        let first = item(&first_path, cx);
        let second = item(&second_path, cx);
        wb.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(RootSlot(root.clone())), cx);
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, first.into_any(), true, cx)
                .expect("open first");
            wb.open_item_in_pane(pane, second.clone().into_any(), true, cx)
                .expect("open second");
            wb.open_item_in_pane(pane, origin.clone().into_any(), true, cx)
                .expect("open origin");
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: SymbolNavigationRequest::GoToDefinition {
                        symbol: "target".to_owned(),
                        language: "rust".to_owned(),
                        origin_path: Some(origin_path.clone()),
                        origin_line: 0,
                        origin_col: 0,
                        anchor: Some(SymbolNavigationAnchor {
                            x: 100,
                            y: 120,
                            line_height: 20,
                        }),
                    },
                },
                window,
                cx,
            );
        });
        (origin, second)
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::DefinitionPicker(picker)) => {
            assert_eq!(picker.selected_index, 0);
            assert_eq!(picker.anchor.map(|anchor| anchor.x), Some(100));
        }
        other => panic!("expected anchored picker, got {other:?}"),
    });
    vcx.simulate_keystrokes("down");
    wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::DefinitionPicker(picker)) => {
            assert_eq!(picker.selected_index, 1);
        }
        other => panic!("expected picker after down, got {other:?}"),
    });
    assert_eq!(
        wb.read_with(vcx, |wb, _| wb.status_picker_selected_index()),
        Some(1)
    );
    let stale_command = wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::DefinitionPicker(picker)) => {
            picker.candidates[1].command.clone()
        }
        other => panic!("expected picker before Escape, got {other:?}"),
    });
    vcx.simulate_keystrokes("escape");
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    let stale_result = vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.dispatch_document_command(stale_command, window, cx)
        })
    });
    assert_eq!(stale_result, CommandDispatchResult::Ignored);

    // Reopen, then use hover and Enter to verify both pointer and keyboard completion paths.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: definition_request(&origin_path),
                },
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let second_row = vcx
        .debug_bounds("wb-definition-picker-item-1")
        .expect("second row");
    vcx.simulate_mouse_move(
        second_row.center(),
        Option::<gpui::MouseButton>::None,
        Modifiers::none(),
    );
    vcx.run_until_parked();
    wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::DefinitionPicker(picker)) => {
            assert_eq!(picker.selected_index, 1, "hover updates selection");
        }
        other => panic!("expected picker after hover, got {other:?}"),
    });
    vcx.simulate_keystrokes("enter");
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    assert_eq!(
        wb.read_with(vcx, |wb, cx| wb
            .focused_item()
            .and_then(|item| item.file_path(cx))),
        Some(second_path.clone())
    );
    assert_eq!(
        last_command(&second),
        DocumentCommand::Custom("workspace:jump_line:1:8".to_owned())
    );
}

#[gpui::test]
fn usage_only_definition_request_opens_anchored_not_found(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("tempdir");
    let root = normalize_workspace_path(temp.path());
    let origin_path = root.join("origin.rs");
    fs::write(
        &origin_path,
        "use std::collections::BTreeMap;\nfn demo() {\n    let mut map: BTreeMap<String, String> = BTreeMap::new();\n}\n",
    )
    .expect("usage-only source");
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    vcx.update(|window, cx| {
        let origin = item(&origin_path, cx);
        wb.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(RootSlot(root.clone())), cx);
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, origin.clone().into_any(), true, cx)
                .expect("open origin");
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: SymbolNavigationRequest::GoToDefinition {
                        symbol: "BTreeMap".to_owned(),
                        language: "rust".to_owned(),
                        origin_path: Some(origin_path.clone()),
                        origin_line: 0,
                        origin_col: 24,
                        anchor: Some(SymbolNavigationAnchor {
                            x: 160,
                            y: 180,
                            line_height: 20,
                        }),
                    },
                },
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();

    wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::DefinitionNotFound(overlay)) => {
            assert_eq!(overlay.symbol.as_ref(), "BTreeMap");
            assert_eq!(overlay.kind, DefinitionPickerKind::Definition);
            assert_eq!(overlay.message(true).as_ref(), "未找到「BTreeMap」的定义");
            assert_eq!(overlay.anchor.map(|anchor| anchor.y), Some(180));
        }
        other => panic!("expected usage-only not-found bubble, got {other:?}"),
    });
    assert!(wb.read_with(vcx, |wb, _| wb.symbol_navigation_candidates().is_empty()));
    assert!(wb.read_with(vcx, |wb, _| wb.last_notice().is_none()));
}

#[gpui::test]
fn zero_definition_opens_anchored_not_found_without_global_notice_and_dismisses(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("tempdir");
    let root = normalize_workspace_path(temp.path());
    let origin_path = root.join("origin.rs");
    fs::write(&origin_path, "fn caller() {}\n").expect("origin");
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let origin = vcx.update(|window, cx| {
        let origin = item(&origin_path, cx);
        wb.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(RootSlot(root.clone())), cx);
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, origin.clone().into_any(), true, cx)
                .expect("open origin");
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: SymbolNavigationRequest::GoToDefinition {
                        symbol: "missing".to_owned(),
                        language: "rust".to_owned(),
                        origin_path: Some(origin_path.clone()),
                        origin_line: 0,
                        origin_col: 0,
                        anchor: Some(SymbolNavigationAnchor {
                            x: 160,
                            y: 180,
                            line_height: 20,
                        }),
                    },
                },
                window,
                cx,
            );
        });
        origin
    });
    vcx.run_until_parked();
    wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::DefinitionNotFound(overlay)) => {
            assert_eq!(overlay.kind, DefinitionPickerKind::Definition);
            assert_eq!(
                overlay.message(false).as_ref(),
                "No definition found for \"missing\""
            );
            assert_eq!(overlay.anchor.map(|anchor| anchor.y), Some(180));
        }
        other => panic!("expected not-found bubble, got {other:?}"),
    });
    assert!(wb.read_with(vcx, |wb, _| wb.last_notice().is_none()));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("wb-definition-not-found").is_some());
    vcx.simulate_keystrokes("escape");
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    assert!(wb.read_with(vcx, |wb, _| wb.last_notice().is_none()));

    // The public caret-move hook is also a clean dismissal path.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: SymbolNavigationRequest::GoToDefinition {
                        symbol: "missing".to_owned(),
                        language: "rust".to_owned(),
                        origin_path: Some(origin_path.clone()),
                        origin_line: 0,
                        origin_col: 0,
                        anchor: None,
                    },
                },
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();
    vcx.update(|_window, cx| {
        wb.update(cx, |wb, cx| wb.dismiss_definition_not_found(cx));
    });
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));

    // Outside click uses the same generation-checked dismissal path as the close button.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: SymbolNavigationRequest::GoToDefinition {
                        symbol: "missing".to_owned(),
                        language: "rust".to_owned(),
                        origin_path: Some(origin_path.clone()),
                        origin_line: 0,
                        origin_col: 0,
                        anchor: Some(SymbolNavigationAnchor {
                            x: 160,
                            y: 180,
                            line_height: 20,
                        }),
                    },
                },
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_click(point(px(2.0), px(2.0)), Modifiers::none());
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    assert!(wb.read_with(vcx, |wb, _| wb.last_notice().is_none()));

    // A fresh bubble auto-dismisses on the generation-checked timer.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: definition_request(&origin_path),
                },
                window,
                cx,
            );
        });
    });
    // The request above searches for target, which is also absent in this fixture.
    vcx.run_until_parked();
    assert!(wb.read_with(vcx, |wb, _| matches!(
        wb.overlays().transient(),
        Some(TransientOverlayState::DefinitionNotFound(_))
    )));
    vcx.executor().advance_clock(Duration::from_millis(2600));
    vcx.run_until_parked();
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    assert!(wb.read_with(vcx, |wb, _| wb.last_notice().is_none()));

    // Native window deactivation also dismisses the bubble through its focus subscription.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: SymbolNavigationRequest::GoToDefinition {
                        symbol: "missing".to_owned(),
                        language: "rust".to_owned(),
                        origin_path: Some(origin_path.clone()),
                        origin_line: 0,
                        origin_col: 0,
                        anchor: None,
                    },
                },
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();
    assert!(wb.read_with(vcx, |wb, _| matches!(
        wb.overlays().transient(),
        Some(TransientOverlayState::DefinitionNotFound(_))
    )));
    vcx.update(|window, _| window.activate_window());
    vcx.run_until_parked();
    vcx.deactivate_window();
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    assert!(wb.read_with(vcx, |wb, _| wb.last_notice().is_none()));
}
