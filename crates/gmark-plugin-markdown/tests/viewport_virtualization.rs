// @author kongweiguang

//! 2.2 视口虚拟化行为回归：巨型表格/代码块按段受限，聚焦行离开视口后仍由 ListState 保活。

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    BlockEvent, CalloutVariant, MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory,
    MarkdownView, SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::DocumentOpenRequest;
use gpui::{
    App, Entity, IntoElement, ListOffset, ParentElement as _, Styled, TestAppContext,
    VisualTestContext, Window, div, px, size,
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

struct Host(Entity<MarkdownView>);

impl gpui::Render for Host {
    fn render(&mut self, _window: &mut Window, _cx: &mut gpui::Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

fn open_markdown<'a>(
    content: &str,
    cx: &'a mut TestAppContext,
) -> (TempDir, Entity<MarkdownView>, &'a mut VisualTestContext) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("virtualized.md");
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

/// 重置与后续增删沿用新的估算高度，避免滚动条继续引用上一次文档的范围。
#[test]
fn list_height_hint_survives_splice_and_changes_on_reset() {
    let state = gpui::ListState::new(0, gpui::ListAlignment::Top, px(0.0))
        .with_uniform_item_height(px(32.0));
    state.splice(0..0, 10);
    assert_eq!(state.max_offset_for_scrollbar().y, px(320.0));
    state.reset_with_uniform_height(3, px(50.0));
    assert_eq!(state.max_offset_for_scrollbar().y, px(150.0));
    state.splice(3..3, 1);
    assert_eq!(state.max_offset_for_scrollbar().y, px(200.0));
}

/// 渲染列使用虚拟列表，真实溢出时仍须向用户暴露可发现的滚动位置。
#[gpui::test]
fn rendered_scrollbar_appears_only_when_content_overflows(cx: &mut TestAppContext) {
    let long_content = (0..160)
        .map(|index| format!("Paragraph {index} keeps the document tall enough.\n\n"))
        .collect::<String>();
    let (_dir, view, vcx) = open_markdown(&long_content, cx);
    render_frames(vcx, &view, 4);
    assert!(
        vcx.debug_bounds("markdown-rendered-scrollbar-thumb")
            .is_some()
    );
}

/// 长文需要覆盖滚轮、轨道与拖动路径，避免仅有可见外观而无法控制虚拟列表。
#[gpui::test]
fn rendered_scrollbar_controls_virtual_content(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, ScrollDelta, ScrollEvent, point};

    let content = (0..600)
        .map(|index| format!("Paragraph {index} keeps the document tall enough.\n\n"))
        .collect::<String>();
    let (_dir, view, vcx) = open_markdown(&content, cx);
    render_frames(vcx, &view, 4);
    let track = vcx
        .debug_bounds("markdown-rendered-scrollbar")
        .expect("track");
    let thumb = vcx
        .debug_bounds("markdown-rendered-scrollbar-thumb")
        .expect("thumb");
    let center_x = track.center().x;
    vcx.simulate_event(ScrollEvent {
        position: point(center_x, thumb.center().y),
        delta: ScrollDelta::Lines(point(0.0, -3.0)),
        ..Default::default()
    });
    render_frames(vcx, &view, 2);
    assert!(
        vcx.read(|cx| view.read(cx).rendered_scroll_offset_y()) < 0.0,
        "wheel over track scrolls"
    );
    let thumb = vcx
        .debug_bounds("markdown-rendered-scrollbar-thumb")
        .expect("thumb after wheel");
    vcx.simulate_mouse_down(thumb.center(), MouseButton::Left, Modifiers::default());
    vcx.simulate_mouse_move(
        point(center_x, track.bottom() - px(1.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
    vcx.simulate_mouse_up(
        point(center_x, track.bottom() - px(1.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
    render_frames(vcx, &view, 5);
    vcx.read(|cx| {
        let view = view.read(cx);
        assert!(!view.rendered_list_state().is_scrollbar_dragging());
        assert!(
            view.rendered_list_state().logical_scroll_top().item_ix > 500,
            "drag reaches last rows, got {}",
            view.rendered_list_state().logical_scroll_top().item_ix
        );
    });
    vcx.simulate_click(point(center_x, track.top() + px(1.0)), Modifiers::default());
    render_frames(vcx, &view, 3);
    assert!(
        vcx.read(|cx| view
            .read(cx)
            .rendered_list_state()
            .logical_scroll_top()
            .item_ix)
            < 5,
        "track click reaches first rows"
    );
}

/// 短文不应显示没有可滚动范围的装饰滑块。
#[gpui::test]
fn rendered_scrollbar_is_absent_without_overflow(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_markdown("# short\n", cx);
    render_frames(vcx, &view, 4);
    assert!(
        vcx.debug_bounds("markdown-rendered-scrollbar-thumb")
            .is_none()
    );
}

#[gpui::test]
fn giant_table_and_code_use_bounded_rows_without_changing_root_identity(cx: &mut TestAppContext) {
    let mut source = String::new();
    source.push_str("| A | B |\n| --- | --- |\n");
    for row in 0..250 {
        source.push_str(&format!("| row {row} | value {row} |\n"));
    }
    source.push_str("\n```rust\n");
    for line in 0..300 {
        source.push_str(&format!("let value_{line} = {line};\n"));
    }
    source.push_str("```\n");
    let (_dir, view, vcx) = open_markdown(&source, cx);
    render_frames(vcx, &view, 2);

    vcx.read(|cx| {
        let view = view.read(cx);
        let roots = view.visible_root_ids();
        assert_eq!(roots.len(), 2, "table and code remain two stable roots");
        assert!(
            view.rendered_virtual_row_count() >= 6,
            "giant table/code must be planned as bounded chunks, got {} rows",
            view.rendered_virtual_row_count()
        );
        for root in &roots {
            assert!(
                view.rendered_root_row_index(*root).is_some(),
                "every visible root must remain locatable by stable UUID"
            );
        }
        assert!(
            !view.rendered_viewport_root_ids(cx).is_empty(),
            "virtual viewport must expose the actually rendered roots"
        );
    });
}

#[gpui::test]
fn focused_row_stays_rendered_after_scrolling_to_far_end(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..160 {
        source.push_str(&format!(
            "Paragraph {index} keeps the document tall enough.\n\n"
        ));
    }
    let (_dir, view, vcx) = open_markdown(&source, cx);
    render_frames(vcx, &view, 2);
    let (first_id, last_root) = vcx.read(|cx| {
        let view = view.read(cx);
        let first = view.tree().visible_blocks()[0].entity.clone();
        (
            first.entity_id(),
            *view.visible_root_ids().last().expect("last root"),
        )
    });
    vcx.update(|window, cx| {
        window.activate_window();
        view.update(cx, |view, cx| {
            view.set_active_block_id(Some(first_id), cx);
        });
        let block = view
            .read(cx)
            .tree()
            .block_entity_by_id(first_id)
            .expect("first block");
        let handle = block.read(cx).focus_handle.clone();
        handle.focus(window, cx);
    });
    render_frames(vcx, &view, 2);
    assert!(
        vcx.update(|_window, cx| view.read(cx).scroll_to_rendered_root(last_root)),
        "far root must be locatable through the stable row plan"
    );
    render_frames(vcx, &view, 3);
    vcx.read(|cx| {
        let view = view.read(cx);
        let roots = view.rendered_viewport_root_ids(cx);
        assert!(
            roots.contains(&last_root),
            "scroll target root must be rendered after scrolling: {roots:?}"
        );
        assert!(
            roots.len() < view.visible_root_ids().len(),
            "viewport must not fall back to rendering every root"
        );
        assert!(
            view.rendered_scroll_offset_y() < -100.0,
            "scroll action must move the real ListState offset"
        );
    });
    // 保活输入行：视口外聚焦块仍由 ListState 焦点句柄保留在渲染集合中。
    vcx.read(|cx| {
        let view = view.read(cx);
        assert!(
            view.rendered_viewport_root_ids(cx)
                .contains(&view.visible_root_ids()[0]),
            "focused off-screen row must stay mounted for keyboard/IME continuity"
        );
    });
}

#[gpui::test]
fn giant_table_measurements_reuse_across_slices_and_scroll_frames(cx: &mut TestAppContext) {
    let mut source = String::from("| A | B |\n| --- | --- |\n");
    for row in 0..250 {
        source.push_str(&format!("| row {row} | value {row} |\n"));
    }
    let (_dir, view, vcx) = open_markdown(&source, cx);
    render_frames(vcx, &view, 2);
    let before = vcx.read(|cx| {
        let block = view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| {
                visible.entity.read(cx).kind() == gmark_plugin_markdown::BlockKind::Table
            })
            .expect("table block")
            .entity
            .clone();
        block.read(cx).table_full_measure_count()
    });
    assert!(before <= 2, "first frame may measure once, got {before}");
    vcx.update(|_window, cx| {
        view.read(cx).rendered_list_state().scroll_to(ListOffset {
            item_ix: 3,
            offset_in_item: px(0.0),
        });
    });
    render_frames(vcx, &view, 4);
    let after = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| {
                visible.entity.read(cx).kind() == gmark_plugin_markdown::BlockKind::Table
            })
            .expect("table block")
            .entity
            .read(cx)
            .table_full_measure_count()
    });
    assert_eq!(
        before, after,
        "scrolling across table slices must reuse cached full-table measurements"
    );
}

#[gpui::test]
fn go_to_line_inside_giant_code_and_table_scrolls_target_slice(cx: &mut TestAppContext) {
    let mut code = String::from("```rust\n");
    for line in 0..300 {
        code.push_str(&format!("let value_{line} = {line};\n"));
    }
    code.push_str("```\n");
    let (_dir, view, vcx) = open_markdown(&code, cx);
    render_frames(vcx, &view, 2);
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(250, None, cx);
        });
    });
    render_frames(vcx, &view, 6);
    vcx.read(|cx| {
        let top = view.read(cx).rendered_list_state().logical_scroll_top();
        assert_eq!(
            top.item_ix, 2,
            "go-to-line in giant code must target the containing slice row, got {top:?}"
        );
    });

    let mut table = String::from("| A | B |\n| --- | --- |\n");
    for row in 0..250 {
        table.push_str(&format!("| row {row} | value {row} |\n"));
    }
    let (_table_dir, table_view, table_vcx) = open_markdown(&table, cx);
    render_frames(table_vcx, &table_view, 2);
    table_vcx.update(|_window, cx| {
        table_view.update(cx, |view, cx| {
            view.jump_to_source_line(202, None, cx);
        });
    });
    render_frames(table_vcx, &table_view, 6);
    table_vcx.read(|cx| {
        let top = table_view
            .read(cx)
            .rendered_list_state()
            .logical_scroll_top();
        assert_eq!(
            top.item_ix, 2,
            "go-to-line in giant table must target the containing slice row, got {top:?}"
        );
    });
}

