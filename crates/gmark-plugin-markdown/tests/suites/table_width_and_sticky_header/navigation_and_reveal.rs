// @author kongweiguang

use super::*;

/// When cold-jumping into a continuation row of a long table, multi-row headers must be offset in advance so the target row does not land under the sticky layer.
#[gpui::test]
fn p0_04_cold_jump_to_multiline_sticky_header_clears_occlusion(cx: &mut TestAppContext) {
    let long_header = "A wrapping header with enough words to occupy three or four lines in this narrow column while remaining eligible for sticky display";
    let mut source = format!("| ID | {long_header} |\n| --- | --- |\n");
    for row in 1..=130 {
        source.push_str(&format!(
            "| R{row}A | Body row {row} keeps the virtual table populated |\n"
        ));
    }
    let target_line = source
        .lines()
        .position(|line| line.starts_with("| R110A |"))
        .expect("deep target row");
    let (_dir, view, vcx) = open_markdown_in_mode(&source, MarkdownViewMode::Preview, cx);
    vcx.simulate_resize(size(px(560.0), px(680.0)));

    // Jump directly to a deep row; the leading paragraphs and chunk 0 have not been drawn before this.
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(target_line, None, cx)
        });
    });
    settle_view(vcx, &view);
    if vcx.debug_bounds("sticky-table-header").is_none() {
        vcx.refresh().expect("bounded cold-jump retry");
        vcx.run_until_parked();
    }
    let sticky = vcx
        .debug_bounds("sticky-table-header")
        .expect("sticky header after cold deep jump");
    let single_line_height = vcx.read(|cx| {
        let theme = cx.global::<ThemeManager>().current_arc();
        estimate_single_line_header_height(&theme)
    });
    assert!(
        f32::from(sticky.size.height) > single_line_height * 2.0,
        "header must occupy at least three line heights: sticky={:?}, single_line={single_line_height}",
        sticky.size.height
    );
    assert!(
        f32::from(sticky.size.height) <= 680.0 * 0.4,
        "multiline header must stay within the 40% sticky eligibility limit: sticky={:?}",
        sticky.size.height
    );
    let target_cell = vcx.read(|cx| {
        first_table_entity(view.read(cx), cx)
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("table runtime")
            .rows[109][0]
            .clone()
    });
    let target_bounds = vcx.read(|cx| {
        target_cell
            .read(cx)
            .last_bounds
            .expect("deep target cell bounds")
    });
    assert!(
        f32::from(target_bounds.top()) + 1.5 >= f32::from(sticky.bottom()),
        "cold target row must start below active sticky header: target={target_bounds:?}, sticky={sticky:?}"
    );
}

