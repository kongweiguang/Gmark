// @author kongweiguang

//! Real GPUI table-slice keyboard/mouse regression: scroll editing, IME/selection, cross-slice Tab, and wide-table column reveal,
//! verifying the focus target always stays in the viewport, focus switches do not reset the in-slice scroll anchor, and unchanged slices are not re-measured.

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    Block, BlockKind, MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory,
    MarkdownView, SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_ui::actions::install_keybindings;
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::DocumentOpenRequest;
use gpui::{
    App, Bounds, CompositionEnd, Context, Entity, EntityInputHandler, IntoElement, Modifiers,
    ParentElement as _, Pixels, Render, ScrollDelta, ScrollEvent, Styled, TestAppContext,
    VisualTestContext, Window, div, point, px, size,
};
use tempfile::TempDir;

/// Initializes real key bindings and shared globals so `tab` takes the same IndentBlock/table-step actions as the application.
fn init_globals(cx: &mut App) {
    install_keybindings(cx, &Default::default());
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

struct Host(Entity<MarkdownView>);

impl Render for Host {
    /// Carries only the MarkdownView to provide real window painting and event dispatch, introducing no extra scroll containers.
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

/// Opens a temporary Markdown through the unified plugin factory and mounts it into a real GPUI test window.
fn open_markdown<'a>(
    content: &str,
    cx: &'a mut TestAppContext,
) -> (TempDir, Entity<MarkdownView>, &'a mut VisualTestContext) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("table-slice-focus.md");
    std::fs::write(&path, content).expect("write fixture");
    cx.update(init_globals);
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let view = cx.update(|cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown")
            .markdown_view()
            .clone()
    });
    let host = view.clone();
    let (_, vcx) = cx.add_window_view(|_, _| Host(host));
    vcx.run_until_parked();
    (dir, view, vcx)
}

