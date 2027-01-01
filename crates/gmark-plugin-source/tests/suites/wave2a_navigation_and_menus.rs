// @author kongweiguang

//! Wave 2A zero-LSP navigation, cursor history events, context menus, and icon categories.

use crate::common;

use std::sync::{Arc, Mutex};

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_sdk::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, PaneItemEvent, PaneItemEventSink,
    PaneItemHandle as _, PaneItemId, SymbolNavigationRequest,
};
use gmark_plugin_source::{
    SourceOpenOptions, SourcePaneItemHandle, SourcePluginFactory, SourceSurfaceConfig,
    SourceSurfaceView,
};
use gmark_workbench::Workbench;
use gpui::{
    AppContext as _, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    NavigationDirection, Pixels, Point, TestAppContext, VisualTestContext, point, px,
};
use tempfile::TempDir;

/// Sends a complete mouse click, then paints and drains deferred source/workbench events.
fn send_click(
    visual: &mut VisualTestContext,
    position: Point<Pixels>,
    button: MouseButton,
    click_count: usize,
    modifiers: Modifiers,
) {
    visual.simulate_event(MouseDownEvent {
        button,
        position,
        modifiers,
        click_count,
        first_mouse: false,
    });
    visual.simulate_event(MouseUpEvent {
        button,
        position,
        modifiers,
        click_count,
    });
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();
}

/// Returns the painted bounds of a mounted logical source line.
fn line_bounds(
    view: &gpui::Entity<SourceSurfaceView>,
    visual: &mut VisualTestContext,
    line: usize,
) -> gpui::Bounds<Pixels> {
    view.read_with(visual, |view, cx| {
        view.mounted_line(line)
            .expect("line mounted")
            .read(cx)
            .last_bounds()
            .expect("line painted")
    })
}

#[gpui::test]
fn local_definition_jump_and_symbol_navigation_fallback_emit_correct_events(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("main.rs");
    std::fs::write(
        &path,
        "fn target() {}\nfn caller() {\n    target();\n    missing();\n}\n",
    )
    .expect("write source");
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&events);
    let sink: PaneItemEventSink = Arc::new(move |event, _window, _cx| {
        if let Ok(mut guard) = sink_events.lock() {
            guard.push(event);
        }
    });
    let config = SourceSurfaceConfig {
        event_sink: Some(sink),
        ..SourceSurfaceConfig::default()
    };
    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::open_file(
            path,
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            config,
            cx,
        )
        .expect("open source")
    });
    visual.run_until_parked();

    view.update_in(visual, |view, window, cx| {
        view.navigate_to_line_and_column(2, 4, cx);
        events.lock().expect("events").clear();
        assert_eq!(
            view.dispatch_document_command(DocumentCommand::GoToDefinition, window, cx),
            CommandDispatchResult::Handled
        );
        assert_eq!(view.cursor_line_and_column(), (1, 4));
        view.flush_pending_pane_events(window, cx);
    });
    visual.run_until_parked();
    {
        let recorded = events.lock().expect("events");
        assert!(recorded.iter().any(|event| {
            matches!(
                event,
                PaneItemEvent::CursorJumped {
                    line: 0,
                    column: 3,
                    forced: true,
                    ..
                }
            )
        }));
        assert!(
            !recorded
                .iter()
                .any(|event| { matches!(event, PaneItemEvent::RequestSymbolNavigation { .. }) })
        );
    }

    view.update_in(visual, |view, window, cx| {
        events.lock().expect("events").clear();
        assert_eq!(
            view.dispatch_document_command(DocumentCommand::GoToDefinition, window, cx),
            CommandDispatchResult::Handled
        );
        view.flush_pending_pane_events(window, cx);
    });
    visual.run_until_parked();
    assert!(events.lock().expect("events").iter().any(|event| {
        matches!(
            event,
            PaneItemEvent::RequestSymbolNavigation {
                request: SymbolNavigationRequest::GoToDefinition {
                    symbol,
                    language,
                    origin_line: 0,
                    origin_col: 3,
                    ..
                },
                ..
            } if symbol == "target" && language == "rust"
        )
    }));

    view.update_in(visual, |view, window, cx| {
        view.navigate_to_line_and_column(2, 4, cx);
        events.lock().expect("events").clear();
        assert_eq!(
            view.dispatch_document_command(DocumentCommand::FindUsages, window, cx),
            CommandDispatchResult::Handled
        );
        view.flush_pending_pane_events(window, cx);
    });
    visual.run_until_parked();
    assert!(events.lock().expect("events").iter().any(|event| {
        matches!(
            event,
            PaneItemEvent::RequestSymbolNavigation {
                request: SymbolNavigationRequest::FindUsages {
                    symbol,
                    origin_line: 2,
                    origin_col: 4,
                    ..
                },
                ..
            } if symbol == "target"
        )
    }));

    view.update_in(visual, |view, window, cx| {
        view.navigate_to_line_and_column(3, 4, cx);
        events.lock().expect("events").clear();
        assert_eq!(
            view.dispatch_document_command(DocumentCommand::GoToDefinition, window, cx),
            CommandDispatchResult::Handled
        );
        view.flush_pending_pane_events(window, cx);
    });
    visual.run_until_parked();
    assert!(events.lock().expect("events").iter().any(|event| {
        matches!(
            event,
            PaneItemEvent::RequestSymbolNavigation {
                request: SymbolNavigationRequest::GoToDefinition { symbol, .. },
                ..
            } if symbol == "missing"
        )
    }));
}

