// @author kongweiguang

use super::*;

/// A single-cell edit that changes width must redistribute column ratios and re-measure the corresponding table slice instead of only updating the target row.
#[gpui::test]
fn width_changing_table_cell_edit_remeasures_table_slices(cx: &mut TestAppContext) {
    let (source, _) = table_source(12, 120);
    let (_dir, view, vcx) = open_markdown(&source, cx);
    vcx.simulate_resize(size(px(1200.0), px(800.0)));
    vcx.update(|window, _| {
        window.activate_window();
    });
    render_frames(vcx, &view, 3);
    let cell10 = vcx.read(|cx| table_cell(view.read(cx), 10, 2, cx));
    let _ = scroll_cell_into_view(vcx, &view, &cell10);
    let before_fractions = table_column_fractions(vcx, &view);
    let remeasure_before = vcx.read(|cx| view.read(cx).rendered_remeasure_row_count());

    replace_cell_text(
        vcx,
        &cell10,
        "A deliberately long cell value that must redistribute the automatic table columns",
    );
    render_frames(vcx, &view, 4);

    let after_fractions = table_column_fractions(vcx, &view);
    assert!(
        before_fractions
            .iter()
            .zip(&after_fractions)
            .any(|(before, after)| (before - after).abs() > 0.01),
        "a wider cell must redistribute the resolved column widths: before={before_fractions:?}, after={after_fractions:?}"
    );
    assert_eq!(
        vcx.read(|cx| view.read(cx).rendered_remeasure_row_count()),
        remeasure_before + 3,
        "a width-changing edit must remeasure both affected table slice rows"
    );
}

/// When a wide table exceeds the row width, Tab into a right off-screen column must reveal it horizontally so the focused column returns inside the table viewport,
/// while keeping the vertical scroll position and unchanged-row re-measure counts constant.
#[gpui::test]
fn tab_to_offscreen_table_column_reveals_target_horizontally_without_vertical_jump(
    cx: &mut TestAppContext,
) {
    // Uses a real multi-column table to trigger horizontal overflow (single-column long words now wrap automatically to fit the viewport).
    const COLS: usize = 18;
    let header: String = (0..COLS).map(|c| format!(" C{c} |")).collect();
    let sep: String = (0..COLS).map(|_| " --- |").collect();
    let mut source = format!("|{header}\n|{sep}\n");
    for row in 1..=10 {
        let cells: String = (0..COLS).map(|c| format!(" R{row}C{c} |")).collect();
        source.push_str(&format!("|{cells}\n"));
    }
    let (_dir, view, vcx) = open_markdown(&source, cx);
    vcx.simulate_resize(size(px(1200.0), px(800.0)));
    vcx.update(|window, _| {
        window.activate_window();
    });
    render_frames(vcx, &view, 3);
    let table = vcx.read(|cx| table_block(view.read(cx), cx));
    let surface = vcx
        .debug_bounds("table-surface")
        .expect("wide table surface bounds");
    let host = vcx
        .read(|cx| table.read(cx).last_bounds)
        .expect("wide table host bounds");
    assert!(
        surface.size.width > host.size.width + px(120.0),
        "fixture must horizontally overflow host: surface={:?}, host={:?}",
        surface.size.width,
        host.size.width
    );
    let cell0 = vcx.read(|cx| table_cell(view.read(cx), 3, 0, cx));
    let before_remeasure = vcx.read(|cx| view.read(cx).rendered_remeasure_row_count());
    let before_vertical = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    let _ = click_cell(vcx, &view, &cell0);
    assert_cell_focused(vcx, &cell0, "wide table first column");
    // Tab step by step to the rightmost off-screen column, ensuring each focus dispatch and horizontal reveal completes smoothly.
    for _ in 0..(COLS - 1) {
        vcx.simulate_keystrokes("tab");
        render_frames(vcx, &view, 3);
    }
    render_frames(vcx, &view, 4);
    let far_cell = vcx.read(|cx| table_cell(view.read(cx), 3, COLS - 1, cx));
    assert_eq!(
        vcx.read(|cx| view.read(cx).active_block_id()),
        Some(far_cell.entity_id()),
        "Tab across columns must focus the far right table column"
    );
    assert_cell_focused(vcx, &far_cell, "wide table far column");
    assert_eq!(
        vcx.read(|cx| view.read(cx).rendered_remeasure_row_count()),
        before_remeasure,
        "horizontal Tab focus must not remeasure rows"
    );
    let after_vertical = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    assert!(
        (after_vertical - before_vertical).abs() < 1.0,
        "horizontal reveal must not move the vertical viewport: {before_vertical} -> {after_vertical}"
    );
    let far_bounds = vcx
        .read(|cx| far_cell.read(cx).last_bounds)
        .expect("focused wide table cell bounds");
    let host_bounds = vcx
        .read(|cx| table.read(cx).last_bounds)
        .expect("wide table host bounds after Tab");
    assert!(
        far_bounds.left() >= host_bounds.left() - px(1.0)
            && far_bounds.right() <= host_bounds.right() + px(1.0),
        "focused far column must be revealed inside table host: cell={far_bounds:?}, host={host_bounds:?}"
    );
}
