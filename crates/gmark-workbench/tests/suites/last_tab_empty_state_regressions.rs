// @author kongweiguang

//! Lane S2 regression tests: closing the last tab must not exit the window, empty-state welcome page and shell hygiene,
//! the `closed_tabs` 32-entry cap, and session serialization hygiene.

use crate::common;

use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use anyhow::Result;
use gmark_application::{DocumentPluginDescriptor, DocumentPluginRegistry};
use gmark_config::WorkspaceSessionDocumentRef;
use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_ui::{
    actions::{CloseTab, CloseWindow, NewTab, format_shortcut_for_display},
    i18n::{I18nManager, I18nStrings},
    theme::ThemeManager,
};
use gmark_workbench::{
    AnyPaneItem, CloseRequestOutcome, CloseStepOutcome, DocumentOpenRequest, DocumentPluginFactory,
    EMPTY_MAX_RECENT_FILES, EMPTY_TITLE_FONT_SIZE, EmptyWorkbenchActionKind,
    MAX_CLOSED_TABS_HISTORY, NoticeLevel, PluginFactoryRegistry, Workbench, WorkbenchEvent,
    chrome::{ShellChromeAction, StandardChromeSlot, summarize_status_bar_localized},
};
use gpui::{App, Focusable as _, Modifiers, MouseButton, TestAppContext, Window, px, size};

use common::{MockDocData, MockPaneItem, init_test_app};

struct MarkdownTestFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
}

impl MarkdownTestFactory {
    fn new() -> Self {
        let descriptor = DocumentPluginRegistry::builtin_default()
            .all()
            .iter()
            .find(|d| d.formats.iter().any(|f| f.id == FormatId::MARKDOWN))
            .expect("markdown descriptor")
            .clone();
        Self {
            descriptor,
            format_ids: vec![FormatId::MARKDOWN],
        }
    }
}

impl DocumentPluginFactory for MarkdownTestFactory {
    fn format_ids(&self) -> &[FormatId] {
        &self.format_ids
    }
    fn descriptor(&self) -> &DocumentPluginDescriptor {
        &self.descriptor
    }

