// @author kongweiguang

//! Markdown 闭环回归测试（一）：混合行内视觉元素查找高亮、源码横向滚动、状态栏去重与双语本地化。

use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView,
    MarkdownViewMode, MixedInlineFindHighlight, SharedMarkdownViewState, SharedRenderAssetManager,
    TableAxisKind, build_table_axis_context_menu_request_with_strings, inline_range_find_highlight,
    markdown_strings_for_locale, split_inline_text_for_find_matches,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::{
    DocumentCommand, DocumentOpenRequest, OverlayRequest, PaneItemEventSink, PluginFactoryRegistry,
    Workbench,
};
use gpui::{App, TestAppContext};
use tempfile::TempDir;

fn init_globals(cx: &mut App, lang: &str) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::new_with_language_id(lang));
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

fn build_workbench<'a>(
    lang: &str,
    options: MarkdownOpenOptions,
    cx: &'a mut TestAppContext,
) -> (gpui::Entity<Workbench>, &'a mut gpui::VisualTestContext) {
    let lang = lang.to_owned();
    cx.update(move |cx| init_globals(cx, &lang));
    cx.add_window_view(|_window, cx| {
        let weak_wb = cx.entity().downgrade();
        let event_sink: PaneItemEventSink = Arc::new(move |event, window, cx| {
            Workbench::enqueue_item_event(weak_wb.clone(), event, window, cx);
        });
        let mut opts = options;
        if opts.event_sink.is_none() {
            opts.event_sink = Some(event_sink);
        }
        let mut registry = PluginFactoryRegistry::new();
        registry
            .register(MarkdownPluginFactory::new(opts).into_arc())
            .expect("register markdown factory");
        Workbench::with_factories(Arc::new(registry), cx)
    })
}

/// 混合行内段落切片函数应精确区分普通命中、激活命中与多字节 UTF-8 边界。
#[test]
fn mixed_inline_find_highlight_splits_normal_and_active_matches_with_utf8() {
    let text = "Gmark 支持 x2 与 H2O 以及 Gmark 渲染";
    let first_start = text.find("Gmark").expect("first Gmark");
    let first_end = first_start + "Gmark".len();
    let second_start = text.rfind("Gmark").expect("second Gmark");
    let second_end = second_start + "Gmark".len();

    let matches = vec![
        (first_start..first_end, true),
        (second_start..second_end, false),
    ];
    let pieces = split_inline_text_for_find_matches(text, 0, &matches);
    assert_eq!(pieces.len(), 4);
    assert_eq!(pieces[0].text, "Gmark");
    assert_eq!(pieces[0].highlight, MixedInlineFindHighlight::ActiveMatch);
    assert_eq!(pieces[1].highlight, MixedInlineFindHighlight::None);
    assert_eq!(pieces[2].text, "Gmark");
    assert_eq!(pieces[2].highlight, MixedInlineFindHighlight::Match);
    assert_eq!(pieces[3].highlight, MixedInlineFindHighlight::None);

    // 子片段带非零 base_offset 时亦应准确映射。
    let suffix_offset = text.find("以及").expect("suffix anchor");
    let suffix_pieces =
        split_inline_text_for_find_matches(&text[suffix_offset..], suffix_offset, &matches);
    assert!(
        suffix_pieces
            .iter()
            .any(|p| p.text == "Gmark" && p.highlight == MixedInlineFindHighlight::Match)
    );

    // 行内公式区间命中判定。
    assert_eq!(
        inline_range_find_highlight(&(0..5), &matches),
        MixedInlineFindHighlight::ActiveMatch
    );
    assert_eq!(
        inline_range_find_highlight(&(second_start..second_end), &matches),
        MixedInlineFindHighlight::Match
    );
    assert_eq!(
        inline_range_find_highlight(&(6..9), &matches),
        MixedInlineFindHighlight::None
    );
}