/// After moving the cursor to the end of an extra-tall wrapped cell, the bounded check under the sticky header should follow the cursor rather than the row top.
#[gpui::test]
fn p1_02_tall_wrapped_cell_caret_not_yanked_to_row_top(cx: &mut TestAppContext) {
    let long_cell =
        "wrapped caret stays near the active line through bounded verification ".repeat(260);
    let mut source = String::from("| ID | Details |\n| --- | --- |\n");
    for row in 1..=80 {
        source.push_str(&format!("| R{row} | Body row {row} |\n"));
    }
    source.push_str(&format!("| R81 | {long_cell} |\n| R82 | End row |\n"));
    let target_line = source
        .lines()
        .position(|line| line.starts_with("| R80 |"))
        .expect("row 80 line");
    let (_dir, view, vcx) = open_markdown_in_mode(&source, MarkdownViewMode::Live, cx);
    vcx.update(|window, _| window.activate_window());
    vcx.simulate_resize(size(px(760.0), px(360.0)));
    settle_view(vcx, &view);
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(target_line, None, cx)
        });
    });
    settle_view(vcx, &view);
    assert!(
        vcx.debug_bounds("sticky-table-header").is_some(),
        "the deep table position must have an active sticky header before cell navigation"
    );

    let table = vcx.read(|cx| first_table_entity(view.read(cx), cx));
    let row80_details = vcx.read(|cx| {
        table
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("table runtime")
            .rows[79][1]
            .clone()
    });
    let row80_bounds = vcx.read(|cx| {
        row80_details
            .read(cx)
            .last_bounds
            .expect("row 80 details bounds")
    });
    vcx.simulate_click(row80_bounds.center(), Modifiers::none());
    settle_view(vcx, &view);
    vcx.simulate_keystrokes("tab");
    settle_view(vcx, &view);
    vcx.simulate_keystrokes("tab");
    let target_cell = vcx.read(|cx| {
        table
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("table runtime after navigation")
            .rows[80][1]
            .clone()
    });
    target_cell.update(vcx, |cell, cx| {
        let end = cell.display_text().len();
        cell.move_to_with_preferred_x(end, None, cx);
    });
    let offset_before_end_settle = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    settle_view(vcx, &view);

    let (row_bounds, caret_bounds, offset_after) = vcx.read(|cx| {
        let cell = target_cell.read(cx);
        (
            cell.last_bounds.expect("tall cell bounds"),
            cell.active_range_or_cursor_bounds()
                .expect("end caret bounds after layout"),
            view.read(cx).rendered_scroll_offset_y(),
        )
    });
    let sticky = vcx
        .debug_bounds("sticky-table-header")
        .expect("sticky header remains active for the tall cell");
    assert!(
        f32::from(row_bounds.size.height) > 720.0,
        "target cell must exceed two 360px viewports: {row_bounds:?}"
    );
    assert!(
        caret_bounds.top() >= sticky.bottom() && caret_bounds.bottom() <= px(360.0),
        "the end caret must remain inside the usable viewport below sticky occlusion: caret={caret_bounds:?}, sticky={sticky:?}"
    );
    assert!(
        f32::from(caret_bounds.top() - row_bounds.top()) > f32::from(row_bounds.size.height) * 0.9,
        "the focused caret must be near the bottom of the multi-viewport cell: caret={caret_bounds:?}, row={row_bounds:?}"
    );
    assert!(
        row_bounds.top() < sticky.bottom() - px(100.0),
        "the tall row top must remain well above the visible caret instead of becoming the scroll anchor: row={row_bounds:?}, sticky={sticky:?}"
    );
    assert!(
        offset_after <= offset_before_end_settle + 1.0,
        "post-layout verification must not scroll upward to row_top: offset={offset_before_end_settle}->{offset_after}, caret={caret_bounds:?}, row={row_bounds:?}"
    );
}

/// Pure horizontal wheel input issued by the user while a sticky click is pending must cancel the old X restoration request.
#[gpui::test]
fn p1_01_horizontal_wheel_cancels_pending_sticky_jump(cx: &mut TestAppContext) {
    let source = wide_long_table_doc(120, 20);
    let target_line = source
        .lines()
        .position(|line| line.starts_with("| R90C0 |"))
        .expect("deep table row");
    let (_dir, view, vcx) = open_markdown_in_mode(&source, MarkdownViewMode::Preview, cx);
    vcx.simulate_resize(size(px(1000.0), px(520.0)));
    settle_view(vcx, &view);
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(target_line, None, cx)
        });
    });
    settle_view(vcx, &view);
    let host = vcx
        .debug_bounds("table-horizontal-scroll")
        .expect("wide table host");
    let wheel_x = f32::from(host.center().x);
    let wheel_y = 260.0_f32;
    scroll_by(vcx, wheel_x, wheel_y, -500.0, 0.0);
    settle_view(vcx, &view);
    let clicked_cell = vcx
        .debug_bounds("sticky-table-header-cell-8")
        .expect("panned sticky header cell");
    let x_before_user_wheel = f32::from(clicked_cell.left());
    vcx.simulate_mouse_down(clicked_cell.center(), MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(clicked_cell.center(), MouseButton::Left, Modifiers::none());
    scroll_by(vcx, wheel_x, wheel_y, 180.0, 0.0);
    settle_view(vcx, &view);

    let table = vcx.read(|cx| first_table_entity(view.read(cx), cx));
    let header_cell = vcx.read(|cx| {
        table
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("table runtime after sticky click")
            .header[8]
            .clone()
    });
    let header_bounds = vcx.read(|cx| {
        header_cell
            .read(cx)
            .last_bounds
            .expect("row-zero header cell after sticky click")
    });
    let cell_padding_x = vcx.read(|cx| {
        cx.global::<ThemeManager>()
            .current_arc()
            .markdown_style
            .blocks
            .table_cell_padding_x
            .max(12.0)
    });
    assert!(
        f32::from(header_bounds.left()) > x_before_user_wheel + cell_padding_x + 60.0,
        "the newer horizontal wheel offset must survive the pending sticky click: preserved_x={x_before_user_wheel}, padding={cell_padding_x}, header={header_bounds:?}"
    );
}

