// @author kongweiguang

use super::*;

#[gpui::test]
fn more_options_confirm_overwrite_uses_frozen_target_after_focus_moves(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path_a = dir.path().join("alpha.md");
    let path_b = dir.path().join("beta.md");
    let doc_a = MockDocData::new("alpha.md", "alpha body", Some(path_a.clone()), true);
    let doc_b = MockDocData::new("beta.md", "beta body", Some(path_b.clone()), true);
    let id_a = doc_a.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id_a, path_a.clone()));
    install_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let item_a = visual.update(|_, cx| open_doc(&workbench, &doc_a, cx));
    let item_b = visual.update(|_, cx| open_doc(&workbench, &doc_b, cx));
    visual.update(|window, cx| {
        let (pane, tab_a) = workbench
            .read(cx)
            .locate_item(item_a.item_id())
            .expect("alpha tab");
        workbench.update(cx, |wb, cx| {
            let _ = wb.set_active_tab(pane, tab_a, window, cx);
        });
    });

    let _ = trigger_save(&workbench, visual);
    draw(visual);
    // When the focus moves to another tab, the actions of the small box must still be associated with the frozen alpha document.
    visual.update(|window, cx| {
        let (pane, tab_b) = workbench
            .read(cx)
            .locate_item(item_b.item_id())
            .expect("beta tab");
        workbench.update(cx, |wb, cx| {
            let _ = wb.set_active_tab(pane, tab_b, window, cx);
        });
    });
    click_selector(visual, "wb-conflict-chooser-more");
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-more-panel")
            .is_some()
    );
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-use-disk")
            .is_some()
    );
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-overwrite")
            .is_some()
    );
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-save-copy")
            .is_some()
    );
    click_selector(visual, "wb-conflict-chooser-overwrite");
    assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 0);
    assert!(visual.debug_bounds("wb-conflict-chooser-confirm").is_some());
    assert!(visual.debug_bounds("wb-conflict-chooser-back").is_some());
    // In the confirmation stage, the focus is set to "safe return" by default. Entering a key will not lead to an accidental overwrite.
    visual.update(|window, cx| {
        assert_eq!(
            workbench
                .read(cx)
                .overlays()
                .modal_focused_control(window, cx),
            Some("cancel")
        );
    });
    click_selector(visual, "wb-conflict-chooser-confirm");
    visual.update(|_, cx| {
        assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 1);
        let expected = host
            .last_expected
            .lock()
            .expect("expected")
            .clone()
            .expect("recorded expected");
        assert_eq!(expected.document_id, id_a);
        assert_eq!(expected.path, path_a);
        assert_eq!(expected.document_revision, DocumentRevision(3));
        assert!(expected.disk_identity.is_some());
        assert_eq!(expected.kind, ConflictKind::Modified);
        assert!(workbench.read(cx).overlays().modal().is_none());
        assert!(doc_b.lock().expect("doc").dirty);
        assert_eq!(doc_b.lock().expect("doc").save_count, 0);
        assert!(
            !item_a
                .state
                .lock()
                .expect("state")
                .received_commands
                .contains(&DocumentCommand::Save)
        );
        assert!(
            !item_b
                .state
                .lock()
                .expect("state")
                .received_commands
                .contains(&DocumentCommand::Save)
        );
    });
}

#[gpui::test]
fn cross_pane_focus_switch_keeps_chooser_bound_to_conflicted_document(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("panes.md");
    let doc = MockDocData::new("panes.md", "pane body", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id, path.clone()));
    install_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1180.0), px(760.0)));
    let _ = visual.update(|_, cx| open_doc(&workbench, &doc, cx));
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.split_focused(
                gmark_workbench::PaneSplitDirection::Right,
                true,
                None,
                window,
                cx,
            )
            .expect("split shared document");
        });
    });
    draw(visual);
    let _ = trigger_save(&workbench, visual);
    draw(visual);
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let _ = wb.focus_adjacent(gmark_workbench::FocusDirection::Left, window, cx);
        });
    });
    click_selector(visual, "wb-conflict-chooser-more");
    click_selector(visual, "wb-conflict-chooser-overwrite");
    click_selector(visual, "wb-conflict-chooser-confirm");
    visual.update(|_, cx| {
        assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 1);
        let expected = host
            .last_expected
            .lock()
            .expect("expected")
            .clone()
            .expect("recorded expected");
        assert_eq!(expected.document_id, id);
        assert_eq!(expected.path, path);
        assert!(workbench.read(cx).overlays().modal().is_none());
    });
}

