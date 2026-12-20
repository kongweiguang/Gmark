// @author kongweiguang

//! Wave 2A zero-LSP navigation, cursor history events, context menus, and icon categories.

mod common;

use std::sync::{Arc, Mutex};

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_sdk::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, PaneItemEvent, PaneItemEventSink,
    PaneItemHandle as _, SymbolNavigationRequest,
};
use gmark_plugin_source::{
    SourceOpenOptions, SourcePluginFactory, SourceSurfaceConfig, SourceSurfaceView,
};
use gpui::{TestAppContext, point, px};
use tempfile::TempDir;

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
