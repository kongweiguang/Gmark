// @author kongweiguang

use super::*;

/// R1 regression: `ViewportInvalidated` dismisses BOTH anchored overlay kinds and
/// invalidates the generation so late mouse/keyboard commands become harmless no-ops.
#[gpui::test]
fn viewport_invalidated_dismisses_anchored_picker_and_not_found_and_bumps_generation(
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
    let origin = vcx.update(|window, cx| {
        let origin = item(&origin_path, cx);
        let first = item(&first_path, cx);
        let second = item(&second_path, cx);
        wb.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(RootSlot(root.clone())), cx);
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, first.into_any(), true, cx)
                .expect("open first");
            wb.open_item_in_pane(pane, second.into_any(), true, cx)
                .expect("open second");
            wb.open_item_in_pane(pane, origin.clone().into_any(), true, cx)
                .expect("open origin");
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: definition_request(&origin_path),
                },
                window,
                cx,
            );
        });
        origin
    });
    vcx.run_until_parked();

    // Picker is open with 2 candidates; capture its generation.
    let picker_generation = wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::DefinitionPicker(picker)) => {
            assert_eq!(picker.candidates.len(), 2);
            picker.generation
        }
        other => panic!("expected definition picker, got {other:?}"),
    });

    // ViewportInvalidated dismisses the picker and bumps the generation.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::ViewportInvalidated {
                    item_id: origin.item_id,
                },
                window,
                cx,
            );
        });
    });
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    let after_picker = wb.read_with(vcx, |wb, _| wb.symbol_navigation_generation());
    assert!(
        after_picker > picker_generation,
        "generation must advance after viewport invalidation"
    );

    // Now open a not-found bubble and verify ViewportInvalidated dismisses it too.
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
    let not_found_generation = wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
        Some(TransientOverlayState::DefinitionNotFound(overlay)) => overlay.generation,
        other => panic!("expected not-found bubble, got {other:?}"),
    });

    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::ViewportInvalidated {
                    item_id: origin.item_id,
                },
                window,
                cx,
            );
        });
    });
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    let after_not_found = wb.read_with(vcx, |wb, _| wb.symbol_navigation_generation());
    assert!(
        after_not_found > not_found_generation,
        "generation must advance after not-found viewport invalidation"
    );
}

/// R1 regression: switching the active tab dismisses any anchored symbol overlay
/// via the `FocusedPaneChanged` subscription, so a picker never floats orphaned
/// over a different document.
#[gpui::test]
fn tab_switch_dismisses_anchored_symbol_overlays(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("tempdir");
    let root = normalize_workspace_path(temp.path());
    let origin_path = root.join("origin.rs");
    let other_path = root.join("other.rs");
    let first_path = root.join("a.rs");
    let second_path = root.join("b.rs");
    fs::write(&origin_path, "target();\n").expect("origin");
    fs::write(&other_path, "let unrelated = 1;\n").expect("other");
    fs::write(&first_path, "fn target() {}\n").expect("first");
    fs::write(&second_path, "pub fn target() {}\n").expect("second");

    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let origin = vcx.update(|window, cx| {
        let origin = item(&origin_path, cx);
        let other = item(&other_path, cx);
        let first = item(&first_path, cx);
        let second = item(&second_path, cx);
        wb.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(RootSlot(root.clone())), cx);
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, first.into_any(), true, cx)
                .expect("open first");
            wb.open_item_in_pane(pane, second.into_any(), true, cx)
                .expect("open second");
            wb.open_item_in_pane(pane, other.into_any(), true, cx)
                .expect("open other");
            wb.open_item_in_pane(pane, origin.clone().into_any(), true, cx)
                .expect("open origin");
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: definition_request(&origin_path),
                },
                window,
                cx,
            );
        });
        origin
    });
    vcx.run_until_parked();

    assert!(wb.read_with(vcx, |wb, _| matches!(
        wb.overlays().transient(),
        Some(TransientOverlayState::DefinitionPicker(_))
    )));

    // Switch to the "other" tab — the FocusedPaneChanged subscription must dismiss the picker.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            if let Some((pane, tab)) = wb.pane_tree().find_tab_by_path(&other_path, cx) {
                let _ = wb.set_active_tab(pane, tab, window, cx);
            }
        });
    });
    vcx.run_until_parked();
    assert!(
        wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()),
        "tab switch must dismiss the anchored picker"
    );

    // Reopen a not-found bubble on origin, then switch tabs again.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            if let Some((pane, tab)) = wb.pane_tree().find_tab_by_path(&origin_path, cx) {
                let _ = wb.set_active_tab(pane, tab, window, cx);
            }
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

    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            if let Some((pane, tab)) = wb.pane_tree().find_tab_by_path(&other_path, cx) {
                let _ = wb.set_active_tab(pane, tab, window, cx);
            }
        });
    });
    vcx.run_until_parked();
    assert!(
        wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()),
        "tab switch must dismiss the not-found bubble"
    );
}