#[gpui::test]
fn focusing_giant_code_slice_preserves_global_line_offset(cx: &mut TestAppContext) {
    let mut code = String::from("```rust\n");
    for line in 0..300 {
        code.push_str(&format!("let value_{line} = {line};\n"));
    }
    code.push_str("```\n");
    let (_dir, view, vcx) = open_markdown(&code, cx);
    render_frames(vcx, &view, 2);
    vcx.update(|_window, cx| {
        view.read(cx).rendered_list_state().scroll_to(ListOffset {
            item_ix: 2,
            offset_in_item: px(300.0),
        });
    });
    render_frames(vcx, &view, 2);
    let block = vcx.read(|cx| view.read(cx).tree().visible_blocks()[0].entity.clone());
    let cursor_byte: usize = code.lines().take(261).map(|line| line.len() + 1).sum();
    vcx.update(|window, cx| {
        window.activate_window();
        let id = block.entity_id();
        view.update(cx, |view, cx| view.set_active_block_id(Some(id), cx));
        block.update(cx, |block, cx| {
            let offset = cursor_byte.min(block.display_text().len());
            block.move_to(offset, cx);
        });
        let handle = block.read(cx).focus_handle.clone();
        handle.focus(window, cx);
    });
    render_frames(vcx, &view, 3);
    vcx.read(|cx| {
        let view = view.read(cx);
        assert_eq!(
            view.rendered_virtual_row_count(),
            3,
            "focused mega code must stay sliced instead of expanding the full block"
        );
        let top = view.rendered_list_state().logical_scroll_top();
        assert_eq!(top.item_ix, 2);
    });
}