/// R1 regression: a single unambiguous local definition jump (F12 / Ctrl+Click) must
/// record BOTH the origin spot and the target spot as forced `CursorJumped` events,
/// in that order, so Mouse Back returns to the clicked symbol and Mouse Forward
/// returns to the definition — instead of skipping back to an older unrelated spot.
#[gpui::test]
fn local_definition_jump_records_origin_then_target_cursor_jumps(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("main.rs");
    std::fs::write(
        &path,
        "fn target() {}\nfn caller() {\n    target();\n    missing();\n}\n",
    )
    .expect("write source");
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&events);
    let sink: PaneItemEventSink = Arc::new(move |event, _window, _cx| {
        if let Ok(mut guard) = sink_events.lock() {
            guard.push(event);
        }
    });
    let config = SourceSurfaceConfig {
        event_sink: Some(sink),
        ..SourceSurfaceConfig::default()
    };
    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::open_file(
            path,
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            config,
            cx,
        )
        .expect("open source")
    });
    visual.run_until_parked();

    // Place the caret on the `target()` call at line 2, byte column 4, then F12.
    view.update_in(visual, |view, window, cx| {
        view.navigate_to_line_and_column(2, 4, cx);
        events.lock().expect("events").clear();
        assert_eq!(
            view.dispatch_document_command(DocumentCommand::GoToDefinition, window, cx),
            CommandDispatchResult::Handled
        );
        view.flush_pending_pane_events(window, cx);
    });
    visual.run_until_parked();

    let recorded = events.lock().expect("events");
    let cursor_jumps: Vec<(usize, usize)> = recorded
        .iter()
        .filter_map(|event| match event {
            PaneItemEvent::CursorJumped {
                line,
                column,
                forced: true,
                ..
            } => Some((*line, *column)),
            _ => None,
        })
        .collect();

    // Both origin (2, 4) and target (0, 3) must be present, origin BEFORE target.
    assert!(
        cursor_jumps.len() >= 2,
        "expected at least origin+target cursor jumps, got {cursor_jumps:?}"
    );
    let origin_pos = cursor_jumps
        .iter()
        .position(|&spot| spot == (2, 4))
        .expect("origin (2, 4) must be recorded");
    let target_pos = cursor_jumps
        .iter()
        .position(|&spot| spot == (0, 3))
        .expect("target (0, 3) must be recorded");
    assert!(
        origin_pos < target_pos,
        "origin must be recorded BEFORE target so Back returns to origin; got {cursor_jumps:?}"
    );

    // No cross-file fallback should fire for an unambiguous local definition.
    assert!(
        !recorded
            .iter()
            .any(|event| matches!(event, PaneItemEvent::RequestSymbolNavigation { .. })),
        "local jump must not delegate to cross-file symbol navigation"
    );
}

