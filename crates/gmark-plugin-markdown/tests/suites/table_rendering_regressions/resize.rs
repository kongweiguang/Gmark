// @author kongweiguang

use super::*;

/// For extra-wide tables, both keyboard and mouse step sizes must be computed from the rendered content width, independent of the visible area width.
#[gpui::test]
async fn wide_table_keyboard_and_mouse_resize_share_rendered_width(cx: &mut TestAppContext) {
    // Uses a real multi-column table to trigger horizontal overflow (single-column long words now wrap per column width instead of pushing the whole table out of the viewport).
    const COLS: usize = 24;
    let header: String = (0..COLS).map(|c| format!(" C{c} |")).collect();
    let sep: String = (0..COLS).map(|_| " --- |").collect();
    let row: String = (0..COLS).map(|c| format!(" V{c} |")).collect();
    let source = format!("|{header}\n|{sep}\n|{row}\n");
    let (_dir, view, vcx) = open_markdown_view_in_window(&source, MarkdownViewMode::Live, cx);
    vcx.run_until_parked();
    let table = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|entry| entry.entity.read(cx).kind() == BlockKind::Table)
            .expect("wide table exists")
            .entity
            .clone()
    });
    let mut initial = vec![0.04; COLS];
    initial[0] = 0.08;
    table.update(vcx, |block, cx| {
        block.set_table_column_layout(TableColumnLayout::from_fractions(&initial));
        cx.notify();
    });
    vcx.run_until_parked();
    let surface = vcx
        .debug_bounds("table-surface")
        .expect("table surface rendered");
    let (host_width, border_width, before) = vcx.read(|cx| {
        let block = table.read(cx);
        let border = cx
            .global::<ThemeManager>()
            .current()
            .markdown_style
            .blocks
            .table_border_width;
        (
            f32::from(block.last_bounds.expect("host bounds").size.width),
            border,
            block
                .table_column_layout
                .as_ref()
                .expect("layout")
                .fraction(0),
        )
    });
    let content_width = f32::from(surface.size.width) - 2.0 * border_width;
    assert!(
        content_width > host_width * 1.5,
        "fixture must overflow the host: content={content_width}, host={host_width}"
    );
    let divider = point(
        surface.left() + px(border_width + before * content_width),
        surface.top() + px(20.0),
    );
    vcx.simulate_mouse_move(divider, None, Modifiers::none());
    vcx.simulate_click(divider, Modifiers::none());
    vcx.run_until_parked();
    vcx.simulate_keystrokes("right");
    vcx.run_until_parked();
    let keyboard = vcx.read(|cx| {
        table
            .read(cx)
            .table_column_layout
            .as_ref()
            .expect("layout")
            .fraction(0)
    });
    assert!(
        ((keyboard - before) * content_width - 8.0).abs() < 0.75,
        "Right must move the rendered divider 8px: before={before}, after={keyboard}, content={content_width}, host={host_width}"
    );

    table.update(vcx, |block, cx| {
        block.set_table_column_layout(TableColumnLayout::from_fractions(&initial));
        cx.notify();
    });
    vcx.run_until_parked();
    vcx.simulate_mouse_move(divider, None, Modifiers::none());
    vcx.simulate_mouse_down(divider, MouseButton::Left, Modifiers::none());
    let moved = point(divider.x + px(8.0), divider.y);
    vcx.simulate_mouse_move(moved, Some(MouseButton::Left), Modifiers::none());
    vcx.simulate_mouse_up(moved, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    let mouse = vcx.read(|cx| {
        table
            .read(cx)
            .table_column_layout
            .as_ref()
            .expect("layout")
            .fraction(0)
    });
    assert!(
        ((mouse - before) * content_width - 8.0).abs() < 0.75,
        "mouse drag must move the same rendered divider 8px: before={before}, after={mouse}"
    );
}