    fn create_item(
        &self,
        open: DocumentOpenRequest,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem> {
        let title = open
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("Untitled")
            .to_owned();
        let doc = MockDocData::new(&title, "# New", open.path, false);
        Ok(MockPaneItem::create(
            open.format_id,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            open.item_id,
            cx,
        )
        .into_any())
    }
}

fn workbench_with_markdown_factory(
    cx: &mut TestAppContext,
) -> (gpui::Entity<Workbench>, &mut gpui::VisualTestContext) {
    let mut registry = PluginFactoryRegistry::new();
    registry
        .register(Arc::new(MarkdownTestFactory::new()))
        .expect("register markdown factory");
    let factories = Arc::new(registry);
    cx.add_window_view(move |_window, cx| Workbench::with_factories(factories, cx))
}

#[gpui::test]
fn closing_last_tab_stays_open_focuses_workbench_and_handles_empty_actions(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    cx.update(|cx| I18nManager::init_with_language_id(cx, "zh-CN"));

    let (wb, vcx) = workbench_with_markdown_factory(cx);
    let closed_window = Arc::new(AtomicBool::new(false));
    let closed_flag = Arc::clone(&closed_window);

    let (pane_id, tab_id) = vcx.update(|window, cx| {
        cx.subscribe(&wb, move |_wb, event, _cx| {
            if matches!(event, WorkbenchEvent::WindowCloseCompleted) {
                closed_flag.store(true, Ordering::SeqCst);
            }
        })
        .detach();
        let slot = StandardChromeSlot::for_workbench(wb.downgrade());
        let doc = MockDocData::new(
            "notes.md",
            "# Notes",
            Some(PathBuf::from("/tmp/gmark/notes.md")),
            false,
        );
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
            wb.show_notice(NoticeLevel::Info, "ready", cx);
            let pane = wb.focused_pane_id();
            let tab = wb
                .open_item_in_pane(pane, item.into_any(), true, cx)
                .expect("open tab");
            wb.set_active_tab(pane, tab, window, cx).expect("focus tab");
            (pane, tab)
        })
    });
    vcx.simulate_resize(size(px(1000.0), px(700.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // With tabs present, the tab bar is shown and the empty-state welcome page is not.
    let tab_strip_selector: &'static str =
        Box::leak(format!("wb-pane-tabs-{}", pane_id.as_uuid()).into_boxed_str());
    assert!(vcx.debug_bounds(tab_strip_selector).is_some());
    assert!(vcx.debug_bounds("wb-empty-state").is_none());

    // 1. Closing the last tab: the window must never exit; focus returns to the Workbench root handle, the empty-state welcome page appears, and the empty tab bar is hidden.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            assert_eq!(
                wb.request_close_tab(pane_id, tab_id, window, cx),
                CloseRequestOutcome::ClosedImmediately
            );
            assert!(wb.pane_tree().all_tabs().is_empty());
            assert!(!wb.window_close_completed());
            assert!(
                wb.focus_handle(cx).is_focused(window),
                "closing last tab must focus Workbench root focus_handle"
            );
        });
    });
    assert!(!closed_window.load(Ordering::SeqCst));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    assert!(vcx.debug_bounds("wb-empty-state").is_some());
    assert!(vcx.debug_bounds(tab_strip_selector).is_none());
    assert!(vcx.debug_bounds("wb-empty-new-markdown").is_some());
    assert!(vcx.debug_bounds("wb-empty-open-file").is_some());
    assert!(vcx.debug_bounds("wb-empty-open-folder").is_some());
    // We just closed notes.md, which has a real on-disk path, so the "Reopen closed tab" button is shown.
    assert!(vcx.debug_bounds("wb-empty-reopen-closed").is_some());

    // 2. In the empty state, the bottom status bar hides all document-specific fields and keeps only the sidebar toggles and notifications.
    assert!(vcx.debug_bounds("wb-status-sidebar-toggle").is_some());
    assert!(
        vcx.debug_bounds("wb-status-document-sidebar-toggle")
            .is_some()
    );
    assert!(vcx.debug_bounds("wb-status-notice").is_some());
    assert!(vcx.debug_bounds("wb-status-cursor").is_none());
    assert!(vcx.debug_bounds("wb-status-word-count").is_none());
    assert!(vcx.debug_bounds("wb-status-encoding").is_none());
    assert!(vcx.debug_bounds("wb-status-line-ending").is_none());
    assert!(vcx.debug_bounds("wb-status-mode-switch").is_none());

    vcx.read(|cx| {
        let snap = wb.read(cx).chrome_snapshot(cx);
        let summary = summarize_status_bar_localized(&snap, &I18nStrings::zh_cn());
        assert!(summary.cursor_text.is_none());
        assert!(summary.word_count_text.is_none());
        assert!(summary.encoding_label.is_none());
        assert!(summary.line_ending_label.is_none());
        assert!(summary.mode_label.is_none());
        assert!(summary.notice.is_some());
    });

    // 3. In the empty state, Ctrl+W (CloseTab) is a safe no-op (no window close, no panic).
    vcx.update(|window, cx| {
        window.dispatch_action(Box::new(CloseTab), cx);
    });
    assert!(!closed_window.load(Ordering::SeqCst));
    assert!(wb.read_with(vcx, |wb, _| !wb.window_close_completed()
        && wb.pane_tree().all_tabs().is_empty()));

    // 4. In the empty state, Ctrl+N (NewTab) immediately creates a new Markdown tab and restores the tab bar.
    vcx.update(|window, cx| {
        window.dispatch_action(Box::new(NewTab), cx);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        wb.read_with(vcx, |wb, _| wb.pane_tree().all_tabs().len()),
        1
    );
    assert!(vcx.debug_bounds("wb-empty-state").is_none());
    assert!(vcx.debug_bounds(tab_strip_selector).is_some());

    // 5. Explicit CloseWindow still emits WindowCloseCompleted normally.
    vcx.update(|window, cx| {
        window.dispatch_action(Box::new(CloseWindow), cx);
    });
    assert!(closed_window.load(Ordering::SeqCst));
    assert!(wb.read_with(vcx, |wb, _| wb.window_close_completed()));
}