#[gpui::test]
fn go_to_input_and_search_selection_emit_forced_cursor_jumps(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&events);
    let sink: PaneItemEventSink = Arc::new(move |event, _window, _cx| {
        if let Ok(mut guard) = sink_events.lock() {
            guard.push(event);
        }
    });
    let config = SourceSurfaceConfig {
        event_sink: Some(sink),
        ..SourceSurfaceConfig::default()
    };
    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            "fn target() {}\nfn caller() {\n    target();\n}\n",
            config,
            cx,
        )
        .expect("create source")
    });
    visual.run_until_parked();

    view.update_in(visual, |view, window, cx| {
        assert!(view.apply_go_to_input("3:2", cx));
        view.flush_pending_pane_events(window, cx);
    });
    visual.run_until_parked();
    assert!(events.lock().expect("events").iter().any(|event| {
        matches!(
            event,
            PaneItemEvent::CursorJumped {
                line: 2,
                column: 1,
                forced: true,
                ..
            }
        )
    }));

    view.update_in(visual, |view, _window, cx| {
        events.lock().expect("events").clear();
        view.set_search_query("target", cx);
    });
    visual.run_until_parked();
    view.update_in(visual, |view, window, cx| {
        view.flush_pending_pane_events(window, cx);
    });
    visual.run_until_parked();
    assert!(events.lock().expect("events").iter().any(|event| {
        matches!(
            event,
            PaneItemEvent::CursorJumped {
                line: 2,
                column: 4,
                forced: true,
                ..
            }
        )
    }));
}

#[gpui::test]
fn context_menu_and_icons_cover_code_reading_and_wave1d_categories(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let cases = [
        ("main.rs", "icon/ui/code.svg"),
        ("run.sh", "icon/ui/source.svg"),
        ("Cargo.lock", "icon/ui/settings.svg"),
        ("data.jsonl", "icon/ui/table.svg"),
        ("README.md", "icon/workspace/markdown.svg"),
        ("paper.typ", "icon/ui/type.svg"),
        ("diagram.svg", "icon/ui/image.svg"),
        ("unknown.wave", "icon/ui/file.svg"),
    ];
    let (_, visual) = cx.add_window_view(|_, _| gpui::EmptyView);
    let factory = SourcePluginFactory::new(SourceOpenOptions::default());
    visual.update(|_window, cx| {
        for (name, expected) in cases {
            let path = dir.path().join(name);
            std::fs::write(&path, "sample\n").expect("write icon fixture");
            let handle = factory
                .create_source_handle(
                    DocumentOpenRequest::for_path(
                        FormatId::PLAIN_TEXT,
                        path,
                        OpenEntryPoint::WorkspaceTree,
                    ),
                    cx,
                )
                .expect("open icon fixture");
            assert_eq!(handle.icon_path(cx).as_deref(), Some(expected), "{name}");
            if name == "main.rs" {
                let entries = handle.surface().read(cx).build_context_menu_entries(cx);
                for (id, command) in [
                    (
                        "source-ctx-go-to-definition",
                        DocumentCommand::GoToDefinition,
                    ),
                    ("source-ctx-find-usages", DocumentCommand::FindUsages),
                    (
                        "source-ctx-toggle-read-only",
                        DocumentCommand::ToggleReadOnly,
                    ),
                    (
                        "source-ctx-toggle-soft-wrap",
                        DocumentCommand::ToggleSoftWrap,
                    ),
                ] {
                    let entry = entries
                        .iter()
                        .find(|entry| entry.id.as_ref() == id)
                        .expect("code-reading context entry");
                    assert_eq!(entry.command, Some(command), "{id}");
                    assert!(!entry.disabled, "{id}");
                }
            }
        }
    });
    visual.run_until_parked();
}