/// Draws several consecutive frames and consumes deferred focus/geometry probes, simulating the real application frame loop.
fn render_frames(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>, frames: usize) {
    for _ in 0..frames {
        vcx.update(|window, cx| {
            view.update(cx, |_, cx| cx.notify());
            window.refresh();
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();
    }
}

/// Builds a table with optional leading paragraphs; returns the source and the 0-based line number of the header for precise GoToLine positioning.
fn table_source(prefix_paragraphs: usize, rows: usize) -> (String, usize) {
    let mut source = String::new();
    for index in 0..prefix_paragraphs {
        source.push_str(&format!(
            "Paragraph {index} before the giant table keeps the virtual window away from table slices.\n\n"
        ));
    }
    let header_line = source.lines().count();
    source.push_str("| ID | Name | Value | Extra |\n| --- | --- | --- | --- |\n");
    for row in 1..=rows {
        source.push_str(&format!(
            "| {row} | Row-{row:03} | Value-{row:04} | Extra-{row} |\n"
        ));
    }
    (source, header_line)
}

/// Finds the currently materialized table block, ensuring tests target the real native table entity rather than a standalone mock block.
fn table_block(view: &MarkdownView, cx: &App) -> Entity<Block> {
    view.tree()
        .visible_blocks()
        .iter()
        .find(|visible| visible.entity.read(cx).kind() == BlockKind::Table)
        .expect("table block")
        .entity
        .clone()
}

/// Returns the current table's column ratios, used to tell whether a content change actually altered the automatic column widths.
fn table_column_fractions(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>) -> Vec<f32> {
    vcx.read(|cx| {
        table_block(view.read(cx), cx)
            .read(cx)
            .table_column_layout
            .as_ref()
            .expect("resolved table column layout")
            .fractions()
    })
}

/// Reads the materialized cell at the target visual row/column; the header is visual row 0 and body rows start at 1.
fn table_cell(view: &MarkdownView, row: usize, column: usize, cx: &App) -> Entity<Block> {
    let table = table_block(view, cx);
    let table_ref = table.read(cx);
    let runtime = table_ref.table_runtime.as_ref().expect("table runtime");
    if row == 0 {
        runtime.header[column].clone()
    } else {
        runtime.rows[row - 1][column].clone()
    }
}

/// Scrolls the target cell into the viewport comfort zone through real wheel events, avoiding reaching the result directly via private scroll state.
fn scroll_cell_into_view(
    vcx: &mut VisualTestContext,
    view: &Entity<MarkdownView>,
    cell: &Entity<Block>,
) -> Bounds<Pixels> {
    for _ in 0..100 {
        let (cell_bounds, viewport) = vcx.read(|cx| {
            (
                cell.read(cx).last_bounds,
                view.read(cx).rendered_viewport_bounds(),
            )
        });
        if let Some(bounds) = cell_bounds
            && bounds.top() >= viewport.top() + px(60.0)
            && bounds.top() <= viewport.top() + px(220.0)
            && bounds.bottom() <= viewport.bottom() - px(60.0)
        {
            return bounds;
        }
        let at = viewport.center();
        vcx.simulate_event(ScrollEvent {
            position: at,
            delta: ScrollDelta::Lines(point(0.0, -2.0)),
            modifiers: Modifiers::none(),
            ..Default::default()
        });
        render_frames(vcx, view, 2);
    }
    panic!("target table cell did not enter the viewport via wheel scrolling");
}

/// Places the rendered cell near the viewport bottom with the next row below the fold, reproducing the cross-slice Tab reveal scenario.
fn place_cell_near_bottom(
    vcx: &mut VisualTestContext,
    view: &Entity<MarkdownView>,
    cell: &Entity<Block>,
) {
    render_frames(vcx, view, 2);
    let (offset_y, cell_bounds, viewport) = vcx.read(|cx| {
        (
            view.read(cx).rendered_scroll_offset_y(),
            cell.read(cx).last_bounds.expect("cell bounds"),
            view.read(cx).rendered_viewport_bounds(),
        )
    });
    let desired_bottom = viewport.bottom() - px(48.0);
    let target_y = offset_y + (f32::from(desired_bottom) - f32::from(cell_bounds.bottom()));
    vcx.update(|_window, cx| {
        view.read(cx)
            .rendered_scroll_handle()
            .set_offset(point(px(0.0), px(target_y)));
    });
    render_frames(vcx, view, 4);
}

/// Checks the cell fully lands inside the current rendered-column viewport, as the criterion for "target visible" rather than mere focus retention.
fn assert_cell_visible_in_viewport(
    vcx: &VisualTestContext,
    view: &Entity<MarkdownView>,
    cell: &Entity<Block>,
    context: &str,
) {
    let (bounds, viewport) = vcx.read(|cx| {
        (
            cell.read(cx)
                .last_bounds
                .unwrap_or_else(|| panic!("{context}: missing cell bounds")),
            view.read(cx).rendered_viewport_bounds(),
        )
    });
    assert!(
        bounds.top() >= viewport.top() - px(1.0) && bounds.bottom() <= viewport.bottom() + px(1.0),
        "{context}: target cell {bounds:?} must stay visible inside viewport {viewport:?}"
    );
}

/// Explicitly replaces the whole cell text, avoiding a `None` selection under a collapsed cursor inserting the regression marker into old text and changing column widths.
fn replace_cell_text(vcx: &mut VisualTestContext, cell: &Entity<Block>, text: &'static str) {
    vcx.update(|_window, cx| {
        cell.update(cx, |block, cx| {
            let current_len = block.display_text().len();
            block.replace_text_in_visible_range(0..current_len, text, None, false, cx);
        });
    });
}

/// Real mouse click on the cell text center, triggering pointer selection, focus events, and the list focus-row keep-alive update.
fn click_cell(
    vcx: &mut VisualTestContext,
    view: &Entity<MarkdownView>,
    cell: &Entity<Block>,
) -> Bounds<Pixels> {
    let bounds = vcx
        .read(|cx| cell.read(cx).last_bounds)
        .expect("clickable cell bounds");
    vcx.simulate_click(bounds.center(), Modifiers::none());
    render_frames(vcx, view, 4);
    bounds
}

/// Checks the cell text input focus really lands in the target cell, confirming Tab/mouse did not leave focus in the old cell.
fn assert_cell_focused(vcx: &mut VisualTestContext, cell: &Entity<Block>, context: &str) {
    let focused = vcx.update(|window, cx| cell.read(cx).focus_handle.is_focused(window));
    assert!(focused, "{context}: target cell must own keyboard focus");
}

/// After wheel-scrolling into a table slice, real click/input/selection and IME commits must keep the target cell visible,
/// the in-slice scroll anchor must not be reset by focus replacement, and only the target slice rows are re-measured.
#[gpui::test]
fn clicking_editing_ime_and_selection_in_scrolled_table_slice_keep_cell_visible(
    cx: &mut TestAppContext,
) {
    let (source, _) = table_source(12, 120);
    let (_dir, view, vcx) = open_markdown(&source, cx);
    vcx.simulate_resize(size(px(1200.0), px(800.0)));
    vcx.update(|window, _| {
        window.activate_window();
    });
    render_frames(vcx, &view, 3);
    let cell10 = vcx.read(|cx| table_cell(view.read(cx), 10, 2, cx));
    let _ = scroll_cell_into_view(vcx, &view, &cell10);
    let offset_before = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    let remeasure_before = vcx.read(|cx| view.read(cx).rendered_remeasure_row_count());
    assert!(
        offset_before < -100.0,
        "fixture must be scrolled into the table slice before clicking"
    );

    let _ = click_cell(vcx, &view, &cell10);
    assert_cell_focused(vcx, &cell10, "mouse click");
    assert_eq!(
        vcx.read(|cx| view.read(cx).active_block_id()),
        Some(cell10.entity_id())
    );
    let offset_after_click = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    assert!(
        (offset_after_click - offset_before).abs() < 1.0,
        "focusing a visible table cell must not reset the slice scroll anchor: {offset_before} -> {offset_after_click}"
    );
    assert_eq!(
        vcx.read(|cx| view.read(cx).rendered_remeasure_row_count()),
        remeasure_before,
        "focus-only change must not remeasure any table slice"
    );
    assert_cell_visible_in_viewport(vcx, &view, &cell10, "after click");

    let column_fractions_before_edit = table_column_fractions(vcx, &view);
    replace_cell_text(vcx, &cell10, "Z");
    render_frames(vcx, &view, 4);
    let column_fractions_after_edit = table_column_fractions(vcx, &view);
    assert_eq!(
        column_fractions_after_edit, column_fractions_before_edit,
        "short replacement must preserve the resolved column widths"
    );
    let cell_text = vcx.read(|cx| cell10.read(cx).display_text().to_owned());
    assert!(
        cell_text.contains('Z'),
        "typed marker must reach table cell: {cell_text:?}"
    );
    assert!(vcx.read(|cx| view.read(cx).document().text()).contains('Z'));
    let offset_after_type = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    assert!(
        (offset_after_type - offset_after_click).abs() < 1.0,
        "typing in a visible table cell must preserve the viewport: {offset_after_click} -> {offset_after_type}"
    );
    assert_eq!(
        vcx.read(|cx| view.read(cx).rendered_remeasure_row_count()),
        remeasure_before + 1,
        "one cell edit must remeasure only its target table slice row"
    );
    assert_cell_visible_in_viewport(vcx, &view, &cell10, "after typing");

    let before_selection_remeasure = vcx.read(|cx| view.read(cx).rendered_remeasure_row_count());
    let before_selection_offset = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    let selection_bounds = vcx
        .read(|cx| cell10.read(cx).last_bounds)
        .expect("cell bounds after edit");
    vcx.simulate_click(
        point(
            selection_bounds.left() + px(2.0),
            selection_bounds.center().y,
        ),
        Modifiers::none(),
    );
    render_frames(vcx, &view, 3);
    assert!(
        (vcx.read(|cx| view.read(cx).rendered_scroll_offset_y()) - before_selection_offset).abs()
            < 1.0,
        "caret/selection click inside the active cell must not move the viewport"
    );
    assert_eq!(
        vcx.read(|cx| view.read(cx).rendered_remeasure_row_count()),
        before_selection_remeasure,
        "selection-only mouse click must not remeasure rows"
    );
    assert_cell_visible_in_viewport(vcx, &view, &cell10, "after selection click");

    let before_ime_remeasure = vcx.read(|cx| view.read(cx).rendered_remeasure_row_count());
    let before_ime_offset = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    vcx.update(|window, cx| {
        cell10.update(cx, |block, cx| {
            block.composition_started(window, cx);
            block.replace_and_mark_text_in_range(None, "zhong", None, window, cx);
            block.replace_text_in_range(None, "中", window, cx);
            block.composition_ended(CompositionEnd::Committed, window, cx);
        });
    });
    render_frames(vcx, &view, 4);
    assert!(
        vcx.read(|cx| view.read(cx).document().text())
            .contains('中')
    );
    let ime_cell_text = vcx.read(|cx| cell10.read(cx).display_text().to_owned());
    assert!(
        ime_cell_text.contains('中'),
        "IME commit must reach table cell: {ime_cell_text:?}"
    );
    let ime_remeasure_delta = vcx
        .read(|cx| view.read(cx).rendered_remeasure_row_count())
        .saturating_sub(before_ime_remeasure);
    assert!(
        (1..=6).contains(&ime_remeasure_delta),
        "IME preedit/commit must only remeasure finite target-slice steps, got {ime_remeasure_delta}"
    );
    assert!(
        (vcx.read(|cx| view.read(cx).rendered_scroll_offset_y()) - before_ime_offset).abs() < 1.0,
        "IME composition/commit must preserve the table slice viewport"
    );
    assert_cell_visible_in_viewport(vcx, &view, &cell10, "after IME commit");

    let saved = vcx.read(|cx| view.read(cx).serialize_view_state(cx));
    let anchor = saved
        .reading_anchor
        .and_then(|anchor| anchor.rendered)
        .expect("rendered reading anchor after table edit");
    let table_row = anchor.table_row.expect("table row anchor");
    assert!(
        (1..=30).contains(&table_row),
        "reading anchor must stay with the edited table row, got {table_row}"
    );
}

/// After scrolling to line 80 and editing, a real Tab crossing slices into the first column of line 81: the target must materialize with focus,
/// the viewport scrolls into the second slice without jumping back to the top, and the reading anchor stays near the target row.
#[gpui::test]
fn tab_across_table_slice_boundary_reveals_target_row_and_keeps_reading_anchor(
    cx: &mut TestAppContext,
) {
    let (source, header_line) = table_source(40, 120);
    let row80_line = header_line + 2 + (80 - 1);
    let (_dir, view, vcx) = open_markdown(&source, cx);
    vcx.simulate_resize(size(px(1200.0), px(800.0)));
    vcx.update(|window, _| {
        window.activate_window();
    });
    render_frames(vcx, &view, 3);
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(row80_line, None, cx);
        });
    });
    render_frames(vcx, &view, 8);
    let cell80 = vcx.read(|cx| table_cell(view.read(cx), 80, 3, cx));
    place_cell_near_bottom(vcx, &view, &cell80);
    assert_cell_visible_in_viewport(vcx, &view, &cell80, "before clicking row 80");

    let offset_before_click = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    let remeasure_before_click = vcx.read(|cx| view.read(cx).rendered_remeasure_row_count());
    let _ = click_cell(vcx, &view, &cell80);
    assert_cell_focused(vcx, &cell80, "row 80 click");
    let offset_after_click = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    assert!(
        (offset_after_click - offset_before_click).abs() < 2.0,
        "clicking row 80 near the slice bottom must keep its viewport anchor: {offset_before_click} -> {offset_after_click}"
    );
    assert_eq!(
        vcx.read(|cx| view.read(cx).rendered_remeasure_row_count()),
        remeasure_before_click,
        "focusing row 80 must not remeasure table slices"
    );
    assert_cell_visible_in_viewport(vcx, &view, &cell80, "after clicking row 80");

    let column_fractions_before_edit = table_column_fractions(vcx, &view);
    replace_cell_text(vcx, &cell80, "TAB80");
    render_frames(vcx, &view, 4);
    let column_fractions_after_edit = table_column_fractions(vcx, &view);
    assert_eq!(
        column_fractions_after_edit, column_fractions_before_edit,
        "short replacement must preserve the resolved column widths"
    );
    let text80 = vcx.read(|cx| cell80.read(cx).display_text().to_owned());
    assert!(
        text80.contains("TAB80"),
        "row 80 marker must stay in its cell: {text80:?}"
    );
    assert_eq!(
        vcx.read(|cx| view.read(cx).rendered_remeasure_row_count()),
        remeasure_before_click + 1,
        "editing row 80 must remeasure only its slice row"
    );
    assert_cell_visible_in_viewport(vcx, &view, &cell80, "after editing row 80");

    let offset_before_tab = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    let remeasure_before_tab = vcx.read(|cx| view.read(cx).rendered_remeasure_row_count());
    vcx.simulate_keystrokes("tab");
    render_frames(vcx, &view, 6);
    let cell81 = vcx.read(|cx| table_cell(view.read(cx), 81, 0, cx));
    assert_eq!(
        vcx.read(|cx| view.read(cx).active_block_id()),
        Some(cell81.entity_id()),
        "Tab at row 80 Extra must advance to row 81 first column"
    );
    assert_cell_focused(vcx, &cell81, "row 81 after Tab");
    assert_eq!(
        vcx.read(|cx| view.read(cx).rendered_remeasure_row_count()),
        remeasure_before_tab,
        "focus-only Tab across slices must not remeasure rows"
    );
    let top_after_tab = vcx.read(|cx| view.read(cx).rendered_list_state().logical_scroll_top());
    assert!(
        top_after_tab.item_ix >= 40,
        "viewport must land on the second table slice row, got {top_after_tab:?}"
    );
    let offset_after_tab = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    assert!(
        offset_after_tab < -1000.0 && offset_after_tab <= offset_before_tab + 0.5,
        "Tab across the slice boundary must stay near row 81 instead of jumping to top: {offset_before_tab} -> {offset_after_tab}, top={top_after_tab:?}"
    );
    assert_cell_visible_in_viewport(vcx, &view, &cell81, "after Tab to row 81");

    replace_cell_text(vcx, &cell81, "TAB81");
    render_frames(vcx, &view, 4);
    let text81 = vcx.read(|cx| cell81.read(cx).display_text().to_owned());
    assert!(
        text81.contains("TAB81"),
        "row 81 marker must stay in its cell: {text81:?}"
    );
    let document_text = vcx.read(|cx| view.read(cx).document().text());
    assert!(document_text.contains("TAB80") && document_text.contains("TAB81"));
    assert_eq!(
        vcx.read(|cx| view.read(cx).rendered_remeasure_row_count()),
        remeasure_before_tab + 1,
        "editing row 81 must remeasure only its target slice row"
    );
    assert_cell_visible_in_viewport(vcx, &view, &cell81, "after editing row 81");

    let saved = vcx.read(|cx| view.read(cx).serialize_view_state(cx));
    let anchor = saved
        .reading_anchor
        .and_then(|anchor| anchor.rendered)
        .expect("rendered reading anchor after cross-slice Tab");
    let table_row = anchor.table_row.expect("table row anchor");
    assert!(
        (60..=120).contains(&table_row),
        "reading anchor must stay near row 81 after cross-slice edit, got {table_row}"
    );
}