/// 真实 `MarkdownView` 在含上标/下标/公式的段落上搜索 `Gmark` 并步进到第 3 处激活命中时，
/// 对应混合视觉块必须获得激活 `find_match_ranges` 且未聚焦渲染不丢失高亮。
#[gpui::test]
fn mixed_inline_paragraph_find_active_match_highlights_in_live_view(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let md_path = dir.path().join("showcase.md");
    std::fs::write(
        &md_path,
        "# Gmark Showcase\n\nGmark plain paragraph.\n\nGmark 支持上标 x^2^、下标 H~2~O 与公式 $E=mc^2$。\n",
    )
    .expect("write showcase");

    let (workbench, vcx) = build_workbench("zh-CN", MarkdownOpenOptions::default(), cx);
    let md_view = vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_document(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    md_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                None,
                window,
                cx,
            )
            .expect("open showcase");
            wb.focused_item()
                .expect("focused")
                .view()
                .downcast::<MarkdownView>()
                .expect("markdown view")
        })
    });

    // 打开查找栏输入 `Gmark`，在 GPUI 刷新事件后再步进两次到第 3 处（位于含 x^2^ / H~2~O / $E=mc^2$ 的混排段落）。
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.dispatch_document_command(DocumentCommand::Find, window, cx);
        });
        let query_input = md_view.read(cx).find_state().query_input.clone();
        query_input.update(cx, |input, cx| input.set_text("Gmark", cx));
    });
    vcx.update(|window, cx| {
        md_view.update(cx, |view, cx| {
            assert!(view.step_find(true, cx));
            assert!(view.step_find(true, cx));
        });
        let _ = window.draw(cx);
    });

    vcx.read(|cx| {
        let view = md_view.read(cx);
        assert_eq!(view.find_state().matches.len(), 3);
        assert_eq!(view.find_state().active_index, 2);

        let mixed_block = view
            .tree()
            .visible_blocks()
            .iter()
            .find(|v| v.entity.read(cx).has_mixed_inline_visuals())
            .expect("expected mixed inline visual block");
        let blk = mixed_block.entity.read(cx);
        assert!(
            blk.find_match_ranges.iter().any(|(_, active)| *active),
            "mixed inline visual block must hold active find match: {:?}",
            blk.find_match_ranges
        );
        let pieces =
            split_inline_text_for_find_matches(blk.display_text(), 0, &blk.find_match_ranges);
        assert!(
            pieces
                .iter()
                .any(|p| p.text == "Gmark" && p.highlight == MixedInlineFindHighlight::ActiveMatch),
            "expected ActiveMatch piece for 'Gmark', got: {pieces:?}"
        );
    });
}

/// 统一 `SourceSurfaceView` 在长行下支持横向滚动偏移与非负钳制。
#[gpui::test]
fn source_horizontal_scroll_clamps_on_shared_source_surface(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("long-line.md");
    let long_line = "这是一段非常长的 Markdown 源码段落，包含中英文混排、数学公式与链接，用来验证分屏或窄窗口下必须提供可用横向滚动条。".repeat(3);
    std::fs::write(&path, format!("# Title\n\n{long_line}\n")).expect("write");

    let (workbench, vcx) = build_workbench("zh-CN", MarkdownOpenOptions::default(), cx);
    let md_view = vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_document(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                None,
                window,
                cx,
            )
            .expect("open");
            wb.focused_item()
                .expect("focused")
                .view()
                .downcast::<MarkdownView>()
                .expect("md view")
        })
    });

    vcx.update(|window, cx| {
        md_view.update(cx, |view, cx| {
            view.set_view_mode(MarkdownViewMode::Source, cx);
            view.set_source_horizontal_scroll_px(-40.0, cx);
        });
        let _ = window.draw(cx);
    });
    vcx.read(|cx| {
        assert_eq!(md_view.read(cx).source_horizontal_scroll_px(cx), 0.0);
        assert!(
            md_view
                .read(cx)
                .source_surface()
                .read(cx)
                .max_content_width_px()
                > 500.0,
            "shared SourceSurfaceView must measure long line width"
        );
    });
    vcx.update(|_, cx| {
        md_view.update(cx, |view, cx| {
            view.set_source_horizontal_scroll_px(180.0, cx);
        });
    });
    vcx.read(|cx| {
        assert!((md_view.read(cx).source_horizontal_scroll_px(cx) - 180.0).abs() < 1.0);
    });
}

