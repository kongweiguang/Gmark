// @author kongweiguang

use super::*;

#[gpui::test]
fn tab_and_status_entries_are_clickable_and_bound_to_original_document(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("entry.md");
    let doc = MockDocData::new("entry.md", "entry body", Some(path.clone()), false);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id, path.clone()));
    install_host(cx, Arc::clone(&host));
    install_diff_port(cx, &host);
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1180.0), px(760.0)));
    visual.update(|_, cx| {
        workbench.update(cx, |wb, cx| {
            wb.set_chrome_slot(
                Box::new(StandardChromeSlot::for_workbench(cx.entity().downgrade())),
                cx,
            );
        });
    });
    let item = visual.update(|_, cx| open_doc(&workbench, &doc, cx));
    draw(visual);
    assert!(visual.debug_bounds("wb-status-conflict").is_some());
    assert!(visual.debug_bounds("ui-tab-conflict-0").is_some());

    // Clicking on the footer to open the original document will not trigger any save operations.
    click_selector(visual, "wb-status-conflict");
    visual.run_until_parked();
    draw(visual);
    visual.update(|_, cx| {
        let wb = workbench.read(cx);
        let diff_tab = wb
            .pane_tree()
            .all_tabs()
            .into_iter()
            .find(|(_, entry)| is_conflict_diff_item(&entry.item, cx));
        let (pane, entry) = diff_tab.expect("status entry opens conflict diff");
        assert_eq!(conflict_diff_origin_document_id(&entry.item, cx), Some(id));
        assert!(wb.overlays().modal().is_none());
        assert!(
            !item
                .state
                .lock()
                .expect("state")
                .received_commands
                .contains(&DocumentCommand::Save)
        );
        // Close the "Clean Comparison" tab, return to the original document, and then click Tab. In this way, the same comparison can still be opened.
        let _ = (pane, entry.tab_id);
    });
    let (diff_pane, diff_tab) = visual.update(|_, cx| {
        workbench
            .read(cx)
            .pane_tree()
            .all_tabs()
            .into_iter()
            .find(|(_, entry)| is_conflict_diff_item(&entry.item, cx))
            .map(|(pane, entry)| (pane, entry.tab_id))
            .expect("diff tab location")
    });
    visual.update(|window, cx| {
        let _ = workbench.update(cx, |wb, cx| {
            wb.request_close_tab(diff_pane, diff_tab, window, cx)
        });
    });
    draw(visual);
    assert!(visual.debug_bounds("ui-tab-conflict-0").is_some());
    click_selector(visual, "ui-tab-conflict-0");
    visual.run_until_parked();
    draw(visual);
    visual.update(|_, cx| {
        let wb = workbench.read(cx);
        assert!(wb.pane_tree().all_tabs().into_iter().any(|(_, entry)| {
            is_conflict_diff_item(&entry.item, cx)
                && conflict_diff_origin_document_id(&entry.item, cx) == Some(id)
        }));
    });
}

#[gpui::test]
fn render_path_never_calls_disk_observe_and_working_modal_blocks_duplicate_and_escape(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("slow.md");
    let doc = MockDocData::new("slow.md", "slow body", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id, path));
    install_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let _ = visual.update(|_, cx| open_doc(&workbench, &doc, cx));
    // Multi-frame rendering only allows reading the memory conflict status and does not trigger disk observation/capture.
    for _ in 0..3 {
        draw(visual);
    }
    assert_eq!(host.observe_calls.load(Ordering::Acquire), 0);
    assert_eq!(host.capture_calls.load(Ordering::Acquire), 0);

    let _ = trigger_save(&workbench, visual);
    draw(visual);
    click_selector(visual, "wb-conflict-chooser-more");
    click_selector(visual, "wb-conflict-chooser-overwrite");
    assert_eq!(host.observe_calls.load(Ordering::Acquire), 0);
    // Enter the Working state (disk writing in the background is not yet completed): Esc and cancel must be prevented from being triggered. The button cannot be pressed again.
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            if let Some(ModalDialogState::ConflictChooser(chooser)) = wb.overlays().modal().cloned()
            {
                let mut working = chooser;
                working.set_activity(ConflictChooserActivity::Working);
                wb.open_modal(ModalDialogState::ConflictChooser(working), cx);
            }
            let handled = wb.dismiss_escape(window, cx);
            assert_eq!(
                handled,
                gmark_workbench::OverlayDismissOutcome::BlockedByNonDismissibleModal
            );
            assert!(wb.dispatch_modal_accessibility_action(0, window, cx));
            assert!(matches!(
                wb.overlays().modal(),
                Some(ModalDialogState::ConflictChooser(chooser))
                    if chooser.activity == ConflictChooserActivity::Working
            ));
        });
    });
    draw(visual);
    let confirm = visual
        .debug_bounds("wb-conflict-chooser-confirm")
        .expect("confirm button");
    visual.simulate_click(confirm.center(), Modifiers::none());
    visual.update(|_, cx| {
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::ConflictChooser(chooser))
                if chooser.activity == ConflictChooserActivity::Working
        ));
        assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 0);
    });
    // After returning to the "Ready" state, pressing Esc will allow normal text input, and no hidden operations related to writing to disk will occur.
    visual.update(|_, cx| {
        workbench.update(cx, |wb, cx| {
            if let Some(ModalDialogState::ConflictChooser(chooser)) = wb.overlays().modal().cloned()
            {
                let mut ready = chooser;
                ready.set_activity(ConflictChooserActivity::Ready);
                wb.open_modal(ModalDialogState::ConflictChooser(ready), cx);
            }
        });
    });
    draw(visual);
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    draw(visual);
    visual.update(|_, cx| {
        assert!(workbench.read(cx).overlays().modal().is_none());
        assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 0);
        assert!(doc.lock().expect("doc").dirty);
    });
}

