// @author kongweiguang

use super::*;

/// Issue #22: long tables show a sticky header after scrolling in Live / Preview; it is hidden when the setting is off or the table is small;
/// clicking the sticky header returns to the top (Live focuses editing, Preview only scrolls).
#[gpui::test]
fn sticky_table_header_lifecycle_toggle_and_click_to_jump(cx: &mut TestAppContext) {
    // 1. Live-mode long table: the sticky header appears after scrolling; clicking column 1 returns to the header and focuses editing.
    let source = long_table_doc(120);
    let (_dir, view, vcx) = open_markdown_in_mode(&source, MarkdownViewMode::Live, cx);
    vcx.simulate_resize(size(px(1000.0), px(520.0)));
    vcx.update(|window, _| window.activate_window());
    render_frames(vcx, &view, 4);

    assert!(
        vcx.debug_bounds("sticky-table-header").is_none(),
        "sticky header must stay hidden while real header is visible"
    );

    let scroll_pt = point(px(500.0), px(260.0));
    vcx.simulate_event(ScrollEvent {
        position: scroll_pt,
        delta: ScrollDelta::Pixels(point(px(0.0), px(-360.0))),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        ..Default::default()
    });
    render_frames(vcx, &view, 4);

    let sticky_bounds = vcx
        .debug_bounds("sticky-table-header")
        .expect("sticky header must appear after scrolling past header row");
    assert!(
        sticky_bounds.size.height >= px(28.0),
        "sticky header height should be reasonable: {sticky_bounds:?}"
    );

    // After disabling the setting, the sticky header disappears immediately.
    vcx.update(|_window, cx| {
        let mut settings = cx.global::<MarkdownEditorSettings>().state.clone();
        settings.sticky_table_headers = false;
        MarkdownEditorSettings::set(settings, cx);
    });
    render_frames(vcx, &view, 2);
    assert!(
        vcx.debug_bounds("sticky-table-header").is_none(),
        "sticky header must hide when setting is disabled"
    );

    // Re-enable the setting and click column 0 of the sticky header: returns to top and focuses the real header cell.
    vcx.update(|_window, cx| {
        let mut settings = cx.global::<MarkdownEditorSettings>().state.clone();
        settings.sticky_table_headers = true;
        MarkdownEditorSettings::set(settings, cx);
    });
    render_frames(vcx, &view, 3);
    let sticky_cell0 = vcx
        .debug_bounds("sticky-table-header-cell-0")
        .expect("sticky header cell 0");
    vcx.simulate_mouse_down(sticky_cell0.center(), MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(sticky_cell0.center(), MouseButton::Left, Modifiers::none());
    render_frames(vcx, &view, 6);

    let table = vcx.read(|cx| first_table_entity(view.read(cx), cx));
    let header0 = vcx.read(|cx| {
        table
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("runtime")
            .header[0]
            .clone()
    });
    assert_eq!(
        vcx.read(|cx| view.read(cx).active_block_id()),
        Some(header0.entity_id()),
        "clicking sticky header in Live mode must focus real header cell"
    );
    assert!(
        vcx.debug_bounds("sticky-table-header").is_none(),
        "sticky header should disappear once real header is scrolled back to viewport top"
    );

    // 2. A small table (1 body row) does not show the sticky header.
    let tiny = "# Tiny\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\nBelow.\n";
    let (_dir2, view2, vcx2) = open_markdown_in_mode(tiny, MarkdownViewMode::Preview, cx);
    vcx2.simulate_resize(size(px(900.0), px(400.0)));
    render_frames(vcx2, &view2, 4);
    vcx2.simulate_event(ScrollEvent {
        position: point(px(450.0), px(200.0)),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-80.0))),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        ..Default::default()
    });
    render_frames(vcx2, &view2, 3);
    assert!(
        vcx2.debug_bounds("sticky-table-header").is_none(),
        "1-row table must never show redundant sticky header"
    );
}