#[gpui::test]
fn stale_before_write_is_rejected_and_failed_write_retries(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("retry.md");
    let doc = MockDocData::new("retry.md", "retry body", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id, path.clone()));
    install_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let _ = visual.update(|_, cx| open_doc(&workbench, &doc, cx));

    let _ = trigger_save(&workbench, visual);
    draw(visual);
    click_selector(visual, "wb-conflict-chooser-more");
    click_selector(visual, "wb-conflict-chooser-use-disk");
    host.set_revision(DocumentRevision(9));
    click_selector(visual, "wb-conflict-chooser-confirm");
    visual.update(|_, cx| {
        assert_eq!(host.reload_calls.load(Ordering::Acquire), 0);
        assert!(doc.lock().expect("doc").dirty);
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::ConflictChooser(_))
        ));
    });
    assert!(visual.debug_bounds("wb-conflict-chooser-error").is_some());
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    draw(visual);

    host.push_failure(ConflictWriteError::Failed("sharing violation".to_owned()));
    let _ = trigger_save(&workbench, visual);
    draw(visual);
    click_selector(visual, "wb-conflict-chooser-more");
    click_selector(visual, "wb-conflict-chooser-overwrite");
    click_selector(visual, "wb-conflict-chooser-confirm");
    visual.update(|_, cx| {
        assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 1);
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::ConflictChooser(_))
        ));
        assert!(doc.lock().expect("doc").dirty);
    });
    assert!(visual.debug_bounds("wb-conflict-chooser-error").is_some());
    click_selector(visual, "wb-conflict-chooser-confirm");
    visual.update(|_, cx| {
        assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 2);
        assert!(workbench.read(cx).overlays().modal().is_none());
    });
}

#[gpui::test]
fn deleted_conflict_omits_view_diff_and_use_disk_and_confirms_recreate_safe_close(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("gone.md");
    let doc = MockDocData::new("gone.md", "keep me", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::deleted(id, path.clone()));
    install_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let item = visual.update(|_, cx| open_doc(&workbench, &doc, cx));

    let _ = trigger_save(&workbench, visual);
    draw(visual);
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-view-diff")
            .is_none()
    );
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-save-copy")
            .is_some()
    );
    visual.update(|window, cx| {
        assert_eq!(
            workbench
                .read(cx)
                .overlays()
                .modal_focused_control(window, cx),
            Some("conflict_save_copy")
        );
    });
    click_selector(visual, "wb-conflict-chooser-more");
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-use-disk")
            .is_none()
    );
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-recreate")
            .is_some()
    );
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-safe-close")
            .is_some()
    );

    // When overwriting a file with the same name before reconstruction, the old confirmation must become invalid, and the new file will not be overwritten.
    click_selector(visual, "wb-conflict-chooser-recreate");
    host.set_kind(ConflictKind::Modified);
    click_selector(visual, "wb-conflict-chooser-confirm");
    visual.update(|_, cx| {
        assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 0);
        assert!(workbench.read(cx).overlays().has_modal());
        assert!(doc.lock().expect("doc").dirty);
    });
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    draw(visual);

    // Cancel the current action without saving any changes. After cancellation, the tags and edits will still remain active.
    host.set_kind(ConflictKind::Deleted);
    let _ = trigger_save(&workbench, visual);
    draw(visual);
    click_selector(visual, "wb-conflict-chooser-more");
    click_selector(visual, "wb-conflict-chooser-safe-close");
    visual.update(|_, cx| {
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::UnsavedChanges(_))
        ));
        assert!(workbench.read(cx).locate_item(item.item_id()).is_some());
    });
}

#[gpui::test]
fn save_copy_prompts_path_and_calls_protected_port_with_original_binding(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("note.md");
    let dest = dir.path().join("note (copy).md");
    let doc = MockDocData::new("note.md", "local body", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id, path.clone()));
    install_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let _ = visual.update(|_, cx| open_doc(&workbench, &doc, cx));
    let _ = trigger_save(&workbench, visual);
    draw(visual);
    click_selector(visual, "wb-conflict-chooser-more");
    draw(visual);
    let save_copy = visual
        .debug_bounds("wb-conflict-chooser-save-copy")
        .expect("save copy");
    visual.simulate_click(save_copy.center(), Modifiers::none());
    visual.simulate_new_path_selection(|_| Some(dest.clone()));
    visual.run_until_parked();
    draw(visual);
    visual.update(|_, cx| {
        assert_eq!(host.save_copy_calls.load(Ordering::Acquire), 1);
        let expected = host
            .last_expected
            .lock()
            .expect("expected")
            .clone()
            .expect("recorded expected");
        assert_eq!(expected.document_id, id);
        assert_eq!(expected.path, path);
        assert_eq!(
            host.last_destination.lock().expect("dest").as_deref(),
            Some(dest.as_path())
        );
        assert!(workbench.read(cx).overlays().modal().is_none());
        assert!(doc.lock().expect("doc").dirty);
    });
}