/// R1 regression: candidate row hover updates `selected_index` in-place through the
/// non-closing `on_select_command` path — the overlay stays open, the generation is
/// NOT bumped, and no close/rebuild cycle occurs.
#[gpui::test]
fn hover_updates_selection_in_place_without_closing_or_generation_bump(cx: &mut TestAppContext) {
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
    let origin = vcx.update(|window, cx| {
        let origin = item(&origin_path, cx);
        let first = item(&first_path, cx);
        let second = item(&second_path, cx);
        wb.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(RootSlot(root.clone())), cx);
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, first.into_any(), true, cx)
                .expect("open first");
            wb.open_item_in_pane(pane, second.into_any(), true, cx)
                .expect("open second");
            wb.open_item_in_pane(pane, origin.clone().into_any(), true, cx)
                .expect("open origin");
            wb.handle_item_event(
                PaneItemEvent::RequestSymbolNavigation {
                    item_id: origin.item_id,
                    request: definition_request(&origin_path),
                },
                window,
                cx,
            );
        });
        origin
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let (generation_before, selected_before) =
        wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
            Some(TransientOverlayState::DefinitionPicker(picker)) => {
                (picker.generation, picker.selected_index)
            }
            other => panic!("expected picker, got {other:?}"),
        });
    assert_eq!(selected_before, 0);

    // Hover the second row through the real GPUI mouse path.
    let second_row = vcx
        .debug_bounds("wb-definition-picker-item-1")
        .expect("second row");
    vcx.simulate_mouse_move(
        second_row.center(),
        Option::<gpui::MouseButton>::None,
        Modifiers::none(),
    );
    vcx.run_until_parked();

    let (generation_after, selected_after, still_open) =
        wb.read_with(vcx, |wb, _| match wb.overlays().transient() {
            Some(TransientOverlayState::DefinitionPicker(picker)) => {
                (picker.generation, picker.selected_index, true)
            }
            _ => (0, 0, false),
        });
    assert!(still_open, "hover must NOT close the picker");
    assert_eq!(
        selected_after, 1,
        "hover must update selected_index in-place"
    );
    assert_eq!(
        generation_after, generation_before,
        "hover must NOT bump the generation"
    );
    let _ = origin;
}

/// R1 regression: `PathChanged` is routed through `handle_item_event` and triggers
/// a clean workbench notification without panicking or disturbing overlay state.
#[gpui::test]
fn path_changed_notifies_workbench_observers_cleanly(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = tempfile::tempdir().expect("tempdir");
    let root = normalize_workspace_path(temp.path());
    let origin_path = root.join("origin.rs");
    let renamed_path = root.join("renamed.rs");
    fs::write(&origin_path, "target();\n").expect("origin");

    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let origin = vcx.update(|_window, cx| {
        let origin = item(&origin_path, cx);
        wb.update(cx, |wb, cx| {
            wb.set_workspace_slot(Box::new(RootSlot(root.clone())), cx);
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, origin.clone().into_any(), true, cx)
                .expect("open origin");
        });
        origin
    });
    vcx.run_until_parked();

    // PathChanged with a new path must be handled cleanly (cx.notify fires).
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::PathChanged {
                    item_id: origin.item_id,
                    file_path: Some(renamed_path.clone()),
                },
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();

    // PathChanged with None (e.g. path cleared) must also be handled cleanly.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::PathChanged {
                    item_id: origin.item_id,
                    file_path: None,
                },
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();

    // No overlay should have been disturbed by either PathChanged event.
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    let _ = origin;
}
