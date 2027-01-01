// @author kongweiguang

//! Shell-closure comprehensive integration tests: the extended menu bar and submenus, full interactive modal loops,
//! SaveAs / Close `PromptSaveAs` host hooks, external drop, workspace empty-state open-folder, and session serialization.

use crate::common;

use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use gmark_document_core::{DocumentCapabilities, FormatId, TextEncoding};
use gmark_document_runtime::DocumentId;
use gmark_ui::i18n::I18nStrings;
use gmark_workbench::chrome::{
    MenuBarItem, MenuBarView, default_top_level_menus_localized,
    default_top_level_menus_with_recent,
};
use gmark_workbench::workspace::WorkspaceSidebarView;
use gmark_workbench::{
    CloseRequestOutcome, CloseStepOutcome, CustomModal, DiagramZoomAction, DocumentCommand,
    EncodingConversionModal, ExternalConflictModal, ModalDialogState, OverlayRequest,
    PaneItemEvent, SaveAsPromptRequest, TableFragmentMergeModal, TableInsertModal, Workbench,
};
use gpui::{AppContext as _, TestAppContext};
use tempfile::tempdir;

use common::{MockDocData, MockPaneItem, init_test_app};

#[test]
fn expanded_menu_bar_model_and_titlebar_badge_cover_required_items_and_i18n() {
    let en = I18nStrings::en_us();
    let zh = I18nStrings::zh_cn();
    let recent = vec![PathBuf::from("C:/docs/notes.md")];

    let menus_en = default_top_level_menus_with_recent(&en, &recent);
    assert_eq!(menus_en.len(), 4);
    assert_eq!(menus_en[0].id.as_ref(), "menu.file");
    assert_eq!(menus_en[1].id.as_ref(), "menu.edit");
    assert_eq!(menus_en[2].id.as_ref(), "menu.view");
    assert_eq!(menus_en[3].id.as_ref(), "menu.help");

    let collect_ids = |items: &[MenuBarItem]| -> Vec<String> {
        items
            .iter()
            .filter_map(|item| match item {
                MenuBarItem::Action { id, .. } | MenuBarItem::Submenu { id, .. } => {
                    Some(id.to_string())
                }
                MenuBarItem::Separator => None,
            })
            .collect()
    };

    let file_ids = collect_ids(&menus_en[0].items);
    assert_eq!(
        file_ids,
        vec![
            "menu.file.new_tab",
            "menu.file.new_window",
            "menu.file.open_file",
            "menu.file.open_folder",
            "menu.file.quick_open",
            "menu.file.recent",
            "menu.file.save",
            "menu.file.save_as",
            "menu.file.reopen_closed_tab",
            "menu.file.close_tab",
            "menu.file.close_window",
            "menu.file.preferences",
            "menu.file.quit",
        ]
    );

    let edit_ids = collect_ids(&menus_en[1].items);
    for required in [
        "menu.edit.undo",
        "menu.edit.redo",
        "menu.edit.cut",
        "menu.edit.copy",
        "menu.edit.paste",
        "menu.edit.select_all",
        "menu.edit.find",
        "menu.edit.replace",
        "menu.edit.find_next",
        "menu.edit.find_previous",
        "menu.edit.go_to_line",
        "menu.edit.format",
        "menu.edit.folding",
    ] {
        assert!(
            edit_ids.iter().any(|id| id == required),
            "missing {required}"
        );
    }

    let format_label_zh = default_top_level_menus_localized(&zh)[1]
        .items
        .iter()
        .find_map(|item| match item {
            MenuBarItem::Action { id, label, .. } if id.as_ref() == "menu.edit.format" => {
                Some(label.to_string())
            }
            _ => None,
        })
        .expect("format menu item");
    assert_eq!(format_label_zh, zh.shell.menu_format_document);
    assert_ne!(format_label_zh, "格式");

    // Folding submenu contains 4 fold actions.
    let folding_sub = menus_en[1]
        .items
        .iter()
        .find_map(|item| match item {
            MenuBarItem::Submenu { id, items, .. } if id.as_ref() == "menu.edit.folding" => {
                Some(items)
            }
            _ => None,
        })
        .expect("folding submenu");
    let fold_ids = collect_ids(folding_sub);
    assert_eq!(
        fold_ids,
        vec![
            "menu.edit.folding.collapse",
            "menu.edit.folding.expand",
            "menu.edit.folding.collapse_all",
            "menu.edit.folding.expand_all",
        ]
    );
}

