// @author kongweiguang

//! GitHub Issue #21 与 #22 端到端 GPUI 集成回归测试：
//! - #21：宽 Markdown 表格在 Live / Preview / Split 下收缩适应内容列宽并自动折行，
//!   连续长中文/长 URL/嵌套容器不越界裁切，缩放时重分配自动列宽且懒物化滚动零额外全表测量；
//! - #22：长表格滚动时显示吸顶表头（Live / Preview / Split），支持冷跳转续段、末行推起、
//!   横滚同步与多窗格隔离、点击吸顶表头回顶（Live 聚焦编辑、Preview 仅滚动）、
//!   以及设置关闭/小表/超高表头抑制。

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::markdown::table::{
    ResolvedTableLayout, TableLayoutMetrics, estimate_single_line_header_height,
};
use gmark_plugin_markdown::{
    Block, BlockEvent, BlockKind, MarkdownEditorSettings, MarkdownOpenOptions,
    MarkdownPluginFactory, MarkdownView, MarkdownViewMode, SharedMarkdownViewState,
    SharedRenderAssetManager, TableColumnLayout,
};
use gmark_ui::actions::install_keybindings;
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::DocumentOpenRequest;
use gpui::{
    App, Context, Entity, IntoElement, Modifiers, MouseButton, ParentElement as _, Render,
    ScrollDelta, ScrollEvent, Styled, TestAppContext, VisualTestContext, Window, div, point, px,
    size,
};
use tempfile::TempDir;

/// 复用应用默认快捷键与主题全局，保证布局、测量与吸顶浮层走真实渲染路径。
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
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

fn open_markdown_in_mode<'a>(
    source: &str,
    mode: MarkdownViewMode,
    cx: &'a mut TestAppContext,
) -> (TempDir, Entity<MarkdownView>, &'a mut VisualTestContext) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("table-width-sticky.md");
    std::fs::write(&path, source).expect("write fixture");
    cx.update(init_globals);
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let handle = cx.update(|cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown handle")
    });
    let view = handle.markdown_view().clone();
    cx.update(|cx| {
        view.update(cx, |v, cx| v.set_view_mode(mode, cx));
    });
    let view_for_window = view.clone();
    let (_, vcx) = cx.add_window_view(move |_window, _cx| Host(view_for_window));
    (dir, view, vcx)
}

fn render_frames(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>, count: usize) {
    for _ in 0..count {
        vcx.update(|_window, cx| view.update(cx, |_, cx| cx.notify()));
        vcx.refresh().expect("refresh");
        vcx.run_until_parked();
    }
}

fn first_table_entity(view: &MarkdownView, cx: &App) -> Entity<Block> {
    view.tree()
        .visible_blocks()
        .iter()
        .find(|b| b.entity.read(cx).kind() == BlockKind::Table)
        .expect("table block")
        .entity
        .clone()
}

/// 返回视图中当前可见树上的所有表格实体。
fn table_entities(view: &MarkdownView, cx: &App) -> Vec<Entity<Block>> {
    view.tree()
        .visible_blocks()
        .iter()
        .filter(|block| block.entity.read(cx).kind() == BlockKind::Table)
        .map(|block| block.entity.clone())
        .collect()
}

/// 让 GPUI 自然完成通知、预绘制与待处理布局任务，最多推进两帧。
fn settle_view(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>) {
    vcx.update(|_window, cx| view.update(cx, |_, cx| cx.notify()));
    vcx.refresh().expect("refresh");
    vcx.run_until_parked();
    vcx.refresh().expect("refresh after parked tasks");
    vcx.run_until_parked();
}

/// 通过公开列比例构造宽度签名，覆盖列比例变化时的十分之一像素量化契约。
fn visible_width_signature(layout: &TableColumnLayout, content_width: f32) -> u64 {
    let widths = layout
        .fractions()
        .into_iter()
        .map(|fraction| fraction * content_width)
        .collect::<Vec<_>>();
    ResolvedTableLayout::compute_width_remeasure_key(content_width, &widths)
}

/// 发送真实 GPUI 滚轮输入，保持表格垂直与水平滚动走同一事件路径。
fn scroll_by(vcx: &mut VisualTestContext, x: f32, y: f32, delta_x: f32, delta_y: f32) {
    vcx.simulate_event(ScrollEvent {
        position: point(px(x), px(y)),
        delta: ScrollDelta::Pixels(point(px(delta_x), px(delta_y))),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        ..Default::default()
    });
}

/// 生成列数固定的长表格，供虚拟切片和横向滚动回归复用。
fn wide_long_table_doc(rows: usize, columns: usize) -> String {
    let header = (0..columns)
        .map(|column| format!(" C{column} |"))
        .collect::<String>();
    let separator = (0..columns).map(|_| " --- |").collect::<String>();
    let mut source = format!("|{header}\n|{separator}\n");
    for row in 1..=rows {
        let cells = (0..columns)
            .map(|column| format!(" R{row}C{column} |"))
            .collect::<String>();
        source.push_str(&format!("|{cells}\n"));
    }
    source.push_str("\nTrailing paragraph below long table.\n");
    source
}

fn issue_21_repro_doc_over_64k() -> String {
    let mut s = String::from(
        "# Issue 21 Reproduction\n\n\
| Requirement | Isocast-native design |\n\
| --- | --- |\n\
| Real-time face auto-crop | Native tracked camera (or auto-crop filter): open-weight face detector + tracker |\n\
| Human-only background removal | Native matte filter: learned person alpha mask + WGSL refinement/compositing |\n\
| Circular audio spectrum around face/avatar | Native FFT bands in the audio mixer, fed to a WGSL radial visualizer source/filter |\n\n",
    );
    while s.len() < 70_000 {
        s.push_str("Background paragraph padding for virtualized document testing across Live, Preview, and Split modes.\n\n");
    }
    s
}

