// @author kongweiguang

//! Wave 2A row pruning, reading overlays, sticky scopes, soft wrap, and status regressions.

mod common;

use std::sync::{Arc, Mutex};

use gmark_document_core::{FormatId, LoadingPolicy};
use gmark_plugin_sdk::{
    CommandDispatchResult, DocumentCommand, NoticeLevel, PaneItemEvent, PaneItemEventSink,
};
use gmark_plugin_source::{
    FoldProjectionIndex, SourceSurfaceConfig, SourceSurfaceView, VisualRowProjection,
    compute_sticky_scopes, project_reading_ranges, source_gutter_extra_gap,
    visual_columns_for_width, wrap_logical_line,
};
use gmark_source_tools::ScopeHeader;
use gpui::{CompositionEnd, EntityInputHandler as _, Focusable as _, TestAppContext};
use tempfile::TempDir;

#[test]
fn visual_row_projection_identity_wrap_mapping_and_gutter_rules() {
    let identity = VisualRowProjection::identity();
    assert!(identity.rows().is_empty());
    assert_eq!(identity.len(20), 20);
    assert_eq!(
        identity
            .row(2, 20, |line| line + 10)
            .map(|row| row.byte_range),
        Some(0..12)
    );

    let ascii = wrap_logical_line(4, "hello world", 5);
    let slices = ascii
        .iter()
        .map(|row| &"hello world"[row.byte_range.clone()])
        .collect::<Vec<_>>();
    assert_eq!(slices, ["hello ", "world"]);
    assert_eq!(ascii[0].subrow, 0);
    assert_eq!(ascii[1].subrow, 1);
    assert_eq!(ascii[0].byte_range.end, ascii[1].byte_range.start);

    let cjk_text = "你你你你你";
    let cjk = wrap_logical_line(8, cjk_text, 4);
    let cjk_slices = cjk
        .iter()
        .map(|row| &cjk_text[row.byte_range.clone()])
        .collect::<Vec<_>>();
    assert_eq!(cjk_slices, ["你你", "你你", "你"]);
    for row in &cjk {
        assert!(cjk_text.is_char_boundary(row.byte_range.start));
        assert!(cjk_text.is_char_boundary(row.byte_range.end));
    }

    let projection = VisualRowProjection::for_line(4, "hello world", 5);
    let projected = projection.project_range(4, 1..9, || 11);
    assert_eq!(projected.len(), 2);
    assert_eq!(projected[0].logical_range, 1..6);
    assert_eq!(projected[0].local_range, 1..6);
    assert_eq!(projected[1].logical_range, 6..9);
    assert_eq!(projected[1].local_range, 0..3);
    let caret = projection.project_range(4, 6..6, || 11);
    assert_eq!(caret.len(), 1);
    assert_eq!(caret[0].row.subrow, 1);
    assert_eq!(caret[0].local_range, 0..0);
    assert_eq!(VisualRowProjection::logical_offset(&ascii[1], 2), 8);
    assert_eq!(visual_columns_for_width(80.0, 8.0), 10);
    assert_eq!(visual_columns_for_width(f32::NAN, 8.0), 1);
}

#[test]
fn sticky_scope_chain_enforces_five_row_and_forty_percent_caps_with_push_out() {
    let headers = (0..7)
        .map(|index| ScopeHeader {
            start_line: index * 5,
            end_line: 100,
            level: index,
            text: format!("scope {index}"),
        })
        .collect::<Vec<_>>();
    let pinned = compute_sticky_scopes(&headers, 50, 100, 20.0);
    assert_eq!(pinned.len(), 5);
    assert_eq!(pinned[0].header.start_line, 10);
    assert_eq!(pinned[4].header.start_line, 30);
    assert_eq!(compute_sticky_scopes(&headers, 50, 10, 20.0).len(), 4);
    assert_eq!(compute_sticky_scopes(&headers, 50, 3, 20.0).len(), 1);
    assert!(compute_sticky_scopes(&headers, 50, 2, 20.0).is_empty());

    let nested = vec![
        ScopeHeader {
            start_line: 0,
            end_line: 100,
            level: 0,
            text: "outer".to_owned(),
        },
        ScopeHeader {
            start_line: 10,
            end_line: 50,
            level: 1,
            text: "inner".to_owned(),
        },
    ];
    let scopes = compute_sticky_scopes(&nested, 50, 10, 20.0);
    assert_eq!(scopes.len(), 2);
    assert!(scopes[1].push_out_px < 0.0);
}

#[test]
fn fold_projection_generation_tracks_every_structure_rebuild() {
    let mut projection = FoldProjectionIndex::default();
    let initial = projection.generation();
    projection.set_real_line_count(20);
    assert_ne!(projection.generation(), initial);
    let before_regions = projection.generation();
    projection.set_regions(20, Vec::new());
    assert_ne!(projection.generation(), before_regions);
}