#[gpui::test]
fn context_menu_moves_authoritative_caret_to_the_clicked_row(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("main.rs");
    std::fs::write(&path, "fn target() {}\nfn caller() {\n    target();\n}\n")
        .expect("write source");
    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::open_file(
            path,
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open source")
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
        let _ = window.draw(cx);
    });

    visual.update(|window, cx| {
        let line = view.read(cx).mounted_line(1).expect("clicked row mounted");
        let bounds = line.read(cx).last_bounds().expect("clicked row bounds");
        let position = point(bounds.left() + px(20.0), bounds.center().y);
        view.update(cx, |view, cx| {
            view.open_context_menu_at(Some(1), position, window, cx);
        });
        assert_eq!(view.read(cx).active_line(), 1);
        assert_eq!(view.read(cx).cursor_line_and_column().0, 2);
    });
}

/// Real gutter clicks form forced checkpoints even only two lines apart; native side buttons
/// restore those exact spots while repeated multi-clicks and replay events add no history noise.
#[gpui::test]
fn pointer_clicks_drive_root_mouse_back_forward_with_exact_spots(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("pointer_history.rs");
    std::fs::write(&path, "zero\none\ntwo\nthree\nfour\n").expect("write source");
    let (wb, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let surface = visual.update(|_window, cx| {
        let item_id = PaneItemId::new();
        let weak_wb = wb.downgrade();
        let sink: PaneItemEventSink = Arc::new(move |event, window, cx| {
            Workbench::enqueue_item_event(weak_wb.clone(), event, window, cx);
        });
        let options = SourceOpenOptions {
            event_sink: Some(sink.clone()),
            ..SourceOpenOptions::default()
        };
        let config = SourceSurfaceConfig {
            item_id,
            event_sink: Some(sink),
            ..SourceSurfaceConfig::default()
        };
        let surface = cx.new(|cx| {
            SourceSurfaceView::open_file(
                path.clone(),
                FormatId::PLAIN_TEXT,
                Default::default(),
                None,
                config,
                cx,
            )
            .expect("open pointer history source")
        });
        let item =
            SourcePaneItemHandle::new(item_id, FormatId::PLAIN_TEXT, surface.clone(), options);
        wb.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, item.into_any(), true, cx)
                .expect("open source in workbench");
        });
        surface
    });
    visual.update(|window, cx| {
        let _ = window.draw(cx);
        let _ = window.draw(cx);
    });
    visual.run_until_parked();

    let bounds_a = line_bounds(&surface, visual, 1);
    send_click(
        visual,
        point(px(10.0), bounds_a.center().y),
        MouseButton::Left,
        1,
        Modifiers::none(),
    );
    let (len_after_a, current_after_a) = wb.read_with(visual, |wb, _| {
        (
            wb.navigation_history().len(),
            wb.navigation_history()
                .current()
                .map(|spot| (spot.line, spot.column)),
        )
    });
    assert_eq!(current_after_a, Some((1, 0)));

    let bounds_b = line_bounds(&surface, visual, 3);
    let point_b = point(px(10.0), bounds_b.center().y);
    send_click(visual, point_b, MouseButton::Left, 1, Modifiers::none());
    let len_after_b = wb.read_with(visual, |wb, _| {
        assert_eq!(
            wb.navigation_history()
                .current()
                .map(|spot| (spot.line, spot.column)),
            Some((3, 0)),
            "the second click is only two lines away but must be forced"
        );
        wb.navigation_history().len()
    });
    assert_eq!(len_after_b, len_after_a + 1);

    for click_count in [2, 3] {
        send_click(
            visual,
            point_b,
            MouseButton::Left,
            click_count,
            Modifiers::none(),
        );
        assert_eq!(
            wb.read_with(visual, |wb, _| wb.navigation_history().len()),
            len_after_b,
            "multi-click at one target must not add history entries"
        );
    }

    let root = visual
        .debug_bounds("gmark-workbench-root")
        .expect("workbench root bounds");
    send_click(
        visual,
        root.center(),
        MouseButton::Navigate(NavigationDirection::Back),
        1,
        Modifiers::none(),
    );
    assert_eq!(
        surface.read_with(visual, |view, _| view.cursor_line_and_column()),
        (2, 1),
        "Mouse Back restores click A exactly"
    );
    assert_eq!(
        wb.read_with(visual, |wb, _| wb
            .navigation_history()
            .current()
            .map(|spot| (spot.line, spot.column))),
        Some((1, 0))
    );
    assert_eq!(
        wb.read_with(visual, |wb, _| wb.navigation_history().len()),
        len_after_b,
        "back replay must not duplicate history"
    );
    assert!(wb.read_with(visual, |wb, _| wb.navigation_history().can_go_forward()));

    send_click(
        visual,
        root.center(),
        MouseButton::Navigate(NavigationDirection::Forward),
        1,
        Modifiers::none(),
    );
    assert_eq!(
        surface.read_with(visual, |view, _| view.cursor_line_and_column()),
        (4, 1),
        "Mouse Forward restores click B exactly"
    );
    assert_eq!(
        wb.read_with(visual, |wb, _| wb
            .navigation_history()
            .current()
            .map(|spot| (spot.line, spot.column))),
        Some((3, 0))
    );
    assert_eq!(
        wb.read_with(visual, |wb, _| wb.navigation_history().len()),
        len_after_b,
        "forward replay must not duplicate history"
    );
    assert!(!wb.read_with(visual, |wb, _| wb.navigation_history().can_go_forward()));
}