#[gpui::test]
fn projection_rebuild_reuses_unchanged_suffix_identity_and_keeps_scroll_row(
    cx: &mut TestAppContext,
) {
    let mut source = String::new();
    for index in 0..120 {
        source.push_str(&format!(
            "Paragraph {index} keeps a stable identity across projection rebuild.\n\n"
        ));
    }
    let (_dir, view, vcx) = open_markdown(&source, cx);
    render_frames(vcx, &view, 3);
    vcx.update(|_window, cx| {
        view.read(cx).rendered_list_state().scroll_to(ListOffset {
            item_ix: 80,
            offset_in_item: px(0.0),
        });
    });
    render_frames(vcx, &view, 3);
    let (saved_record_id, old_row_index) = vcx.read(|cx| {
        let view = view.read(cx);
        let block = view.tree().visible_blocks()[80].entity.clone();
        let id = block.read(cx).record.id;
        let row = view.rendered_root_row_index(id).expect("suffix row");
        (id, row)
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.document()
                .replace_range(
                    0..0,
                    "Inserted prefix paragraph before the suffix.\n\n".to_owned(),
                )
                .expect("insert prefix");
            assert!(view.sync_from_shared_document(cx));
        });
    });
    render_frames(vcx, &view, 4);
    vcx.read(|cx| {
        let view = view.read(cx);
        assert!(
            view.tree()
                .visible_blocks()
                .iter()
                .any(|visible| visible.entity.read(cx).record.id == saved_record_id),
            "unchanged suffix block must keep its stable UUID across projection rebuild"
        );
        let new_row = view
            .rendered_root_row_index(saved_record_id)
            .expect("suffix root row after rebuild");
        assert!(new_row > old_row_index);
        let top = view.rendered_list_state().logical_scroll_top();
        assert_eq!(
            top.item_ix, new_row,
            "scroll anchor must follow reused suffix identity, not jump to prefix/top"
        );
    });
}

