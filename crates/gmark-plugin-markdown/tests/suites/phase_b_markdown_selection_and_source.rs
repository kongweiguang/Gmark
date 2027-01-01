// @author kongweiguang

//! Wave 2b Phase B (RC2–RC7) Markdown: Unified source code layer and selection regression testing.
//!
//! Covering:
//! - RC2: Markdown `Source` / `Split` are reused with `SourceSurfaceView` + `SplitViewHost`. It operates under a single lease agreement, and supports lossless synchronization with `Live`/`Preview`.
//! - RC5: In Live mode, double-clicking without focusing does not cause misalignment of the selected word after expanding the syntax; the target word is still accurately selected.
//! - RC7: In Preview mode, the editable blinking caret is hidden. The highlighting of the selection, the ability to double-click on words, the ability to select across blocks, and `Ctrl+C` are fully preserved. All write operations are intercepted.
//! - RC3 & RC4: Combine inline/HTML stream blocks/frontmatter/MathBlock selections with copy functionality. Also, enable double-clicking for word selection and full selection in code language boxes/formula source code boxes.
//! - RC6: Drag and drop between render columns. `Ctrl+A` allows selecting all items and real-time projection onto each block. `editor_selection_range` and `Ctrl+C` enable complete copying. `Escape` allows clicking to clear the selection.

use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    Block, BlockKind, MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory,
    MarkdownView, MarkdownViewMode, SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_ui::actions::{Copy, DismissTransientUi, Paste, SelectAll};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::{
    DocumentCommand, DocumentOpenRequest, PaneItemEventSink, PluginFactoryRegistry, Workbench,
};
use gpui::{
    App, ClipboardItem, Entity, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, TestAppContext, VisualTestContext, point, px, size,
};
use tempfile::TempDir;

fn init_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

fn open_markdown(
    content: &str,
    cx: &mut TestAppContext,
) -> (
    TempDir,
    Entity<Workbench>,
    Entity<MarkdownView>,
    VisualTestContext,
) {
    cx.update(init_globals);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("phase_b.md");
    std::fs::write(&path, content).expect("write fixture");
    let handle = cx.open_window(size(px(1040.0), px(680.0)), |_window, cx| {
        let weak_wb = cx.entity().downgrade();
        let event_sink: PaneItemEventSink = Arc::new(move |event, window, cx| {
            Workbench::enqueue_item_event(weak_wb.clone(), event, window, cx);
        });
        let mut registry = PluginFactoryRegistry::new();
        registry
            .register(
                MarkdownPluginFactory::new(MarkdownOpenOptions {
                    event_sink: Some(event_sink),
                    ..MarkdownOpenOptions::default()
                })
                .into_arc(),
            )
            .expect("register markdown factory");
        Workbench::with_factories(Arc::new(registry), cx)
    });
    let workbench = handle.entity(cx).expect("workbench entity");
    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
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
            .expect("open markdown");
            wb.focused_item()
                .expect("focused item")
                .view()
                .downcast::<MarkdownView>()
                .expect("markdown view")
        })
    });
    render_frames(&mut vcx, &md_view, 3);
    (dir, workbench, md_view, vcx)
}

fn render_frames(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>, count: usize) {
    for _ in 0..count {
        vcx.update(|window, cx| {
            view.update(cx, |_, cx| cx.notify());
            window.refresh();
        });
        vcx.run_until_parked();
    }
}

fn focus_block(vcx: &mut VisualTestContext, block: &Entity<Block>) {
    vcx.update(|window, cx| block.read(cx).focus_handle.clone().focus(window, cx));
}

fn mouse_down_event(position: Point<Pixels>, click_count: usize) -> MouseDownEvent {
    MouseDownEvent {
        button: MouseButton::Left,
        position,
        modifiers: Modifiers::none(),
        click_count,
        first_mouse: false,
    }
}

