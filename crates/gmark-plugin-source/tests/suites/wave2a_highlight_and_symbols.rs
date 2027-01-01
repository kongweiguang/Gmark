// @author kongweiguang

//! Wave 2A stateful highlighting, language switching, symbol outline, and jump regressions.

use crate::common;

use std::ops::Range;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gmark_document_core::FormatId;
use gmark_plugin_sdk::{
    CommandDispatchResult, DocumentCommand, OutlineEntryContribution, PaneItemEvent,
    PaneItemEventSink, PaneItemHandle as _, PaneItemId, SymbolNavigationAnchor,
    SymbolNavigationRequest, build_jump_line_col_command, build_outline_jump_command,
};
use gmark_plugin_source::highlight::{
    HighlightPrefixContext, compute_highlight_batch_with_cache, compute_highlight_batch_with_state,
    highlight_language_key,
};
use gmark_plugin_source::{
    SourceOpenOptions, SourcePaneItemHandle, SourceSurfaceConfig, SourceSurfaceView,
};
use gmark_source_tools::{ALL_SOURCE_LANGUAGES, SourceLanguage, SyntaxCheckpointCache, TokenClass};
use gmark_ui::text::utf8_range_to_utf16;
use gpui::{
    AppContext as _, EntityInputHandler as _, Focusable as _, Modifiers, MouseButton, Pixels,
    Point, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px,
};
use tempfile::TempDir;

fn compute_prefix_batch(
    language: SourceLanguage,
    prefix: &[String],
    rows: &[(usize, String)],
) -> gmark_plugin_source::HighlightBatchOutput {
    let visible_start = rows.first().map(|(line, _)| *line).unwrap_or(0);
    compute_highlight_batch_with_cache(
        language,
        7,
        rows,
        visible_start,
        HighlightPrefixContext {
            lines: prefix,
            start: 0,
            checkpoints: SyntaxCheckpointCache::default(),
            rebuild_checkpoints: true,
        },
        &AtomicUsize::new(0),
    )
    .expect("stateful highlight batch")
}

fn assert_has_token(
    batch: &gmark_plugin_source::HighlightBatchOutput,
    line: usize,
    class: TokenClass,
) {
    let spans = batch.spans.get(&line).expect("line highlight spans");
    assert!(
        spans.spans.iter().any(|span| span.class == class),
        "line {line} must contain {class:?}: {:?}",
        spans.spans
    );
}

#[test]
fn multiline_highlight_continuity_covers_checkpointed_comment_and_string_states() {
    let mut prefix = vec!["/* start".to_owned()];
    prefix.extend((1..130).map(|_| "comment".to_owned()));
    let rows = vec![(130, "still inside comment".to_owned())];
    let batch = compute_prefix_batch(SourceLanguage::Rust, &prefix, &rows);
    assert_has_token(&batch, 130, TokenClass::Comment);
    assert!(batch.checkpoint_cache.is_some());

    let cases = [
        (
            SourceLanguage::Rust,
            "let text = r#\"start".to_owned(),
            "raw string middle".to_owned(),
            TokenClass::String,
        ),
        (
            SourceLanguage::Python,
            "\"\"\"start".to_owned(),
            "triple quoted middle".to_owned(),
            TokenClass::String,
        ),
        (
            SourceLanguage::JavaScript,
            "const text = `start".to_owned(),
            "template ${value} middle".to_owned(),
            TokenClass::String,
        ),
    ];
    for (language, first_line, middle, class) in cases {
        let batch = compute_prefix_batch(language, &[first_line], &[(1, middle)]);
        assert_has_token(&batch, 1, class);
    }
}

#[test]
fn explicit_initial_state_and_json_lines_identity_do_not_pass_through_alias_resolution() {
    let cancel = AtomicUsize::new(0);
    let rows = vec![(50, "middle of a block comment".to_owned())];
    let batch = compute_highlight_batch_with_state(
        SourceLanguage::Rust,
        3,
        &rows,
        gmark_source_tools::LexicalLineState::BlockComment,
        &cancel,
    )
    .expect("explicit entering state");
    assert_has_token(&batch, 50, TokenClass::Comment);

    let jsonl = compute_highlight_batch_with_state(
        SourceLanguage::JsonLines,
        4,
        &[(0, "{\"id\":1}".to_owned())],
        gmark_source_tools::LexicalLineState::Normal,
        &cancel,
    )
    .expect("JSON Lines highlight");
    assert_eq!(
        jsonl.spans.get(&0).map(|span| span.language),
        Some(SourceLanguage::JsonLines)
    );
    assert_eq!(
        highlight_language_key(SourceLanguage::JsonLines),
        Some("jsonlines")
    );
    for language in ALL_SOURCE_LANGUAGES {
        if *language != SourceLanguage::PlainText {
            assert!(highlight_language_key(*language).is_some(), "{language:?}");
        }
    }
}