/// Issue #21 原始两列表格在 >64 KiB 虚拟化文档的 Live / Preview / Split 下必须完整贴合容器宽度且自动折行。
#[gpui::test]
fn issue_21_two_column_table_fits_width_across_modes(cx: &mut TestAppContext) {
    let source = issue_21_repro_doc_over_64k();
    assert!(source.len() >= 70_000);

    for mode in [
        MarkdownViewMode::Live,
        MarkdownViewMode::Preview,
        MarkdownViewMode::Split,
    ] {
        let (_dir, view, vcx) = open_markdown_in_mode(&source, mode, cx);
        vcx.simulate_resize(size(px(900.0), px(720.0)));
        render_frames(vcx, &view, 5);

        let surface = vcx
            .debug_bounds("table-surface")
            .expect("table-surface bounds");
        let hscroll = vcx
            .debug_bounds("table-horizontal-scroll")
            .expect("table-horizontal-scroll bounds");
        assert!(
            surface.size.width <= hscroll.size.width + px(1.5),
            "mode={mode:?}: table must fit host width without right clipping: surface={:?}, host={:?}",
            surface.size.width,
            hscroll.size.width
        );
        assert!(
            surface.size.height >= px(120.0),
            "mode={mode:?}: wrapped two-column table should expand vertically, got {:?}",
            surface.size.height
        );

        let table = vcx.read(|cx| first_table_entity(view.read(cx), cx));
        let col0_text = vcx.read(|cx| {
            table.read(cx).table_runtime.as_ref().expect("runtime").rows[0][1]
                .read(cx)
                .display_text()
                .to_owned()
        });
        assert!(
            col0_text.contains("open-weight face detector + tracker"),
            "full cell text must remain intact: {col0_text:?}"
        );
    }
}

/// 连续长中文（>32 UTF-8 字节）与长 ASCII URL/标识符在窄窗内也必须折行适应容器，不得触发整表横滚膨胀。
#[gpui::test]
fn cjk_and_long_url_tables_wrap_instead_of_overflowing(cx: &mut TestAppContext) {
    let long_cjk = "这是一段没有任何空格的非常长连续中文描述用于验证表格不再因为字节长度大于三十二而被错误撑宽到四千像素";
    let long_url = "https://example.com/very/deep/path/segment/with/long_identifier_name_exceeding_sixty_four_bytes/index.html";
    let source = format!(
        "| 项目 | 详细说明 |\n\
| --- | --- |\n\
| 中文长句 | {long_cjk} |\n\
| 长链接 | `{long_url}` |\n"
    );

    let (_dir, view, vcx) = open_markdown_in_mode(&source, MarkdownViewMode::Live, cx);
    vcx.simulate_resize(size(px(760.0), px(680.0)));
    render_frames(vcx, &view, 5);

    let surface = vcx
        .debug_bounds("table-surface")
        .expect("table-surface bounds");
    let hscroll = vcx
        .debug_bounds("table-horizontal-scroll")
        .expect("table-horizontal-scroll bounds");
    assert!(
        surface.size.width <= hscroll.size.width + px(1.5),
        "CJK and long URL table must fit narrow host width: surface={:?}, host={:?}",
        surface.size.width,
        hscroll.size.width
    );
    let table = vcx.read(|cx| first_table_entity(view.read(cx), cx));
    let frac0 = vcx.read(|cx| {
        table
            .read(cx)
            .table_column_layout
            .as_ref()
            .expect("layout")
            .fraction(0)
    });
    assert!(
        frac0 < 0.35,
        "short label column should not steal equal/large share from long column: frac0={frac0}"
    );
}

/// 动态缩放窗口时自动列宽应随宽度连续重分配，而用户拖拽后的自定义比例应保持且可双击/重置恢复。
#[gpui::test]
fn resize_redistributes_auto_layout_while_preserving_user_layout(cx: &mut TestAppContext) {
    let source = "| ID | Description |\n| --- | --- |\n| 1 | A long description sentence that wants much more room than the short ID column in wider and narrower panes. |\n";
    let (_dir, view, vcx) = open_markdown_in_mode(source, MarkdownViewMode::Live, cx);
    vcx.simulate_resize(size(px(1200.0), px(720.0)));
    render_frames(vcx, &view, 5);

    let table = vcx.read(|cx| first_table_entity(view.read(cx), cx));
    let auto_wide_f0 = vcx.read(|cx| {
        table
            .read(cx)
            .table_column_layout
            .as_ref()
            .expect("layout")
            .fraction(0)
    });
    vcx.simulate_resize(size(px(640.0), px(720.0)));
    render_frames(vcx, &view, 5);
    let auto_narrow_f0 = vcx.read(|cx| {
        table
            .read(cx)
            .table_column_layout
            .as_ref()
            .expect("layout")
            .fraction(0)
    });
    assert!(
        auto_narrow_f0 > auto_wide_f0 + 0.01,
        "auto layout should recompute smoothly on resize: wide={auto_wide_f0}, narrow={auto_narrow_f0}"
    );
    assert!(
        vcx.read(|cx| table.read(cx).user_table_column_layout.is_none()),
        "auto measurement must not freeze into user_table_column_layout"
    );

    // 写入用户自定义比例并缩放，用户意图必须保持。
    table.update(vcx, |block, cx| {
        block.set_table_column_layout(TableColumnLayout::from_fractions(&[0.35, 0.65]));
        cx.notify();
    });
    render_frames(vcx, &view, 3);
    vcx.simulate_resize(size(px(1100.0), px(720.0)));
    render_frames(vcx, &view, 4);
    let user_f0 = vcx.read(|cx| {
        table
            .read(cx)
            .table_column_layout
            .as_ref()
            .expect("layout")
            .fraction(0)
    });
    assert!(
        (user_f0 - 0.35).abs() < 0.02,
        "user column fraction must survive pane resize: got {user_f0}"
    );

    // 重置恢复自动布局。
    table.update(vcx, |block, cx| block.reset_table_column_layout(cx));
    render_frames(vcx, &view, 4);
    assert!(vcx.read(|cx| table.read(cx).user_table_column_layout.is_none()));
    let reset_f0 = vcx.read(|cx| {
        table
            .read(cx)
            .table_column_layout
            .as_ref()
            .expect("layout")
            .fraction(0)
    });
    assert!(
        reset_f0 < 0.25,
        "reset must return to compact auto width for short column: got {reset_f0}"
    );
}

