// @author kongweiguang

//! When the host regresses and immediately updates the GPUI entity lease boundaries of the workbench upon receiving the command.

use crate::common;

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use common::{MockDocData, MockPaneItem, init_test_app};
use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_ui::i18n::I18nStrings;
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, Workbench,
    chrome::{
        CommandPaletteExecution, CommandPaletteView, MenuBarView, ShellChromeAction,
        WorkbenchChromeSlot, default_top_level_menus_for_format,
    },
};
use gpui::{AppContext, TestAppContext};

struct SidebarSlot(Arc<AtomicBool>);

impl WorkbenchChromeSlot for SidebarSlot {
    /// Use the state shared with the host to overwrite the sidebar state actually read by the workbench.
    fn document_sidebar_open(&self) -> Option<bool> {
        Some(self.0.load(Ordering::Acquire))
    }
}

/// Menus, command panels, and custom status bar commands must be called on the host that may reenter after releasing the workbench lease.
#[gpui::test]
fn outline_menu_palette_and_custom_callbacks_can_reenter_workbench(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let sidebar = Arc::new(AtomicBool::new(false));
    let custom_count = Arc::new(AtomicUsize::new(0));
    let (menu, palette) = visual.update(|window, cx| {
        let item = MockPaneItem::create(
            FormatId::PDF,
            DocumentCapabilities::read_only_pdf(),
            MockDocData::new("report.pdf", "", None, false),
            "preview",
            None,
            cx,
        );
        let weak = workbench.downgrade();
        let callback_sidebar = Arc::clone(&sidebar);
        let callback_custom = Arc::clone(&custom_count);
        workbench.update(cx, |wb, cx| {
            wb.set_chrome_slot(Box::new(SidebarSlot(Arc::clone(&sidebar))), cx);
            wb.open_item_in_pane(wb.focused_pane_id(), item.into_any(), true, cx)
                .expect("open mock PDF");
            wb.set_on_shell_action(Arc::new(move |action, _window, cx| {
                match action {
                    ShellChromeAction::ToggleDocumentSidebar => {
                        callback_sidebar.fetch_xor(true, Ordering::AcqRel);
                    }
                    ShellChromeAction::Custom(_) => {
                        callback_custom.fetch_add(1, Ordering::AcqRel);
                    }
                    _ => {}
                }
                let _ = weak.update(cx, |wb, cx| wb.clear_compact_drawer_dismissal(cx));
            }));
        });
        let menus = default_top_level_menus_for_format(
            &I18nStrings::en_us(),
            &[],
            Some(FormatId::PDF),
            None,
        );
        let menu = cx.new(|cx| MenuBarView::with_menus(workbench.downgrade(), menus, cx));
        let palette = cx.new(|cx| CommandPaletteView::new(workbench.downgrade(), window, cx));
        (menu, palette)
    });

    visual.update(|window, cx| {
        let index = menu
            .read(cx)
            .find_item_index(3, "menu.format.pdf_outline")
            .expect("outline menu item");
        assert!(menu.update(cx, |view, cx| view.activate_item(3, index, window, cx)));
    });
    visual.run_until_parked();
    visual.update(|_window, cx| assert!(workbench.read(cx).is_document_sidebar_open()));

    visual.update(|window, cx| {
        palette.update(cx, |view, cx| {
            assert!(view.open(window, cx));
            assert_eq!(
                view.execute_by_id("doc.outline", window, cx),
                CommandPaletteExecution::DispatchedDocument(CommandDispatchResult::Handled)
            );
        });
    });
    visual.run_until_parked();
    visual.update(|_window, cx| assert!(!workbench.read(cx).is_document_sidebar_open()));

    visual.update(|window, cx| {
        let result = workbench.update(cx, |wb, cx| {
            wb.dispatch_document_command(
                DocumentCommand::Custom("wb:status_action:test-custom".to_owned()),
                window,
                cx,
            )
        });
        assert_eq!(result, CommandDispatchResult::Handled);
    });
    visual.run_until_parked();
    assert_eq!(custom_count.load(Ordering::Acquire), 1);
}