/// The welcome page brand and actions share one model; it must stay usable in narrow windows and at large font sizes.
#[gpui::test]
fn empty_workbench_view_renders_actions_recent_files_and_fits_narrow_or_large_font(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    cx.update(|cx| I18nManager::init_with_language_id(cx, "en-US"));

    let (wb, vcx) = workbench_with_markdown_factory(cx);
    let dispatched: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&dispatched);

    let recent_paths: Vec<PathBuf> = (0..7)
        .map(|i| PathBuf::from(format!("/workspace/projects/gmark/docs/note-{i}.md")))
        .collect();
    let recent_for_provider = recent_paths.clone();

    vcx.update(|_window, cx| {
        wb.update(cx, |wb, _| {
            wb.set_on_shell_action(Arc::new(move |action, _window, _cx| {
                if let ShellChromeAction::Custom(cmd) = action {
                    log.lock().expect("log").push(cmd.to_string());
                }
            }));
            wb.set_recent_files_provider(Arc::new(move |_| recent_for_provider.clone()));
        });
    });

    // The snapshot provider reads outside the workbench lease; wait for rendering to commit the first snapshot.
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.run_until_parked();

    // Model: without closed_tabs there are only 3 primary actions; recent files are strictly truncated to at most 5 entries.
    vcx.read(|cx| {
        let model = wb.read(cx).empty_workbench_model(cx);
        assert_eq!(model.title.as_ref(), "Gmark");
        assert_eq!(model.actions.len(), 3);
        assert_eq!(model.actions[0].kind, EmptyWorkbenchActionKind::NewMarkdown);
        assert_eq!(
            model.actions[0].shortcut.as_deref(),
            Some(format_shortcut_for_display("secondary-n").as_str())
        );
        assert_eq!(model.recent_files.len(), EMPTY_MAX_RECENT_FILES);
        assert_eq!(model.recent_files[0].file_name.as_ref(), "note-0.md");
        assert_eq!(
            model.recent_files[0].parent_display.as_deref(),
            Some("…/gmark/docs")
        );
    });

    // Narrow window + large body font (40px): no overflow and no blowout (the shell font size is fixed independently).
    vcx.update(|_window, cx| {
        cx.global_mut::<ThemeManager>()
            .set_editor_typography(40, 160);
        let body_font_size = cx.global::<ThemeManager>().current().typography.text_size;
        assert!(body_font_size >= 40.0);
        assert!(EMPTY_TITLE_FONT_SIZE < body_font_size);
    });

    vcx.simulate_resize(size(px(420.0), px(480.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let empty_bounds = vcx.debug_bounds("wb-empty-state").expect("empty bounds");
    let content_bounds = vcx
        .debug_bounds("wb-empty-state-content")
        .expect("content bounds");
    assert!(
        content_bounds.size.width <= empty_bounds.size.width + px(1.0),
        "empty state content must not overflow narrow viewport"
    );
    assert!(vcx.debug_bounds("wb-empty-reopen-closed").is_none());
    assert!(vcx.debug_bounds("wb-empty-recent-section").is_some());
    assert!(vcx.debug_bounds("wb-empty-recent-4").is_some());
    assert!(vcx.debug_bounds("wb-empty-recent-5").is_none());

    // Click "Open File...", "Open Folder...", and recent-file entry 0; verify precise dispatch of shell:* commands.
    let open_file_bounds = vcx.debug_bounds("wb-empty-open-file").expect("open file");
    vcx.simulate_mouse_down(
        open_file_bounds.center(),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        open_file_bounds.center(),
        MouseButton::Left,
        Modifiers::none(),
    );

    let open_folder_bounds = vcx
        .debug_bounds("wb-empty-open-folder")
        .expect("open folder");
    vcx.simulate_mouse_down(
        open_folder_bounds.center(),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        open_folder_bounds.center(),
        MouseButton::Left,
        Modifiers::none(),
    );

    let recent0_bounds = vcx.debug_bounds("wb-empty-recent-0").expect("recent 0");
    vcx.simulate_mouse_down(
        recent0_bounds.center(),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        recent0_bounds.center(),
        MouseButton::Left,
        Modifiers::none(),
    );

    let recorded = dispatched.lock().expect("recorded").clone();
    assert_eq!(
        recorded,
        vec![
            "shell:open_file".to_owned(),
            "shell:open_folder".to_owned(),
            format!("shell:open_recent:{}", recent_paths[0].display()),
        ]
    );

    // After clearing recent files, the recent-files section is hidden.
    vcx.update(|_window, cx| {
        wb.update(cx, |wb, cx| {
            wb.set_recent_files_provider(Arc::new(|_| Vec::new()));
            cx.notify();
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("wb-empty-recent-section").is_none());
}

#[gpui::test]
fn closed_tabs_capped_at_32_fifo_skips_untitled_and_session_omits_untitled_recovery(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    vcx.update(|window, cx| {
        let pane = wb.read(cx).focused_pane_id();

        // 1. Clean untitled tabs and discarded dirty untitled tabs are never pushed into closed_tabs.
        let clean_untitled = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            MockDocData::new("Untitled", "", None, false),
            "live",
            None,
            cx,
        );
        let dirty_untitled = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            MockDocData::new("Untitled-2", "draft", None, true),
            "live",
            None,
            cx,
        );
        let (t_clean, t_dirty) = wb.update(cx, |wb, cx| {
            let a = wb
                .open_item_in_pane(pane, clean_untitled.into_any(), true, cx)
                .expect("open clean untitled");
            let b = wb
                .open_item_in_pane(pane, dirty_untitled.into_any(), true, cx)
                .expect("open dirty untitled");
            (a, b)
        });
        wb.update(cx, |wb, cx| {
            assert_eq!(
                wb.request_close_tab(pane, t_clean, window, cx),
                CloseRequestOutcome::ClosedImmediately
            );
            assert_eq!(
                wb.request_close_tab(pane, t_dirty, window, cx),
                CloseRequestOutcome::PromptingUser { dirty_count: 1 }
            );
            assert_eq!(
                wb.confirm_close_discard(window, cx),
                CloseStepOutcome::Completed
            );
            assert!(
                wb.closed_tabs().is_empty(),
                "untitled tabs must never be pushed to closed_tabs"
            );
        });

        // 2. Closing 36 tabs with real on-disk paths in a row: closed_tabs strictly keeps the newest 32 entries (FIFO evicts the oldest 4).
        let total = MAX_CLOSED_TABS_HISTORY + 4;
        for idx in 0..total {
            let path = PathBuf::from(format!("/tmp/gmark/file-{idx}.md"));
            let item = MockPaneItem::create(
                FormatId::MARKDOWN,
                DocumentCapabilities::markdown(),
                MockDocData::new(&format!("file-{idx}.md"), "# body", Some(path), false),
                "live",
                None,
                cx,
            );
            wb.update(cx, |wb, cx| {
                let tab = wb
                    .open_item_in_pane(pane, item.into_any(), true, cx)
                    .expect("open disk tab");
                assert_eq!(
                    wb.request_close_tab(pane, tab, window, cx),
                    CloseRequestOutcome::ClosedImmediately
                );
            });
        }
        wb.read_with(cx, |wb, _| {
            assert_eq!(wb.closed_tabs().len(), MAX_CLOSED_TABS_HISTORY);
            assert_eq!(
                wb.closed_tabs().first().and_then(|r| r.path.as_ref()),
                Some(&PathBuf::from("/tmp/gmark/file-4.md"))
            );
            assert_eq!(
                wb.closed_tabs().last().and_then(|r| r.path.as_ref()),
                Some(&PathBuf::from(format!("/tmp/gmark/file-{}.md", total - 1)))
            );
        });

        // 3. Session serialization keeps only File(path) entries with real on-disk paths, never writing pathless untitled tabs as Recovery(tab_id).
        let disk_path = PathBuf::from("/tmp/gmark/persisted.md");
        let disk_item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            MockDocData::new("persisted.md", "# saved", Some(disk_path.clone()), false),
            "live",
            None,
            cx,
        );
        let untitled_item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            MockDocData::new("Untitled", "", None, false),
            "live",
            None,
            cx,
        );
        wb.update(cx, |wb, cx| {
            wb.open_item_in_pane(pane, disk_item.into_any(), true, cx)
                .expect("open disk");
            wb.open_item_in_pane(pane, untitled_item.into_any(), true, cx)
                .expect("open untitled");
        });
        let session = wb.read(cx).serialize_session(cx);
        let serialized_tabs: Vec<_> = session.panes.values().flat_map(|p| p.tabs.iter()).collect();
        assert_eq!(serialized_tabs.len(), 1);
        assert_eq!(
            serialized_tabs[0].document,
            WorkspaceSessionDocumentRef::File(disk_path)
        );
    });
}

#[gpui::test]
fn empty_state_clicks_allow_reentrant_workbench_update_in_shell_action(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (wb, vcx) = workbench_with_markdown_factory(cx);
    let recent_path = PathBuf::from("/tmp/gmark/recent-a.md");
    let closed_path = PathBuf::from("/tmp/gmark/closed-a.md");
    let wb_weak = wb.downgrade();
    let handled: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&handled);
    let recent_clone = recent_path.clone();

    vcx.update(|window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            MockDocData::new("closed-a.md", "# Closed", Some(closed_path.clone()), false),
            "live",
            None,
            cx,
        );
        wb.update(cx, |wb, cx| {
            wb.set_recent_files_provider(Arc::new(move |_| vec![recent_clone.clone()]));
            wb.set_on_shell_action(Arc::new(move |action, _window, cx| {
                if let ShellChromeAction::Custom(cmd) = action {
                    let updated = wb_weak.update(cx, |wb, cx| {
                        if cmd.as_ref() == "shell:reopen_closed_tab" {
                            assert_eq!(
                                wb.pop_closed_tab().and_then(|r| r.path),
                                Some(closed_path.clone())
                            );
                        }
                        wb.show_notice(NoticeLevel::Info, cmd.clone(), cx);
                    });
                    assert!(
                        updated.is_ok(),
                        "shell action callback must not hit re-entrant Workbench borrow"
                    );
                    log.lock().expect("log").push(cmd.to_string());
                }
            }));
            let pane = wb.focused_pane_id();
            let tab = wb
                .open_item_in_pane(pane, item.into_any(), true, cx)
                .expect("open");
            assert_eq!(
                wb.request_close_tab(pane, tab, window, cx),
                CloseRequestOutcome::ClosedImmediately
            );
        });
    });
    vcx.simulate_resize(size(px(800.0), px(600.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    for selector in [
        "wb-empty-open-file",
        "wb-empty-open-folder",
        "wb-empty-recent-0",
        "wb-empty-reopen-closed",
    ] {
        let bounds = vcx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        vcx.simulate_mouse_down(bounds.center(), MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(bounds.center(), MouseButton::Left, Modifiers::none());
    }
    assert_eq!(
        *handled.lock().expect("handled"),
        vec![
            "shell:open_file".to_owned(),
            "shell:open_folder".to_owned(),
            format!("shell:open_recent:{}", recent_path.display()),
            "shell:reopen_closed_tab".to_owned(),
        ]
    );
    assert!(wb.read_with(vcx, |wb, _| wb.closed_tabs().is_empty()));
    assert_eq!(
        wb.read_with(vcx, |wb, _| wb.last_notice().map(|(_, m)| m.to_string())),
        Some("shell:reopen_closed_tab".to_owned())
    );
}