fn long_table_doc(rows: usize) -> String {
    let mut s = String::from("# Long Table\n\n| ColA | ColB | ColC |\n| --- | --- | --- |\n");
    for i in 1..=rows {
        s.push_str(&format!("| R{i}A | Row {i} body content | R{i}C |\n"));
    }
    s.push_str("\nTrailing paragraph below long table.\n");
    s
}

/// Issue #22：长表格在 Live / Preview 滚动后显示吸顶表头，关闭设置或小表时不显示，
/// 点击吸顶表头回顶（Live 聚焦编辑、Preview 仅滚动）。
#[gpui::test]
fn sticky_table_header_lifecycle_toggle_and_click_to_jump(cx: &mut TestAppContext) {
    // 1. Live 模式长表：滚动后吸顶出现，点击第 1 列回到表头并聚焦编辑。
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

    // 关闭设置后吸顶表头立即消失。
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

    // 重新开启设置并点击吸顶表头第 0 列，回顶并聚焦真实表头格。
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

    // 2. 小表（1 行表体）不显示吸顶表头。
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

/// Issue #22：冷跳转到 360 行大表格续段时，吸顶表头仍能立即出现且列数/宽度对齐；
/// 在 Preview 模式点击吸顶表头只滚动回顶而不触发编辑聚焦。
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

/// Issue #22：同一文档的两个独立窗格横向滚动状态严格隔离，互不串扰。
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

struct ResizableDualHost {
    first: Entity<MarkdownView>,
    second: Entity<MarkdownView>,
    first_width: f32,
}

impl Render for ResizableDualHost {
    /// 按指定的 Pane A 宽度布置两个独立 Markdown 视图。
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_row()
            .child(
                div()
                    .w(px(self.first_width))
                    .h_full()
                    .flex_shrink_0()
                    .child(self.first.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .child(self.second.clone()),
            )
    }
}

/// Pane B 随后渲染时，Pane A 的宽度变化仍须更新各自表格布局与可见单元格几何。
#[gpui::test]
fn p0_01_multi_pane_width_remeasure_isolation(cx: &mut TestAppContext) {
    let source = "| ID | Description | Notes |\n| --- | --- | --- |\n| 1 | A longer description that needs more width than the identifier column. | short |\n";
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("multi-pane-width.md");
    std::fs::write(&path, source).expect("write fixture");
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
    let (host, vcx) = cx.add_window_view(move |_window, _cx| ResizableDualHost {
        first: first_host,
        second: second_host,
        first_width: 520.0,
    });
    vcx.simulate_resize(size(px(1400.0), px(620.0)));
    settle_view(vcx, &view_a);

    let (table_a, table_b) = vcx.read(|cx| {
        (
            first_table_entity(view_a.read(cx), cx),
            first_table_entity(view_b.read(cx), cx),
        )
    });
    assert_ne!(table_a.entity_id(), table_b.entity_id());
    let (a_before, b_before) = vcx.read(|cx| {
        let read_layout = |table: &Entity<Block>| {
            table
                .read(cx)
                .table_column_layout
                .as_ref()
                .expect("initial table layout")
                .fractions()
        };
        (read_layout(&table_a), read_layout(&table_b))
    });

    // 先改变 Pane A 的宽度，再让同一帧中的 Pane B 正常渲染。
    host.update(vcx, |host, cx| {
        host.first_width = 780.0;
        cx.notify();
    });
    settle_view(vcx, &view_a);

    let (a_after, b_after, valid_geometry) = vcx.read(|cx| {
        let table_a_state = table_a.read(cx);
        let table_b_state = table_b.read(cx);
        let a_layout = table_a_state
            .table_column_layout
            .as_ref()
            .expect("pane A converged layout")
            .fractions();
        let b_layout = table_b_state
            .table_column_layout
            .as_ref()
            .expect("pane B converged layout")
            .fractions();
        let valid = [
            table_a_state.table_runtime.as_ref().expect("runtime A"),
            table_b_state.table_runtime.as_ref().expect("runtime B"),
        ]
        .iter()
        .all(|runtime| {
            runtime.header[0]
                .read(cx)
                .last_bounds
                .is_some_and(|bounds| bounds.size.width > px(0.0) && bounds.size.height > px(0.0))
        });
        (a_layout, b_layout, valid)
    });
    assert!(
        valid_geometry,
        "both panes must finish with valid rendered cells"
    );
    assert!(
        a_before
            .iter()
            .zip(&a_after)
            .any(|(before, after)| (before - after).abs() > 0.01),
        "pane A must apply its own width remeasurement: before={a_before:?}, after={a_after:?}"
    );
    assert!(
        b_before
            .iter()
            .zip(&b_after)
            .any(|(before, after)| (before - after).abs() > 0.01),
        "pane B must also converge to its current width: before={b_before:?}, after={b_after:?}"
    );
    for fractions in [&a_after, &b_after] {
        assert!(
            fractions
                .iter()
                .all(|fraction| fraction.is_finite() && *fraction > 0.0)
        );
        assert!((fractions.iter().sum::<f32>() - 1.0).abs() < 0.01);
    }
}

/// 固定宿主宽度下的自动列宽变化必须形成新宽度签名，并更新先前离屏的表格行高度。
#[gpui::test]
fn p0_03_auto_redistribution_triggers_width_remeasure_key_change(cx: &mut TestAppContext) {
    let mut source = String::from("| ID | Description | Notes |\n| --- | --- | --- |\n");
    for row in 1..=120 {
        let description = if row == 110 {
            "A distant virtual row contains enough words to wrap differently after the first column grows. ".repeat(8)
        } else {
            format!("Description for row {row}")
        };
        source.push_str(&format!("| {row} | stable-key-{row} | {description} |\n"));
    }
    let target_line = source
        .lines()
        .position(|line| line.starts_with("| 110 |"))
        .expect("distant row line");
    let edit_line = source
        .lines()
        .position(|line| line.starts_with("| 1 |"))
        .expect("first body row line");
    let (_dir, view, vcx) = open_markdown_in_mode(&source, MarkdownViewMode::Live, cx);
    vcx.simulate_resize(size(px(900.0), px(620.0)));
    settle_view(vcx, &view);
    let table = vcx.read(|cx| first_table_entity(view.read(cx), cx));
    let host_width = f32::from(
        vcx.debug_bounds("table-horizontal-scroll")
            .expect("table host")
            .size
            .width,
    );
    let layout_before = vcx.read(|cx| {
        table
            .read(cx)
            .table_column_layout
            .as_ref()
            .expect("automatic layout before edit")
            .clone()
    });
    let key_before = visible_width_signature(&layout_before, host_width);

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(target_line, None, cx)
        });
    });
    settle_view(vcx, &view);
    let distant_cell = vcx.read(|cx| {
        table
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("table runtime")
            .rows[109][2]
            .clone()
    });
    let distant_height_before = vcx.read(|cx| {
        f32::from(
            distant_cell
                .read(cx)
                .last_bounds
                .expect("distant row bounds before edit")
                .size
                .height,
        )
    });

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| view.jump_to_source_line(edit_line, None, cx));
    });
    settle_view(vcx, &view);
    let edited_cell = vcx.read(|cx| {
        table
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("table runtime")
            .rows[0][0]
            .clone()
    });
    edited_cell.update(vcx, |cell, cx| {
        let current_len = cell.display_text().len();
        let long_identifier = "identifier-with-a-much-larger-preferred-width-".repeat(5);
        cell.replace_text_in_visible_range(0..current_len, &long_identifier, None, false, cx);
    });
    settle_view(vcx, &view);

    let layout_after = vcx.read(|cx| {
        table
            .read(cx)
            .table_column_layout
            .as_ref()
            .expect("automatic layout after edit")
            .clone()
    });
    let key_after = visible_width_signature(&layout_after, host_width);
    assert_ne!(
        key_after, key_before,
        "redistributed column pixels need a new width key"
    );
    assert!(
        (layout_after.fraction(0) - layout_before.fraction(0)).abs() > 0.05,
        "the edited cell must redistribute automatic column fractions: before={:?}, after={:?}",
        layout_before.fractions(),
        layout_after.fractions()
    );

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(target_line, None, cx)
        });
    });
    settle_view(vcx, &view);
    let distant_height_after = vcx.read(|cx| {
        f32::from(
            distant_cell
                .read(cx)
                .last_bounds
                .expect("distant row bounds after edit")
                .size
                .height,
        )
    });
    assert!(
        distant_height_after > distant_height_before + 8.0,
        "distant virtual row must use its newly narrowed column: before={distant_height_before}, after={distant_height_after}"
    );
    let host_width_after = f32::from(
        vcx.debug_bounds("table-horizontal-scroll")
            .expect("table host after edit")
            .size
            .width,
    );
    assert!((host_width_after - host_width).abs() < 0.5);
}

