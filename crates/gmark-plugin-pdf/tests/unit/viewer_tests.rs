// @author kongweiguang

//! View behavior regression for PDF menu commands across loading states.

use std::path::PathBuf;
use std::sync::Arc;

use super::{FitMode, PdfDocInfo, PdfEvent, PdfViewerView};
use crate::PdfHostHooks;
use crate::engine::{PageSize, PdfLoadError, PdfOutlineItem};
use crate::handle::PdfPaneItemHandle;
use gmark_config::VisualAccessibilityPreferences;
use gmark_plugin_sdk::PaneItemId;
use gmark_plugin_sdk::workspace_commands::OUTLINE_JUMP_COMMAND_PREFIX;
use gmark_plugin_sdk::{CommandDispatchResult, DocumentCommand, DocumentMenuEntry, PaneItemHandle};
use gmark_ui::{theme::ThemeManager, visual_preferences::VisualPreferencesManager};
use gmark_workbench::{
    Workbench,
    chrome::{MenuBarView, StandardChromeSlot},
};
use gpui::{
    AppContext as _, Bounds, Empty, Focusable as _, Modifiers, PinchEvent, ScrollDelta,
    ScrollEvent, TestAppContext, TouchPhase, point, px, size,
};

/// Simulate load completion with the same view, preventing background async loading from overwriting menu commands the user already executed.
#[gpui::test]
fn menu_commands_survive_loading_and_navigate_loaded_outline(cx: &mut TestAppContext) {
    let (_, visual) = cx.add_window_view(|_, _| Empty);
    visual.update(|window, cx| {
        let view = cx.new(|cx| PdfViewerView::new(PathBuf::from("loading.pdf"), None, cx));
        let item = PdfPaneItemHandle::new(PaneItemId::new(), view.clone());
        view.update(cx, |v, _| {
            v.sync_canvas_bounds(Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.))), 1.0);
        });

        assert_eq!(item.dispatch_command(DocumentCommand::Custom("pdf.fit_page".into()), window, cx), CommandDispatchResult::Handled);
        assert_eq!(item.dispatch_command(DocumentCommand::Custom("pdf.next_page".into()), window, cx), CommandDispatchResult::Handled);

        view.update(cx, |v, cx| {
            let info = PdfDocInfo {
                id: v.doc_id,
                path: v.path.clone(),
                title: None,
                pages: vec![PageSize::new(612., 792.); 3],
                outline: vec![
                    PdfOutlineItem { title: "Section".into(), depth: 0, page: None },
                    PdfOutlineItem { title: "Chapter".into(), depth: 1, page: Some(2) },
                ],
                file_size: 0,
            };
            v.apply_engine_events(vec![PdfEvent::Opened(info)], cx);
        });
        assert_eq!(view.read(cx).layout().fit_mode(), FitMode::Page);
        assert_eq!(view.read(cx).layout().current_page(), 1);

        for (name, expected) in [("pdf.fit_width", FitMode::Width), ("pdf.fit_page", FitMode::Page)] {
            assert_eq!(item.dispatch_command(DocumentCommand::Custom(name.into()), window, cx), CommandDispatchResult::Handled);
            assert_eq!(view.read(cx).layout().fit_mode(), expected);
        }
        assert_eq!(item.dispatch_command(DocumentCommand::Custom("pdf.zoom_reset".into()), window, cx), CommandDispatchResult::Handled);
        assert_eq!(view.read(cx).layout().zoom(), 1.0);
        assert_eq!(item.dispatch_command(DocumentCommand::Custom("pdf.zoom_in".into()), window, cx), CommandDispatchResult::Handled);
        assert!(view.read(cx).layout().zoom() > 1.0);
        assert_eq!(item.dispatch_command(DocumentCommand::Custom("pdf.zoom_out".into()), window, cx), CommandDispatchResult::Handled);
        assert_eq!(view.read(cx).layout().zoom(), 1.0);
        assert_eq!(item.dispatch_command(DocumentCommand::Custom("pdf.prev_page".into()), window, cx), CommandDispatchResult::Handled);
        assert_eq!(view.read(cx).layout().current_page(), 0);
        assert_eq!(item.dispatch_command(DocumentCommand::Custom("pdf.next_page".into()), window, cx), CommandDispatchResult::Handled);
        assert_eq!(view.read(cx).layout().current_page(), 1);
        let outline = item.outline_contribution(cx);
        assert_eq!(outline.entries.len(), 2);
        let section = &outline.entries[0];
        assert_eq!(section.source_line, 0);
        assert_eq!(item.dispatch_command(DocumentCommand::Custom(format!("{OUTLINE_JUMP_COMMAND_PREFIX}{}:{}", section.source_line, section.id)), window, cx), CommandDispatchResult::Handled);
        assert_eq!(view.read(cx).layout().current_page(), 1);
        let entry = &outline.entries[1];
        assert_eq!(item.dispatch_command(DocumentCommand::Custom(format!("{OUTLINE_JUMP_COMMAND_PREFIX}{}:{}", entry.source_line, entry.id)), window, cx), CommandDispatchResult::Handled);
        assert_eq!(view.read(cx).layout().current_page(), 2);
        let menu = item.document_menu_contribution(cx).expect("PDF 菜单");
        assert!(menu.items.iter().any(|entry| matches!(entry, DocumentMenuEntry::Action { id, disabled: false, .. } if id.as_ref() == "menu.format.pdf_find")));
        assert_eq!(item.dispatch_command(DocumentCommand::Find, window, cx), CommandDispatchResult::Handled);
        assert!(view.read(cx).is_find_open());
        assert!(view.read(cx).find.input.read(cx).focus_handle(cx).is_focused(window));
        assert_eq!(item.dispatch_command(DocumentCommand::ShowDocumentOutline, window, cx), CommandDispatchResult::Handled);
        assert!(matches!(item.dispatch_command(DocumentCommand::ShowDocumentInfo, window, cx), CommandDispatchResult::Unsupported(_)));
    });
}