fn point_inside_substring(
    block: &Entity<Block>,
    needle: &str,
    vcx: &mut VisualTestContext,
) -> Point<Pixels> {
    vcx.read(|cx| {
        let blk = block.read(cx);
        let text = blk.selectable_clean_text();
        let start = text.find(needle).expect("needle in clean text");
        let mut mid_byte = start + needle.len() / 2;
        while mid_byte > start && !text.is_char_boundary(mid_byte) {
            mid_byte -= 1;
        }
        if let (Some(bounds), Some(lines)) = (blk.last_bounds, blk.last_layout.as_ref())
            && let Some(first_line) = lines.first()
            && let Some(pos) = first_line.position_for_index(mid_byte, blk.last_line_height)
        {
            return point(
                bounds.left() + pos.x + px(1.0),
                bounds.top() + pos.y + blk.last_line_height * 0.5,
            );
        }
        if let Ok(segments) = blk.mixed_inline_segment_bounds.lock()
            && let Some((_, seg_bounds)) = segments
                .iter()
                .find(|(range, _)| mid_byte >= range.start && mid_byte < range.end)
        {
            return seg_bounds.center();
        }
        if let Ok(segments) = blk.html_flow_segments.lock()
            && let Some(seg) = segments
                .iter()
                .find(|seg| mid_byte >= seg.text_range.start && mid_byte < seg.text_range.end)
        {
            let local = mid_byte.saturating_sub(seg.text_range.start);
            let mut y = seg.bounds.top();
            let mut line_start = 0usize;
            for line in &seg.lines {
                let line_end = line_start + line.len();
                if local <= line_end
                    && let Some(pos) = line.position_for_index(local - line_start, seg.line_height)
                {
                    return point(
                        seg.bounds.left() + pos.x + px(1.0),
                        y + pos.y + seg.line_height * 0.5,
                    );
                }
                y += line.size(seg.line_height).height;
                line_start = line_end + 1;
            }
            return seg.bounds.center();
        }
        let bounds = blk.visual_bounds().expect("block visual bounds");
        let ratio = (mid_byte as f32 / text.len().max(1) as f32).clamp(0.05, 0.95);
        point(bounds.left() + bounds.size.width * ratio, bounds.center().y)
    })
}

fn clipboard_text(vcx: &mut VisualTestContext) -> Option<String> {
    vcx.read(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
}

fn simulate_drag(vcx: &mut VisualTestContext, start: Point<Pixels>, end: Point<Pixels>) {
    vcx.simulate_event(mouse_down_event(start, 1));
    vcx.simulate_event(MouseMoveEvent {
        position: end,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::none(),
    });
    vcx.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position: end,
        modifiers: Modifiers::none(),
        click_count: 1,
    });
}

fn copy_from_read_only_double_click(
    vcx: &mut VisualTestContext,
    block: &Entity<Block>,
    position: Point<Pixels>,
) -> Option<String> {
    vcx.update(|window, cx| {
        block.update(cx, |blk, cx| {
            blk.on_read_only_mouse_down(&mouse_down_event(position, 2), window, cx);
        });
    });
    vcx.dispatch_action(Copy);
    vcx.run_until_parked();
    clipboard_text(vcx)
}