/// 冷跳转进入长表格续段时，多行表头必须预先遮让目标行，不能让目标落在吸顶层下方。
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

    // 直接跳到深行，首段和 chunk 0 在此之前都没有绘制。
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

/// Callout、引用、列表与脚注组合中的宽表都要留在真实内容列宽度预算内。
#[gpui::test]
fn p1_05_nested_callout_footnote_table_does_not_clip(cx: &mut TestAppContext) {
    let table = "| ID | Description | State |\n| --- | --- | --- |\n| 1 | A nested table cell with enough readable text to exercise width measurement. | Ready |\n";
    let fixtures = [
        format!(
            "> Quoted table follows.\n>\n{}",
            table
                .lines()
                .map(|line| format!("> {line}\n"))
                .collect::<String>()
        ),
        format!(
            "- List item with a nested table:\n\n{}",
            table
                .lines()
                .map(|line| format!("  {line}\n"))
                .collect::<String>()
        ),
        format!(
            "> [!NOTE] Callout table\n>\n{}",
            table
                .lines()
                .map(|line| format!("> {line}\n"))
                .collect::<String>()
        ),
        format!(
            "Footnote reference[^wide].\n\n[^wide]: Footnote body.\n\n{}",
            table
                .lines()
                .map(|line| format!("    {line}\n"))
                .collect::<String>()
        ),
        format!(
            "> [!NOTE] Footnote inside callout\n>\n> Reference[^inside].\n>\n> [^inside]: Footnote body.\n>\n{}",
            table
                .lines()
                .map(|line| format!(">     {line}\n"))
                .collect::<String>()
        ),
    ];

    for (index, source) in fixtures.iter().enumerate() {
        let (_dir, view, vcx) = open_markdown_in_mode(source, MarkdownViewMode::Preview, cx);
        vcx.simulate_resize(size(px(1200.0), px(800.0)));
        settle_view(vcx, &view);
        let tables = vcx.read(|cx| table_entities(view.read(cx), cx));
        assert_eq!(
            tables.len(),
            1,
            "fixture {index} must materialize one nested table"
        );
        let surface = vcx
            .debug_bounds("table-surface")
            .expect("nested table surface");
        let host = vcx
            .debug_bounds("table-horizontal-scroll")
            .expect("nested table host");
        let min_width = vcx.read(|cx| {
            let theme = cx.global::<ThemeManager>().current_arc();
            TableLayoutMetrics::from_theme(&theme, true).min_table_width(3)
        });
        assert!(
            f32::from(surface.size.width) + 1.5 >= min_width,
            "fixture {index}: table surface must honor its minimum width, surface={:?}, minimum={min_width}",
            surface.size.width
        );
        assert!(
            surface.size.width <= host.size.width + px(1.5),
            "fixture {index}: nested table must fit its content host: surface={:?}, host={:?}",
            surface.size.width,
            host.size.width
        );
    }
}