#[gpui::test]
fn interactive_modals_dispatch_real_commands_and_cleanup_resources(cx: &mut TestAppContext) {
    init_test_app(cx);
    let modal_dir = tempdir().expect("tempdir");
    let note_path = modal_dir.path().join("note.md");
    let doc = MockDocData::new("note.md", "# Note", Some(note_path.clone()), false);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let item = visual_cx.update(|_window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc.clone(),
            "live",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, item.clone().into_any(), true, cx)
                .expect("open md");
        });
        item
    });

    // 1. TableInsert stepper clamp + confirm dispatches markdown:insert_table:{r}x{c}.
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::TableInsert(TableInsertModal {
                    rows: 3,
                    columns: 3,
                }),
                cx,
            );
            wb.adjust_table_insert_dimensions(2, -1, cx);
            wb.adjust_table_insert_dimensions(0, -10, cx); // clamps to 1
            wb.confirm_table_insert(window, cx);
            assert!(!wb.overlays().has_modal());
        });
    });

    // 2. TableFragmentMerge dispatches markdown:merge_table_fragments.
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::TableFragmentMerge(TableFragmentMergeModal {
                    fragment_count: 2,
                    summary: "Merge 2 fragments".into(),
                }),
                cx,
            );
            wb.confirm_table_fragment_merge(window, cx);
            assert!(!wb.overlays().has_modal());
        });
    });

    // 3. ResourceTitle via OpenCustomModal dispatches markdown:insert_resource_with_title:{title}.
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::RequestOverlay {
                    item_id: item.item_id,
                    request: OverlayRequest::OpenCustomModal {
                        kind: "resource_title".into(),
                        title: "Resource".into(),
                        detail: "Diagram Asset (assets/flow.png)".into(),
                    },
                },
                window,
                cx,
            );
            assert!(matches!(
                wb.overlays().modal(),
                Some(ModalDialogState::ResourceTitle(_))
            ));
            wb.confirm_resource_title(window, cx);
            assert!(!wb.overlays().has_modal());
        });
    });

    // 4. ExternalConflict & EncodingConversion in editing mode dispatch custom commands.
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::ExternalConflict(ExternalConflictModal {
                    document_id: DocumentId::new(),
                    target_path: note_path.clone(),
                    message: "Modified on disk".into(),
                }),
                cx,
            );
            wb.handle_external_conflict_reload(window, cx);

            wb.handle_item_event(
                PaneItemEvent::RequestOverlay {
                    item_id: item.item_id,
                    request: OverlayRequest::OpenCustomModal {
                        kind: "external_conflict".into(),
                        title: "Conflict".into(),
                        detail: "Changed externally".into(),
                    },
                },
                window,
                cx,
            );
            assert!(matches!(
                wb.overlays().modal(),
                Some(ModalDialogState::ExternalConflict(_))
            ));
            wb.handle_external_conflict_overwrite(window, cx);

            // The encoding confirmation must match the target item's actual encoding; simulate a non-UTF-8 document save confirmation.
            doc.lock().expect("doc").encoding = TextEncoding::Legacy("GBK".to_owned());
            wb.open_modal(
                ModalDialogState::EncodingConversion(EncodingConversionModal {
                    document_id: DocumentId::new(),
                    target_path: note_path.clone(),
                    encoding: TextEncoding::Legacy("GBK".to_owned()),
                }),
                cx,
            );
            wb.handle_encoding_convert_utf8(window, cx);
        });
    });

    // 5. Mermaid SVG DiagramOverlay creates temp file, supports zoom, cleans up on dismiss.
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::Custom(CustomModal {
                    kind: "mermaid_svg".into(),
                    title: "Flowchart".into(),
                    detail: "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\"></svg>".into(),
                }),
                cx,
            );
            wb.adjust_diagram_zoom(DiagramZoomAction::ZoomIn, cx);
            wb.scale_diagram_zoom(1.2, cx);
            wb.scale_diagram_zoom(0.8, cx);
            wb.adjust_diagram_zoom(DiagramZoomAction::Fit, cx);
            let _ = wb.dismiss_escape(window, cx);
            assert!(!wb.overlays().has_modal());
        });
    });

    // 6. ExportProgress cancellation flips AtomicBool cancel token and closes modal.
    let cancel_flag = Arc::new(AtomicBool::new(false));
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.begin_export_progress("Exporting PDF...", Arc::clone(&cancel_flag), cx);
            assert!(matches!(
                wb.overlays().modal(),
                Some(ModalDialogState::ExportProgress(_))
            ));
            wb.cancel_active_export(window, cx);
            assert!(!wb.overlays().has_modal());
        });
    });
    assert!(cancel_flag.load(Ordering::Acquire));

    let commands = item.state.lock().expect("state").received_commands.clone();
    assert!(commands.contains(&DocumentCommand::Custom(
        "markdown:insert_table:5x1".to_owned()
    )));
    assert!(commands.contains(&DocumentCommand::Custom(
        "markdown:merge_table_fragments".to_owned()
    )));
    assert!(commands.contains(&DocumentCommand::Custom(
        "markdown:insert_resource_with_title:Diagram Asset".to_owned()
    )));
    assert!(commands.contains(&DocumentCommand::Custom(
        "document:reload_from_disk".to_owned()
    )));
    assert!(commands.contains(&DocumentCommand::Custom(
        "document:overwrite_disk".to_owned()
    )));
    assert!(commands.contains(&DocumentCommand::Custom(
        "document:convert_encoding_utf8".to_owned()
    )));
}

