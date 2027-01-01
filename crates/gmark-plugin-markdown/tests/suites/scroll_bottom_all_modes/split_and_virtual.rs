// @author kongweiguang

//! Regression tests for Split bidirectional sync, soft-wrap anchors, horizontal scrolling, and long-distance scrollbar-drag materialization.

use gmark_plugin_markdown::MarkdownViewMode;
use gmark_plugin_sdk::DocumentCommand;
use gpui::{TestAppContext, px, size};

use super::{open_markdown, render_frames};

/// In Split mode, after scrolling either the rendered or source column to the bottom, multiple frames stay stable with no bounce ping-pong.
#[gpui::test]
fn split_mode_scrolling_either_side_to_bottom_converges_without_ping_pong(cx: &mut TestAppContext) {
    let source = (0..60)
        .map(|i| format!("Split line {i}: verifying bidirectional bottom sync stability.\n\n"))
        .collect::<String>();
    let (_dir, view, vcx) = open_markdown(&source, MarkdownViewMode::Split, cx);
    render_frames(vcx, &view, 4);

    // 1. Scroll Rendered to the bottom -> after frames stabilize, both sides rest at the bottom
    vcx.update(|_, cx| {
        view.read(cx).rendered_list_state().scroll_to_end();
    });
    render_frames(vcx, &view, 8);
    vcx.read(|cx| {
        let v = view.read(cx);
        let max_r = v.rendered_max_scroll_offset_y();
        let off_r = -v.rendered_scroll_offset_y();
        assert!(
            off_r >= max_r - 2.5,
            "rendered must remain at bottom after Split sync: off={off_r}, max={max_r}"
        );
        assert!(
            v.source_surface().read(cx).is_scrolled_to_end(),
            "source must sync to bottom when rendered reaches bottom"
        );
    });

    // 2. Back at the top, scroll Source to the bottom -> after frames stabilize, Rendered also rests at the bottom
    vcx.update(|_, cx| {
        view.read(cx)
            .rendered_list_state()
            .scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.0),
            });
        let source = view.read(cx).source_surface().clone();
        source.update(cx, |s, cx| {
            s.sync_to_real_line(0, 0.0, None, cx);
        });
    });
    render_frames(vcx, &view, 6);

    vcx.update(|_, cx| {
        let source = view.read(cx).source_surface().clone();
        source.update(cx, |s, cx| {
            s.scroll_to_end(cx);
        });
    });
    render_frames(vcx, &view, 8);
    vcx.read(|cx| {
        let v = view.read(cx);
        let max_r = v.rendered_max_scroll_offset_y();
        let off_r = -v.rendered_scroll_offset_y();
        assert!(
            off_r >= max_r - 2.5,
            "rendered must sync to bottom when source reaches bottom: off={off_r}, max={max_r}"
        );
    });
}

/// In Split mode, when the collapsed rendered column fits in one screen while the source column is still taller than one screen, scrolling the source column to the bottom must not bounce back to the first line.
#[gpui::test]
fn split_mode_short_rendered_pane_keeps_tall_source_at_bottom(cx: &mut TestAppContext) {
    let mut source = String::from("# Folded Section\n\n");
    for i in 0..80 {
        source.push_str(&format!(
            "Paragraph {i} hidden under collapsed heading.\n\n"
        ));
    }
    let (_dir, view, vcx) = open_markdown(&source, MarkdownViewMode::Split, cx);
    render_frames(vcx, &view, 3);

    let heading_key = vcx.read(|cx| {
        view.read(cx)
            .outline_contribution(cx)
            .entries
            .first()
            .expect("heading outline entry")
            .id
            .to_string()
    });
    vcx.update(|_, cx| {
        view.update(cx, |v, cx| {
            assert!(v.toggle_rendered_collapse(&heading_key, true, cx));
        });
    });
    render_frames(vcx, &view, 4);

    vcx.read(|cx| {
        let v = view.read(cx);
        assert!(
            v.rendered_max_scroll_offset_y() <= 0.5,
            "collapsed rendered pane must fit within one viewport: max={}",
            v.rendered_max_scroll_offset_y()
        );
        assert!(
            v.source_surface().read(cx).max_scroll_y() > 500.0,
            "source pane must remain tall after rendered heading collapse"
        );
    });

    vcx.update(|_, cx| {
        let source_entity = view.read(cx).source_surface().clone();
        source_entity.update(cx, |s, cx| {
            s.scroll_to_end(cx);
        });
    });
    render_frames(vcx, &view, 8);

    vcx.read(|cx| {
        let v = view.read(cx);
        assert!(
            v.source_surface().read(cx).is_scrolled_to_end(),
            "source pane must stay at bottom when short rendered pane cannot scroll"
        );
    });
}