/// Issue #22: when cold-jumping into a continuation row of a 360-row large table, the sticky header still appears immediately with column count/width aligned;
/// clicking the sticky header in Preview mode only scrolls back to the top without triggering edit focus.
#[gpui::test]
fn sticky_table_header_works_on_cold_continuation_slice_and_preview_click(cx: &mut TestAppContext) {
    let source = long_table_doc(360);
    let target_line = source
        .lines()
        .position(|line| line.starts_with("| R180A |"))
        .expect("row 180 line");
    let (_dir, view, vcx) = open_markdown_in_mode(&source, MarkdownViewMode::Preview, cx);
    vcx.simulate_resize(size(px(1000.0), px(520.0)));
    vcx.update(|window, _| window.activate_window());
    render_frames(vcx, &view, 4);

    vcx.update(|_window, cx| {
        view.update(cx, |v, cx| v.jump_to_source_line(target_line, None, cx));
    });
    render_frames(vcx, &view, 8);

    let sticky = vcx
        .debug_bounds("sticky-table-header")
        .expect("sticky header must appear after cold jump into continuation slice");
    assert!(
        sticky.size.width > px(300.0) && sticky.size.height >= px(28.0),
        "cold continuation sticky header must have valid measured bounds: {sticky:?}"
    );
    let active_before_click = vcx.read(|cx| view.read(cx).active_block_id());
    let sticky_cell0 = vcx
        .debug_bounds("sticky-table-header-cell-0")
        .expect("sticky header cell 0 in preview");
    vcx.simulate_mouse_down(sticky_cell0.center(), MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(sticky_cell0.center(), MouseButton::Left, Modifiers::none());
    render_frames(vcx, &view, 6);

    let table = vcx.read(|cx| first_table_entity(view.read(cx), cx));
    let header0_id = vcx.read(|cx| {
        table
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("runtime")
            .header[0]
            .entity_id()
    });
    let active_after_click = vcx.read(|cx| view.read(cx).active_block_id());
    assert_eq!(
        active_after_click, active_before_click,
        "Preview click on sticky header must not change active block focus"
    );
    assert_ne!(
        active_after_click,
        Some(header0_id),
        "Preview click on sticky header must not focus header cell for editing"
    );
    assert!(
        vcx.debug_bounds("sticky-table-header").is_none(),
        "Preview click on sticky header must reveal real header and dismiss sticky overlay"
    );
}

struct DualHost(Entity<MarkdownView>, Entity<MarkdownView>);

impl Render for DualHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_row()
            .child(div().flex_1().min_w(px(0.0)).h_full().child(self.0.clone()))
            .child(div().flex_1().min_w(px(0.0)).h_full().child(self.1.clone()))
    }
}