/// When both keyboard paths cross the slice boundary at lines 80/81, the target row must be revealed below the active sticky header.
#[gpui::test]
fn p0_04_arrow_up_and_shift_tab_across_slice_boundary_clear_sticky(cx: &mut TestAppContext) {
    for keystroke in ["up", "shift-tab"] {
        let source = long_table_doc(120);
        let target_line = source
            .lines()
            .position(|line| line.starts_with("| R81A |"))
            .expect("row 81 source line");
        let (_dir, view, vcx) = open_markdown_in_mode(&source, MarkdownViewMode::Live, cx);
        vcx.update(|window, _| window.activate_window());
        vcx.simulate_resize(size(px(900.0), px(520.0)));
        settle_view(vcx, &view);
        vcx.update(|_window, cx| {
            view.update(cx, |view, cx| {
                view.jump_to_source_line(target_line, None, cx)
            });
        });
        settle_view(vcx, &view);
        let table = vcx.read(|cx| first_table_entity(view.read(cx), cx));
        let row81_cell0 = vcx.read(|cx| {
            table
                .read(cx)
                .table_runtime
                .as_ref()
                .expect("table runtime")
                .rows[80][0]
                .clone()
        });
        let bounds = vcx.read(|cx| {
            row81_cell0
                .read(cx)
                .last_bounds
                .expect("row 81 cell bounds")
        });
        vcx.simulate_click(bounds.center(), Modifiers::none());
        settle_view(vcx, &view);
        if keystroke == "up" {
            vcx.simulate_keystrokes("home");
        }
        vcx.simulate_keystrokes(keystroke);
        settle_view(vcx, &view);

        let target_column = if keystroke == "shift-tab" { 2 } else { 0 };
        let row80_cell = vcx.read(|cx| {
            table
                .read(cx)
                .table_runtime
                .as_ref()
                .expect("table runtime after navigation")
                .rows[79][target_column]
                .clone()
        });
        assert_eq!(
            vcx.read(|cx| view.read(cx).active_block_id()),
            Some(row80_cell.entity_id()),
            "{keystroke} from row 81 must focus row 80 across the virtual slice boundary"
        );
        let sticky = vcx
            .debug_bounds("sticky-table-header")
            .expect("sticky header stays active at the deep slice boundary");
        let row80_bounds = vcx.read(|cx| {
            row80_cell
                .read(cx)
                .last_bounds
                .expect("row 80 target bounds")
        });
        assert!(
            row80_bounds.top() > sticky.bottom(),
            "row 80 must remain strictly below sticky occlusion after {keystroke}: row={row80_bounds:?}, sticky={sticky:?}"
        );
    }
}