/// In Split + typewriter mode, after scrolling either side to the bottom, multiple frames stay stable without bouncing back.
#[gpui::test]
fn split_mode_typewriter_eof_remains_stable(cx: &mut TestAppContext) {
    let source = (0..60)
        .map(|i| format!("Split typewriter line {i}: EOF convergence check.\n\n"))
        .collect::<String>();
    let (_dir, view, vcx) = open_markdown(&source, MarkdownViewMode::Split, cx);
    render_frames(vcx, &view, 3);

    vcx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.dispatch_document_command(
                DocumentCommand::Custom("markdown:toggle_typewriter_mode".to_owned()),
                window,
                cx,
            );
        });
    });
    render_frames(vcx, &view, 3);

    vcx.update(|_, cx| {
        view.read(cx).rendered_list_state().scroll_to_end();
    });
    render_frames(vcx, &view, 8);
    vcx.read(|cx| {
        let v = view.read(cx);
        let max_r = v.rendered_max_scroll_offset_y();
        let off_r = -v.rendered_scroll_offset_y();
        assert!(
            max_r > 0.5 && off_r >= max_r - 2.5,
            "rendered must remain at EOF under Split + Typewriter: off={off_r}, max={max_r}"
        );
        assert!(
            v.source_surface().read(cx).is_scrolled_to_end(),
            "source must sync to EOF under Split + Typewriter"
        );
    });

    vcx.update(|_, cx| {
        view.read(cx)
            .rendered_list_state()
            .scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.0),
            });
        let source_entity = view.read(cx).source_surface().clone();
        source_entity.update(cx, |s, cx| {
            s.sync_to_real_line(0, 0.0, None, cx);
        });
    });
    render_frames(vcx, &view, 5);

    vcx.update(|_, cx| {
        let source_entity = view.read(cx).source_surface().clone();
        source_entity.update(cx, |s, cx| {
            s.scroll_to_end(cx);
        });
    });
    render_frames(vcx, &view, 8);
    vcx.read(|cx| {
        let v = view.read(cx);
        let max_r = v.rendered_max_scroll_offset_y();
        let off_r = -v.rendered_scroll_offset_y();
        assert!(
            max_r > 0.5 && off_r >= max_r - 2.5,
            "rendered must stay at EOF after source scrolls to bottom under Split + Typewriter: off={off_r}, max={max_r}"
        );
        assert!(
            v.source_surface().read(cx).is_scrolled_to_end(),
            "source must stay at EOF under Split + Typewriter"
        );
    });
}

/// In Split mode, when a >50k-line document jumps across sliding-window origins (local `scroll_y` unchanged), the global offset change must still be detected and the rendered column synchronized.
#[gpui::test]
fn split_mode_source_jump_across_50k_origin_syncs_rendered(cx: &mut TestAppContext) {
    let mut source = String::with_capacity(60_000 * 12 + 16);
    source.push_str("```text\n");
    for i in 0..59_998 {
        source.push_str(&format!("L{i:05}\n"));
    }
    source.push_str("```\n");
    let (_dir, view, vcx) = open_markdown(&source, MarkdownViewMode::Split, cx);
    render_frames(vcx, &view, 3);

    // Jumping to line 30_000 vs line 34_000: in a 50k sliding window both correspond to local line 25_000 inside the window,
    // so tracking local `scroll_y` would miss the jump entirely; the global offset must detect the jump and sync the rendered column.
    vcx.update(|_, cx| {
        let source_entity = view.read(cx).source_surface().clone();
        source_entity.update(cx, |s, cx| {
            s.sync_to_real_line(30_000, 0.0, None, cx);
        });
    });
    render_frames(vcx, &view, 6);

    let (origin_a, global_a, rendered_a) = vcx.read(|cx| {
        let v = view.read(cx);
        let s = v.source_surface().read(cx);
        (
            s.source_list_origin(),
            s.global_scroll_offset_y(),
            -v.rendered_scroll_offset_y(),
        )
    });

    vcx.update(|_, cx| {
        let source_entity = view.read(cx).source_surface().clone();
        source_entity.update(cx, |s, cx| {
            s.sync_to_real_line(34_000, 0.0, None, cx);
        });
    });
    render_frames(vcx, &view, 6);

    let (origin_b, global_b, rendered_b) = vcx.read(|cx| {
        let v = view.read(cx);
        let s = v.source_surface().read(cx);
        (
            s.source_list_origin(),
            s.global_scroll_offset_y(),
            -v.rendered_scroll_offset_y(),
        )
    });

    assert!(
        origin_b > origin_a,
        "test fixture must shift 50k sliding-window origin: origin_a={origin_a}, origin_b={origin_b}"
    );
    assert!(
        global_b > global_a + 1_000.0,
        "global_scroll_offset_y must advance across 50k origin jump: global_a={global_a}, global_b={global_b}"
    );
    assert!(
        rendered_b > rendered_a + 500.0,
        "rendered pane must sync forward after 50k origin jump: rendered_a={rendered_a}, rendered_b={rendered_b}"
    );
}