/// The headless window overwrites the host's write-back functions for saving, exporting, and dragging files and folders. It also checks the order against the original target.
#[gpui::test]
fn host_requests_preserve_targets_and_can_reenter(cx: &mut TestAppContext) {
    use std::path::PathBuf;
    use std::sync::Mutex;

    init_test_app(cx);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let events = Arc::new(Mutex::new(Vec::<String>::new()));
    let directory = std::env::temp_dir();
    let file = directory.join("gmark-nonexistent-drop.pdf");
    visual.update(|window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            MockDocData::new("source.md", "test", None, false),
            "live",
            None,
            cx,
        );
        let weak = workbench.downgrade();
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_pane(wb.focused_pane_id(), item.into_any(), true, cx)
                .expect("open");
            let log = Arc::clone(&events);
            let weak_save = weak.clone();
            wb.set_on_save_as_request(Arc::new(move |request, _, cx| {
                assert_eq!(request.suggested_name, "source.md");
                let _ = weak_save.update(cx, |wb, cx| wb.clear_compact_drawer_dismissal(cx));
                log.lock().expect("events").push("save".to_owned());
            }));
            let log = Arc::clone(&events);
            let weak_export = weak.clone();
            wb.set_on_export_request(Arc::new(move |_, item, _, cx| {
                assert_eq!(item.title(cx).as_ref(), "source.md");
                let _ = weak_export.update(cx, |wb, cx| wb.clear_compact_drawer_dismissal(cx));
                log.lock().expect("events").push("export".to_owned());
            }));
            let log = Arc::clone(&events);
            let weak_folder = weak.clone();
            let expected_folder = directory.clone();
            wb.set_on_external_folder_drop(Arc::new(move |paths, _, cx| {
                assert_eq!(paths, vec![expected_folder.clone()]);
                let _ = weak_folder.update(cx, |wb, cx| wb.clear_compact_drawer_dismissal(cx));
                log.lock().expect("events").push("folder".to_owned());
            }));
            let log = Arc::clone(&events);
            let weak_file = weak.clone();
            let expected_file: PathBuf = file.clone();
            wb.set_on_external_drop(Arc::new(move |paths, replace, _, _, _, cx| {
                assert_eq!(paths, vec![expected_file.clone()]);
                assert!(!replace);
                let _ = weak_file.update(cx, |wb, cx| wb.clear_compact_drawer_dismissal(cx));
                log.lock().expect("events").push("file".to_owned());
            }));
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::SaveAs, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::ExportPdf, window, cx),
                CommandDispatchResult::Handled
            );
            wb.handle_external_drop(vec![directory.clone(), file.clone()], window, cx);
        });
    });
    visual.run_until_parked();
    assert_eq!(
        *events.lock().expect("events"),
        ["save", "export", "folder", "file"]
    );
}

/// When the fallback mode rejects, the reason visible to users is retained, while the actual window content is presented by the workbench.
#[gpui::test]
fn unsupported_mode_reports_rejection_and_document_info_opens_modal(cx: &mut TestAppContext) {
    use gmark_workbench::ModalDialogState;

    init_test_app(cx);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let callbacks = Arc::new(AtomicUsize::new(0));
    visual.update(|window, cx| {
        let item = MockPaneItem::create(
            FormatId::PDF,
            DocumentCapabilities::read_only_pdf(),
            MockDocData::new("report.pdf", "", None, false),
            "preview",
            None,
            cx,
        );
        item.state
            .lock()
            .expect("state")
            .unsupported_commands
            .extend([
                DocumentCommand::SetViewMode("split".to_owned()),
                DocumentCommand::ShowDocumentInfo,
            ]);
        let weak = workbench.downgrade();
        let count = Arc::clone(&callbacks);
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_pane(wb.focused_pane_id(), item.into_any(), true, cx)
                .expect("open");
            wb.set_on_view_mode_fallback(Arc::new(move |_, mode, _, cx| {
                assert_eq!(mode, "split");
                count.fetch_add(1, Ordering::AcqRel);
                let _ = weak.update(cx, |wb, cx| wb.clear_compact_drawer_dismissal(cx));
                false
            }));
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::SetViewMode("split".to_owned()),
                    window,
                    cx
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    visual.run_until_parked();
    assert_eq!(callbacks.load(Ordering::Acquire), 1);
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.chrome_snapshot(cx)
                    .notice
                    .as_ref()
                    .map(|(_, message)| message.as_ref()),
                Some("mock unsupported")
            );
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::ShowDocumentInfo, window, cx),
                CommandDispatchResult::Handled
            );
            let Some(ModalDialogState::Info(info)) = wb.overlays().modal() else {
                panic!("missing info modal")
            };
            assert_eq!(info.title.as_ref(), "report.pdf");
            assert!(info.body.contains("PDF"));
        });
    });
}