#[gpui::test]
fn rc2_source_and_split_reuse_shared_source_surface_and_split_host_with_single_lease(
    cx: &mut TestAppContext,
) {
    let (_dir, _wb, view, mut vcx) = open_markdown("# 标题\n\n初始正文。\n", cx);

    let (lease_count, shared_id, source_id) = vcx.read(|cx| {
        let md = view.read(cx);
        let source = md.source_surface().read(cx);
        (
            md.document().lease_count(),
            md.shared_document_id(),
            source.shared_document_id(),
        )
    });
    assert_eq!(
        lease_count, 1,
        "MarkdownView + SourceSurfaceView must share one lease"
    );
    assert_eq!(shared_id, source_id);

    vcx.update(|_window, cx| {
        view.update(cx, |md, cx| {
            md.set_view_mode(MarkdownViewMode::Split, cx);
            md.set_split_ratio(0.38, cx);
        });
    });
    render_frames(&mut vcx, &view, 2);
    assert!((vcx.read(|cx| view.read(cx).split_host().read(cx).ratio()) - 0.38).abs() < 0.01);

    vcx.update(|_window, cx| {
        let source = view.read(cx).source_surface().clone();
        source.update(cx, |src, cx| {
            let len = src.document().len();
            src.document()
                .replace_range(
                    0..len,
                    "# 更新标题\n\n来自统一源码层的新内容。\n".to_owned(),
                )
                .expect("replace via source surface");
            src.sync_from_shared_document(cx);
        });
        view.update(cx, |md, cx| {
            let _ = md.sync_from_shared_document(cx);
        });
    });
    render_frames(&mut vcx, &view, 2);
    vcx.read(|cx| {
        let md = view.read(cx);
        let blocks = md.tree().visible_blocks();
        assert!(md.is_dirty());
        assert_eq!(blocks[0].entity.read(cx).display_text(), "更新标题");
        assert_eq!(
            blocks[1].entity.read(cx).display_text(),
            "来自统一源码层的新内容。"
        );
    });
    for mode in [MarkdownViewMode::Source, MarkdownViewMode::Live] {
        vcx.update(|_window, cx| view.update(cx, |md, cx| md.set_view_mode(mode, cx)));
        render_frames(&mut vcx, &view, 1);
    }
    vcx.read(|cx| {
        assert!(view.read(cx).is_dirty());
        assert!(
            view.read(cx)
                .document()
                .text()
                .contains("来自统一源码层的新内容。")
        );
    });
    let forked = vcx.update(|_window, cx| {
        MarkdownView::fork_from_existing(&view, Default::default(), cx).expect("fork view")
    });
    assert_eq!(vcx.read(|cx| view.read(cx).document().lease_count()), 2);
    drop(forked);
}

#[gpui::test]
fn rc5_live_unfocused_double_click_selects_exact_word_despite_syntax_expansion(
    cx: &mut TestAppContext,
) {
    let (_dir, _wb, view, mut vcx) = open_markdown(
        "占位块\n\n前文 **BoldTarget** 与 **加粗词** 中间 [LinkTarget](https://example.com) 结尾\n",
        cx,
    );
    let (spacer_block, rich_block) = vcx.read(|cx| {
        let blocks = view.read(cx).tree().visible_blocks();
        (blocks[0].entity.clone(), blocks[1].entity.clone())
    });

    for (needle, expected) in [
        ("BoldTarget", "BoldTarget"),
        ("LinkTarget", "LinkTarget"),
        ("粗", "粗"),
    ] {
        focus_block(&mut vcx, &spacer_block);
        render_frames(&mut vcx, &view, 2);
        assert!(vcx.update(|w, cx| !rich_block.read(cx).focus_handle.is_focused(w)));

        let pt = point_inside_substring(&rich_block, needle, &mut vcx);
        vcx.simulate_mouse_down(pt, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(pt, MouseButton::Left, Modifiers::none());
        render_frames(&mut vcx, &view, 2);

        vcx.update(|window, cx| {
            rich_block.update(cx, |blk, cx| {
                blk.on_mouse_down(&mouse_down_event(pt, 2), window, cx);
            });
        });
        render_frames(&mut vcx, &view, 1);

        let selected = vcx.read(|cx| {
            let blk = rich_block.read(cx);
            blk.display_text()[blk.selected_range.clone()].to_owned()
        });
        assert_eq!(
            selected, expected,
            "unfocused double-click must select `{expected}` despite syntax expansion"
        );
    }
}

#[gpui::test]
fn rc7_preview_hides_caret_allows_selection_and_copy_and_blocks_all_writes(
    cx: &mut TestAppContext,
) {
    let (_dir, _wb, view, mut vcx) = open_markdown("# 只读标题\n\nPreviewAlpha 段落内容。\n", cx);
    vcx.update(|_window, cx| {
        view.update(cx, |md, cx| md.set_view_mode(MarkdownViewMode::Preview, cx));
    });
    render_frames(&mut vcx, &view, 2);

    let para_block = vcx.read(|cx| view.read(cx).tree().visible_blocks()[1].entity.clone());
    let before_text = vcx.read(|cx| view.read(cx).document().text());
    let before_rev = vcx.read(|cx| view.read(cx).document().revision());

    let pt = point_inside_substring(&para_block, "PreviewAlpha", &mut vcx);
    let copied = copy_from_read_only_double_click(&mut vcx, &para_block, pt);
    assert_eq!(copied.as_deref(), Some("PreviewAlpha"));

    vcx.read(|cx| {
        let blk = para_block.read(cx);
        assert!(blk.is_read_only());
        assert!(!blk.has_cursor_blink_task());
        let status = view.read(cx).status_bar_contribution();
        assert_eq!(status.cursor_line, None);
        assert_eq!(status.selection_chars, Some("PreviewAlpha".chars().count()));
    });

    vcx.update(|window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("ILLEGAL".to_owned()));
        para_block.update(cx, |blk, cx| blk.on_paste(&Paste, window, cx));
        view.update(cx, |md, cx| {
            assert!(!md.insert_gfm_table(2, 2, cx));
            let _ = md.dispatch_document_command(DocumentCommand::Undo, window, cx);
        });
    });
    render_frames(&mut vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(view.read(cx).document().text(), before_text);
        assert_eq!(view.read(cx).document().revision(), before_rev);
    });
}

