// @author kongweiguang

//! 真实 GPUI 表格切片键鼠回归：滚动编辑、IME/选区、跨切片 Tab 与宽表列揭示，
//! 验证焦点目标始终留在视口内、焦点切换不重置切片内滚动锚点且未变切片不重测。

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

/// 初始化真实快捷键绑定与共享全局，确保 `tab` 走应用相同的 IndentBlock/表格步进动作。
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
    /// 仅承载 MarkdownView 提供真实窗口绘制与事件分发，不引入额外滚动容器。
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

/// 经统一插件工厂打开临时 Markdown 并挂入真实 GPUI 测试窗口。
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

/// 连续绘制若干帧并消费延后聚焦/几何探针，模拟真实应用帧循环。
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

/// 构造可选前导段落的表格；返回源码与表头所在 0-based 行号，供精确 GoToLine 定位。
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

/// 找到当前已物化的表格块，确保测试针对真实原生表格实体而非独立模拟块。
fn table_block(view: &MarkdownView, cx: &App) -> Entity<Block> {
    view.tree()
        .visible_blocks()
        .iter()
        .find(|visible| visible.entity.read(cx).kind() == BlockKind::Table)
        .expect("table block")
        .entity
        .clone()
}

/// 返回当前表格的列比例，用来区分内容改动是否确实改变了自动列宽。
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

/// 读取目标视觉行/列已物化单元格；表头为视觉行 0，表体从 1 开始。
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

/// 通过真实滚轮事件把目标单元格滚入视口舒适区，避免用私有滚动状态直达结果。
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

/// 把已渲染单元格放到视口底部附近，保留下一行在折线下以复现跨切片 Tab 揭示场景。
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

/// 检查单元格完整落在当前渲染列视口内，作为“目标可见”而非仅焦点保留的判据。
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

/// 明确替换整格文本，避免折叠光标下的 `None` 选区把回归标记插入旧文本并改变列宽。
fn replace_cell_text(vcx: &mut VisualTestContext, cell: &Entity<Block>, text: &'static str) {
    vcx.update(|_window, cx| {
        cell.update(cx, |block, cx| {
            let current_len = block.display_text().len();
            block.replace_text_in_visible_range(0..current_len, text, None, false, cx);
        });
    });
}

/// 真实鼠标点击单元格文本中心，触发指针选区、聚焦事件与列表焦点行保活更新。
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

/// 检查单元格文本输入焦点确实落入目标单元格，确认 Tab/鼠标未把焦点留在旧格。
fn assert_cell_focused(vcx: &mut VisualTestContext, cell: &Entity<Block>, context: &str) {
    let focused = vcx.update(|window, cx| cell.read(cx).focus_handle.is_focused(window));
    assert!(focused, "{context}: target cell must own keyboard focus");
}

/// 滚轮滚入表格切片后，真实点击/输入/选区与 IME 提交都必须保持目标单元格可见、
/// 切片内滚动锚点不被聚焦替换重置，并只重测目标切片行。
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

/// 宽度变化的单格编辑必须重分配列比例，并重测对应表格切片而非只更新目标行。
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

/// 滚动到第 80 行并编辑后，真实 Tab 跨切片进入第 81 行首列：目标必须物化聚焦、
/// 视口滚入第二切片且不回到顶部，阅读锚点停留在目标行附近。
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

/// 宽表超出行宽时，Tab 进入右侧离屏列必须做横向揭示使焦点列回到表格视口内，
/// 同时保持纵向滚动位置与未变行重测计数不变。
#[gpui::test]
fn tab_to_offscreen_table_column_reveals_target_horizontally_without_vertical_jump(
    cx: &mut TestAppContext,
) {
    // 使用真实多列表格触发横向溢出（单列长词现在自动折行贴合视口）。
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
    // 逐步 Tab 到最右侧离屏列，确保每次聚焦投递与横向揭示都平稳完成。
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

/// 构造与实机同量级的大表格夹具（超过 64 KiB 分帧安装阈值，360 行 6 列并带代码块与长行）。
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

/// 逐字符模拟真实输入并在每次提交后绘制多帧，覆盖后台投影完成与表格行高重测期间的多帧稳定性。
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

/// 实机 D11 时序回归：GoToLine 后仅绘制一帧，行级 settle 尚未完成时立即点击并编辑
/// 第 80 行末格；聚焦句柄替换不得让收缩后的 ListState 高度夹取滚动而跳到后续切片。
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
    // 只绘制一帧，刻意保留尚未完成的行级 settle，再模拟真实用户立即点击边界行。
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

/// 实机 D9 同构回归：跳转第 87 行（第 80 行尾切片末格）后点击输入多帧，
/// 视口在 Tab 前不得跳到后续切片，Tab 到第 81 行后目标仍须可见且数据正确。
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
    // 多帧等待后台投影安装与布局稳定，复现实机输入后 350ms/1800ms 的观察。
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