#[test]
fn reading_range_projection_and_gutter_spacing_reject_invalid_offsets() {
    let projected = project_reading_ranges(
        "foo value value",
        100..115,
        &[104..109, 110..115, 99..101, 114..120],
    );
    assert_eq!(projected, [4..9, 10..15]);
    let invalid_utf8_ranges = [1..2, 1..2];
    assert!(project_reading_ranges("你好", 0..6, &invalid_utf8_ranges).is_empty());
    let reversed_row_start = 5;
    let reversed_row_end = 2;
    let invalid_ranges = [0..1, 0..1];
    assert!(
        project_reading_ranges(
            "text",
            reversed_row_start..reversed_row_end,
            &invalid_ranges,
        )
        .is_empty()
    );

    assert_eq!(source_gutter_extra_gap(20.0, 0.0, 0.0), 0.0);
    assert_eq!(source_gutter_extra_gap(4.0, 0.0, 25.0), 0.0);
    assert_eq!(source_gutter_extra_gap(10.0, 0.0, 25.0), 4.0);
    assert_eq!(source_gutter_extra_gap(10.0, 18.0, 25.0), 6.0);
}

#[gpui::test]
fn distant_row_pruning_preserves_active_and_ime_lines(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let text = (0..400)
        .map(|line| format!("line {line}\n"))
        .collect::<String>();
    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            &text,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("create long source view")
    });
    visual.run_until_parked();

    view.update_in(visual, |view, window, cx| {
        window.activate_window();
        for line in 0..400 {
            view.navigate_to_line_and_column(line, 0, cx);
        }
        assert_eq!(view.mounted_row_count(), 400);
        view.navigate_to_line_and_column(50, 0, cx);
        let ime_line = view.mounted_line(50).expect("IME row mounted");
        let focus = ime_line.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        ime_line.update(cx, |line, cx| {
            line.composition_started(window, cx);
            line.replace_and_mark_text_in_range(None, "zhong", None, window, cx);
            assert!(line.has_ime_composition());
        });
        view.navigate_to_line_and_column(0, 0, cx);
        view.prune_distant_row_lines(300..310, cx);

        assert!(view.mounted_line(0).is_some(), "active line must survive");
        assert!(view.mounted_line(50).is_some(), "IME line must survive");
        assert!(view.mounted_line(300).is_some());
        assert!(view.mounted_line(100).is_none());
        assert!(view.mounted_row_count() < 256);

        ime_line.update(cx, |line, cx| {
            line.replace_text_in_range(None, "中", window, cx);
            line.composition_ended(CompositionEnd::Committed, window, cx);
        });
    });
    visual.run_until_parked();
}

#[gpui::test]
fn reading_aids_propagate_to_mounted_lines_without_reshaping(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("main.rs");
    std::fs::write(
        &path,
        "fn main() {\n    let value = call(1);\n    print(value);\n}\n",
    )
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
    });

    view.update_in(visual, |view, _window, cx| {
        view.navigate_to_line_and_column(1, 20, cx);
        view.refresh_reading_aids(cx);
        let line = view.mounted_line(1).expect("bracket row");
        let bracket_row = line.read(cx);
        assert_eq!(bracket_row.bracket_highlights().len(), 2);
        let row_text = bracket_row.text();
        assert_eq!(&row_text[bracket_row.bracket_highlights()[0].clone()], "(");
        assert_eq!(&row_text[bracket_row.bracket_highlights()[1].clone()], ")");

        view.navigate_to_line_and_column(2, 10, cx);
        let before_key = view
            .mounted_line(2)
            .and_then(|line| line.read(cx).layout_cache_key().cloned());
        view.refresh_reading_aids(cx);
        let first = view.mounted_line(1).expect("first occurrence row");
        let second = view.mounted_line(2).expect("second occurrence row");
        assert!(!first.read(cx).occurrence_highlights().is_empty());
        assert!(!second.read(cx).occurrence_highlights().is_empty());
        assert_eq!(first.read(cx).indent_guide_columns(), &[0]);
        assert_eq!(second.read(cx).indent_guide_columns(), &[0]);
        let after_key = second.read(cx).layout_cache_key().cloned();
        let shaping_inputs_unchanged = match (&before_key, &after_key) {
            (Some(before), Some(after)) => {
                before.same_style(after)
                    && before.wrap_width_bits == after.wrap_width_bits
                    && before.text == after.text
            }
            (None, None) => true,
            _ => false,
        };
        assert!(
            shaping_inputs_unchanged,
            "paint-only overlays must not change shaping inputs or text"
        );

        view.navigate_to_line_and_column(0, 0, cx);
        view.refresh_reading_aids(cx);
        assert!(first.read(cx).bracket_highlights().is_empty());
        assert!(first.read(cx).occurrence_highlights().is_empty());
        assert!(second.read(cx).occurrence_highlights().is_empty());
        assert_eq!(first.read(cx).indent_guide_columns(), &[0]);
    });
}