/// The snapshot provider can read the workbench, and the delayed results of older generations must not overwrite the sources registered later.
#[gpui::test]
fn recent_files_provider_reads_workbench_without_reentrancy_and_replaces_snapshot(
    cx: &mut TestAppContext,
) {
    use std::path::PathBuf;

    init_test_app(cx);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let calls = Arc::new(AtomicUsize::new(0));
    visual.update(|window, cx| {
        let weak = workbench.downgrade();
        let count = Arc::clone(&calls);
        workbench.update(cx, |wb, cx| {
            wb.set_recent_files_provider(Arc::new(move |cx| {
                assert!(
                    weak.read_with(cx, |wb, _| wb.pane_tree().all_tabs().is_empty())
                        .unwrap_or(false)
                );
                count.fetch_add(1, Ordering::AcqRel);
                vec![PathBuf::from("first.md")]
            }));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        assert_eq!(
            workbench.read(cx).recent_files(cx),
            vec![PathBuf::from("first.md")]
        );
        workbench.update(cx, |wb, cx| {
            wb.set_recent_files_provider(Arc::new(|_| vec![PathBuf::from("second.md")]));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert_eq!(
            workbench.read(cx).recent_files(cx),
            vec![PathBuf::from("second.md")]
        )
    });
    assert!(calls.load(Ordering::Acquire) >= 1);

    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.set_recent_files_provider(Arc::new(|_| vec![PathBuf::from("stale.md")]));
            cx.notify();
        });
        window.draw(cx).clear(cx);
        workbench.update(cx, |wb, cx| {
            wb.set_recent_files_provider(Arc::new(|_| vec![PathBuf::from("latest.md")]));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert_eq!(
            workbench.read(cx).recent_files(cx),
            vec![PathBuf::from("latest.md")]
        )
    });
}

/// Verify that the fallback mechanism for old Chrome slots can still be used to access the workbench itself, and that the old snapshot is discarded when the source is replaced.
#[gpui::test]
fn legacy_chrome_slot_recent_files_are_safe_and_do_not_override_new_sources(
    cx: &mut TestAppContext,
) {
    use gpui::{App, WeakEntity};
    use std::path::PathBuf;

    struct LegacySlot {
        workbench: WeakEntity<Workbench>,
        path: PathBuf,
        calls: Arc<AtomicUsize>,
    }
    impl WorkbenchChromeSlot for LegacySlot {
        /// Delayed reading requires permission to return to the workbench and the read-only method in the same slot.
        fn recent_files(&self, cx: &App) -> Vec<PathBuf> {
            assert!(
                self.workbench
                    .read_with(cx, |wb, _| wb.is_document_sidebar_open())
                    .unwrap_or(false)
            );
            self.calls.fetch_add(1, Ordering::AcqRel);
            vec![self.path.clone()]
        }
        /// When the snapshot callback occurs due to reentrancy, it reads the same shared slot, overwriting the nested shared borrow.
        fn document_sidebar_open(&self) -> Option<bool> {
            Some(true)
        }
        /// Returning to a fixed width ensures that the remaining methods for accessing the slot still refer to the same object.
        fn document_sidebar_width(&self) -> Option<f32> {
            Some(271.0)
        }
    }

    init_test_app(cx);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let calls = Arc::new(AtomicUsize::new(0));
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.set_chrome_slot(
                Box::new(LegacySlot {
                    workbench: workbench.downgrade(),
                    path: PathBuf::from("legacy.md"),
                    calls: Arc::clone(&calls),
                }),
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();
    visual.update(|_window, cx| {
        let wb = workbench.read(cx);
        assert_eq!(wb.recent_files(cx), vec![PathBuf::from("legacy.md")]);
        assert_eq!(wb.serialize_session(cx).document_sidebar_width, Some(271.0));
    });
    assert!(calls.load(Ordering::Acquire) > 0);

    // The first old task can still be completed, but its results must not overwrite subsequent slots or explicit providers.
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.set_chrome_slot(
                Box::new(LegacySlot {
                    workbench: workbench.downgrade(),
                    path: PathBuf::from("stale.md"),
                    calls: Arc::clone(&calls),
                }),
                cx,
            );
        });
        window.draw(cx).clear(cx);
        workbench.update(cx, |wb, cx| {
            wb.set_chrome_slot(
                Box::new(LegacySlot {
                    workbench: workbench.downgrade(),
                    path: PathBuf::from("new-slot.md"),
                    calls: Arc::clone(&calls),
                }),
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        assert_eq!(
            workbench.read(cx).recent_files(cx),
            vec![PathBuf::from("new-slot.md")]
        );
        workbench.update(cx, |wb, cx| {
            wb.set_recent_files_provider(Arc::new(|_| vec![PathBuf::from("explicit.md")]));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert_eq!(
            workbench.read(cx).recent_files(cx),
            vec![PathBuf::from("explicit.md")]
        )
    });
}

/// After the original drag-and-drop target is changed, it is not possible to submit a "replace" request to the host, to avoid closing the new active tag.
#[gpui::test]
fn stale_drop_replace_does_not_target_new_active_tab(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let callbacks = Arc::new(AtomicUsize::new(0));
    let called = Arc::clone(&callbacks);
    visual.update(|window, cx| {
        let first = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            MockDocData::new("first.md", "dirty", None, true),
            "live",
            None,
            cx,
        );
        let second = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            MockDocData::new("second.md", "clean", None, false),
            "live",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            wb.set_on_external_drop(Arc::new(move |_, _, _, _, _, _| {
                called.fetch_add(1, Ordering::AcqRel);
            }));
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, first.into_any(), true, cx)
                .expect("first tab");
            wb.handle_external_drop(vec![std::path::PathBuf::from("incoming.md")], window, cx);
            assert!(wb.overlays().has_modal());
            wb.open_item_in_pane(pane, second.into_any(), true, cx)
                .expect("second tab");
            wb.handle_drop_replace_choice(true, window, cx);
        });
    });
    visual.run_until_parked();
    assert_eq!(
        callbacks.load(Ordering::Acquire),
        0,
        "stale target must be rejected"
    );
}