/// Issue #22: horizontal scroll state of two independent panes of the same document is strictly isolated without cross-interference.
#[gpui::test]
fn wide_table_horizontal_scroll_is_isolated_per_pane(cx: &mut TestAppContext) {
    const COLS: usize = 20;
    let header: String = (0..COLS).map(|c| format!(" C{c} |")).collect();
    let sep: String = (0..COLS).map(|_| " --- |").collect();
    let row: String = (0..COLS).map(|c| format!(" V{c} |")).collect();
    let source = format!("|{header}\n|{sep}\n|{row}\n");

    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("dual-pane.md");
    std::fs::write(&path, &source).expect("write fixture");
    cx.update(init_globals);
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let (view_a, view_b) = cx.update(|cx| {
        let handle = factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown handle");
        let a = handle.markdown_view().clone();
        let b = MarkdownView::fork_from_existing(
            &a,
            gmark_plugin_markdown::MarkdownViewConfig::default(),
            cx,
        )
        .expect("fork view");
        (a, b)
    });
    let a_host = view_a.clone();
    let b_host = view_b.clone();
    let (_, vcx) = cx.add_window_view(move |_window, _cx| DualHost(a_host, b_host));

    vcx.simulate_resize(size(px(1400.0), px(600.0)));
    render_frames(vcx, &view_a, 5);

    let (id_a, id_b, cell0_a_before, cell0_b_before) = vcx.read(|cx| {
        let ta = first_table_entity(view_a.read(cx), cx);
        let tb = first_table_entity(view_b.read(cx), cx);
        let ba = ta
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("runtime A")
            .header[0]
            .read(cx)
            .last_bounds
            .expect("pane A header[0] bounds");
        let bb = tb
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("runtime B")
            .header[0]
            .read(cx)
            .last_bounds
            .expect("pane B header[0] bounds");
        (ta.entity_id(), tb.entity_id(), ba, bb)
    });
    assert_ne!(id_a, id_b, "forked panes must own distinct table entities");

    vcx.simulate_event(ScrollEvent {
        position: point(px(350.0), cell0_a_before.center().y),
        delta: ScrollDelta::Pixels(point(px(-220.0), px(0.0))),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        ..Default::default()
    });
    render_frames(vcx, &view_a, 4);

    let (cell0_a_after, cell0_b_after) = vcx.read(|cx| {
        let ta = first_table_entity(view_a.read(cx), cx);
        let tb = first_table_entity(view_b.read(cx), cx);
        let ba = ta
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("runtime A")
            .header[0]
            .read(cx)
            .last_bounds
            .expect("pane A header[0] bounds after");
        let bb = tb
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("runtime B")
            .header[0]
            .read(cx)
            .last_bounds
            .expect("pane B header[0] bounds after");
        (ba, bb)
    });
    assert!(
        cell0_a_after.left() < cell0_a_before.left() - px(50.0),
        "pane A must have scrolled horizontally: before={cell0_a_before:?}, after={cell0_a_after:?}"
    );
    assert!(
        (f32::from(cell0_b_after.left()) - f32::from(cell0_b_before.left())).abs() < 0.5,
        "pane B horizontal scroll must remain untouched: before={cell0_b_before:?}, after={cell0_b_after:?}"
    );
}

pub(super) struct ResizableDualHost {
    pub(super) first: Entity<MarkdownView>,
    pub(super) second: Entity<MarkdownView>,
    pub(super) first_width: f32,
}