/// Builds a large-table fixture at production-machine scale (exceeding the 64 KiB chunked-install threshold, 360 rows x 6 columns with code spans and long lines).
fn boundary_table_source() -> (String, usize) {
    let mut source = String::from(
        "<!-- @author kongweiguang -->\n# Giant table and blocks\n\nTop paragraph before gigantic content: GIANT_TOP_MARKER.\n\n| ID | Name | Value | Flag | Note | Extra |\n| --- | --- | --- | --- | --- | --- |\n",
    );
    for row in 1..=360 {
        source.push_str(&format!(
            "| {row} | Row-{row:03} | Value-0123456789 | true | Giant table row content for bounded virtualization {row} | Extra column {row} |\n"
        ));
    }
    source.push_str("\n```text\n");
    for line in 1..=280 {
        source.push_str(&format!(
            "code line {line} - bounded rendering verification for giant code block\n"
        ));
    }
    source.push_str("```\n\nLONG_LINE_START ");
    source.push_str(&"0123456789abcdefghij".repeat(220));
    source.push_str(" LONG_LINE_END\n\n");
    let row80_line = source
        .lines()
        .position(|line| line.starts_with("| 80 |"))
        .expect("row 80 line");
    (source, row80_line)
}

/// Simulates real input character by character, drawing multiple frames after each commit, covering multi-frame stability during background projection completion and table row-height re-measurement.
fn insert_cell_text_in_frames(
    vcx: &mut VisualTestContext,
    view: &Entity<MarkdownView>,
    cell: &Entity<Block>,
    text: &str,
) {
    for ch in text.chars() {
        let ch = ch.to_string();
        vcx.update(|window, cx| {
            cell.update(cx, |block, cx| {
                block.replace_text_in_range(None, &ch, window, cx);
            });
        });
        render_frames(vcx, view, 3);
        assert_cell_visible_in_viewport(vcx, view, cell, "while typing table cell");
    }
}