/// After the focus is removed, the original tags should still be preserved. The old receipts after closing or replacing the original item must become invalid.
#[gpui::test]
fn save_as_request_keeps_original_tab_and_rejects_stale_item(cx: &mut TestAppContext) {
    use gmark_workbench::SaveAsPromptRequest;
    use std::sync::Mutex;
    init_test_app(cx);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let requests = Arc::new(Mutex::new(Vec::<SaveAsPromptRequest>::new()));
    let temp = tempfile::tempdir().expect("isolated save target");
    let target = temp.path().join("original-target.md");
    let first_doc = MockDocData::new("first.md", "first", None, true);
    let second_doc = MockDocData::new("second.md", "second", None, true);
    let (pane, first_tab) = visual.update(|window, cx| {
        let first = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&first_doc),
            "live",
            None,
            cx,
        );
        let second = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&second_doc),
            "live",
            None,
            cx,
        );
        let log = Arc::clone(&requests);
        workbench.update(cx, |wb, cx| {
            wb.set_on_save_as_request(Arc::new(move |request, _, _| {
                log.lock().expect("requests").push(request)
            }));
            let pane = wb.focused_pane_id();
            let first_tab = wb
                .open_item_in_pane(pane, first.into_any(), true, cx)
                .expect("first");
            wb.dispatch_document_command(DocumentCommand::SaveAs, window, cx);
            wb.open_item_in_pane(pane, second.into_any(), true, cx)
                .expect("second");
            (pane, first_tab)
        })
    });
    visual.run_until_parked();
    let request = requests.lock().expect("requests")[0].clone();
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let item = wb
                .take_save_as_request(&request, cx)
                .expect("original item remains valid");
            item.execute_save(&target, false, window, cx)
                .expect("save mock");
            assert!(wb.take_save_as_request(&request, cx).is_none());
            let replacement = MockPaneItem::create(
                FormatId::MARKDOWN,
                DocumentCapabilities::markdown(),
                Arc::clone(&second_doc),
                "live",
                None,
                cx,
            );
            wb.replace_tab_item(pane, first_tab, replacement.into_any(), window, cx)
                .expect("replace original item");
        });
    });
    assert_eq!(first_doc.lock().expect("first").saved_targets, vec![target]);
    assert!(second_doc.lock().expect("second").saved_targets.is_empty());
}

/// Even if the old dialog box is canceled or the path is changed, the subsequently created cancellation process cannot be canceled or advanced.
#[gpui::test]
fn stale_close_save_as_request_cannot_affect_new_close_workflow(cx: &mut TestAppContext) {
    use gmark_workbench::SaveAsPromptRequest;
    use std::sync::Mutex;
    init_test_app(cx);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let requests = Arc::new(Mutex::new(Vec::<SaveAsPromptRequest>::new()));
    visual.update(|window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            MockDocData::new("draft.md", "dirty", None, true),
            "live",
            None,
            cx,
        );
        let log = Arc::clone(&requests);
        workbench.update(cx, |wb, cx| {
            wb.set_on_save_as_request(Arc::new(move |request, _, _| {
                log.lock().expect("requests").push(request)
            }));
            wb.open_item_in_pane(wb.focused_pane_id(), item.into_any(), true, cx)
                .expect("open");
            wb.request_close_window(window, cx);
            wb.confirm_close_save(window, cx);
        });
    });
    visual.run_until_parked();
    let old = requests.lock().expect("requests")[0].clone();
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.cancel_close_workflow(window, cx);
            wb.request_close_window(window, cx);
            wb.confirm_close_save(window, cx);
        })
    });
    visual.run_until_parked();
    let new = requests.lock().expect("requests")[1].clone();
    visual.update(|_window, cx| {
        workbench.update(cx, |wb, cx| {
            assert!(wb.take_save_as_request(&old, cx).is_none());
            assert!(wb.save_as_request_is_current(&new));
            assert_eq!(wb.pending_close_dirty_count(), 1);
        })
    });
}