/// Advances the close flow only after host requests are delivered with a delay, ensuring the session snapshot reflects the final save path.
#[gpui::test]
fn save_as_close_prompt_drop_and_workspace_open_folder_hooks_work(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = tempdir().expect("tempdir");
    let saved_path = dir.path().join("saved-untitled.md");
    let dropped_md = dir.path().join("dropped.md");
    let dropped_img = dir.path().join("hero.png");

    let doc = MockDocData::new("Untitled", "# Draft", None, true);
    let save_as_requests: Arc<Mutex<Vec<SaveAsPromptRequest>>> = Arc::new(Mutex::new(Vec::new()));
    type DropBatchLog = Arc<Mutex<Vec<(Vec<PathBuf>, bool)>>>;
    let dropped_batches: DropBatchLog = Arc::new(Mutex::new(Vec::new()));

    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let item = visual_cx.update(|window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc.clone(),
            "live",
            None,
            cx,
        );
        let save_log = Arc::clone(&save_as_requests);
        let drop_log = Arc::clone(&dropped_batches);
        workbench.update(cx, |wb, cx| {
            wb.set_on_save_as_request(Arc::new(move |req, _window, _cx| {
                save_log.lock().expect("save_log").push(req);
            }));
            wb.set_on_external_drop(Arc::new(
                move |paths, replace, _pane, _tab, _window, _cx| {
                    drop_log.lock().expect("drop_log").push((paths, replace));
                },
            ));
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, item.clone().into_any(), true, cx)
                .expect("open untitled");
        });

        // 1. Save on untitled doc triggers host SaveAsPromptRequest (is_close_workflow = false).
        workbench.update(cx, |wb, cx| {
            let _ = wb.dispatch_document_command(DocumentCommand::Save, window, cx);
        });

        // 2. External drop of image on editable Markdown dispatches markdown:insert_dropped_image:,
        //    while non-image on dirty pane opens DropReplaceModal and routes choice.
        workbench.update(cx, |wb, cx| {
            wb.handle_external_drop(vec![dropped_img.clone(), dropped_md.clone()], window, cx);
            assert!(matches!(
                wb.overlays().modal(),
                Some(ModalDialogState::DropReplace(_))
            ));
            wb.handle_drop_replace_choice(false, window, cx);
            assert!(!wb.overlays().has_modal());
        });

        // 4. Empty workspace sidebar open folder callback works cleanly.
        let open_folder_called = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&open_folder_called);
        let sidebar = cx.new(|cx| {
            let mut view = WorkspaceSidebarView::new(cx);
            view.set_on_open_folder(Arc::new(move |_w, _cx| {
                flag.store(true, Ordering::Release);
            }));
            view
        });
        sidebar.update(cx, |view, cx| view.trigger_open_folder(window, cx));
        assert!(open_folder_called.load(Ordering::Acquire));

        // 5. MenuBarView submenu activation executes folding command on focused pane.
        let menu_bar = cx.new(|cx| MenuBarView::new(workbench.downgrade(), cx));
        menu_bar.update(cx, |bar, cx| {
            let fold_idx = bar
                .find_item_index(1, "menu.edit.folding")
                .expect("folding submenu index");
            assert!(bar.activate_submenu_item(1, fold_idx, 0, window, cx));
        });

        item
    });

    // The close flow first delivers the dialog request, then simulates the user picking a path.
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        let req = workbench.update(cx, |wb, cx| wb.request_close_window(window, cx));
        assert_eq!(req, CloseRequestOutcome::PromptingUser { dirty_count: 1 });
        let step = workbench.update(cx, |wb, cx| wb.confirm_close_save(window, cx));
        assert_eq!(step, CloseStepOutcome::AwaitingUserInput);
    });
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        let done = workbench.update(cx, |wb, cx| {
            wb.provide_close_save_as_path(saved_path.clone(), window, cx)
        });
        assert_eq!(done, CloseStepOutcome::Completed);
        assert!(workbench.read(cx).serialize_session(cx).has_tabs());
    });

    let save_reqs = save_as_requests.lock().expect("save_reqs");
    assert_eq!(save_reqs.len(), 2);
    assert!(!save_reqs[0].is_close_workflow);
    assert!(save_reqs[1].is_close_workflow);
    assert_eq!(save_reqs[0].suggested_name, "Untitled.md");

    let drops = dropped_batches.lock().expect("drops");
    assert_eq!(drops.as_slice(), &[(vec![dropped_md], false)]);

    let commands = item.state.lock().expect("state").received_commands.clone();
    assert!(commands.contains(&DocumentCommand::Custom(format!(
        "markdown:insert_dropped_image:{}",
        dropped_img.display()
    ))));
    assert!(commands.contains(&DocumentCommand::CollapseFold));
}