/// Clicking the sticky header in both Live and Preview must return to top while preserving the horizontal scroll position at the horizontal end.
fn assert_sticky_click_keeps_horizontal_scroll(
    view: &Entity<MarkdownView>,
    vcx: &mut VisualTestContext,
    focus_for_edit: bool,
) {
    vcx.update(|window, _| window.activate_window());
    vcx.simulate_resize(size(px(1000.0), px(520.0)));
    settle_view(vcx, view);
    let source = wide_long_table_doc(120, 20);
    let target_line = source
        .lines()
        .position(|line| line.starts_with("| R90C0 |"))
        .expect("deep table row");
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(target_line, None, cx)
        });
    });
    settle_view(vcx, view);
    let host = vcx
        .debug_bounds("table-horizontal-scroll")
        .expect("wide table host");
    scroll_by(vcx, f32::from(host.center().x), 260.0, -5000.0, 0.0);
    settle_view(vcx, view);
    let sticky_cell = vcx
        .debug_bounds("sticky-table-header-cell-19")
        .expect("visible final sticky header cell after horizontal pan");
    let last_header_cell = vcx
        .debug_bounds("sticky-table-header-cell-19")
        .expect("last sticky header cell at horizontal end");
    assert!(sticky_cell.left() >= host.left() - px(1.0));
    assert!(
        sticky_cell.right() <= host.right() + px(1.0),
        "sticky cell exceeded its scroll host: cell={sticky_cell:?}, last={last_header_cell:?}, host={host:?}"
    );
    assert!(
        (f32::from(last_header_cell.right()) - f32::from(host.right())).abs() < 10.0,
        "horizontal scrolling must clamp at the final column: last={last_header_cell:?}, host={host:?}"
    );
    let sticky_cell_x = f32::from(sticky_cell.left());
    let cell_padding_x = vcx.read(|cx| {
        cx.global::<ThemeManager>()
            .current_arc()
            .markdown_style
            .blocks
            .table_cell_padding_x
            .max(12.0)
    });
    let active_before_click = vcx.read(|cx| view.read(cx).active_block_id());
    vcx.simulate_mouse_down(sticky_cell.center(), MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(sticky_cell.center(), MouseButton::Left, Modifiers::none());
    render_frames(vcx, view, 6);

    let table = vcx.read(|cx| first_table_entity(view.read(cx), cx));
    let header_cell = vcx.read(|cx| {
        table
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("table runtime")
            .header[19]
            .clone()
    });
    let header_bounds = vcx.read(|cx| {
        header_cell
            .read(cx)
            .last_bounds
            .expect("real row-zero header bounds after jump")
    });
    let host_after = vcx
        .debug_bounds("table-horizontal-scroll")
        .expect("table host at top");
    assert!(
        (f32::from(header_bounds.left()) - (sticky_cell_x + cell_padding_x)).abs() < 1.0,
        "horizontal X must survive sticky jump after accounting for cell padding: sticky_x={sticky_cell_x}, padding={cell_padding_x}, real_header={header_bounds:?}"
    );
    let (border_width, padding_y) = vcx.read(|cx| {
        let theme = cx.global::<ThemeManager>().current_arc();
        let blocks = &theme.markdown_style.blocks;
        (
            blocks.table_border_width.max(0.0),
            blocks.table_cell_padding_y.max(8.0),
        )
    });
    assert!(
        (f32::from(header_bounds.top()) - (f32::from(host_after.top()) + border_width + padding_y))
            .abs()
            < 2.0,
        "row zero must settle inside the table viewport after its border and vertical padding: header={header_bounds:?}, host={host_after:?}, border_width={border_width}, padding_y={padding_y}"
    );
    assert!(vcx.debug_bounds("sticky-table-header").is_none());
    if focus_for_edit {
        assert_eq!(
            vcx.read(|cx| view.read(cx).active_block_id()),
            Some(header_cell.entity_id()),
            "Live sticky header click must focus the clicked header cell"
        );
    } else {
        assert_eq!(
            vcx.read(|cx| view.read(cx).active_block_id()),
            active_before_click,
            "Preview sticky header click must not change edit focus"
        );
    }
}

/// Clicking the sticky header in both Live and Preview must return to top while preserving the horizontal scroll position at the horizontal end.
#[gpui::test]
fn p1_01_sticky_header_click_preserves_horizontal_scroll_live_and_preview(cx: &mut TestAppContext) {
    for mode in [MarkdownViewMode::Live, MarkdownViewMode::Preview] {
        let source = wide_long_table_doc(120, 20);
        let (_dir, view, vcx) = open_markdown_in_mode(&source, mode, cx);
        assert_sticky_click_keeps_horizontal_scroll(&view, vcx, mode == MarkdownViewMode::Live);
    }
}

/// A wrapped header exceeding 40% of viewport height should not reserve a sticky inset, and deep-jump target rows must still land in the visible area.
#[gpui::test]
fn p0_04_ineligible_oversized_header_reserves_zero_inset(cx: &mut TestAppContext) {
    let long_header = "Oversized header text that wraps across many lines ".repeat(36);
    let mut source = format!("| ID | {long_header} |\n| --- | --- |\n");
    for row in 1..=120 {
        source.push_str(&format!("| R{row} | Body row {row} remains short |\n"));
    }
    let target_line = source
        .lines()
        .position(|line| line.starts_with("| R100 |"))
        .expect("deep target line");
    let (_dir, view, vcx) = open_markdown_in_mode(&source, MarkdownViewMode::Preview, cx);
    vcx.simulate_resize(size(px(560.0), px(320.0)));
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(target_line, None, cx)
        });
    });
    settle_view(vcx, &view);

    assert!(
        vcx.debug_bounds("sticky-table-header").is_none(),
        "an ineligible header must not create a sticky overlay"
    );
    let target_cell = vcx.read(|cx| {
        first_table_entity(view.read(cx), cx)
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("table runtime")
            .rows[99][0]
            .clone()
    });
    let target_bounds = vcx.read(|cx| {
        target_cell
            .read(cx)
            .last_bounds
            .expect("deep target row bounds")
    });
    assert!(
        target_bounds.top() >= px(0.0) && target_bounds.bottom() <= px(320.0),
        "without a sticky inset the cold target row must land visibly in the viewport: {target_bounds:?}"
    );
}