#[gpui::test]
fn table_cell_selection_only_repaints_and_change_remeasures_target_slice(cx: &mut TestAppContext) {
    let mut table = String::from("| A | B |\n| --- | --- |\n");
    for row in 0..250 {
        table.push_str(&format!("| row {row} | value {row} |\n"));
    }
    let (_dir, view, vcx) = open_markdown(&table, cx);
    render_frames(vcx, &view, 2);
    let cell = vcx.read(|cx| {
        let table = view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| {
                visible.entity.read(cx).kind() == gmark_plugin_markdown::BlockKind::Table
            })
            .expect("table block")
            .entity
            .clone();
        let table = table.read(cx);
        table.table_runtime.as_ref().expect("table runtime").rows[200][0].clone()
    });
    let before = vcx.read(|cx| view.read(cx).rendered_remeasure_row_count());
    vcx.update(|_window, cx| {
        cell.update(cx, |_block, cx| cx.emit(BlockEvent::SelectionChanged));
    });
    render_frames(vcx, &view, 2);
    let after_selection = vcx.read(|cx| view.read(cx).rendered_remeasure_row_count());
    assert_eq!(
        after_selection, before,
        "selection-only event must not remeasure any table slice"
    );
    vcx.update(|_window, cx| {
        cell.update(cx, |_block, cx| cx.emit(BlockEvent::Changed));
    });
    render_frames(vcx, &view, 2);
    let after_change = vcx.read(|cx| view.read(cx).rendered_remeasure_row_count());
    assert_eq!(
        after_change.saturating_sub(after_selection),
        1,
        "editing a far table cell must remeasure only its target slice row"
    );
}

#[gpui::test]
fn idle_frames_and_scroll_reuse_folded_visible_cache(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..200 {
        source.push_str(&format!(
            "Paragraph {index} stays in the visible cache.\n\n"
        ));
    }
    let (_dir, view, vcx) = open_markdown(&source, cx);
    render_frames(vcx, &view, 2);
    let before = vcx.read(|cx| view.read(cx).visible_render_cache_rebuild_count());
    render_frames(vcx, &view, 6);
    vcx.update(|_window, cx| {
        view.read(cx).rendered_list_state().scroll_to(ListOffset {
            item_ix: 12,
            offset_in_item: px(0.0),
        });
    });
    render_frames(vcx, &view, 3);
    let after = vcx.read(|cx| view.read(cx).visible_render_cache_rebuild_count());
    assert_eq!(
        before, after,
        "idle and scrolling frames must not rebuild the full visible block/entity cache"
    );
}