/// Production-machine D11 timing regression: after GoToLine, draw only one frame, then immediately click and edit the last cell of line 80
/// before row-level settle completes; focus-handle replacement must not let the shrunken ListState height clamp the scroll and jump to a later slice.
#[gpui::test]
fn boundary_row80_click_while_line_settle_pending_keeps_viewport(cx: &mut TestAppContext) {
    let (source, row80_line) = boundary_table_source();
    let (_dir, view, vcx) = open_markdown(&source, cx);
    vcx.simulate_resize(size(px(1200.0), px(800.0)));
    vcx.update(|window, _| {
        window.activate_window();
    });
    render_frames(vcx, &view, 3);
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(row80_line, None, cx);
        });
    });
    // Draw only one frame, deliberately keeping the unfinished row-level settle, then simulate a real user immediately clicking the boundary row.
    render_frames(vcx, &view, 1);
    let cell80 = vcx.read(|cx| table_cell(view.read(cx), 80, 5, cx));
    let click_bounds = vcx
        .read(|cx| cell80.read(cx).last_bounds)
        .expect("row 80 cell must be laid out after GoToLine frame");
    let offset_before_click = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    vcx.simulate_click(click_bounds.center(), Modifiers::none());
    render_frames(vcx, &view, 4);
    assert_cell_focused(vcx, &cell80, "row 80 last cell click with pending settle");
    assert_cell_visible_in_viewport(
        vcx,
        &view,
        &cell80,
        "after clicking row 80 with pending settle",
    );
    let offset_after_click = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    assert!(
        offset_after_click > offset_before_click - 120.0,
        "clicking row 80 must not jump to a later slice: {offset_before_click} -> {offset_after_click}"
    );

    replace_cell_text(vcx, &cell80, "D8TAB80");
    render_frames(vcx, &view, 4);
    let text80 = vcx.read(|cx| cell80.read(cx).display_text().to_owned());
    assert!(
        text80.contains("D8TAB80"),
        "row 80 marker must land in the clicked cell: {text80:?}"
    );
    assert_cell_visible_in_viewport(vcx, &view, &cell80, "after typing row 80 marker");
    let offset_after_typing = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    assert!(
        (offset_after_typing - offset_after_click).abs() < 2.0,
        "typing row 80 must keep its stable viewport anchor: {offset_after_click} -> {offset_after_typing}"
    );
}