/// 修改表头后保留自定义比例，并把已保存布局从旧表格键迁移到新键。
#[gpui::test]
fn p1_06_header_edit_preserves_custom_column_layout(cx: &mut TestAppContext) {
    let source = "| Old header | Description |\n| --- | --- |\n| 1 | A long enough body value for a two-column table. |\n";
    let (_dir, view, vcx) = open_markdown_in_mode(source, MarkdownViewMode::Live, cx);
    vcx.simulate_resize(size(px(1000.0), px(620.0)));
    settle_view(vcx, &view);
    let table = vcx.read(|cx| first_table_entity(view.read(cx), cx));
    let old_key = vcx.read(|cx| {
        table
            .read(cx)
            .table_view_key
            .as_ref()
            .expect("initial table view key")
            .to_string()
    });
    let custom = TableColumnLayout::from_fractions(&[0.31, 0.69]).expect("custom fractions");
    let custom_fractions = custom.fractions();
    table.update(vcx, |block, cx| {
        block.set_table_column_layout(Some(custom.clone()));
        cx.emit(BlockEvent::TableColumnLayoutChanged {
            key: old_key.clone(),
            fractions: custom_fractions.clone(),
        });
    });
    settle_view(vcx, &view);

    let saved_before = vcx
        .read(|cx| view.read(cx).serialize_view_state(cx))
        .table_layout
        .expect("saved custom table layout");
    assert!(saved_before.get(&old_key).is_some());
    let header = vcx.read(|cx| {
        table
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("table runtime")
            .header[0]
            .clone()
    });
    header.update(vcx, |cell, cx| {
        let len = cell.display_text().len();
        cell.replace_text_in_visible_range(0..len, "Renamed header", None, false, cx);
    });
    settle_view(vcx, &view);

    let (new_table, new_key, saved_after) = vcx.read(|cx| {
        let table = first_table_entity(view.read(cx), cx);
        let key = table
            .read(cx)
            .table_view_key
            .as_ref()
            .expect("renamed table view key")
            .to_string();
        let saved = view
            .read(cx)
            .serialize_view_state(cx)
            .table_layout
            .expect("migrated table layout");
        (table, key, saved)
    });
    assert_ne!(new_key, old_key);
    assert_eq!(
        vcx.read(|cx| new_table.read(cx).user_table_column_layout.clone()),
        Some(custom.clone()),
        "header edit must preserve the user's custom column layout"
    );
    assert!(saved_after.get(&old_key).is_none());
    assert_eq!(
        serde_json::from_value::<Vec<f32>>(saved_after[&new_key].clone())
            .expect("migrated fractions"),
        custom.fractions()
    );
}

/// 自动与自定义布局都要在拖动回起点时恢复精确初始状态及 None/Some 意图。
fn assert_divider_drag_round_trip(
    vcx: &mut VisualTestContext,
    table: &Entity<Block>,
    started_customized: bool,
) {
    let (start_layout, start_user_layout) = vcx.read(|cx| {
        let block = table.read(cx);
        (
            block
                .table_column_layout
                .clone()
                .expect("starting column layout"),
            block.user_table_column_layout.clone(),
        )
    });
    assert_eq!(start_user_layout.is_some(), started_customized);
    table.update(vcx, |block, cx| {
        block.start_table_column_resize(0, px(240.0), 900.0, cx);
    });
    let moved = table.update(vcx, |block, cx| {
        block.update_table_column_resize(px(280.0), cx)
    });
    assert!(moved, "40px divider drag must change the current layout");
    let restored = table.update(vcx, |block, cx| {
        block.update_table_column_resize(px(240.0), cx)
    });
    assert!(
        restored,
        "returning to the exact start X must restore the session snapshot"
    );
    vcx.read(|cx| {
        let block = table.read(cx);
        assert_eq!(block.table_column_layout.as_ref(), Some(&start_layout));
        assert_eq!(
            block.user_table_column_layout.as_ref(),
            start_user_layout.as_ref()
        );
    });
    table.update(vcx, |block, cx| {
        block.finish_table_column_resize(cx);
    });
}

#[gpui::test]
fn p1_10_divider_drag_back_to_start_restores_layout(cx: &mut TestAppContext) {
    let source = concat!(
        "| ID | Description | Notes |\n| --- | --- | --- |\n| 1 | Description one has enough text to produce a non-equal automatic layout. | short |\n\n",
        "| Name | Details | Status |\n| --- | --- | --- |\n| A | Description two also has content for a three-column custom layout. | Ready |\n"
    );
    let (_dir, view, vcx) = open_markdown_in_mode(source, MarkdownViewMode::Live, cx);
    vcx.simulate_resize(size(px(1200.0), px(760.0)));
    settle_view(vcx, &view);
    let tables = vcx.read(|cx| table_entities(view.read(cx), cx));
    assert_eq!(tables.len(), 2);
    tables[1].update(vcx, |block, cx| {
        block.set_table_column_layout(Some(
            TableColumnLayout::from_fractions(&[0.30, 0.30, 0.40]).expect("custom table layout"),
        ));
        cx.notify();
    });
    settle_view(vcx, &view);
    assert_divider_drag_round_trip(vcx, &tables[0], false);
    assert_divider_drag_round_trip(vcx, &tables[1], true);
}