/// Each divider must keep independent focus, otherwise keys pressed on the first column would land on the last column's listener.
#[gpui::test]
async fn three_column_keyboard_resize_follows_clicked_divider(cx: &mut TestAppContext) {
    let source = "| one | two | three |\n| --- | --- | --- |\n| a | b | c |\n";
    let (_dir, view, vcx) = open_markdown_view_in_window(source, MarkdownViewMode::Live, cx);
    vcx.run_until_parked();
    let table = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|entry| entry.entity.read(cx).kind() == BlockKind::Table)
            .expect("table exists")
            .entity
            .clone()
    });
    table.update(vcx, |block, cx| {
        block.set_table_column_layout(TableColumnLayout::from_fractions(&[0.25, 0.35, 0.40]));
        cx.notify();
    });
    vcx.run_until_parked();
    let surface = vcx.debug_bounds("table-surface").expect("surface rendered");
    let (border, before) = vcx.read(|cx| {
        let border = cx
            .global::<ThemeManager>()
            .current()
            .markdown_style
            .blocks
            .table_border_width;
        (
            border,
            table
                .read(cx)
                .table_column_layout
                .as_ref()
                .expect("layout")
                .fractions(),
        )
    });
    let content_width = f32::from(surface.size.width) - 2.0 * border;
    let divider = point(
        surface.left() + px(border + before[0] * content_width),
        surface.top() + px(20.0),
    );
    vcx.simulate_mouse_move(divider, None, Modifiers::none());
    vcx.simulate_click(divider, Modifiers::none());
    vcx.simulate_keystrokes("right");
    vcx.run_until_parked();
    let after = vcx.read(|cx| {
        table
            .read(cx)
            .table_column_layout
            .as_ref()
            .expect("layout")
            .fractions()
    });
    assert!(
        ((after[0] - before[0]) * content_width - 8.0).abs() < 0.75,
        "first divider must move 8px, before={before:?}, after={after:?}"
    );
    assert!(
        (after[2] - before[2]).abs() < 0.0001,
        "unrelated third column must remain unchanged, before={before:?}, after={after:?}"
    );
    for (key, expected_delta) in [("left", -8.0), ("home", -32.0), ("end", 32.0)] {
        let previous = vcx.read(|cx| {
            table
                .read(cx)
                .table_column_layout
                .as_ref()
                .unwrap()
                .fraction(0)
        });
        vcx.simulate_keystrokes(key);
        vcx.run_until_parked();
        let next = vcx.read(|cx| {
            table
                .read(cx)
                .table_column_layout
                .as_ref()
                .unwrap()
                .fraction(0)
        });
        assert!(
            ((next - previous) * content_width - expected_delta).abs() < 0.75,
            "{key} must move {expected_delta}px, before={previous}, after={next}"
        );
    }
    table.update(vcx, |block, cx| {
        let minimum = 48.0 / content_width;
        block.set_table_column_layout(TableColumnLayout::from_fractions(&[
            0.5,
            minimum,
            0.5 - minimum,
        ]));
        cx.notify();
    });
    vcx.run_until_parked();
    let (before_limit, cursor) = vcx.read(|cx| {
        let block = table.read(cx);
        (
            block.table_column_layout.as_ref().unwrap().fractions(),
            block.cursor_offset(),
        )
    });
    vcx.simulate_keystrokes("right");
    vcx.run_until_parked();
    vcx.read(|cx| {
        let block = table.read(cx);
        assert_eq!(
            block.table_column_layout.as_ref().unwrap().fractions(),
            before_limit
        );
        assert_eq!(
            block.cursor_offset(),
            cursor,
            "limit must not move the parent editor cursor"
        );
    });
}

/// A read-only switch may happen mid-drag; leftover mouse, keyboard, or double-click reset must not continue modifying the layout.
#[gpui::test]
async fn table_resize_stops_when_read_only_during_drag(cx: &mut TestAppContext) {
    let source = "| one | two |\n| --- | --- |\n| a | b |\n";
    let (_dir, view, vcx) = open_markdown_view_in_window(source, MarkdownViewMode::Live, cx);
    vcx.run_until_parked();
    let table = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|entry| entry.entity.read(cx).kind() == BlockKind::Table)
            .expect("table exists")
            .entity
            .clone()
    });
    let surface = vcx.debug_bounds("table-surface").expect("surface rendered");
    let (border, before) = vcx.read(|cx| {
        let border = cx
            .global::<ThemeManager>()
            .current()
            .markdown_style
            .blocks
            .table_border_width;
        (
            border,
            table
                .read(cx)
                .table_column_layout
                .as_ref()
                .expect("layout")
                .fractions(),
        )
    });
    let content_width = f32::from(surface.size.width) - 2.0 * border;
    let divider = point(
        surface.left() + px(border + before[0] * content_width),
        surface.top() + px(20.0),
    );
    vcx.simulate_mouse_move(divider, None, Modifiers::none());
    vcx.simulate_mouse_down(divider, MouseButton::Left, Modifiers::none());
    vcx.read(|cx| {
        assert!(
            table.read(cx).table_column_resize_session.is_some(),
            "drag started"
        )
    });
    table.update(vcx, |block, cx| {
        block.set_read_only(true);
        assert!(
            block.table_column_resize_session.is_none(),
            "read-only must cancel drag"
        );
        cx.notify();
    });
    vcx.run_until_parked();
    vcx.simulate_mouse_move(
        point(divider.x + px(20.0), divider.y),
        Some(MouseButton::Left),
        Modifiers::none(),
    );
    table.update(vcx, |block, cx| {
        assert!(!block.update_table_column_resize(divider.x + px(20.0), cx));
        block.resize_table_column_by_delta(0, content_width, 8.0, cx);
        block.reset_table_column_layout(cx);
        assert_eq!(
            block
                .table_column_layout
                .as_ref()
                .expect("layout preserved")
                .fractions(),
            before
        );
    });
    vcx.simulate_mouse_up(
        point(divider.x + px(20.0), divider.y),
        MouseButton::Left,
        Modifiers::none(),
    );
}