/// When the GPUI Action is enqueued, the focus is fixed. Subsequent focus changes should not change the action target or cause reentrancy of the workbench.
#[gpui::test]
fn status_action_captures_focus_before_deferred_dispatch(cx: &mut TestAppContext) {
    use gpui::{
        App, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
        ParentElement as _, Render, Window, div,
    };
    gpui::actions!(reentrancy_test, [CaptureTarget]);
    struct ActionHost {
        workbench: Entity<Workbench>,
        first: FocusHandle,
        second: FocusHandle,
        seen: Arc<AtomicUsize>,
    }
    impl Render for ActionHost {
        /// Use two real focus nodes to check the focus distribution action when GPUI is captured.
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let first_seen = Arc::clone(&self.seen);
            let second_seen = Arc::clone(&self.seen);
            let weak = self.workbench.downgrade();
            div()
                .child(self.workbench.clone())
                .child(div().track_focus(&self.first).on_action(
                    move |_: &CaptureTarget, _, cx: &mut App| {
                        first_seen.fetch_add(1, Ordering::AcqRel);
                        let _ = weak.update(cx, |wb, cx| wb.clear_compact_drawer_dismissal(cx));
                    },
                ))
                .child(
                    div()
                        .track_focus(&self.second)
                        .on_action(move |_: &CaptureTarget, _, _| {
                            second_seen.fetch_add(10, Ordering::AcqRel);
                        }),
                )
        }
    }
    init_test_app(cx);
    let seen = Arc::new(AtomicUsize::new(0));
    let seen_for_view = Arc::clone(&seen);
    let (host, visual) = cx.add_window_view(move |_window, cx| ActionHost {
        workbench: cx.new(Workbench::new),
        first: cx.focus_handle(),
        second: cx.focus_handle(),
        seen: seen_for_view,
    });
    visual.update(|window, cx| {
        let first = host.read(cx).first.clone();
        window.focus(&first, cx);
        window.draw(cx).clear(cx);
    });
    visual.update(|window, cx| {
        let host_ref = host.read(cx);
        let wb = host_ref.workbench.clone();
        let second = host_ref.second.clone();
        wb.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("wb:status_action:capture_target".to_owned()),
                    window,
                    cx
                ),
                CommandDispatchResult::Handled
            )
        });
        window.focus(&second, cx);
    });
    visual.run_until_parked();
    assert_eq!(seen.load(Ordering::Acquire), 1);
}

/// When the document is loaded async or fails to load, the opened command panel should be updated without changing the search focus.
#[gpui::test]
fn open_palette_tracks_document_readiness_without_stealing_focus(cx: &mut TestAppContext) {
    use gpui::Focusable;
    init_test_app(cx);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let (item, palette) = visual.update(|window, cx| {
        let mut loading = DocumentCapabilities::read_only_pdf();
        loading.searchable = false;
        let item = MockPaneItem::create(
            FormatId::PDF,
            loading,
            MockDocData::new("report.pdf", "", None, false),
            "preview",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_pane(wb.focused_pane_id(), item.clone().into_any(), true, cx)
                .expect("PDF");
        });
        let palette = cx.new(|cx| CommandPaletteView::new(workbench.downgrade(), window, cx));
        palette.update(cx, |view, cx| assert!(view.open(window, cx)));
        (item, palette)
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        assert_eq!(palette.read(cx).is_command_enabled("doc.find"), Some(false));
        assert!(palette.read(cx).input().focus_handle(cx).is_focused(window));
        item.state.lock().expect("state").capabilities_override =
            Some(DocumentCapabilities::read_only_pdf());
        workbench.update(cx, |_, cx| cx.notify());
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        assert_eq!(palette.read(cx).is_command_enabled("doc.find"), Some(true));
        assert!(palette.read(cx).input().focus_handle(cx).is_focused(window));
        item.state.lock().expect("state").capabilities_override =
            Some(DocumentCapabilities::read_only_media());
        workbench.update(cx, |_, cx| cx.notify());
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        assert_eq!(palette.read(cx).is_command_enabled("doc.find"), Some(false));
        assert!(palette.read(cx).input().focus_handle(cx).is_focused(window));
    });
}