/// P1-N5 regression: with soft wrap on, `capture_source_reading_anchor` and the mode-switch/restore chain must preserve intra-paragraph offsets.
///
/// Note: if `Split -> Source` also changes the source column width, `gmark-plugin-source/src/surface/render.rs`
/// proactively zeroes `offset_in_item` (keeping only the logical line) because the old wrap heights are invalid; therefore this test also asserts:
/// 1. In `Split` state, `serialize_view_state` captures a real negative `source.viewport_offset` (not hardcoded `0.0`);
/// 2. The `Split -> Source` switch preserves the top line number;
/// 3. A same-width `Source` view restoring this anchor via `restore_view_state` fully reproduces the intra-paragraph negative offset.
#[gpui::test]
fn soft_wrap_split_to_source_mode_switch_preserves_intra_paragraph_offset(cx: &mut TestAppContext) {
    let long_para = "Soft-wrap regression paragraph text repeating cleanly to force multiple visual rows in a narrow Split source pane. ".repeat(14);
    let source = (0..6)
        .map(|i| format!("Paragraph {i}: {long_para}\n\n"))
        .collect::<String>();
    let (_dir, view, vcx) = open_markdown(&source, MarkdownViewMode::Split, cx);
    vcx.simulate_resize(size(px(560.0), px(360.0)));
    render_frames(vcx, &view, 3);

    vcx.update(|_, cx| {
        let source_entity = view.read(cx).source_surface().clone();
        source_entity.update(cx, |s, cx| {
            s.set_soft_wrap(true, cx);
        });
    });
    render_frames(vcx, &view, 4);

    // Scroll to an internal offset of the soft-wrapped paragraph on line 2 (-40px), making sure it is not at the line-top 0.0.
    vcx.update(|_, cx| {
        let source_entity = view.read(cx).source_surface().clone();
        source_entity.update(cx, |s, cx| {
            s.sync_to_real_line(2, -40.0, None, cx);
        });
    });
    render_frames(vcx, &view, 4);

    let (line_before, offset_before, captured_state) = vcx.read(|cx| {
        let v = view.read(cx);
        let s = v.source_surface().read(cx);
        assert!(s.soft_wrap_enabled(), "source must be in soft-wrap mode");
        let (line, offset) = s.wrapped_top_line_and_offset();
        let state = v.serialize_view_state(cx);
        (line, offset, state)
    });
    assert!(
        offset_before < -10.0,
        "test must start scrolled inside a wrapped paragraph: line={line_before}, offset={offset_before}"
    );
    let captured_viewport_offset = captured_state
        .reading_anchor
        .as_ref()
        .and_then(|anchor| anchor.source.as_ref())
        .map(|pos| pos.viewport_offset)
        .expect("Split reading anchor must capture source position");
    assert!(
        (captured_viewport_offset - offset_before).abs() < 0.5,
        "capture_source_reading_anchor must capture wrapped intra-paragraph offset instead of 0.0: captured={captured_viewport_offset}, expected={offset_before}"
    );

    vcx.update(|_, cx| {
        view.update(cx, |v, cx| v.set_view_mode(MarkdownViewMode::Source, cx));
    });
    render_frames(vcx, &view, 5);

    let (line_after, _) = vcx.read(|cx| {
        view.read(cx)
            .source_surface()
            .read(cx)
            .wrapped_top_line_and_offset()
    });
    assert_eq!(
        line_after, line_before,
        "Split -> Source switch under soft-wrap must preserve top logical line"
    );

    // When a same-width Source view restores this captured anchor, the intra-paragraph negative offset must be fully reproduced.
    // `captured_state` came from Split; keeping the current Source mode avoids a switch back to split triggering a width change that resets the wrap offset.
    let mut source_state = captured_state.clone();
    source_state.view_mode = Some("source".to_owned());
    vcx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.restore_view_state(&source_state, cx);
        });
    });
    render_frames(vcx, &view, 5);

    let (line_restored, offset_restored) = vcx.read(|cx| {
        view.read(cx)
            .source_surface()
            .read(cx)
            .wrapped_top_line_and_offset()
    });
    assert_eq!(
        line_restored, line_before,
        "restored soft-wrap Source view must preserve top logical line"
    );
    assert!(
        (offset_restored - offset_before).abs() < 2.0,
        "restored soft-wrap Source view must preserve intra-paragraph offset: before={offset_before}, restored={offset_restored}"
    );
}