#[gpui::test]
fn shebang_detection_and_manual_language_switch_update_status_and_caches(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("extensionless-script");
    std::fs::write(&path, "#!/usr/bin/env python3\nprint('ok')\n").expect("write script");
    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::open_file(
            path,
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open extensionless script")
    });
    visual.run_until_parked();

    view.update_in(visual, |view, window, cx| {
        assert_eq!(view.source_language(), SourceLanguage::Python);
        assert_eq!(
            view.status_bar_contribution().language_label.as_deref(),
            Some("Python")
        );
        assert_eq!(
            view.dispatch_document_command(
                DocumentCommand::SetSourceLanguage("zig".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(view.source_language(), SourceLanguage::Zig);
        assert!(view.source_language_manually_set());
        assert_eq!(
            view.status_bar_contribution().language_label.as_deref(),
            Some("Zig")
        );

        assert_eq!(
            view.dispatch_document_command(
                DocumentCommand::SetSourceLanguage("jsonlines".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(view.source_language(), SourceLanguage::JsonLines);
        assert_eq!(
            view.status_bar_contribution().language_label.as_deref(),
            Some("JSON Lines")
        );
        assert!(matches!(
            view.dispatch_document_command(
                DocumentCommand::SetSourceLanguage("not-a-language".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Unsupported(_)
        ));
        assert_eq!(view.source_language(), SourceLanguage::JsonLines);
    });
}

#[gpui::test]
fn real_symbol_outline_and_jump_commands_emit_exact_forced_cursor_events(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("main.rs");
    std::fs::write(
        &path,
        "struct Answer { value: u32 }\n\nfn target() -> u32 {\n    42\n}\n\nfn caller() {\n    target();\n}\n",
    )
    .expect("write Rust source");
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&events);
    let sink: PaneItemEventSink = Arc::new(move |event, _window, _cx| {
        if let Ok(mut guard) = sink_events.lock() {
            guard.push(event);
        }
    });
    let item_id = PaneItemId::new();
    let config = SourceSurfaceConfig {
        item_id,
        event_sink: Some(sink),
        ..SourceSurfaceConfig::default()
    };
    let open_path = path.clone();
    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::open_file(
            open_path,
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            config,
            cx,
        )
        .expect("open Rust source")
    });
    visual.run_until_parked();
    let handle = SourcePaneItemHandle::new(
        item_id,
        FormatId::PLAIN_TEXT,
        view.clone(),
        SourceOpenOptions::default(),
    );

    let (symbol, symbol_index, outline) = visual.update(|_window, cx| {
        let (symbol, index) = view
            .read(cx)
            .symbols()
            .iter()
            .enumerate()
            .find(|(_, symbol)| symbol.name == "target")
            .map(|(index, symbol)| (symbol.clone(), index))
            .expect("extracted target symbol");
        let outline = handle.outline_contribution(cx);
        (symbol, index, outline)
    });
    assert!(
        outline
            .entries
            .iter()
            .any(|entry| entry.id.starts_with("sym:") && entry.title.contains("target"))
    );
    let entry = OutlineEntryContribution {
        id: format!("sym:{}:{}:{}", symbol.line, symbol.column, symbol_index).into(),
        title: "fn target".into(),
        level: 1,
        source_line: symbol.line,
    };

    visual.update(|window, cx| {
        assert_eq!(
            view.update(cx, |view, cx| view.dispatch_document_command(
                build_outline_jump_command(&entry),
                window,
                cx,
            )),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            view.read(cx).cursor_line_and_column(),
            (symbol.line + 1, symbol.column + 1)
        );
        view.update(cx, |view, cx| view.flush_pending_pane_events(window, cx));
    });
    visual.run_until_parked();
    assert!(events.lock().expect("events").iter().any(|event| {
        matches!(
            event,
            PaneItemEvent::CursorJumped { line, column, forced: true, .. }
                if *line == symbol.line && *column == symbol.column
        )
    }));

    events.lock().expect("events").clear();
    visual.update(|window, cx| {
        assert_eq!(
            view.update(cx, |view, cx| view.dispatch_document_command(
                build_jump_line_col_command(4, 3),
                window,
                cx,
            )),
            CommandDispatchResult::Handled
        );
        assert_eq!(view.read(cx).cursor_line_and_column(), (4, 3));
        view.update(cx, |view, cx| view.flush_pending_pane_events(window, cx));
    });
    visual.run_until_parked();
    assert!(events.lock().expect("events").iter().any(|event| {
        matches!(
            event,
            PaneItemEvent::CursorJumped {
                line: 3,
                column: 2,
                forced: true,
                ..
            }
        )
    }));

    events.lock().expect("events").clear();
    visual.update(|window, cx| {
        assert_eq!(
            view.update(cx, |view, cx| view.dispatch_document_command(
                build_jump_line_col_command(2, 99),
                window,
                cx,
            )),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            view.read(cx).cursor_line_and_column(),
            (2, 1),
            "an oversized column clamps to the empty line, never the following line"
        );
        view.update(cx, |view, cx| view.flush_pending_pane_events(window, cx));
    });
    visual.run_until_parked();
    assert!(events.lock().expect("events").iter().any(|event| {
        matches!(
            event,
            PaneItemEvent::CursorJumped {
                line: 1,
                column: 0,
                forced: true,
                ..
            }
        )
    }));
}

#[gpui::test]
fn isolated_cr_prefix_keeps_mid_comment_highlight_continuity(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("cr-only.rs");
    let mut source = (0..100)
        .map(|line| format!("// filler {line}\r"))
        .collect::<String>();
    source.push_str("/* start\r");
    for line in 0..40 {
        source.push_str(&format!("middle {line}\r"));
    }
    source.push_str("end */");
    std::fs::write(&path, source).expect("write CR-only source");
    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::open_file(
            path,
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open CR-only source")
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.navigate_to_line_and_column(140, 0, cx);
        });
        let _ = window.draw(cx);
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    visual.run_until_parked();

    view.read_with(visual, |view, cx| {
        let line = view.mounted_line(140).expect("mid-comment row mounted");
        let line = line.read(cx);
        let highlighted = line.syntax_highlight().expect("mid-comment highlight");
        assert!(
            highlighted
                .spans
                .iter()
                .any(|span| span.class == TokenClass::Comment),
            "isolated-CR prefix must preserve the entering block-comment state: {:?}",
            highlighted.spans
        );
    });
}

#[gpui::test]
fn closing_source_view_releases_document_handle_without_draining_symbol_task(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("eager-drop.rs");
    std::fs::write(&path, "fn main() {}\n").expect("write Rust source");
    let (_, visual) = cx.add_window_view(|_, _| gpui::EmptyView);
    let view = visual.update(|_window, cx| {
        cx.new(|cx| {
            SourceSurfaceView::open_file(
                path,
                FormatId::PLAIN_TEXT,
                Default::default(),
                None,
                SourceSurfaceConfig::default(),
                cx,
            )
            .expect("open Rust source")
        })
    });
    let weak_handle = visual.update(|_window, cx| view.read(cx).document().handle().downgrade());
    drop(view);
    visual.update(|_window, _cx| {});
    assert!(
        weak_handle.upgrade().is_none(),
        "closed SourceSurfaceView must not pin DocumentHandle via queued async symbol task"
    );
}

fn draw_source(visual: &mut VisualTestContext) {
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    visual.run_until_parked();
}

fn focus_source_line(
    view: &gpui::Entity<SourceSurfaceView>,
    visual: &mut VisualTestContext,
    line: usize,
) {
    view.update_in(visual, |view, window, cx| {
        window.activate_window();
        let entity = view.mounted_line(line).expect("source row mounted");
        let handle = entity.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    visual.run_until_parked();
}

fn symbol_center(
    view: &gpui::Entity<SourceSurfaceView>,
    visual: &mut VisualTestContext,
    line: usize,
    range: Range<usize>,
) -> Point<Pixels> {
    view.update_in(visual, |view, window, cx| {
        let entity = view.mounted_line(line).expect("source row mounted");
        let (text, bounds) = {
            let source_line = entity.read(cx);
            (
                source_line.text().to_owned(),
                source_line.last_bounds().expect("painted row bounds"),
            )
        };
        let range_utf16 = utf8_range_to_utf16(&text, &range);
        entity
            .update(cx, |source_line, cx| {
                source_line.bounds_for_range(range_utf16, bounds, window, cx)
            })
            .expect("shaped symbol bounds")
            .center()
    })
}

fn assert_symbol_hover(
    view: &gpui::Entity<SourceSurfaceView>,
    visual: &mut VisualTestContext,
    line: usize,
    expected: Option<Range<usize>>,
) {
    view.read_with(visual, |view, cx| {
        let actual = view
            .mounted_line(line)
            .and_then(|entity| entity.read(cx).symbol_hover_range().cloned());
        assert_eq!(actual, expected);
        assert_eq!(view.has_active_symbol_hover(), expected.is_some());
    });
}

fn recorded_navigation_anchor(
    events: &Arc<Mutex<Vec<PaneItemEvent>>>,
    expected_symbol: &str,
) -> Option<SymbolNavigationAnchor> {
    events
        .lock()
        .expect("events")
        .iter()
        .find_map(|event| match event {
            PaneItemEvent::RequestSymbolNavigation {
                request:
                    SymbolNavigationRequest::GoToDefinition { symbol, anchor, .. }
                    | SymbolNavigationRequest::FindUsages { symbol, anchor, .. },
                ..
            } if symbol == expected_symbol => *anchor,
            _ => None,
        })
}

#[gpui::test]
fn modifier_hover_uses_strict_identifier_hit_testing_and_cleans_up(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("main.rs");
    std::fs::write(
        &path,
        "fn caller() {\n    missing();\n    // missing\n    let text = \"missing\";\n}\n/*\n    missing\n*/\n",
    )
    .expect("write Rust source");
    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::open_file(
            path,
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open Rust source")
    });
    visual.run_until_parked();
    draw_source(visual);
    focus_source_line(&view, visual, 1);

    let missing = symbol_center(&view, visual, 1, 4..11);
    visual.simulate_mouse_move(missing, None, Modifiers::none());
    visual.simulate_modifiers_change(Modifiers::control());
    visual.run_until_parked();
    assert_symbol_hover(&view, visual, 1, Some(4..11));
    draw_source(visual);
    view.read_with(visual, |view, cx| {
        assert!(
            view.mounted_line(1)
                .expect("hovered row")
                .read(cx)
                .last_painted_symbol_hover_quads()
                > 0
        );
    });

    visual.simulate_modifiers_change(Modifiers::none());
    assert_symbol_hover(&view, visual, 1, None);
    visual.simulate_modifiers_change(Modifiers::control());
    assert_symbol_hover(&view, visual, 1, Some(4..11));

    let comment = symbol_center(&view, visual, 2, 7..14);
    visual.simulate_mouse_move(comment, None, Modifiers::control());
    assert_symbol_hover(&view, visual, 1, None);
    assert_symbol_hover(&view, visual, 2, None);

    let string = symbol_center(&view, visual, 3, 16..23);
    visual.simulate_mouse_move(string, None, Modifiers::control());
    assert_symbol_hover(&view, visual, 3, None);
    let multiline_comment = symbol_center(&view, visual, 6, 4..11);
    visual.simulate_mouse_move(multiline_comment, None, Modifiers::control());
    assert_symbol_hover(&view, visual, 6, None);

    visual.simulate_mouse_move(missing, None, Modifiers::control());
    assert_symbol_hover(&view, visual, 1, Some(4..11));
    visual.simulate_event(ScrollEvent {
        position: missing,
        delta: ScrollDelta::Pixels(point(px(0.0), px(24.0))),
        modifiers: Modifiers::control(),
        ..ScrollEvent::default()
    });
    assert_symbol_hover(&view, visual, 1, None);

    draw_source(visual);
    let missing = symbol_center(&view, visual, 1, 4..11);
    visual.simulate_mouse_move(missing, None, Modifiers::control());
    assert_symbol_hover(&view, visual, 1, Some(4..11));
    visual.deactivate_window();
    assert_symbol_hover(&view, visual, 1, None);

    focus_source_line(&view, visual, 1);
    visual.simulate_mouse_move(missing, None, Modifiers::control());
    assert_symbol_hover(&view, visual, 1, Some(4..11));
    let other_focus = visual.update(|_window, cx| cx.focus_handle());
    view.update_in(visual, |_view, window, cx| {
        window.focus(&other_focus, cx);
    });
    assert_symbol_hover(&view, visual, 1, None);
}

#[gpui::test]
fn programmatic_edit_clears_symbol_hover_before_the_next_frame(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("main.rs");
    std::fs::write(&path, "fn caller() {\n    missing();\n}\n").expect("write source");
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
    draw_source(visual);
    focus_source_line(&view, visual, 1);
    let missing = symbol_center(&view, visual, 1, 4..11);
    visual.simulate_mouse_move(missing, None, Modifiers::control());
    assert_symbol_hover(&view, visual, 1, Some(4..11));

    view.update_in(visual, |view, _window, cx| {
        let offset = view.document().line_range(1).expect("line range").start;
        assert!(view.replace_document_range(offset..offset, "//", cx));
    });
    assert_symbol_hover(&view, visual, 1, None);
}

#[gpui::test]
fn ctrl_click_and_keyboard_navigation_emit_shaped_anchors_without_drag(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("main.rs");
    std::fs::write(&path, "fn caller() {\n    missing();\n}\n").expect("write source");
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
    draw_source(visual);
    focus_source_line(&view, visual, 1);
    let missing = symbol_center(&view, visual, 1, 4..11);
    visual.simulate_mouse_move(missing, None, Modifiers::control());
    assert_symbol_hover(&view, visual, 1, Some(4..11));

    events.lock().expect("events").clear();
    visual.simulate_mouse_down(missing, MouseButton::Left, Modifiers::control());
    view.update_in(visual, |view, window, cx| {
        view.flush_pending_pane_events(window, cx);
    });
    let anchor = recorded_navigation_anchor(&events, "missing").expect("anchored click request");
    assert_eq!(anchor.x, f32::from(missing.x).round() as i32);
    assert!(anchor.line_height > 0);
    assert_symbol_hover(&view, visual, 1, None);
    view.read_with(visual, |view, _| {
        assert!(view.pointer_drag_session().is_none());
        assert!(view.document().selection().range().is_empty());
    });
    visual.simulate_mouse_up(missing, MouseButton::Left, Modifiers::control());

    view.update_in(visual, |view, _window, cx| {
        view.navigate_to_line_and_column(1, 6, cx);
    });
    draw_source(visual);
    events.lock().expect("events").clear();
    view.update_in(visual, |view, window, cx| {
        assert_eq!(
            view.dispatch_document_command(DocumentCommand::GoToDefinition, window, cx),
            CommandDispatchResult::Handled
        );
        view.flush_pending_pane_events(window, cx);
    });
    assert!(recorded_navigation_anchor(&events, "missing").is_some());

    events.lock().expect("events").clear();
    view.update_in(visual, |view, window, cx| {
        assert_eq!(
            view.dispatch_document_command(DocumentCommand::FindUsages, window, cx),
            CommandDispatchResult::Handled
        );
        view.flush_pending_pane_events(window, cx);
    });
    assert!(recorded_navigation_anchor(&events, "missing").is_some());
}

#[gpui::test]
fn jump_flash_uses_generation_checked_timer(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let (view, visual) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            "zero\none\ntwo\n",
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("create source")
    });
    visual.run_until_parked();
    let initial_generation = view.read_with(visual, |view, _| view.jump_flash_generation());

    view.update_in(visual, |view, _window, cx| {
        view.navigate_to_line_and_column(2, 0, cx);
    });
    view.read_with(visual, |view, _| {
        assert_eq!(view.jump_flash_line(), Some(2));
        assert_eq!(view.jump_flash_generation(), initial_generation + 1);
    });

    visual.executor().advance_clock(Duration::from_millis(400));
    view.update_in(visual, |view, _window, cx| {
        view.navigate_to_line_and_column(1, 0, cx);
    });
    view.read_with(visual, |view, _| {
        assert_eq!(view.jump_flash_line(), Some(1));
        assert_eq!(view.jump_flash_generation(), initial_generation + 2);
    });

    visual.executor().advance_clock(Duration::from_millis(400));
    visual.run_until_parked();
    view.read_with(visual, |view, _| {
        assert_eq!(
            view.jump_flash_line(),
            Some(1),
            "stale timer must not clear"
        );
    });
    visual.executor().advance_clock(Duration::from_millis(350));
    visual.run_until_parked();
    view.read_with(visual, |view, _| {
        assert_eq!(view.jump_flash_line(), None);
    });
}