#[gpui::test]
fn rc3_and_rc4_mixed_inline_html_frontmatter_math_and_inputs_selection(cx: &mut TestAppContext) {
    let fixture = concat!(
        "---\n",
        "title: AlphaMeta\n",
        "---\n\n",
        "公式 $x^2 + 1$ 后面有 MixedTargetWord 文本\n\n",
        "<div><p>前置 <strong>HtmlTargetWord</strong> 后置</p></div>\n\n",
        "$$\nE = mc^2\n$$\n\n",
        "```rust-lang\nfn main() {}\n```\n",
    );
    let (_dir, _wb, view, mut vcx) = open_markdown(fixture, cx);
    vcx.update(|_window, cx| {
        view.update(cx, |md, cx| md.set_view_mode(MarkdownViewMode::Preview, cx));
    });
    render_frames(&mut vcx, &view, 3);

    let (fm_block, mixed_block, html_block, math_block, code_block) = vcx.read(|cx| {
        let blocks = view.read(cx).tree().visible_blocks();
        let find = |pred: &dyn Fn(&Block) -> bool| {
            blocks
                .iter()
                .find(|b| pred(b.entity.read(cx)))
                .expect("expected block")
                .entity
                .clone()
        };
        (
            find(&|b| b.record.is_yaml_frontmatter()),
            find(&|b| b.display_text().contains("MixedTargetWord")),
            find(&|b| b.kind() == BlockKind::HtmlBlock),
            find(&|b| b.kind() == BlockKind::MathBlock),
            find(&|b| b.kind().is_code_block()),
        )
    });
    let fm_pt = point_inside_substring(&fm_block, "AlphaMeta", &mut vcx);
    assert_eq!(
        copy_from_read_only_double_click(&mut vcx, &fm_block, fm_pt).as_deref(),
        Some("AlphaMeta")
    );
    let mixed_pt = point_inside_substring(&mixed_block, "MixedTargetWord", &mut vcx);
    assert_eq!(
        copy_from_read_only_double_click(&mut vcx, &mixed_block, mixed_pt).as_deref(),
        Some("MixedTargetWord")
    );
    assert!(vcx.read(|cx| html_block.read(cx).uses_rendered_html_selection()));
    let html_pt = point_inside_substring(&html_block, "HtmlTargetWord", &mut vcx);
    assert_eq!(
        copy_from_read_only_double_click(&mut vcx, &html_block, html_pt).as_deref(),
        Some("HtmlTargetWord")
    );
    let math_pt = vcx.read(|cx| {
        math_block
            .read(cx)
            .visual_bounds()
            .expect("math bounds")
            .center()
    });
    assert!(
        copy_from_read_only_double_click(&mut vcx, &math_block, math_pt)
            .as_deref()
            .is_some_and(|s| s.contains("E = mc^2"))
    );

    // RC4: Return to the Live mode to verify the code language box and the LaTeX source code box. Select items with two or three clicks, or select all.
    vcx.update(|_window, cx| {
        view.update(cx, |md, cx| md.set_view_mode(MarkdownViewMode::Live, cx))
    });
    render_frames(&mut vcx, &view, 2);

    vcx.update(|window, cx| {
        code_block.update(cx, |blk, cx| {
            let bounds = blk
                .code_language_last_bounds()
                .expect("code language bounds");
            let pt = point(bounds.left() + px(4.0), bounds.center().y);
            blk.on_code_language_mouse_down(&mouse_down_event(pt, 2), window, cx);
            assert_eq!(
                &blk.code_language_text()[blk.code_language_selected_range()],
                "rust"
            );
            blk.on_code_language_mouse_down(&mouse_down_event(pt, 3), window, cx);
            assert_eq!(
                &blk.code_language_text()[blk.code_language_selected_range()],
                "rust-lang"
            );
        });
    });

    focus_block(&mut vcx, &math_block);
    render_frames(&mut vcx, &view, 2);
    vcx.update(|window, cx| {
        math_block.update(cx, |blk, cx| {
            let src_len = blk.math_source_text().len();
            assert!(src_len > 0);
            let pt = blk
                .math_source_last_bounds()
                .map(|b| point(b.left() + px(4.0), b.center().y))
                .unwrap_or_else(|| point(px(10.0), px(10.0)));
            blk.on_math_source_mouse_down(&mouse_down_event(pt, 2), window, cx);
            assert!(!blk.math_source_selected_range().is_empty());
            blk.on_math_source_mouse_down(&mouse_down_event(pt, 3), window, cx);
            assert_eq!(blk.math_source_selected_range(), 0..src_len);
        });
    });
}

