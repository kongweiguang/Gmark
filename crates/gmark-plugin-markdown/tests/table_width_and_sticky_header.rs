// @author kongweiguang

//! GitHub Issue #21 与 #22 端到端 GPUI 集成回归测试：
//! - #21：宽 Markdown 表格在 Live / Preview / Split 下收缩适应内容列宽并自动折行，
//!   连续长中文/长 URL/嵌套容器不越界裁切，缩放时重分配自动列宽且懒物化滚动零额外全表测量；
//! - #22：长表格滚动时显示吸顶表头（Live / Preview / Split），支持冷跳转续段、末行推起、
//!   横滚同步与多窗格隔离、点击吸顶表头回顶（Live 聚焦编辑、Preview 仅滚动）、
//!   以及设置关闭/小表/超高表头抑制。

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    Block, BlockKind, MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory,
    MarkdownView, MarkdownViewMode, SharedMarkdownViewState, SharedRenderAssetManager,
    TableColumnLayout,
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