/// A selection drag emits only its initial mouse-down checkpoint, never one per mouse move.
#[gpui::test]
fn pointer_drag_records_only_the_initial_mouse_down_anchor(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&events);
    let sink: PaneItemEventSink = Arc::new(move |event, _window, _cx| {
        if let Ok(mut guard) = sink_events.lock() {
            guard.push(event);
        }
    });
    let config = SourceSurfaceConfig {
        event_sink: Some(sink),
        ..SourceSurfaceConfig::default()
    };
    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            "alpha beta\ngamma delta\nepsilon zeta\nomega final",
            config,
            cx,
        )
        .expect("create drag source")
    });
    visual.update(|window, cx| {
        let _ = window.draw(cx);
        let _ = window.draw(cx);
    });
    visual.run_until_parked();
    events.lock().expect("events").clear();

    let bounds_a = line_bounds(&view, visual, 0);
    let bounds_b = line_bounds(&view, visual, 2);
    let start = point(bounds_a.left() + px(35.0), bounds_a.center().y);
    let end = point(bounds_b.left() + px(45.0), bounds_b.center().y);
    visual.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: start,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    visual.run_until_parked();
    let initial = view.read_with(visual, |view, _| view.cursor_line_and_column());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    for position in [point(start.x, end.y), end] {
        visual.simulate_event(MouseMoveEvent {
            position,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::none(),
        });
    }
    visual.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position: end,
        modifiers: Modifiers::none(),
        click_count: 1,
    });
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    let recorded = events.lock().expect("events");
    let jumps = recorded
        .iter()
        .filter(|event| matches!(event, PaneItemEvent::CursorJumped { .. }))
        .collect::<Vec<_>>();
    assert_eq!(jumps.len(), 1, "drag moves must not emit cursor jumps");
    match jumps[0] {
        PaneItemEvent::CursorJumped {
            line,
            column,
            forced,
            ..
        } => {
            assert_eq!(*line, initial.0.saturating_sub(1));
            assert_eq!(*column, initial.1.saturating_sub(1));
            assert!(*forced, "pointer anchors are explicit checkpoints");
        }
        other => panic!("expected cursor jump, got {other:?}"),
    }
}