/// P1-W3-01 regression: in Split mode, when the source column has no soft wrap and a horizontal scrollbar exists while the rendered column is scrolled vertically to mid-document,
/// dragging the source column's horizontal scrollbar (and the `user_scroll_generation` increments it triggers without vertical movement) must not pull the rendered column's vertical offset.
#[gpui::test]
fn split_mode_horizontal_source_scroll_preserves_rendered_vertical_offset(cx: &mut TestAppContext) {
    let long_tail = "x".repeat(260);
    let source = (0..60)
        .map(|i| format!("Line {i:02}: unwrapped horizontal scroll test {long_tail}\n\n"))
        .collect::<String>();
    let (_dir, view, vcx) = open_markdown(&source, MarkdownViewMode::Split, cx);
    vcx.simulate_resize(size(px(900.0), px(420.0)));
    render_frames(vcx, &view, 4);

    // First scroll the rendered column to mid-document and wait for Split to stabilize.
    vcx.update(|_, cx| {
        let source_entity = view.read(cx).source_surface().clone();
        source_entity.update(cx, |s, cx| {
            s.set_soft_wrap(false, cx);
        });
        view.read(cx)
            .rendered_list_state()
            .scroll_to(gpui::ListOffset {
                item_ix: 25,
                offset_in_item: px(0.0),
            });
    });
    render_frames(vcx, &view, 6);

    let (rendered_before, source_y_before) = vcx.read(|cx| {
        let v = view.read(cx);
        let s = v.source_surface().read(cx);
        (v.rendered_scroll_offset_y(), s.global_scroll_offset_y())
    });
    assert!(
        rendered_before < -100.0,
        "rendered pane must start scrolled down: rendered_before={rendered_before}"
    );

    // 1. If the horizontal scrollbar is rendered, simulate a real mouse drag on the horizontal scrollbar track.
    if let Some(track) = vcx.debug_bounds("source-horizontal-scrollbar") {
        let start = gpui::point(track.left() + px(20.0), track.center().y);
        let end = gpui::point(track.right() - px(20.0), track.center().y);
        vcx.simulate_mouse_down(start, gpui::MouseButton::Left, Default::default());
        vcx.simulate_mouse_move(end, gpui::MouseButton::Left, Default::default());
        vcx.simulate_mouse_up(end, gpui::MouseButton::Left, Default::default());
        render_frames(vcx, &view, 4);
    }

    // 2. Send pure horizontal wheel and Shift+wheel events to the Split Source pane; neither side's vertical offset may drift.
    let source_bounds = vcx
        .debug_bounds("markdown-source-surface")
        .or_else(|| {
            vcx.debug_bounds("markdown-split-surface").map(|split| {
                gpui::Bounds::new(
                    split.origin,
                    size(split.size.width * 0.5, split.size.height),
                )
            })
        })
        .expect("Split Source pane bounds must be present");
    let pos = source_bounds.center();
    vcx.simulate_event(gpui::ScrollEvent {
        position: pos,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(-120.0), px(0.0))),
        ..Default::default()
    });
    render_frames(vcx, &view, 3);
    vcx.simulate_event(gpui::ScrollEvent {
        position: pos,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-80.0))),
        modifiers: gpui::Modifiers {
            shift: true,
            ..Default::default()
        },
        ..Default::default()
    });
    render_frames(vcx, &view, 3);
    let (rendered_after_wheel, source_y_after_wheel) = vcx.read(|cx| {
        let v = view.read(cx);
        let s = v.source_surface().read(cx);
        (v.rendered_scroll_offset_y(), s.global_scroll_offset_y())
    });
    assert!(
        (source_y_after_wheel - source_y_before).abs() <= 1.0,
        "horizontal/Shift+wheel over Split Source must not alter source vertical offset: before={source_y_before}, after={source_y_after_wheel}"
    );
    assert!(
        (rendered_after_wheel - rendered_before).abs() <= 1.5,
        "horizontal/Shift+wheel over Split Source must preserve rendered vertical offset: before={rendered_before}, after={rendered_after_wheel}"
    );

    // 3. Re-verify the guard via `set_horizontal_scroll_px` (which increments `user_scroll_generation` without changing the vertical offset).
    vcx.update(|_, cx| {
        let source_entity = view.read(cx).source_surface().clone();
        source_entity.update(cx, |s, cx| {
            s.set_horizontal_scroll_px(240.0, cx);
        });
    });
    render_frames(vcx, &view, 4);

    let (rendered_after, source_y_after) = vcx.read(|cx| {
        let v = view.read(cx);
        let s = v.source_surface().read(cx);
        (v.rendered_scroll_offset_y(), s.global_scroll_offset_y())
    });
    assert!(
        (source_y_after - source_y_before).abs() <= 1.0,
        "horizontal scroll must not alter source vertical offset: before={source_y_before}, after={source_y_after}"
    );
    assert!(
        (rendered_after - rendered_before).abs() <= 1.5,
        "horizontal source scroll must preserve rendered vertical offset: before={rendered_before}, after={rendered_after}"
    );
}