/// 双窗格共享同一 Markdown 文档时，右侧状态栏贡献不得重复输出英文 `Shared (2)`。
#[gpui::test]
fn status_bar_contribution_does_not_duplicate_shared_segment(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let md_path = dir.path().join("shared.md");
    std::fs::write(&md_path, "# Shared Doc\n").expect("write md");

    let (workbench, vcx) = build_workbench("zh-CN", MarkdownOpenOptions::default(), cx);
    let (item_a, item_b) = vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_document(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    md_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                None,
                window,
                cx,
            )
            .expect("open shared");
            let first = wb.focused_item().expect("first");
            let second = first.fork_view(window, cx).expect("fork view");
            (first, second)
        })
    });

    vcx.read(|cx| {
        let md_a = item_a.view().downcast::<MarkdownView>().expect("md a");
        assert_eq!(md_a.read(cx).document().lease_count(), 2);
        let status_a = item_a.status_bar_contribution(cx);
        let status_b = item_b.status_bar_contribution(cx);
        assert!(
            !status_a
                .custom_segments
                .iter()
                .any(|seg| seg.label.contains("Shared")),
            "must not duplicate English Shared segment: {:?}",
            status_a.custom_segments
        );
        assert!(
            !status_b
                .custom_segments
                .iter()
                .any(|seg| seg.label.contains("Shared"))
        );
    });
}

/// 中英文双语本地化零泄漏检查（含查找栏、折叠按钮、表格轴菜单与编码横幅）。
#[test]
fn localization_strings_have_zero_cross_language_leaks() {
    let zh = markdown_strings_for_locale("zh-CN");
    assert_eq!(zh.fold_expand, "展开");
    assert_eq!(zh.fold_collapse, "折叠");
    assert!(zh.find_placeholder.contains("查找"));
    assert!(zh.replace_placeholder.contains("替换"));
    assert_eq!(zh.table_insert_row_above, "上方插入行");
    assert_eq!(zh.table_insert_row_below, "下方插入行");
    assert_eq!(zh.table_insert_col_left, "左侧插入列");
    assert_eq!(zh.table_insert_col_right, "右侧插入列");
    assert!(!zh.find_no_results.contains("No results"));
    assert!(!zh.convert_to_utf8.contains("Convert"));
    assert!(zh.invalid_regex_prefix.contains("正则"));
    assert!(zh.encoding_conversion_title.contains("UTF-8"));

    let en = markdown_strings_for_locale("en-US");
    assert_eq!(en.fold_expand, "Expand");
    assert_eq!(en.fold_collapse, "Collapse");
    assert!(en.find_placeholder.contains("Find"));
    assert!(!en.fold_expand.contains('展'));
    assert!(!en.fold_collapse.contains('折'));
    assert!(en.invalid_regex_prefix.contains("Invalid regex"));
    assert!(en.encoding_conversion_title.contains("UTF-8"));

    // 中文表格行/列轴菜单覆盖全部 11 项核心操作且无英文泄漏。
    let OverlayRequest::OpenContextMenu {
        title: row_title,
        items: row_items,
        ..
    } = build_table_axis_context_menu_request_with_strings(
        TableAxisKind::Row,
        1,
        10.0,
        20.0,
        false,
        &zh,
    )
    else {
        panic!("expected OpenContextMenu");
    };
    assert_eq!(row_title.as_deref(), Some("第 2 行"));
    let row_labels: Vec<&str> = row_items.iter().map(|i| i.label.as_ref()).collect();
    assert!(row_labels.contains(&"上方插入行"));
    assert!(row_labels.contains(&"下方插入行"));
    assert!(row_labels.contains(&"插入表格…"));
    assert!(row_labels.contains(&"合并表格碎片…"));

    let OverlayRequest::OpenContextMenu {
        title: col_title,
        items: col_items,
        ..
    } = build_table_axis_context_menu_request_with_strings(
        TableAxisKind::Column,
        0,
        10.0,
        20.0,
        false,
        &zh,
    )
    else {
        panic!("expected OpenContextMenu");
    };
    assert_eq!(col_title.as_deref(), Some("第 1 列"));
    let col_labels: Vec<&str> = col_items.iter().map(|i| i.label.as_ref()).collect();
    assert!(col_labels.contains(&"左侧插入列"));
    assert!(col_labels.contains(&"右侧插入列"));
    assert!(col_labels.contains(&"复制当前列"));
    assert!(col_labels.contains(&"清空当前列"));
    assert!(col_labels.contains(&"左移列"));
    assert!(col_labels.contains(&"右移列"));
    assert!(col_labels.contains(&"删除整张表格"));
    assert_eq!(col_items.len(), 13);
}