/// During loading or failure the search box is not mounted; neither the menu nor direct calls may hand focus to the hidden input.
#[gpui::test]
fn find_is_disabled_until_a_nonempty_document_is_ready(cx: &mut TestAppContext) {
    let (_, visual) = cx.add_window_view(|_, _| Empty);
    visual.update(|window, cx| {
        let view = cx.new(|cx| PdfViewerView::new(PathBuf::from("unavailable.pdf"), None, cx));
        let item = PdfPaneItemHandle::new(PaneItemId::new(), view.clone());
        for failed in [false, true] {
            if failed {
                view.update(cx, |v, cx| {
                    v.apply_engine_events(vec![PdfEvent::OpenFailed {
                        doc: v.doc_id,
                        path: v.path.clone(),
                        error: PdfLoadError::InvalidOrCorrupted { detail: "test".into() },
                    }], cx);
                });
            }
            let menu = item.document_menu_contribution(cx).expect("PDF 菜单");
            assert!(!item.capabilities(cx).searchable);
            assert!(menu.items.iter().any(|entry| matches!(entry, DocumentMenuEntry::Action { id, disabled: true, .. } if id.as_ref() == "menu.format.pdf_find")));
            let original_focus = view.read(cx).focus_handle(cx);
            window.focus(&original_focus, cx);
            assert_eq!(item.dispatch_command(DocumentCommand::Find, window, cx), CommandDispatchResult::Ignored);
            assert!(original_focus.is_focused(window));
            assert!(!view.read(cx).is_find_open());
            for name in ["pdf.zoom_in", "pdf.zoom_out", "pdf.zoom_reset", "pdf.fit_width", "pdf.fit_page", "pdf.prev_page", "pdf.next_page"] {
                assert_eq!(item.dispatch_command(DocumentCommand::Custom(name.into()), window, cx), CommandDispatchResult::Handled);
            }
            assert_eq!(item.dispatch_command(DocumentCommand::ShowDocumentOutline, window, cx), CommandDispatchResult::Handled);
            assert!(matches!(item.dispatch_command(DocumentCommand::ShowDocumentInfo, window, cx), CommandDispatchResult::Unsupported(_)));
        }
    });
}