/// Live 与 Preview 点击吸顶表头都要回顶并保留已达水平末端的滚动位置。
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

/// Live 与 Preview 点击吸顶表头都要回顶并保留已达水平末端的滚动位置。
#[gpui::test]
fn p1_01_sticky_header_click_preserves_horizontal_scroll_live_and_preview(cx: &mut TestAppContext) {
    for mode in [MarkdownViewMode::Live, MarkdownViewMode::Preview] {
        let source = wide_long_table_doc(120, 20);
        let (_dir, view, vcx) = open_markdown_in_mode(&source, mode, cx);
        assert_sticky_click_keeps_horizontal_scroll(&view, vcx, mode == MarkdownViewMode::Live);
    }
}

/// 行内公式 SVG 被宽度上限真正缩小时只能等比缩放，不能拉伸形状。
#[test]
fn p1_07_inline_math_width_cap_preserves_aspect_ratio() {
    let svg = r#"<svg width="1200" height="100" viewBox="0 0 1200 100"></svg>"#;
    let (width, height) =
        gmark_plugin_markdown::render::latex::fit_inline_math_display_size_within(
            svg,
            Some(360.0),
            100.0,
        )
        .expect("valid SVG dimensions");
    assert!((width - 360.0).abs() < 0.001);
    assert!((height - 30.0).abs() < 0.001);
    assert!((width / height - 12.0).abs() < 0.001);
}

/// 超高折行单元格把光标移到末端后，吸顶表头下的有界校验应跟随光标而非行顶。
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

/// 超过 40% 视口高度的包裹表头不应预留吸顶 inset，深跳目标行仍须落在可见区域。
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

/// 用户在吸顶点击待完成时发出的纯水平滚轮输入必须取消旧的 X 恢复请求。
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

/// Pane A 的吸顶跳转等待期间，Pane B 的纯水平滚轮输入不得取消 A 的回顶或覆盖其横向位置。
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

/// Split 模式的可编辑表格点击吸顶表头后应回顶、保留横向位置并接受实际文本输入。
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

/// 48px 最小列宽的窄窗投影往返后必须保留原始自定义比例，放宽时仍恢复原意图。
#[gpui::test]
fn p1_10_projected_customized_resize_reversal_preserves_raw_fractions(cx: &mut TestAppContext) {
    let source = "| ID | Description |\n| --- | --- |\n| 1 | A body value for the customized narrow table. |\n";
    let (_dir, view, vcx) = open_markdown_in_mode(source, MarkdownViewMode::Live, cx);
    vcx.simulate_resize(size(px(520.0), px(620.0)));
    settle_view(vcx, &view);
    let table = vcx.read(|cx| first_table_entity(view.read(cx), cx));
    let raw = TableColumnLayout::from_fractions(&[0.05, 0.95]).expect("raw custom fractions");
    table.update(vcx, |block, cx| {
        block.set_table_column_layout(Some(raw.clone()));
        cx.notify();
    });
    settle_view(vcx, &view);

    let surface = vcx.debug_bounds("table-surface").expect("table surface");
    let (border, effective_f0, user_layout) = vcx.read(|cx| {
        let block = table.read(cx);
        (
            cx.global::<ThemeManager>()
                .current_arc()
                .markdown_style
                .blocks
                .table_border_width,
            block
                .table_column_layout
                .as_ref()
                .expect("projected layout")
                .fraction(0),
            block.user_table_column_layout.clone(),
        )
    });
    let content_width = f32::from(surface.size.width) - 2.0 * border;
    assert_eq!(user_layout, Some(raw.clone()));
    assert!(
        effective_f0 > 0.09 && effective_f0 < 0.16,
        "the narrow 48px floor should project the first column near 0.12: {effective_f0}"
    );
    assert!(
        (effective_f0 * content_width - 48.0).abs() < 3.0,
        "the effective first column should honor the 48px floor: fraction={effective_f0}, content_width={content_width}"
    );

    let start = point(
        surface.left() + px(border + effective_f0 * content_width),
        surface.top() + px(20.0),
    );
    let moved = point(start.x + px(24.0), start.y);
    vcx.simulate_mouse_move(start, None, Modifiers::none());
    vcx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(moved, Some(MouseButton::Left), Modifiers::none());
    vcx.simulate_mouse_move(start, Some(MouseButton::Left), Modifiers::none());
    vcx.simulate_mouse_up(start, MouseButton::Left, Modifiers::none());
    settle_view(vcx, &view);
    assert_eq!(
        vcx.read(|cx| table.read(cx).user_table_column_layout.clone()),
        Some(raw.clone()),
        "returning the divider to its exact start X must restore the raw custom fractions"
    );

    vcx.simulate_resize(size(px(1200.0), px(620.0)));
    settle_view(vcx, &view);
    assert_eq!(
        vcx.read(|cx| table.read(cx).user_table_column_layout.clone()),
        Some(raw),
        "widening the host must keep the exact original user fractions"
    );
}