/// The legacy external-conflict dialog without document_diff must bind to the document/path recorded by the dialog;
/// after focus switches to another document, it must not dispatch reload/overwrite/save-as to the focused item or write B's content into A's file.
#[gpui::test]
fn legacy_external_conflict_actions_bind_modal_target_not_focused_item(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = tempdir().expect("tempdir");
    let path_a = dir.path().join("a.md");
    let path_b = dir.path().join("b.md");
    std::fs::write(&path_a, "ORIGINAL_A").expect("write a");
    std::fs::write(&path_b, "ORIGINAL_B").expect("write b");
    let doc_a = MockDocData::new("a.md", "content A", Some(path_a.clone()), true);
    let doc_b = MockDocData::new("b.md", "content B", Some(path_b.clone()), true);
    let doc_a_id = doc_a.lock().expect("doc_a").document_id;
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let (item_a, item_b) = visual_cx.update(|_window, cx| {
        let item_a = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&doc_a),
            "live",
            None,
            cx,
        );
        let item_b = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&doc_b),
            "live",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, item_a.clone().into_any(), true, cx)
                .expect("open a");
            wb.open_item_in_pane(pane, item_b.clone().into_any(), true, cx)
                .expect("open b");
            assert_eq!(
                wb.focused_item().map(|item| item.item_id()),
                Some(item_b.item_id),
                "fixture must keep focus on B while modal targets A"
            );
        });
        (item_a, item_b)
    });
    let conflict_modal_a = |project: bool| {
        ModalDialogState::ExternalConflict(ExternalConflictModal {
            document_id: if project { doc_a_id } else { DocumentId::new() },
            target_path: path_a.clone(),
            message: "changed on disk".into(),
        })
    };

    // 1. Reload: dispatched only to A; focus-B must not receive the command.
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_modal(conflict_modal_a(true), cx);
            wb.handle_external_conflict_reload(window, cx);
        });
    });
    assert!(
        item_a
            .state
            .lock()
            .expect("a state")
            .received_commands
            .contains(&DocumentCommand::Custom(
                "document:reload_from_disk".to_owned()
            )),
        "reload must route to modal target A"
    );
    assert!(
        item_b
            .state
            .lock()
            .expect("b state")
            .received_commands
            .is_empty(),
        "focused B must not receive A's reload command"
    );

    // 2. Overwrite: even if B rejects the command and falls back, B's save must not write into A's path.
    item_b
        .state
        .lock()
        .expect("b state")
        .unsupported_commands
        .push(DocumentCommand::Custom(
            "document:overwrite_disk".to_owned(),
        ));
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_modal(conflict_modal_a(true), cx);
            wb.handle_external_conflict_overwrite(window, cx);
        });
    });
    assert!(
        item_a
            .state
            .lock()
            .expect("a state")
            .received_commands
            .contains(&DocumentCommand::Custom(
                "document:overwrite_disk".to_owned()
            )),
        "overwrite must route to modal target A"
    );
    assert_eq!(item_b.doc.lock().expect("doc_b").save_count, 0);
    assert_eq!(
        std::fs::read_to_string(&path_a).expect("read a"),
        "ORIGINAL_A",
        "focused B must never overwrite A's disk file"
    );
    assert_eq!(
        std::fs::read_to_string(&path_b).expect("read b"),
        "ORIGINAL_B"
    );

    // 3. Save As: both stable document identity and path-only matching (legacy default/stale IDs) bind to A rather than focus-B.
    let requests = Arc::new(Mutex::new(Vec::<SaveAsPromptRequest>::new()));
    let log = Arc::clone(&requests);
    visual_cx.update(|_window, cx| {
        workbench.update(cx, |wb, _cx| {
            wb.set_on_save_as_request(Arc::new(move |request, _, _| {
                log.lock().expect("save_as requests").push(request);
            }));
        });
    });
    for project_doc_id in [true, false] {
        visual_cx.update(|window, cx| {
            workbench.update(cx, |wb, cx| {
                wb.open_modal(conflict_modal_a(project_doc_id), cx);
                wb.handle_external_conflict_save_as(window, cx);
            });
        });
        visual_cx.run_until_parked();
    }
    let requests = requests.lock().expect("save_as requests");
    assert_eq!(requests.len(), 2);
    for request in requests.iter() {
        assert_eq!(request.target_item, item_a.item_id);
        assert_eq!(request.document_id, Some(doc_a_id));
        assert_ne!(request.target_item, item_b.item_id);
    }

    // 4. When the target document cannot be found, the operation must be safely refused instead of falling back to focus-B.
    let stale_path = dir.path().join("missing.md");
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let before = item_b
                .state
                .lock()
                .expect("b state")
                .received_commands
                .len();
            for action in 0..3 {
                wb.open_modal(
                    ModalDialogState::ExternalConflict(ExternalConflictModal {
                        document_id: DocumentId::new(),
                        target_path: stale_path.clone(),
                        message: "missing target".into(),
                    }),
                    cx,
                );
                match action {
                    0 => wb.handle_external_conflict_reload(window, cx),
                    1 => wb.handle_external_conflict_overwrite(window, cx),
                    _ => wb.handle_external_conflict_save_as(window, cx),
                }
            }
            assert_eq!(
                item_b
                    .state
                    .lock()
                    .expect("b state")
                    .received_commands
                    .len(),
                before,
                "unresolvable modal target must not operate on focused B"
            );
        });
    });
    visual_cx.run_until_parked();
    assert_eq!(item_b.doc.lock().expect("doc_b").save_count, 0);
}