/// In the push-up state at the table end, clicking the first visible pixel of the trailing paragraph must hit and activate the paragraph.
#[gpui::test]
fn p1_08_pushup_trailing_paragraph_click_hits_paragraph(cx: &mut TestAppContext) {
    let source = format!(
        "{}\n{}",
        wide_long_table_doc(120, 20),
        "Post-table scroll runway.\n\n".repeat(40)
    );
    let target_line = source
        .lines()
        .position(|line| line.starts_with("| R120C0 |"))
        .expect("last table row");
    let (_dir, view, vcx) = open_markdown_in_mode(&source, MarkdownViewMode::Live, cx);
    vcx.update(|window, _| window.activate_window());
    vcx.simulate_resize(size(px(920.0), px(520.0)));
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(target_line, None, cx)
        });
    });
    settle_view(vcx, &view);
    let sticky_before = vcx
        .debug_bounds("sticky-table-header")
        .expect("sticky header near table bottom");
    let host = vcx
        .debug_bounds("table-horizontal-scroll")
        .expect("table host near its bottom");
    let wheel_x = f32::from(host.left() + px(80.0)).clamp(1.0, 919.0);
    let wheel_y = 200.0_f32;
    let push_delta = f32::from(host.bottom() - sticky_before.size.height) + 10.0;
    scroll_by(vcx, wheel_x, wheel_y, 0.0, -push_delta);
    settle_view(vcx, &view);

    let pushed_sticky = vcx
        .debug_bounds("sticky-table-header")
        .expect("sticky overlay remains partially visible in push-up state");
    assert!(
        pushed_sticky.origin.y < sticky_before.origin.y - px(1.0)
            && pushed_sticky.bottom() < sticky_before.bottom() - px(1.0),
        "table bottom must push up and clip the sticky header: before={sticky_before:?}, after={pushed_sticky:?}"
    );
    let paragraph = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|item| {
                let block = item.entity.read(cx);
                block.kind() == BlockKind::Paragraph
                    && block
                        .display_text()
                        .contains("Trailing paragraph below long table.")
            })
            .expect("trailing paragraph block")
            .entity
            .clone()
    });
    let paragraph_bounds = vcx.read(|cx| {
        paragraph
            .read(cx)
            .last_bounds
            .expect("trailing paragraph has visible bounds")
    });
    let click_y = paragraph_bounds.top().max(pushed_sticky.bottom()) + px(1.0);
    assert!(
        click_y < px(520.0),
        "the trailing paragraph's first visible pixel must be inside the viewport: paragraph={paragraph_bounds:?}, sticky={pushed_sticky:?}"
    );
    let click = point(paragraph_bounds.center().x, click_y);
    vcx.simulate_mouse_down(click, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(click, MouseButton::Left, Modifiers::none());
    settle_view(vcx, &view);
    assert_eq!(
        vcx.read(|cx| view.read(cx).active_block_id()),
        Some(paragraph.entity_id()),
        "the first visible paragraph pixel must activate the paragraph rather than the table or sticky overlay"
    );
}

/// During push-up, the sticky occupied height must shrink with the visible portion, and the overlay state must be cleared after leaving the table bottom edge.
#[gpui::test]
fn p1_08_pushup_shadow_and_hscroll_indicator_bounded(cx: &mut TestAppContext) {
    let source = format!(
        "{}\n{}",
        wide_long_table_doc(120, 20),
        "Post-table scroll runway.\n\n".repeat(40)
    );
    let target_line = source
        .lines()
        .position(|line| line.starts_with("| R120C0 |"))
        .expect("last body row");
    let (_dir, view, vcx) = open_markdown_in_mode(&source, MarkdownViewMode::Preview, cx);
    vcx.simulate_resize(size(px(920.0), px(520.0)));
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(target_line, None, cx)
        });
    });
    settle_view(vcx, &view);
    let sticky_before = vcx
        .debug_bounds("sticky-table-header")
        .expect("sticky header near table bottom");
    let host = vcx
        .debug_bounds("table-horizontal-scroll")
        .expect("wide table scroll host");
    assert!(host.left() >= px(-1.0) && host.right() <= px(921.0));
    assert!(sticky_before.left() >= host.left() - px(1.0));
    assert!(sticky_before.right() <= host.right() + px(1.0));

    let offset_before_push = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    let wheel_x = f32::from(host.left() + px(80.0)).clamp(1.0, 919.0);
    let wheel_y = 200.0_f32.clamp(1.0, 519.0);
    let push_delta = f32::from(host.bottom() - sticky_before.size.height) + 10.0;
    scroll_by(vcx, wheel_x, wheel_y, 0.0, -push_delta);
    settle_view(vcx, &view);
    let offset_after_push = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    assert!(
        offset_after_push < offset_before_push,
        "visible wheel input must advance the document toward the table bottom: offset={offset_before_push}->{offset_after_push}"
    );
    let pushed = vcx.debug_bounds("sticky-table-header");
    assert!(
        pushed.is_some_and(|bounds| {
            bounds.origin.y < sticky_before.origin.y - px(1.0)
                && bounds.bottom() < sticky_before.bottom() - px(1.0)
        }),
        "sticky occlusion must shrink as the table bottom pushes it up: before={sticky_before:?}, after={pushed:?}, offset={offset_before_push}->{offset_after_push}"
    );

    scroll_by(vcx, wheel_x, wheel_y, 0.0, -1000.0);
    settle_view(vcx, &view);
    assert!(
        vcx.debug_bounds("sticky-table-header").is_none(),
        "sticky occlusion and its shadow must clear after scrolling past the table bottom"
    );
}