/// 切换 `Source` ↔ `Split` 时 `width_probe` 刷新视口宽度并触发重绘，且非法正则报错在中文下无英文泄漏。
#[gpui::test]
fn source_split_switch_refreshes_scrollbar_and_localizes_regex_error(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("long-source.md");
    let long_line = format!("# Heading\n\n{}\n", "abcdefghij".repeat(12));
    std::fs::write(&path, &long_line).expect("write");

    let (workbench, vcx) = build_workbench("zh-CN", MarkdownOpenOptions::default(), cx);
    let md_view = vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_document(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                None,
                window,
                cx,
            )
            .expect("open");
            wb.focused_item()
                .expect("focused")
                .view()
                .downcast::<MarkdownView>()
                .expect("md view")
        })
    });

    // 先在 Source 模式绘制一帧，再切入 Split（经 SplitViewHost 渲染）验证统一源码核测量与比例同步。
    vcx.update(|window, cx| {
        md_view.update(cx, |view, cx| {
            view.set_view_mode(MarkdownViewMode::Source, cx);
        });
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    let source_max_w = vcx.read(|cx| {
        md_view
            .read(cx)
            .source_surface()
            .read(cx)
            .max_content_width_px()
    });

    vcx.update(|window, cx| {
        md_view.update(cx, |view, cx| {
            view.set_view_mode(MarkdownViewMode::Split, cx);
            view.set_split_ratio(0.42, cx);
        });
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.read(|cx| {
        let view = md_view.read(cx);
        assert!(
            source_max_w > 400.0,
            "SourceSurfaceView must measure long line width, got {source_max_w}"
        );
        assert!(
            (view.split_host().read(cx).ratio() - 0.42).abs() < 0.001,
            "SplitViewHost ratio must track MarkdownView::set_split_ratio"
        );
    });

    // 验证中文模式下非法正则表达式错误文案走本地化前缀而非英文 "Invalid regex"。
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.dispatch_document_command(DocumentCommand::Find, window, cx);
        });
        md_view.update(cx, |view, cx| {
            view.toggle_find_option(|opts| opts.regex = true, cx);
        });
        let query_input = md_view.read(cx).find_state().query_input.clone();
        query_input.update(cx, |input, cx| input.set_text("[unclosed", cx));
    });
    vcx.read(|cx| {
        let err = md_view
            .read(cx)
            .find_state()
            .error
            .as_ref()
            .expect("regex error");
        assert!(err.contains("正则表达式无效"), "got: {err}");
        assert!(!err.contains("Invalid regex"), "got: {err}");
    });
}
