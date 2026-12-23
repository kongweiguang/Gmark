// @author kongweiguang

use super::*;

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