/// While Pane A's sticky jump is pending, Pane B's pure horizontal wheel input must not cancel A's return-to-top or overwrite its horizontal position.
#[gpui::test]
fn p1_01_cross_pane_horizontal_wheel_does_not_cancel_other_pane_sticky_jump(
    cx: &mut TestAppContext,
) {
    let source = wide_long_table_doc(120, 20);
    let target_line = source
        .lines()
        .position(|line| line.starts_with("| R90C0 |"))
        .expect("deep table row");
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("cross-pane-sticky-wheel.md");
    std::fs::write(&path, &source).expect("write fixture");
    cx.update(init_globals);
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let (view_a, view_b) = cx.update(|cx| {
        let handle = factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown handle");
        let first = handle.markdown_view().clone();
        let second = MarkdownView::fork_from_existing(
            &first,
            gmark_plugin_markdown::MarkdownViewConfig::default(),
            cx,
        )
        .expect("fork second pane");
        (first, second)
    });
    let first_host = view_a.clone();
    let second_host = view_b.clone();
    let (_, vcx) = cx.add_window_view(move |_window, _cx| DualHost(first_host, second_host));
    vcx.simulate_resize(size(px(1400.0), px(620.0)));
    vcx.update(|window, _| window.activate_window());
    settle_view(vcx, &view_a);

    let (table_a, table_b, pane_b_header_before) = vcx.read(|cx| {
        let table_a = first_table_entity(view_a.read(cx), cx);
        let table_b = first_table_entity(view_b.read(cx), cx);
        let pane_b_header = table_b
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("pane B runtime")
            .header[0]
            .read(cx)
            .last_bounds
            .expect("pane B header bounds");
        (table_a, table_b, pane_b_header)
    });
    assert_ne!(table_a.entity_id(), table_b.entity_id());

    vcx.update(|_window, cx| {
        view_a.update(cx, |view, cx| {
            view.jump_to_source_line(target_line, None, cx)
        });
    });
    settle_view(vcx, &view_a);
    let host_a = vcx
        .debug_bounds("table-horizontal-scroll")
        .expect("pane A wide table host");
    scroll_by(
        vcx,
        f32::from(host_a.center().x),
        f32::from(host_a.center().y),
        -500.0,
        0.0,
    );
    settle_view(vcx, &view_a);
    let sticky_cell = vcx
        .debug_bounds("sticky-table-header-cell-8")
        .expect("panned pane A sticky header cell");
    let sticky_cell_left = f32::from(sticky_cell.left());

    // Queue Pane A's sticky jump and dispatch Pane B's horizontal input before rendering another frame.
    vcx.simulate_mouse_down(sticky_cell.center(), MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(sticky_cell.center(), MouseButton::Left, Modifiers::none());
    scroll_by(
        vcx,
        f32::from(pane_b_header_before.center().x),
        f32::from(pane_b_header_before.center().y),
        -220.0,
        0.0,
    );
    settle_view(vcx, &view_a);

    let (pane_a_header0, pane_a_header8, pane_b_header_after) = vcx.read(|cx| {
        let pane_a = first_table_entity(view_a.read(cx), cx);
        let pane_b = first_table_entity(view_b.read(cx), cx);
        let header_bounds = |table: &Entity<Block>, column: usize| {
            table
                .read(cx)
                .table_runtime
                .as_ref()
                .expect("table runtime")
                .header[column]
                .read(cx)
                .last_bounds
                .expect("rendered header bounds")
        };
        (
            header_bounds(&pane_a, 0),
            header_bounds(&pane_a, 8),
            header_bounds(&pane_b, 0),
        )
    });
    let (padding_x, padding_y, border_width) = vcx.read(|cx| {
        let blocks = &cx
            .global::<ThemeManager>()
            .current_arc()
            .markdown_style
            .blocks;
        (
            blocks.table_cell_padding_x.max(12.0),
            blocks.table_cell_padding_y.max(8.0),
            blocks.table_border_width.max(0.0),
        )
    });
    let host_a_after = vcx
        .debug_bounds("table-horizontal-scroll")
        .expect("pane A table host after sticky jump");
    assert!(
        (f32::from(pane_a_header0.top())
            - (f32::from(host_a_after.top()) + border_width + padding_y))
            .abs()
            < 2.0,
        "Pane A must finish with row zero aligned at the table viewport: header={pane_a_header0:?}, host={host_a_after:?}"
    );
    assert!(
        (f32::from(pane_a_header8.left()) - (sticky_cell_left + padding_x)).abs() < 1.0,
        "Pane A's horizontal X must survive Pane B's wheel event: sticky_x={sticky_cell_left}, padding={padding_x}, header={pane_a_header8:?}"
    );
    assert!(
        pane_b_header_after.left() < pane_b_header_before.left() - px(50.0),
        "Pane B's pure horizontal wheel event must still scroll Pane B: before={pane_b_header_before:?}, after={pane_b_header_after:?}"
    );
    assert!(
        vcx.debug_bounds("sticky-table-header").is_none(),
        "Pane A's sticky jump must complete and reveal the real header"
    );
}

/// Clicking the sticky header of an editable table in Split mode should return to top, preserve horizontal position, and accept real text input.
#[gpui::test]
fn p1_01_editable_split_sticky_click_focuses_header_and_preserves_x(cx: &mut TestAppContext) {
    let source = wide_long_table_doc(120, 20);
    let (_dir, view, vcx) = open_markdown_in_mode(&source, MarkdownViewMode::Split, cx);
    assert_sticky_click_keeps_horizontal_scroll(&view, vcx, true);

    let header_cell = vcx.read(|cx| {
        first_table_entity(view.read(cx), cx)
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("table runtime")
            .header[19]
            .clone()
    });
    let before = vcx.read(|cx| header_cell.read(cx).display_text().to_owned());
    vcx.simulate_keystrokes("z");
    settle_view(vcx, &view);
    let after = vcx.read(|cx| header_cell.read(cx).display_text().to_owned());
    assert_ne!(
        after, before,
        "Split header cell must accept keyboard input"
    );
    assert!(
        after.contains('z'),
        "typed text must reach the clicked header: {after:?}"
    );
}

/// Both the disabled setting and a single body row must keep the sticky header inactive.
#[gpui::test]
fn p1_03_sticky_header_disabled_and_small_table_ineligible(cx: &mut TestAppContext) {
    let long_source = long_table_doc(120);
    let (_dir, long_view, long_vcx) =
        open_markdown_in_mode(&long_source, MarkdownViewMode::Preview, cx);
    long_vcx.simulate_resize(size(px(900.0), px(520.0)));
    long_vcx.update(|_window, cx| {
        let mut settings = cx.global::<MarkdownEditorSettings>().state.clone();
        settings.sticky_table_headers = false;
        MarkdownEditorSettings::set(settings, cx);
    });
    settle_view(long_vcx, &long_view);
    scroll_by(long_vcx, 450.0, 250.0, 0.0, -500.0);
    settle_view(long_vcx, &long_view);
    assert!(long_vcx.debug_bounds("sticky-table-header").is_none());

    let tiny = "# Small table\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\nBelow the table.\n";
    let (_tiny_dir, tiny_view, tiny_vcx) =
        open_markdown_in_mode(tiny, MarkdownViewMode::Preview, cx);
    tiny_vcx.simulate_resize(size(px(900.0), px(400.0)));
    settle_view(tiny_vcx, &tiny_view);
    scroll_by(tiny_vcx, 450.0, 200.0, 0.0, -100.0);
    settle_view(tiny_vcx, &tiny_view);
    assert!(
        tiny_vcx.debug_bounds("sticky-table-header").is_none(),
        "one body row is below sticky eligibility threshold"
    );
}