/// 归一化表头重复项必须获得独立序号，改名时两张表的列宽偏好仍各自迁移。
#[gpui::test]
fn p1_06_duplicate_normalized_header_keys_do_not_collide(cx: &mut TestAppContext) {
    let source = concat!(
        "| ID | Description |\n| --- | --- |\n| 1 | First table body |\n\n",
        "| id | description |\n| --- | --- |\n| 2 | Second table body |\n"
    );
    let (_dir, view, vcx) = open_markdown_in_mode(source, MarkdownViewMode::Live, cx);
    vcx.simulate_resize(size(px(1000.0), px(620.0)));
    settle_view(vcx, &view);
    let tables = vcx.read(|cx| table_entities(view.read(cx), cx));
    assert_eq!(tables.len(), 2, "both duplicate-header tables must render");
    let keys_before = vcx.read(|cx| {
        tables
            .iter()
            .map(|table| {
                table
                    .read(cx)
                    .table_view_key
                    .as_ref()
                    .expect("table presentation key")
                    .to_string()
            })
            .collect::<Vec<_>>()
    });
    assert!(
        keys_before[0].ends_with("#0"),
        "first duplicate ordinal: {keys_before:?}"
    );
    assert!(
        keys_before[1].ends_with("#1"),
        "second duplicate ordinal: {keys_before:?}"
    );
    assert_ne!(keys_before[0], keys_before[1]);

    let first_custom = TableColumnLayout::from_fractions(&[0.25, 0.75]).expect("first layout");
    let second_custom = TableColumnLayout::from_fractions(&[0.70, 0.30]).expect("second layout");
    for (table, key, layout) in [
        (&tables[0], &keys_before[0], &first_custom),
        (&tables[1], &keys_before[1], &second_custom),
    ] {
        table.update(vcx, |block, cx| {
            block.set_table_column_layout(Some(layout.clone()));
            cx.emit(BlockEvent::TableColumnLayoutChanged {
                key: key.clone(),
                fractions: layout.fractions(),
            });
        });
    }
    settle_view(vcx, &view);

    let first_header = vcx.read(|cx| {
        tables[0]
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("first runtime")
            .header[0]
            .clone()
    });
    first_header.update(vcx, |cell, cx| {
        let len = cell.display_text().len();
        cell.replace_text_in_visible_range(0..len, "Identifier", None, false, cx);
    });
    settle_view(vcx, &view);

    let (keys_after, layouts_after, saved) = vcx.read(|cx| {
        let keys = tables
            .iter()
            .map(|table| {
                table
                    .read(cx)
                    .table_view_key
                    .as_ref()
                    .expect("table key after rename")
                    .to_string()
            })
            .collect::<Vec<_>>();
        let layouts = tables
            .iter()
            .map(|table| table.read(cx).user_table_column_layout.clone())
            .collect::<Vec<_>>();
        let saved = view
            .read(cx)
            .serialize_view_state(cx)
            .table_layout
            .expect("persisted table layouts after rename");
        (keys, layouts, saved)
    });
    assert_ne!(keys_after[0], keys_after[1]);
    assert_eq!(
        layouts_after,
        vec![Some(first_custom.clone()), Some(second_custom.clone())]
    );
    assert_eq!(
        serde_json::from_value::<Vec<f32>>(saved[&keys_after[0]].clone())
            .expect("first table persisted fractions"),
        first_custom.fractions()
    );
    assert_eq!(
        serde_json::from_value::<Vec<f32>>(saved[&keys_after[1]].clone())
            .expect("second table persisted fractions"),
        second_custom.fractions()
    );
}