#[gpui::test]
fn geometry_change_schedules_generation_batches_without_visible_cache_scan(
    cx: &mut TestAppContext,
) {
    let mut source = String::new();
    for index in 0..160 {
        source.push_str(&format!(
            "Paragraph {index} is long enough to have layout geometry cache entries.\n\n"
        ));
    }
    let (_dir, view, vcx) = open_markdown(&source, cx);
    render_frames(vcx, &view, 3);
    let (cache_before, stats_before) = vcx.read(|cx| {
        let view = view.read(cx);
        (
            view.visible_render_cache_rebuild_count(),
            view.layout_cache_stats(cx),
        )
    });
    vcx.simulate_resize(size(px(720.0), px(520.0)));
    render_frames(vcx, &view, 3);
    vcx.read(|cx| {
        let view = view.read(cx);
        let stats_after = view.layout_cache_stats(cx);
        assert!(
            stats_after.deferred_scheduled > stats_before.deferred_scheduled,
            "geometry change must mark old-generation cache entries for batched cleanup"
        );
        assert!(
            stats_after.deferred_processed > stats_before.deferred_processed,
            "deferred cleanup batches must be consumed over frames"
        );
        assert_eq!(
            view.visible_render_cache_rebuild_count(),
            cache_before,
            "width change must not rebuild/scan the full visible block cache"
        );
    });
}

#[gpui::test]
fn local_image_has_pending_asset_key_before_first_render(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let image_path = dir.path().join("local.png");
    std::fs::write(&image_path, b"placeholder").expect("write image fixture");
    let path = dir.path().join("image.md");
    std::fs::write(&path, "![alt](local.png)\n").expect("write markdown");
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
    let key_identity = cx.update(|cx| {
        let view = view.read(cx);
        view.tree().visible_blocks()[0]
            .entity
            .read(cx)
            .image_runtime()
            .and_then(|runtime| runtime.asset_key.as_ref())
            .map(|key| key.identity.clone())
    });
    assert!(
        key_identity
            .as_deref()
            .is_some_and(|identity| identity.starts_with("pending-local:")),
        "local image must construct with a placeholder asset key before scheduling, got {key_identity:?}"
    );
}

/// 生产自适应策略：大根量文档首开自动只物化视口窗口，滚动/远跳按需水合且不丢全文。
#[gpui::test]
fn adaptive_virtual_materialization_bounds_entities_and_keeps_far_jump(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..600 {
        source.push_str(&format!("Paragraph {index} adaptive virtual body.\n\n"));
    }
    let (_dir, view, vcx) = open_markdown(&source, cx);
    render_frames(vcx, &view, 3);
    vcx.read(|cx| {
        let view = view.read(cx);
        assert!(view.virtual_materialization_enabled());
        assert_eq!(view.logical_root_count(), 600);
        let materialized = view.virtual_materialized_root_indices();
        assert!(
            !materialized.is_empty() && materialized.len() < 200,
            "first frame must materialize bounded viewport window, got {}",
            materialized.len()
        );
        assert!(view.virtual_entity_creations() < 600);
        assert!(view.block_subscription_count() <= materialized.len().max(8) + 4);
        assert_eq!(view.visible_root_ids().len(), 600);
        assert!(view.rendered_virtual_row_count() >= 600);
        let full = view.tree().markdown_text(cx);
        assert!(full.contains("Paragraph 0 adaptive virtual body."));
        assert!(full.contains("Paragraph 599 adaptive virtual body."));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(599 * 2, None, cx);
        });
    });
    render_frames(vcx, &view, 6);
    vcx.read(|cx| {
        let view = view.read(cx);
        let last_root = *view.visible_root_ids().last().expect("last logical root");
        assert!(
            view.rendered_viewport_root_ids(cx).contains(&last_root),
            "far jump must materialize and render target root: last={last_root:?} rendered={:?} materialized={:?} top={} rows={} offset={}",
            view.rendered_viewport_root_ids(cx),
            view.virtual_materialized_root_indices(),
            view.rendered_list_state().logical_scroll_top().item_ix,
            view.rendered_virtual_row_count(),
            view.rendered_scroll_offset_y(),
        );
        assert!(view.rendered_scroll_offset_y() < -100.0);
        assert!(view.tree().virtual_materialized_root_indices().len() < 200);
        assert!(view.virtual_entity_releases() > 0);
        assert!(!view.has_pending_recovery_input());
    });
}