#[gpui::test]
fn soft_wrap_toggles_preserve_visible_logical_line_anchor(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let text = (0..180)
        .map(|line| format!("line {line} with wrapped content that keeps a readable anchor\n"))
        .collect::<String>();
    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            &text,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("create long source view")
    });
    visual.run_until_parked();
    view.update_in(visual, |view, _window, cx| {
        view.navigate_to_line_and_column(90, 0, cx);
    });
    visual.update(|window, cx| {
        let _ = window.draw(cx);
        let _ = window.draw(cx);
    });
    visual.run_until_parked();

    let unwrapped_anchor = view.read_with(visual, |view, _cx| view.visible_top_line());
    assert!(unwrapped_anchor > 0, "test must start away from line zero");
    view.update_in(visual, |view, window, cx| {
        assert_eq!(
            view.dispatch_document_command(DocumentCommand::ToggleSoftWrap, window, cx),
            CommandDispatchResult::Handled
        );
    });
    visual.update(|window, cx| {
        let _ = window.draw(cx);
        let _ = window.draw(cx);
        let _ = window.draw(cx);
    });
    visual.run_until_parked();

    let wrapped_anchor = view.read_with(visual, |view, _cx| {
        assert!(view.soft_wrap_enabled());
        view.visible_top_line()
    });
    assert_eq!(wrapped_anchor, unwrapped_anchor);

    view.update_in(visual, |view, _window, cx| {
        view.navigate_to_line_and_column(140, 0, cx);
    });
    visual.update(|window, cx| {
        let _ = window.draw(cx);
        let _ = window.draw(cx);
    });
    visual.run_until_parked();
    let wrapped_before_off = view.read_with(visual, |view, _cx| view.visible_top_line());
    assert!(wrapped_before_off > wrapped_anchor);

    view.update_in(visual, |view, window, cx| {
        assert_eq!(
            view.dispatch_document_command(DocumentCommand::ToggleSoftWrap, window, cx),
            CommandDispatchResult::Handled
        );
    });
    visual.update(|window, cx| {
        let _ = window.draw(cx);
        let _ = window.draw(cx);
        let _ = window.draw(cx);
    });
    visual.run_until_parked();
    let unwrapped_after_off = view.read_with(visual, |view, _cx| {
        assert!(!view.soft_wrap_enabled());
        view.visible_top_line()
    });
    assert_eq!(unwrapped_after_off, wrapped_before_off);
}

#[gpui::test]
fn read_only_soft_wrap_status_and_paged_fallback_are_honest(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let text = "hello world 你你你\n".repeat(20);
    let (view, visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            &text,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("create resident view")
    });
    visual.run_until_parked();
    view.update_in(visual, |view, window, cx| {
        let initial = view.status_bar_contribution();
        assert_eq!(initial.soft_wrap, Some(false));
        assert!(initial.can_toggle_read_only);
        assert!(initial.can_pick_language);
        assert!(initial.can_toggle_soft_wrap);

        assert_eq!(
            view.dispatch_document_command(DocumentCommand::ToggleReadOnly, window, cx),
            CommandDispatchResult::Handled
        );
        assert!(view.is_read_only());
        assert_eq!(
            view.dispatch_document_command(DocumentCommand::ToggleReadOnly, window, cx),
            CommandDispatchResult::Handled
        );
        assert!(!view.is_read_only());

        assert_eq!(
            view.dispatch_document_command(DocumentCommand::ToggleSoftWrap, window, cx),
            CommandDispatchResult::Handled
        );
        assert!(view.soft_wrap_enabled());
        assert_eq!(view.status_bar_contribution().soft_wrap, Some(true));
    });
    visual.update(|window, cx| {
        let _ = window.draw(cx);
        let _ = window.draw(cx);
    });
    visual.run_until_parked();

    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("paged.txt");
    std::fs::write(&path, "paged\n").expect("write paged file");
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&events);
    let sink: PaneItemEventSink = Arc::new(move |event, _window, _cx| {
        if let Ok(mut guard) = sink_events.lock() {
            guard.push(event);
        }
    });
    let config = SourceSurfaceConfig {
        soft_wrap: true,
        event_sink: Some(sink),
        ..SourceSurfaceConfig::default()
    };
    let policy = LoadingPolicy {
        force_safe_source: true,
        ..LoadingPolicy::default()
    };
    let (paged, paged_visual) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::open_file(path, FormatId::PLAIN_TEXT, policy, None, config, cx)
            .expect("open forced paged view")
    });
    paged_visual.run_until_parked();
    paged.update_in(paged_visual, |view, window, cx| {
        assert!(view.is_paged());
        assert!(!view.soft_wrap_enabled());
        let status = view.status_bar_contribution();
        assert_eq!(status.soft_wrap, Some(false));
        assert!(!status.can_toggle_soft_wrap);
        assert_eq!(
            view.dispatch_document_command(DocumentCommand::ToggleSoftWrap, window, cx),
            CommandDispatchResult::Handled
        );
        assert!(!view.soft_wrap_enabled());
        view.flush_pending_pane_events(window, cx);
    });
    paged_visual.run_until_parked();
    assert!(events.lock().expect("events").iter().any(|event| {
        matches!(
            event,
            PaneItemEvent::Notice { level: NoticeLevel::Info, message, .. }
                if message.as_ref() == "Soft wrap is unavailable in paged large-file mode"
        )
    }));
}