/// 在 Live 编辑与 Split 源码编辑中验证离屏重复表格键迁移和列宽恢复。
fn assert_unmounted_duplicate_table_migrates_custom_widths(
    mode: MarkdownViewMode,
    edit_from_source: bool,
    cx: &mut TestAppContext,
) {
    let filler_root_count = 320;
    let mut source =
        String::from("| ID | Description |\n| --- | --- |\n| 1 | First table body |\n\n");
    for index in 0..filler_root_count {
        source.push_str(&format!(
            "Virtualized filler paragraph {index} keeps the distant duplicate table outside the initial materialized window.\n\n"
        ));
    }
    let second_table_line = source.lines().count();
    let second_table_root = filler_root_count + 1;
    source.push_str("| ID | Description |\n| --- | --- |\n| 2 | Second table body |\n");

    let (_dir, view, vcx) = open_markdown_in_mode(&source, mode, cx);
    vcx.simulate_resize(size(px(1000.0), px(620.0)));
    settle_view(vcx, &view);
    let (is_virtual, materialized_roots, root_count) = vcx.read(|cx| {
        let tree = view.read(cx).tree();
        (
            tree.is_virtual(),
            tree.virtual_materialized_root_indices(),
            tree.root_count(),
        )
    });
    assert!(
        is_virtual,
        "320 filler paragraphs must activate virtualization"
    );
    assert!(root_count > second_table_root);
    assert!(
        !materialized_roots.contains(&second_table_root),
        "the distant duplicate table root must initially be unmaterialized"
    );

    let first_table = vcx.read(|cx| first_table_entity(view.read(cx), cx));
    let first_key = vcx.read(|cx| {
        first_table
            .read(cx)
            .table_view_key
            .as_ref()
            .expect("first table key")
            .to_string()
    });
    assert!(
        first_key.ends_with("#0"),
        "first duplicate key: {first_key}"
    );
    let first_custom = TableColumnLayout::from_fractions(&[0.28, 0.72]).expect("first layout");
    first_table.update(vcx, |block, cx| {
        block.set_table_column_layout(Some(first_custom.clone()));
        cx.emit(BlockEvent::TableColumnLayoutChanged {
            key: first_key.clone(),
            fractions: first_custom.fractions(),
        });
    });
    settle_view(vcx, &view);

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(second_table_line, None, cx)
        });
    });
    settle_view(vcx, &view);
    let second_table = vcx.read(|cx| {
        table_entities(view.read(cx), cx)
            .into_iter()
            .find(|table| {
                table
                    .read(cx)
                    .table_view_key
                    .as_ref()
                    .is_some_and(|key| key.as_ref().ends_with("#1"))
            })
            .expect("distant duplicate table should be materialized")
    });
    let second_key = vcx.read(|cx| {
        second_table
            .read(cx)
            .table_view_key
            .as_ref()
            .expect("second table key")
            .to_string()
    });
    assert!(
        second_key.ends_with("#1"),
        "second duplicate key: {second_key}"
    );
    let second_custom = TableColumnLayout::from_fractions(&[0.73, 0.27]).expect("second layout");
    second_table.update(vcx, |block, cx| {
        block.set_table_column_layout(Some(second_custom.clone()));
        cx.emit(BlockEvent::TableColumnLayoutChanged {
            key: second_key.clone(),
            fractions: second_custom.fractions(),
        });
    });
    settle_view(vcx, &view);

    if edit_from_source {
        let body_text = "Second table body";
        let body_start = source
            .find(body_text)
            .and_then(|offset| u64::try_from(offset).ok())
            .expect("second table body source range");
        let body_end =
            body_start + u64::try_from(body_text.len()).expect("second table body source length");
        let source_surface = vcx.read(|cx| view.read(cx).source_surface().clone());
        assert!(
            source_surface.update(vcx, |surface, cx| {
                surface.replace_document_range(body_start..body_end, "Edited second table body", cx)
            }),
            "Split source-pane second table body edit must commit"
        );
        settle_view(vcx, &view);
        let second_is_materialized = vcx.read(|cx| {
            view.read(cx)
                .tree()
                .virtual_materialized_root_indices()
                .contains(&second_table_root)
        });
        assert!(
            second_is_materialized,
            "the second table must stay mounted while its body is edited in Split"
        );
    }

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| view.jump_to_source_line(0, None, cx));
    });
    settle_view(vcx, &view);
    let second_is_materialized = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .virtual_materialized_root_indices()
            .contains(&second_table_root)
    });
    assert!(
        !second_is_materialized,
        "the second table must be evicted before its duplicate key changes"
    );
    let first_table = vcx.read(|cx| first_table_entity(view.read(cx), cx));

    if edit_from_source {
        let source_surface = vcx.read(|cx| view.read(cx).source_surface().clone());
        assert!(
            source_surface.update(vcx, |surface, cx| {
                surface.replace_document_range(2..4, "Identifier", cx)
            }),
            "Split source-pane header edit must commit"
        );
    } else {
        let first_header = vcx.read(|cx| {
            first_table
                .read(cx)
                .table_runtime
                .as_ref()
                .expect("first table runtime")
                .header[0]
                .clone()
        });
        first_header.update(vcx, |cell, cx| {
            let len = cell.display_text().len();
            cell.replace_text_in_visible_range(0..len, "Identifier", None, false, cx);
        });
    }
    settle_view(vcx, &view);

    let (renamed_first_key, saved_after_rename) = vcx.read(|cx| {
        let renamed_first = first_table_entity(view.read(cx), cx);
        let key = renamed_first
            .read(cx)
            .table_view_key
            .as_ref()
            .expect("renamed first table key")
            .to_string();
        let saved = view
            .read(cx)
            .serialize_view_state(cx)
            .table_layout
            .expect("saved layouts after first rename");
        (key, saved)
    });
    assert_ne!(renamed_first_key, first_key);
    assert_eq!(
        serde_json::from_value::<Vec<f32>>(saved_after_rename[&renamed_first_key].clone())
            .expect("first layout after rename"),
        first_custom.fractions()
    );
    assert!(
        saved_after_rename.get(&second_key).is_none(),
        "the old unmounted duplicate key must be removed during migration"
    );
    assert_eq!(
        serde_json::from_value::<Vec<f32>>(saved_after_rename[&first_key].clone())
            .expect("second layout migrated to duplicate #0"),
        second_custom.fractions()
    );

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(second_table_line, None, cx)
        });
    });
    settle_view(vcx, &view);
    let migrated_second = vcx.read(|cx| {
        table_entities(view.read(cx), cx)
            .into_iter()
            .find(|table| {
                table
                    .read(cx)
                    .table_view_key
                    .as_ref()
                    .is_some_and(|key| key.as_ref() == first_key.as_str())
            })
            .expect("migrated second table should be materialized")
    });
    let (migrated_second_key, migrated_second_layout, saved_after_materialize) = vcx.read(|cx| {
        let block = migrated_second.read(cx);
        let key = block
            .table_view_key
            .as_ref()
            .expect("migrated second table key")
            .to_string();
        let layout = block.user_table_column_layout.clone();
        let saved = view
            .read(cx)
            .serialize_view_state(cx)
            .table_layout
            .expect("saved layouts after second table materializes");
        (key, layout, saved)
    });
    assert_eq!(migrated_second_key, first_key);
    assert_eq!(migrated_second_layout, Some(second_custom.clone()));
    assert_eq!(
        serde_json::from_value::<Vec<f32>>(saved_after_materialize[&migrated_second_key].clone())
            .expect("migrated second custom layout"),
        second_custom.fractions()
    );
}

/// 两种投影替换路径都要迁移真正离屏的重复表格列宽。
#[gpui::test]
fn p1_06_unmounted_duplicate_table_migrates_custom_widths_on_first_rename(cx: &mut TestAppContext) {
    for (mode, edit_from_source) in [
        (MarkdownViewMode::Live, false),
        (MarkdownViewMode::Split, true),
    ] {
        assert_unmounted_duplicate_table_migrates_custom_widths(mode, edit_from_source, cx);
    }
}

/// 两种键盘路径跨越第 80/81 行切片边界时，都必须把目标行揭示在活动吸顶表头下方。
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

/// 表格末端 push-up 状态下点击尾随段落的首个可见像素必须命中并激活段落。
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

/// 推起时吸顶占用高度必须按可见部分收缩，离开表格底边后清空覆盖状态。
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

/// 禁用设置与单行表体都必须让吸顶表头保持不活跃。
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