/// 生产自适应虚拟模式下 I3 预览与巨型表格跳转仍定位到目标表格切片，不强制 Source。
#[gpui::test]
fn adaptive_virtual_preview_and_table_jump_materializes_target_slice(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..300 {
        source.push_str(&format!("Paragraph {index} preview anchor body.\n\n"));
    }
    source.push_str("| A | B |\n| --- | --- |\n");
    for row in 0..250 {
        source.push_str(&format!("| row {row} | value {row} |\n"));
    }
    let (_dir, view, vcx) = open_markdown(&source, cx);
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_view_mode(gmark_plugin_markdown::MarkdownViewMode::Preview, cx);
        });
    });
    render_frames(vcx, &view, 3);
    let table_record_id = vcx.read(|cx| {
        let view = view.read(cx);
        assert!(view.virtual_materialization_enabled());
        assert!(view.rendered_virtual_row_count() >= 300);
        assert!(view.tree().virtual_materialized_root_indices().len() < 200);
        view.tree()
            .virtual_visible_block_metas(None)
            .into_iter()
            .find_map(|meta| {
                (meta.kind == gmark_plugin_markdown::BlockKind::Table).then_some(meta.record_id)
            })
            .expect("logical table meta")
    });
    // 300 个段落共 600 行；表格表头在 600，行 200 位于 602+200。
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(802, None, cx);
        });
    });
    render_frames(vcx, &view, 6);
    vcx.read(|cx| {
        let view = view.read(cx);
        assert_eq!(
            view.view_mode(),
            gmark_plugin_markdown::MarkdownViewMode::Preview,
            "table jump must keep Preview mode instead of forcing Source"
        );
        let viewport_roots = view.rendered_viewport_root_ids(cx);
        assert!(
            viewport_roots.contains(&table_record_id),
            "table jump target root must be rendered in preview viewport: target={table_record_id:?} rendered={viewport_roots:?} materialized={:?} top={} rows={}",
            view.virtual_materialized_root_indices(),
            view.rendered_list_state().logical_scroll_top().item_ix,
            view.rendered_virtual_row_count(),
        );
        assert!(
            view.rendered_list_state().logical_scroll_top().item_ix >= 300,
            "expected table jump to land at or after row 300, got item_ix {} roots {:?}",
            view.rendered_list_state().logical_scroll_top().item_ix,
            viewport_roots
        );
        let table = view
            .tree()
            .block_entity_by_record_id(table_record_id)
            .expect("target table root materialized on demand");
        assert_eq!(
            table.read(cx).kind(),
            gmark_plugin_markdown::BlockKind::Table
        );
        assert!(view.tree().virtual_materialized_root_indices().len() < 200);
        let cells = view.virtual_table_cell_count();
        assert!(
            cells > 0 && cells < 400,
            "giant table must lazily create only visible slice cells, got {cells}"
        );
    });
}

/// 100k 行混合文档首开仅物化有界视口实体与表格切片，全文仍可无损读取且远跳不升级全量。
#[gpui::test]
fn hundred_thousand_line_mixed_document_first_open_materializes_bounded_window(
    cx: &mut TestAppContext,
) {
    let mut source = String::new();
    for index in 0..6000 {
        source.push_str(&format!(
            "## 标题 {index}\n\n混合正文 {index} 保留 **粗体** 与中文。\n\n- 列表项 {index}\n\n> 引用 {index}\n\n"
        ));
    }
    source.push_str("```rust\n");
    for line in 0..30_000 {
        source.push_str(&format!("let value_{line} = {line};\n"));
    }
    source.push_str("```\n\n");
    source.push_str("| A | B |\n| --- | --- |\n");
    for row in 0..22_000 {
        source.push_str(&format!("| row {row} | value {row} |\n"));
    }
    assert!(source.lines().count() >= 100_000);
    let source_for_open = source.clone();
    let (_dir, view, vcx) = open_markdown(&source_for_open, cx);
    render_frames(vcx, &view, 2);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.tree().is_virtual());
        let logical = view_ref.logical_root_count();
        assert!(logical > 1000, "mixed doc must have many logical roots: {logical}");
        let materialized = view_ref.virtual_materialized_root_indices();
        assert!(
            !materialized.is_empty() && materialized.len() < 200,
            "first open must stay bounded: {}",
            materialized.len()
        );
        assert!(view_ref.virtual_entity_creations() < (logical as u64) / 4);
        assert!(view_ref.virtual_table_cell_count() < 400);
        let actual = view_ref.tree().markdown_text(cx);
        if actual.as_bytes() != source.as_bytes() {
            let actual_bytes = actual.as_bytes();
            let source_bytes = source.as_bytes();
            let min_len = actual_bytes.len().min(source_bytes.len());
            let first_diff = actual_bytes
                .iter()
                .zip(source_bytes.iter())
                .position(|(left, right)| left != right)
                .unwrap_or(min_len);
            let start = first_diff.saturating_sub(24);
            let actual_end = (first_diff + 24).min(source_bytes.len());
            let actual_snippet =
                String::from_utf8_lossy(&actual_bytes[start.min(actual_end)..actual_end]);
            let source_snippet =
                String::from_utf8_lossy(&source_bytes[start.min(source_bytes.len())..actual_end]);
            panic!(
                "virtual markdown text differs: actual_len={} source_len={} first_diff={} actual_snippet={:?} source_snippet={:?}",
                actual_bytes.len(),
                source_bytes.len(),
                first_diff,
                actual_snippet,
                source_snippet,
            );
        }
        assert!(actual.as_bytes() == source.as_bytes());
    });
    // 远跳到巨型表格尾部：仅物化目标根及其切片单元格，不把全文升级为完整实体树。
    let target_line = source.lines().count().saturating_sub(3);
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(target_line, None, cx);
        });
    });
    render_frames(vcx, &view, 4);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.tree().is_virtual());
        assert!(view_ref.tree().virtual_materialized_root_indices().len() < 200);
        let cells = view_ref.virtual_table_cell_count();
        assert!(
            cells > 0 && cells < 400,
            "target table slice cells: {cells}"
        );
    });
}