#[gpui::test]
fn accessibility_save_action_routes_through_conflict_chooser(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("uia.md");
    let doc = MockDocData::new("uia.md", "uia body", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id, path));
    install_host(cx, host);
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let item = visual.update(|_, cx| open_doc(&workbench, &doc, cx));
    let handled = visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.dispatch_accessibility_action(PaneAccessibilityAction::ActivateSave, window, cx)
        })
    });
    assert!(handled);
    draw(visual);
    visual.update(|_, cx| {
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::ConflictChooser(_))
        ));
        assert!(
            !item
                .state
                .lock()
                .expect("state")
                .received_commands
                .contains(&DocumentCommand::Save)
        );
    });
}

#[gpui::test]
fn ctrl_s_keybinding_uses_same_conflict_chooser_path(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("shortcut.md");
    let doc = MockDocData::new("shortcut.md", "shortcut body", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id, path));
    install_host(cx, host);
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let item = visual.update(|window, cx| {
        let item = open_doc(&workbench, &doc, cx);
        window.focus(&item.focus_handle(cx), cx);
        item
    });
    visual.simulate_keystrokes("ctrl-s");
    visual.run_until_parked();
    draw(visual);
    visual.update(|_, cx| {
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::ConflictChooser(_))
        ));
        assert!(
            !item
                .state
                .lock()
                .expect("state")
                .received_commands
                .contains(&DocumentCommand::Save)
        );
    });
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    draw(visual);
    visual.update(|_, cx| {
        assert!(workbench.read(cx).overlays().modal().is_none());
        assert!(doc.lock().expect("doc").dirty);
    });
}

#[gpui::test]
fn dirty_conflict_diff_tab_close_requires_confirmation_and_cancel_keeps_draft(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("draft.md");
    let doc = MockDocData::new("draft.md", "alpha\nbeta\n", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id, path.clone()));
    install_host(cx, Arc::clone(&host));
    install_diff_port(cx, &host);
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));
    let origin_item = visual.update(|_, cx| open_doc(&workbench, &doc, cx));
    let (diff_pane, diff_tab) = visual.update(|window, cx| {
        workbench
            .update(cx, |wb, cx| {
                open_or_focus_conflict_diff(
                    wb,
                    ConflictDiffRequest::new(id, path.clone())
                        .with_source_item(origin_item.item_id()),
                    window,
                    cx,
                )
            })
            .expect("open diff")
    });
    visual.run_until_parked();
    draw(visual);
    click_selector(visual, "conflict-diff-editor-host");
    visual.simulate_input("X");
    visual.run_until_parked();
    let diff_item = visual.update(|_, cx| {
        let entry = workbench
            .read(cx)
            .pane_tree()
            .tab(diff_pane, diff_tab)
            .expect("diff tab")
            .item
            .clone();
        assert!(has_unsaved_draft(&entry, cx));
        entry
    });

    let outcome = visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.request_close_tab(diff_pane, diff_tab, window, cx)
        })
    });
    assert_eq!(
        outcome,
        CloseRequestOutcome::PromptingUser { dirty_count: 1 }
    );
    draw(visual);
    assert!(
        visual
            .debug_bounds("wb-modal-conflict-draft-close")
            .is_some()
    );
    assert!(visual.debug_bounds("wb-conflict-draft-keep").is_some());
    assert!(visual.debug_bounds("wb-conflict-draft-discard").is_some());
    visual.update(|window, cx| {
        assert_eq!(
            workbench
                .read(cx)
                .overlays()
                .modal_focused_control(window, cx),
            Some("cancel")
        );
    });
    click_selector(visual, "wb-conflict-draft-keep");
    visual.update(|_, cx| {
        assert!(workbench.read(cx).overlays().modal().is_none());
        assert!(
            workbench
                .read(cx)
                .pane_tree()
                .tab(diff_pane, diff_tab)
                .is_some()
        );
        assert!(has_unsaved_draft(&diff_item, cx));
    });

    visual.update(|window, cx| {
        let _ = workbench.update(cx, |wb, cx| {
            wb.request_close_tab(diff_pane, diff_tab, window, cx)
        });
    });
    draw(visual);
    click_selector(visual, "wb-conflict-draft-discard");
    visual.update(|window, cx| {
        let wb = workbench.read(cx);
        assert!(wb.pane_tree().tab(diff_pane, diff_tab).is_none());
        assert!(wb.overlays().modal().is_none());
        let (origin_pane, origin_tab) = wb
            .locate_item(origin_item.item_id())
            .expect("origin still mounted");
        assert_eq!(wb.focused_pane_id(), origin_pane);
        assert_eq!(
            wb.pane_tree().focused_tab().map(|entry| entry.tab_id),
            Some(origin_tab)
        );
        let _ = window;
    });
}