#[gpui::test]
fn first_save_discovered_conflict_opens_chooser_but_autosave_event_does_not(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("first.md");
    let doc = MockDocData::new("first.md", "first body", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id, path.clone()));
    host.set_active(false);
    install_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let item = visual.update(|_, cx| open_doc(&workbench, &doc, cx));

    // It is known that the current state is empty. Please save the data sent to the plugin manually. The plugin will then send back any external conflicts it encounters.
    let _ = trigger_save(&workbench, visual);
    assert!(
        item.state
            .lock()
            .expect("state")
            .received_commands
            .contains(&DocumentCommand::Save)
    );
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::RequestOverlay {
                    item_id: item.item_id(),
                    request: OverlayRequest::OpenCustomModal {
                        kind: "external_conflict".into(),
                        title: "Conflict".into(),
                        detail: "changed on disk".into(),
                    },
                },
                window,
                cx,
            );
        });
    });
    visual.run_until_parked();
    draw(visual);
    visual.update(|window, cx| {
        match workbench.read(cx).overlays().modal() {
            Some(ModalDialogState::ConflictChooser(chooser)) => {
                assert_eq!(chooser.target.document_id, id);
                assert_eq!(chooser.target.path, path);
                assert_eq!(chooser.target.kind, ConflictChooserKind::Modified);
                assert_eq!(chooser.activity, ConflictChooserActivity::Ready);
                assert!(chooser.target.disk_identity.is_some());
            }
            other => panic!("expected new chooser, got {other:?}"),
        }
        assert_eq!(
            workbench
                .read(cx)
                .overlays()
                .modal_focused_control(window, cx),
            Some("conflict_view_diff")
        );
    });
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    draw(visual);

    // When automatically saving data or performing background checks to handle similar events, no pop-ups or reloading of the previous modal interface are allowed.
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::RequestOverlay {
                    item_id: item.item_id(),
                    request: OverlayRequest::OpenCustomModal {
                        kind: "external_conflict".into(),
                        title: "Conflict".into(),
                        detail: "changed on disk".into(),
                    },
                },
                window,
                cx,
            );
        });
    });
    draw(visual);
    visual.update(|_, cx| {
        assert!(workbench.read(cx).overlays().modal().is_none());
    });
}

#[gpui::test]
fn old_external_conflict_modal_is_never_opened_when_conflict_host_is_installed(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("legacy.md");
    let doc = MockDocData::new("legacy.md", "legacy body", Some(path.clone()), false);
    let id = doc.lock().expect("doc").document_id;
    install_host(cx, Arc::new(FakeConflictHost::modified(id, path)));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let item = visual.update(|_, cx| open_doc(&workbench, &doc, cx));
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::RequestOverlay {
                    item_id: item.item_id(),
                    request: OverlayRequest::OpenCustomModal {
                        kind: "external_conflict".into(),
                        title: "Conflict".into(),
                        detail: "changed on disk".into(),
                    },
                },
                window,
                cx,
            );
        });
    });
    draw(visual);
    visual.update(|_, cx| {
        assert!(!matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::ExternalConflict(_) | ModalDialogState::DocumentDiff(_))
        ));
    });
}

#[gpui::test]
fn close_flow_cancel_aborts_and_overwrite_continues_close(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("close.md");
    let doc = MockDocData::new("close.md", "dirty close", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    doc.lock().expect("doc").has_external_conflict = true;
    let host = Arc::new(FakeConflictHost::modified(id, path.clone()));
    install_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let item = visual.update(|_, cx| open_doc(&workbench, &doc, cx));

    visual.update(|window, cx| {
        let (pane, tab) = workbench.read(cx).locate_item(item.item_id()).expect("tab");
        let outcome = workbench.update(cx, |wb, cx| wb.request_close_tab(pane, tab, window, cx));
        assert!(matches!(
            outcome,
            CloseRequestOutcome::PromptingUser { dirty_count: 1 }
        ));
        let _ = workbench.update(cx, |wb, cx| wb.confirm_close_save(window, cx));
    });
    draw(visual);
    visual.update(|_, cx| {
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::ConflictChooser(chooser)) if chooser.target.close_flow
        ));
    });
    click_selector(visual, "wb-conflict-chooser-cancel");
    visual.update(|_, cx| {
        assert!(workbench.read(cx).overlays().modal().is_none());
        assert!(workbench.read(cx).locate_item(item.item_id()).is_some());
        assert!(doc.lock().expect("doc").dirty);
        assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 0);
    });

    visual.update(|window, cx| {
        let (pane, tab) = workbench.read(cx).locate_item(item.item_id()).expect("tab");
        let _ = workbench.update(cx, |wb, cx| wb.request_close_tab(pane, tab, window, cx));
        let _ = workbench.update(cx, |wb, cx| wb.confirm_close_save(window, cx));
    });
    draw(visual);
    click_selector(visual, "wb-conflict-chooser-more");
    click_selector(visual, "wb-conflict-chooser-overwrite");
    click_selector(visual, "wb-conflict-chooser-confirm");
    visual.update(|_, cx| {
        assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 1);
        assert!(workbench.read(cx).locate_item(item.item_id()).is_none());
    });
}