/// Production-machine D9 isomorphic regression: after jumping to line 87 (the last cell of the tail slice at line 80) and clicking to type across frames,
/// the viewport must not jump to later slices before Tab; after Tab reaches line 81 the target must still be visible with correct data.
#[gpui::test]
fn boundary_row80_typing_across_frames_keeps_viewport_before_and_after_tab(
    cx: &mut TestAppContext,
) {
    let (source, row80_line) = boundary_table_source();
    assert!(
        source.len() > 64 * 1024,
        "fixture must exceed staged install threshold, got {} bytes",
        source.len()
    );
    let (_dir, view, vcx) = open_markdown(&source, cx);
    vcx.simulate_resize(size(px(1200.0), px(800.0)));
    vcx.update(|window, _| {
        window.activate_window();
    });
    render_frames(vcx, &view, 3);
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(row80_line, None, cx);
        });
    });
    render_frames(vcx, &view, 8);

    let cell80 = vcx.read(|cx| table_cell(view.read(cx), 80, 5, cx));
    assert_cell_visible_in_viewport(vcx, &view, &cell80, "after jumping to row 80");
    let offset_after_jump = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    let _ = click_cell(vcx, &view, &cell80);
    assert_cell_focused(vcx, &cell80, "row 80 last cell click");
    assert_cell_visible_in_viewport(vcx, &view, &cell80, "after clicking row 80 last cell");
    let offset_after_click = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    assert!(
        (offset_after_click - offset_after_jump).abs() < 2.0,
        "clicking visible row 80 must not jump viewport: {offset_after_jump} -> {offset_after_click}"
    );

    insert_cell_text_in_frames(vcx, &view, &cell80, "D8TAB80");
    let text80 = vcx.read(|cx| cell80.read(cx).display_text().to_owned());
    assert!(
        text80.contains("D8TAB80"),
        "row 80 marker must land in the edited cell: {text80:?}"
    );
    // Wait multiple frames for background projection installation and layout to stabilize, reproducing the 350ms/1800ms observations after typing on the production machine.
    for round in 0..3 {
        render_frames(vcx, &view, 4);
        assert_cell_visible_in_viewport(
            vcx,
            &view,
            &cell80,
            &format!("before Tab settle round {round}"),
        );
        let offset = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
        assert!(
            (offset - offset_after_click).abs() < 2.0,
            "typing row 80 across frames must keep viewport offset: {offset_after_click} -> {offset} (round {round})"
        );
    }
    let anchor_before_tab = vcx
        .read(|cx| view.read(cx).serialize_view_state(cx))
        .reading_anchor
        .and_then(|anchor| anchor.rendered)
        .and_then(|anchor| anchor.table_row)
        .expect("table row anchor before Tab");
    assert!(
        (60..=90).contains(&anchor_before_tab),
        "reading anchor must stay near row 80 before Tab, got {anchor_before_tab}"
    );
    let offset_before_tab = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    let cell81 = vcx.read(|cx| table_cell(view.read(cx), 81, 0, cx));
    vcx.simulate_keystrokes("tab");
    render_frames(vcx, &view, 6);
    assert_eq!(
        vcx.read(|cx| view.read(cx).active_block_id()),
        Some(cell81.entity_id()),
        "Tab at row 80 last column must focus row 81 first column"
    );
    assert_cell_focused(vcx, &cell81, "row 81 first cell after Tab");
    assert_cell_visible_in_viewport(vcx, &view, &cell81, "after Tab to row 81");
    let offset_after_tab = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
    assert!(
        offset_after_tab <= offset_before_tab + 0.5,
        "Tab across slice boundary must not jump back toward top: {offset_before_tab} -> {offset_after_tab}"
    );

    insert_cell_text_in_frames(vcx, &view, &cell81, "D8TAB81");
    let text81 = vcx.read(|cx| cell81.read(cx).display_text().to_owned());
    assert!(
        text81.contains("D8TAB81"),
        "row 81 marker must land in the tabbed cell: {text81:?}"
    );
    assert_cell_visible_in_viewport(vcx, &view, &cell81, "after typing row 81");
    let document_text = vcx.read(|cx| view.read(cx).document().text());
    assert!(
        document_text.contains("D8TAB80") && document_text.contains("D8TAB81"),
        "both edited cells must persist in the document"
    );
    let anchor_after_tab = vcx
        .read(|cx| view.read(cx).serialize_view_state(cx))
        .reading_anchor
        .and_then(|anchor| anchor.rendered)
        .and_then(|anchor| anchor.table_row)
        .expect("table row anchor after Tab");
    assert!(
        (60..=140).contains(&anchor_after_tab),
        "reading anchor must stay near row 81 after Tab edit, got {anchor_after_tab}"
    );
}

#[path = "table_slice_focus_scroll/width_redistribution.rs"]
mod width_redistribution;