/// P1-F02 regression: when dragging the scrollbar in a 2,000+ paragraph virtualized document from the top to ~80%,
/// the **first frame** after the jump must materialize and render the target paragraph at the new anchor instead of showing a blank placeholder.
#[gpui::test]
fn virtualized_distant_scrollbar_drag_materializes_destination_on_first_frame(
    cx: &mut TestAppContext,
) {
    let source = (0..2200)
        .map(|i| format!("Paragraph {i:04} distant scrollbar drag target body.\n\n"))
        .collect::<String>();
    let (_dir, view, vcx) = open_markdown(&source, MarkdownViewMode::Live, cx);
    vcx.simulate_resize(size(px(900.0), px(480.0)));
    render_frames(vcx, &view, 3);

    vcx.read(|cx| {
        let v = view.read(cx);
        assert!(
            v.virtual_materialization_enabled(),
            "2,200-paragraph document must run in virtual materialization mode"
        );
        assert!(
            v.virtual_materialized_root_indices().len() < 200,
            "initial open must stay bounded"
        );
    });

    // Jump directly from the top to ~80% offset, then render only 1 frame.
    vcx.update(|_, cx| {
        let state = view.read(cx).rendered_list_state().clone();
        let max_offset = f32::from(state.max_offset_for_scrollbar().y);
        assert!(
            max_offset > 10_000.0,
            "virtualized document must have large scrollable extent, got {max_offset}"
        );
        let target_offset = -(max_offset * 0.8);
        state.set_offset_from_scrollbar(gpui::point(px(0.0), px(target_offset)));
    });
    render_frames(vcx, &view, 1);

    vcx.read(|cx| {
        let v = view.read(cx);
        let top_ix = v.rendered_list_state().logical_scroll_top().item_ix;
        let all_roots = v.visible_root_ids();
        let rendered_roots = v.rendered_viewport_root_ids(cx);
        let expected_dest_root = all_roots[top_ix];
        assert!(
            top_ix > 1000,
            "distant scrollbar drag must land deep inside the document, got item_ix={top_ix}"
        );
        assert!(
            rendered_roots.contains(&expected_dest_root),
            "destination root at item_ix={top_ix} must be materialized and rendered on the very first frame after drag: rendered={rendered_roots:?} materialized={:?}",
            v.virtual_materialized_root_indices()
        );
        assert!(
            v.tree().block_entity_by_record_id(expected_dest_root).is_some(),
            "destination root entity must already be materialized on the first frame after distant drag"
        );
        assert!(
            v.virtual_materialized_root_indices().len() < 200,
            "materialization window must remain bounded after distant drag"
        );
    });
}