/// Source mode hiding the table may miss the mouse release; after returning, an ordinary drag-select must not resurrect the old column-width gesture.
#[gpui::test]
async fn table_resize_is_cancelled_across_source_mode(cx: &mut TestAppContext) {
    let source = "| one | two |\n| --- | --- |\n| a | b |\n";
    let (_dir, view, vcx) = open_markdown_view_in_window(source, MarkdownViewMode::Live, cx);
    vcx.run_until_parked();
    let table = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|entry| entry.entity.read(cx).kind() == BlockKind::Table)
            .expect("table exists")
            .entity
            .clone()
    });
    let surface = vcx.debug_bounds("table-surface").expect("surface rendered");
    let (border, before) = vcx.read(|cx| {
        (
            cx.global::<ThemeManager>()
                .current()
                .markdown_style
                .blocks
                .table_border_width,
            table
                .read(cx)
                .table_column_layout
                .as_ref()
                .expect("layout")
                .fractions(),
        )
    });
    let content_width = f32::from(surface.size.width) - 2.0 * border;
    let divider = point(
        surface.left() + px(border + before[0] * content_width),
        surface.top() + px(20.0),
    );
    vcx.simulate_mouse_move(divider, None, Modifiers::none());
    vcx.simulate_mouse_down(divider, MouseButton::Left, Modifiers::none());
    vcx.read(|cx| {
        assert!(
            table.read(cx).table_column_resize_session.is_some(),
            "drag started"
        )
    });
    view.update(vcx, |view, cx| {
        view.set_view_mode(MarkdownViewMode::Source, cx)
    });
    vcx.run_until_parked();
    vcx.simulate_mouse_up(divider, MouseButton::Left, Modifiers::none());
    view.update(vcx, |view, cx| {
        view.set_view_mode(MarkdownViewMode::Live, cx)
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert!(
            table.read(cx).table_column_resize_session.is_none(),
            "mode switch must cancel drag"
        )
    });
    table.update(vcx, |block, cx| {
        assert!(!block.update_table_column_resize(divider.x + px(20.0), cx));
        assert_eq!(
            block
                .table_column_layout
                .as_ref()
                .expect("layout")
                .fractions(),
            before
        );
    });
}

/// If the system loses the release event, moving without buttons should end the session, preventing the next drag-select from continuing to resize columns.
#[gpui::test]
async fn table_resize_is_cancelled_on_unpressed_mouse_move(cx: &mut TestAppContext) {
    let source = "| one | two |\n| --- | --- |\n| a | b |\n";
    let (_dir, view, vcx) = open_markdown_view_in_window(source, MarkdownViewMode::Live, cx);
    vcx.run_until_parked();
    let table = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|entry| entry.entity.read(cx).kind() == BlockKind::Table)
            .expect("table exists")
            .entity
            .clone()
    });
    let surface = vcx.debug_bounds("table-surface").expect("surface rendered");
    let divider = point(
        surface.left() + surface.size.width / 2.0,
        surface.top() + px(20.0),
    );
    vcx.simulate_mouse_move(divider, None, Modifiers::none());
    vcx.simulate_mouse_down(divider, MouseButton::Left, Modifiers::none());
    vcx.read(|cx| {
        assert!(
            table.read(cx).table_column_resize_session.is_some(),
            "drag started"
        )
    });
    vcx.simulate_mouse_move(
        point(divider.x + px(2.0), divider.y),
        None,
        Modifiers::none(),
    );
    vcx.read(|cx| {
        assert!(
            table.read(cx).table_column_resize_session.is_none(),
            "unpressed move must cancel drag"
        )
    });
}