/// 首段活动根保持 pinned 与真实视口窗口相互独立；远滚后不物化中间区间。
#[gpui::test]
fn virtual_scroll_with_pinned_head_keeps_intermediate_roots_unloaded(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..600 {
        source.push_str(&format!("Paragraph {index} scroll anchor body.\n\n"));
    }
    let (_dir, view, vcx) = open_markdown(&source, cx);
    render_frames(vcx, &view, 3);
    let first_id = vcx.read(|cx| {
        let view = view.read(cx);
        let first = view
            .tree()
            .visible_blocks()
            .first()
            .expect("first block")
            .entity
            .entity_id();
        assert!(view.tree().virtual_materialized_root_indices().contains(&0));
        first
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_active_block_id(Some(first_id), cx);
            view.rendered_list_state().scroll_to(ListOffset {
                item_ix: 590,
                offset_in_item: px(0.0),
            });
            cx.notify();
        });
    });
    render_frames(vcx, &view, 6);
    vcx.read(|cx| {
        let view = view.read(cx);
        let materialized = view.tree().virtual_materialized_root_indices();
        assert!(view.tree().is_virtual());
        assert!(materialized.contains(&0), "pinned active head root kept");
        assert!(
            materialized.iter().any(|&ordinal| ordinal >= 550),
            "tail viewport roots materialized: {materialized:?}"
        );
        assert!(
            !materialized
                .iter()
                .any(|&ordinal| (50..500).contains(&ordinal)),
            "intermediate roots must stay unloaded: {materialized:?}"
        );
        assert!(materialized.len() < 200);
    });
}

#[gpui::test]
fn callout_variant_menu_change_rebuilds_plan_without_focus_change(cx: &mut TestAppContext) {
    let source = "> [!NOTE] 提示\n> Callout 正文\n";
    let (_dir, view, vcx) = open_markdown(source, cx);
    render_frames(vcx, &view, 2);
    let (target, block) = vcx.read(|cx| {
        let view = view.read(cx);
        let block = view
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| {
                matches!(
                    visible.entity.read(cx).kind(),
                    gmark_plugin_markdown::BlockKind::Callout(_)
                )
            })
            .expect("callout block")
            .entity
            .clone();
        let target = block.read(cx).record.id;
        assert_eq!(view.rendered_callout_variant_tag(target), Some(0));
        (target, block)
    });
    vcx.update(|_window, cx| {
        block.update(cx, |_block, cx| {
            cx.emit(BlockEvent::RequestChangeCalloutVariant {
                variant: CalloutVariant::Warning,
            });
        });
    });
    render_frames(vcx, &view, 3);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).rendered_callout_variant_tag(target),
            Some(3),
            "callout variant menu change must invalidate and rebuild the row plan"
        );
    });
}