/// P1-N5 regression: for a single multi-screen soft-wrapped paragraph, a `Split -> Source` switch with a real width change
/// must preserve the intra-paragraph proportional position and EOF state without an extra same-width `restore_view_state`.
#[gpui::test]
fn soft_wrap_split_to_source_single_paragraph_preserves_progress_and_eof(cx: &mut TestAppContext) {
    let source =
        "Single long wrapped paragraph for width-changing Split to Source reflow preservation. "
            .repeat(60);
    let (_dir, view, vcx) = open_markdown(&source, MarkdownViewMode::Split, cx);
    vcx.simulate_resize(size(px(720.0), px(300.0)));
    render_frames(vcx, &view, 3);

    vcx.update(|_, cx| {
        let source_entity = view.read(cx).source_surface().clone();
        source_entity.update(cx, |s, cx| {
            s.set_soft_wrap(true, cx);
        });
    });
    render_frames(vcx, &view, 4);

    // 1. Switch Split -> Source at mid-paragraph (about 50%)
    vcx.update(|_, cx| {
        let source_entity = view.read(cx).source_surface().clone();
        source_entity.update(cx, |s, cx| {
            let max_y = s.max_scroll_y();
            s.sync_to_real_line(0, -(max_y * 0.5), None, cx);
        });
    });
    render_frames(vcx, &view, 4);

    let (ratio_before, offset_before, max_before) = vcx.read(|cx| {
        let s = view.read(cx).source_surface().read(cx);
        let max_y = s.max_scroll_y();
        let off = s.global_scroll_offset_y() as f32;
        ((off / max_y.max(1.0)).clamp(0.0, 1.0), off, max_y)
    });
    assert!(
        max_before > 300.0 && ratio_before > 0.2 && ratio_before < 0.8,
        "test must start mid-paragraph in wrapped Split pane: offset={offset_before}, max={max_before}, ratio={ratio_before}"
    );

    vcx.update(|_, cx| {
        view.update(cx, |v, cx| v.set_view_mode(MarkdownViewMode::Source, cx));
    });
    render_frames(vcx, &view, 5);

    let (ratio_after, offset_after, max_after) = vcx.read(|cx| {
        let s = view.read(cx).source_surface().read(cx);
        let max_y = s.max_scroll_y();
        let off = s.global_scroll_offset_y() as f32;
        ((off / max_y.max(1.0)).clamp(0.0, 1.0), off, max_y)
    });
    assert!(
        max_after < max_before * 0.9,
        "Split -> Source must widen the source pane and reduce wrapped height: max_before={max_before}, max_after={max_after}"
    );
    assert!(
        offset_after > 20.0 && (ratio_after - ratio_before).abs() < 0.2,
        "width-changing Split -> Source must preserve proportional intra-paragraph position: before={ratio_before} ({offset_before}/{max_before}), after={ratio_after} ({offset_after}/{max_after})"
    );

    // 2. Switch back to Split, scroll to EOF, then Split -> Source again: must stay pinned to the bottom.
    vcx.update(|_, cx| {
        view.update(cx, |v, cx| v.set_view_mode(MarkdownViewMode::Split, cx));
    });
    render_frames(vcx, &view, 4);
    vcx.update(|_, cx| {
        let source_entity = view.read(cx).source_surface().clone();
        source_entity.update(cx, |s, cx| {
            s.scroll_to_end(cx);
        });
    });
    render_frames(vcx, &view, 5);
    vcx.read(|cx| {
        assert!(
            view.read(cx).source_surface().read(cx).is_scrolled_to_end(),
            "Split source must reach EOF before mode switch"
        );
    });

    vcx.update(|_, cx| {
        view.update(cx, |v, cx| v.set_view_mode(MarkdownViewMode::Source, cx));
    });
    render_frames(vcx, &view, 5);
    vcx.read(|cx| {
        let s = view.read(cx).source_surface().read(cx);
        assert!(
            s.is_scrolled_to_end(),
            "width-changing Split -> Source from EOF must remain at EOF: offset={}, max={}",
            s.global_scroll_offset_y(),
            s.max_scroll_y()
        );
    });
}