/// Use controlled engine events to verify the mounted real menu refreshes with document state changes, rather than only recomputing contribution data.
#[gpui::test]
fn mounted_find_menu_refreshes_when_pdf_becomes_ready(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
    let mut menu_out = None;
    let (workbench, visual) = cx.add_window_view(|_, cx| {
        let mut wb = Workbench::new(cx);
        let weak = cx.entity().downgrade();
        let menu = cx.new(|cx| MenuBarView::new(weak.clone(), cx));
        wb.set_chrome_slot(
            Box::new(StandardChromeSlot::for_workbench(weak).with_menu_bar(menu.clone())),
            cx,
        );
        menu_out = Some(menu);
        wb
    });
    let menu = menu_out.expect("菜单栏");
    visual.simulate_resize(size(px(1200.), px(720.)));
    let view = visual.update(|window, cx| {
        let weak = workbench.downgrade();
        let id = PaneItemId::new();
        let hooks = PdfHostHooks {
            event_sink: Some(Arc::new(move |event, window, cx| {
                Workbench::enqueue_item_event(weak.clone(), event, window, cx);
            })),
            ..PdfHostHooks::default()
        };
        let view = cx.new(|cx| {
            PdfViewerView::with_hooks(id, PathBuf::from("controlled.pdf"), None, hooks, cx)
        });
        view.update(cx, |v, cx| {
            // The test scheduler forbids external threads from waking its local tasks; controlled events replace the receiving task.
            v._event_task = cx.spawn(async move |_, _| {});
        });
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(
                PdfPaneItemHandle::new(id, view.clone()).into_any_item(),
                cx,
            )
            .expect("打开 PDF 项");
        });
        window.draw(cx).clear(cx);
        assert_eq!(
            menu.read(cx).is_item_enabled(3, "menu.format.pdf_find", cx),
            Some(false)
        );
        view
    });
    visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.apply_engine_events(
                vec![PdfEvent::Opened(PdfDocInfo {
                    id: v.doc_id,
                    path: v.path.clone(),
                    title: None,
                    pages: vec![PageSize::new(612., 792.); 3],
                    outline: vec![
                        PdfOutlineItem {
                            title: "Section".into(),
                            depth: 0,
                            page: None,
                        },
                        PdfOutlineItem {
                            title: "Chapter".into(),
                            depth: 1,
                            page: Some(2),
                        },
                    ],
                    file_size: 0,
                })],
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            menu.read(cx).is_item_enabled(3, "menu.format.pdf_find", cx),
            Some(true)
        );
        assert!(
            workbench
                .read(cx)
                .focused_item()
                .expect("PDF 项")
                .capabilities(cx)
                .searchable
        );
        view.update(cx, |v, cx| v.go_to_page(1, cx));
        let entries = PdfPaneItemHandle::new(PaneItemId::new(), view.clone())
            .outline_contribution(cx)
            .entries;
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                gmark_workbench::workspace::dispatch_outline_jump(wb, &entries[0], window, cx),
                CommandDispatchResult::Handled
            );
        });
        assert_eq!(view.read(cx).layout().current_page(), 1);
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                gmark_workbench::workspace::dispatch_outline_jump(wb, &entries[1], window, cx),
                CommandDispatchResult::Handled
            );
        });
        assert_eq!(view.read(cx).layout().current_page(), 2);
    });
    visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.apply_engine_events(
                vec![PdfEvent::OpenFailed {
                    doc: v.doc_id,
                    path: v.path.clone(),
                    error: PdfLoadError::InvalidOrCorrupted {
                        detail: "test".into(),
                    },
                }],
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            menu.read(cx).is_item_enabled(3, "menu.format.pdf_find", cx),
            Some(false)
        );
        assert!(
            !workbench
                .read(cx)
                .focused_item()
                .expect("PDF 项")
                .capabilities(cx)
                .searchable
        );
    });
}

/// Verify both touchpad two-finger pinch gestures and `Ctrl`+pixel scrolling can smoothly zoom the PDF viewport.
#[gpui::test]
fn pinch_and_pixel_wheel_zoom_scale_pdf_viewport(cx: &mut TestAppContext) {
    let (_, visual) = cx.add_window_view(|_, _| Empty);
    visual.update(|window, cx| {
        let view = cx.new(|cx| PdfViewerView::new(PathBuf::from("pinch.pdf"), None, cx));
        view.update(cx, |v, cx| {
            v.sync_canvas_bounds(
                Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.))),
                1.0,
            );
            v.apply_engine_events(
                vec![PdfEvent::Opened(PdfDocInfo {
                    id: v.doc_id,
                    path: v.path.clone(),
                    title: None,
                    pages: vec![PageSize::new(612., 792.); 2],
                    outline: vec![],
                    file_size: 128,
                })],
                cx,
            );
            let before = v.layout().zoom();
            v.on_pinch(
                &PinchEvent {
                    position: point(px(400.), px(300.)),
                    delta: 0.0,
                    modifiers: Modifiers::default(),
                    phase: TouchPhase::Started,
                },
                window,
                cx,
            );
            assert_eq!(v.layout().zoom(), before);

            v.on_pinch(
                &PinchEvent {
                    position: point(px(400.), px(300.)),
                    delta: 0.25,
                    modifiers: Modifiers::default(),
                    phase: TouchPhase::Moved,
                },
                window,
                cx,
            );
            let after_in = v.layout().zoom();
            assert!((after_in - before * 1.25).abs() < 1e-3);

            v.on_pinch(
                &PinchEvent {
                    position: point(px(400.), px(300.)),
                    delta: -0.2,
                    modifiers: Modifiers::default(),
                    phase: TouchPhase::Moved,
                },
                window,
                cx,
            );
            assert!(v.layout().zoom() < after_in);

            let before_pixel_scroll = v.layout().zoom();
            v.on_scroll(
                &ScrollEvent {
                    position: point(px(400.), px(300.)),
                    delta: ScrollDelta::Pixels(point(px(0.), px(24.))),
                    modifiers: Modifiers {
                        control: true,
                        ..Modifiers::default()
                    },
                    ..ScrollEvent::default()
                },
                window,
                cx,
            );
            assert!(v.layout().zoom() > before_pixel_scroll);
        });
    });
}