#[gpui::test]
fn rc6_cross_block_drag_and_select_all_projection_copy_and_clear(cx: &mut TestAppContext) {
    let (_dir, _wb, view, mut vcx) = open_markdown(
        "# 标题一\n\n第一段 alpha beta\n\n第二段 gamma delta\n\n第三段 epsilon\n",
        cx,
    );

    for mode in [MarkdownViewMode::Live, MarkdownViewMode::Preview] {
        vcx.update(|_window, cx| view.update(cx, |md, cx| md.set_view_mode(mode, cx)));
        render_frames(&mut vcx, &view, 2);

        let blocks: Vec<Entity<Block>> = vcx.read(|cx| {
            view.read(cx)
                .tree()
                .visible_blocks()
                .iter()
                .map(|v| v.entity.clone())
                .collect()
        });
        assert_eq!(blocks.len(), 4);

        let start_pt = point_inside_substring(&blocks[1], "alpha", &mut vcx);
        let end_pt = point_inside_substring(&blocks[3], "epsilon", &mut vcx);
        simulate_drag(&mut vcx, start_pt, end_pt);
        render_frames(&mut vcx, &view, 2);

        let expected = vcx.read(|cx| {
            let md = view.read(cx);
            assert!(md.cross_block_selection().is_some());
            assert!(blocks[0].read(cx).editor_selection_range.is_none());
            assert!(
                blocks[1..=3]
                    .iter()
                    .all(|b| b.read(cx).editor_selection_range.is_some())
            );
            let snap = md.selected_text_snapshot(cx).expect("cross snapshot");
            assert!(snap.contains("第二段 gamma delta"));
            assert_eq!(
                md.status_bar_contribution().selection_chars,
                Some(gmark_plugin_markdown::count_characters(&snap))
            );
            snap
        });

        vcx.dispatch_action(Copy);
        vcx.run_until_parked();
        assert_eq!(clipboard_text(&mut vcx).as_deref(), Some(expected.as_str()));

        vcx.dispatch_action(DismissTransientUi);
        render_frames(&mut vcx, &view, 1);
        vcx.read(|cx| {
            assert!(view.read(cx).cross_block_selection().is_none());
            assert!(
                blocks
                    .iter()
                    .all(|b| b.read(cx).editor_selection_range.is_none())
            );
        });

        focus_block(&mut vcx, &blocks[1]);
        vcx.dispatch_action(SelectAll);
        render_frames(&mut vcx, &view, 2);
        vcx.read(|cx| {
            assert!(view.read(cx).cross_block_selection().is_some());
            assert!(
                blocks
                    .iter()
                    .all(|b| b.read(cx).editor_selection_range.is_some())
            );
        });
        vcx.dispatch_action(Copy);
        vcx.run_until_parked();
        assert_eq!(
            clipboard_text(&mut vcx).as_deref(),
            Some("标题一\n第一段 alpha beta\n第二段 gamma delta\n第三段 epsilon")
        );

        let click_pt = point_inside_substring(&blocks[0], "标题一", &mut vcx);
        vcx.simulate_mouse_down(click_pt, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(click_pt, MouseButton::Left, Modifiers::none());
        render_frames(&mut vcx, &view, 1);
        vcx.read(|cx| {
            assert!(view.read(cx).cross_block_selection().is_none());
            assert!(
                blocks
                    .iter()
                    .all(|b| b.read(cx).editor_selection_range.is_none())
            );
        });
    }
}

/// R5 regression: a Markdown block must stop its 500ms caret-blink timer when a
/// non-empty text selection hides the caret, and restart it when the selection
/// collapses back to a caret. Both transitions reconcile through the shared
/// `should_run_cursor_blink` predicate during `render_inner`.
#[gpui::test]
fn r5_block_blink_task_stops_for_non_empty_selection_and_restarts_on_collapse(
    cx: &mut TestAppContext,
) {
    let (_dir, _wb, view, mut vcx) = open_markdown("# 标题\n\nBlinkTarget 段落内容。\n", cx);
    let block = vcx.read(|cx| view.read(cx).tree().visible_blocks()[1].entity.clone());

    // Focus the block with a collapsed caret in an active window: the blink timer starts.
    vcx.update(|window, cx| {
        window.activate_window();
        block.read(cx).focus_handle.clone().focus(window, cx);
        block.update(cx, |blk, cx| blk.move_to(0, cx));
    });
    render_frames(&mut vcx, &view, 2);
    vcx.read(|cx| {
        let blk = block.read(cx);
        assert!(blk.selected_range.is_empty());
        assert!(
            blk.has_cursor_blink_task(),
            "collapsed caret on a focused editable block must own a blink timer"
        );
    });

    // Extend to a non-empty selection: the caret is hidden, so the next render
    // must stop the timer instead of wasting 500ms wakeups on an invisible caret.
    vcx.update(|_window, cx| {
        block.update(cx, |blk, cx| blk.select_to(5, cx));
    });
    render_frames(&mut vcx, &view, 2);
    vcx.read(|cx| {
        let blk = block.read(cx);
        assert!(!blk.selected_range.is_empty());
        assert!(
            !blk.has_cursor_blink_task(),
            "non-empty selection hides the caret; the blink timer must stop"
        );
    });

    // Collapse the selection back to a caret: the next render restarts the timer.
    vcx.update(|_window, cx| {
        block.update(cx, |blk, cx| blk.move_to(3, cx));
    });
    render_frames(&mut vcx, &view, 2);
    vcx.read(|cx| {
        let blk = block.read(cx);
        assert!(blk.selected_range.is_empty());
        assert!(
            blk.has_cursor_blink_task(),
            "collapsing the selection must restart the blink timer"
        );
    });
}
