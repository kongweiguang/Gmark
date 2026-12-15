// @author kongweiguang

//! 真实 GPUI 右键交互回归：从块/单元格/代码切片命中与事件传播，到 `OverlayStack`
//! 菜单与粘贴目标校验，覆盖选区内保留、区外按命中偏移、空白/过期/只读/IME 拒绝，
//! 以及表格、代码、跨块、滚动后命中、空文档和键盘/菜单直派路径。

use std::ops::Range;
use std::sync::{Arc, Mutex};

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    Block, BlockEvent, BlockKind, CrossBlockSelection, MarkdownEditorSettings, MarkdownOpenOptions,
    MarkdownPluginFactory, MarkdownView, MarkdownViewMode, SharedMarkdownViewState,
    SharedRenderAssetManager, build_editor_context_menu_items,
};
use gmark_plugin_sdk::PaneItemEvent;
use gmark_ui::actions::{Paste, install_keybindings};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::chrome::{MenuBarView, ShellChromeAction, StandardChromeSlot};
use gmark_workbench::overlay::TransientOverlayState;
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, InfoModal, ModalDialogState,
    PaneItemEventSink, PluginFactoryRegistry, Workbench,
};
use gpui::{
    App, AppContext as _, ClipboardItem, CompositionEnd, Entity, EntityInputHandler, Modifiers,
    MouseButton, Pixels, Point, TestAppContext, VisualTestContext, point, px,
};
use tempfile::TempDir;

/// 初始化真实快捷键绑定与工作台依赖的全局状态，让右键菜单与 Ctrl+V 都走应用同一路径。
fn init_globals(cx: &mut App) {
    install_keybindings(cx, &Default::default());
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

type OpenedMarkdownCapturing<'a> = (
    TempDir,
    Entity<Workbench>,
    Entity<MarkdownView>,
    &'a mut VisualTestContext,
    Arc<Mutex<Vec<PaneItemEvent>>>,
);

/// 在隔离临时目录打开工作台 Markdown 窗口，并收集视图发出的声明式事件，
/// 避免接触真实用户资料与系统剪贴板，同时便于核对右键链接打开与 Ctrl+单击一致。
fn open_markdown_in_workbench_capturing_events<'a>(
    file_name: &str,
    content: &str,
    cx: &'a mut TestAppContext,
) -> OpenedMarkdownCapturing<'a> {
    let dir = TempDir::new().expect("tempdir");
    let file_path = dir.path().join(file_name);
    std::fs::write(&file_path, content).expect("write markdown");
    cx.update(init_globals);
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured_sink = Arc::clone(&captured);
    let (workbench, vcx) = cx.add_window_view(|_window, cx| {
        let weak_wb = cx.entity().downgrade();
        let event_sink: PaneItemEventSink = Arc::new(move |event, window, cx| {
            captured_sink
                .lock()
                .expect("lock captured events")
                .push(event.clone());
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
            .expect("register markdown plugin");
        Workbench::with_factories(Arc::new(registry), cx)
    });
    let md_view = vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_document(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    file_path,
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
                .expect("downcast markdown view")
        })
    });
    (dir, workbench, md_view, vcx, captured)
}

/// 在隔离临时目录打开工作台 Markdown 窗口，复用捕获事件的同一打开路径。
fn open_markdown_in_workbench<'a>(
    file_name: &str,
    content: &str,
    cx: &'a mut TestAppContext,
) -> (
    TempDir,
    Entity<Workbench>,
    Entity<MarkdownView>,
    &'a mut VisualTestContext,
) {
    let (dir, workbench, md_view, vcx, _captured) =
        open_markdown_in_workbench_capturing_events(file_name, content, cx);
    (dir, workbench, md_view, vcx)
}

/// 连续绘制若干帧，消费右键队列、延后聚焦与布局探测的 GPUI 帧效果。
fn render_frames(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>, count: usize) {
    for _ in 0..count {
        vcx.update(|window, cx| {
            view.update(cx, |_, cx| cx.notify());
            window.refresh();
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();
    }
}

/// 读取当前可见块实体快照，供按真实渲染顺序和命中坐标构造右键输入。
fn visible_blocks(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>) -> Vec<Entity<Block>> {
    vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .map(|visible| visible.entity.clone())
            .collect()
    })
}

/// 将焦点与折叠光标放到指定块的 clean 偏移，模拟右键前已有其它焦点块的场景。
fn focus_and_caret(vcx: &mut VisualTestContext, block: &Entity<Block>, clean_offset: usize) {
    vcx.update(|window, cx| {
        block.update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            let display_offset = blk.clean_to_current_range(clean_offset..clean_offset).start;
            blk.move_to(display_offset, cx);
        });
    });
}

/// 根据同帧排版几何把 clean 偏移换成窗口坐标，并允许水平偏移探针落在指定字形边缘外；
/// 无几何时退到块或视口可见位置。
fn point_at_clean_offset_with_dx(
    block: &Entity<Block>,
    clean_offset: usize,
    dx: Pixels,
    view: &Entity<MarkdownView>,
    vcx: &mut VisualTestContext,
) -> Point<Pixels> {
    vcx.read(|cx| {
        let blk = block.read(cx);
        let display_offset = blk.clean_to_current_range(clean_offset..clean_offset).start;
        if let (Some(bounds), Some(lines)) = (blk.last_bounds, blk.last_layout.as_ref())
            && let Some(line) = lines.first()
            && let Some(pos) = line.position_for_index(display_offset, blk.last_line_height)
        {
            return point(
                bounds.left() + pos.x + dx,
                bounds.top() + pos.y + blk.last_line_height * 0.5,
            );
        }
        if let Some(bounds) = blk.visual_bounds() {
            return point(bounds.left() + px(4.0), bounds.center().y);
        }
        let viewport = view.read(cx).rendered_viewport_bounds();
        point(viewport.left() + px(80.0), viewport.top() + px(40.0))
    })
}

/// 根据同帧排版几何把 clean 偏移换成窗口坐标；横向落在偏移字素边界左侧 0.5px，
/// 避开浮点边界抖动及 GPUI `closest_index_for_x` 在最后一个字形内部回退到文本末尾。
fn point_at_clean_offset(
    block: &Entity<Block>,
    clean_offset: usize,
    view: &Entity<MarkdownView>,
    vcx: &mut VisualTestContext,
) -> Point<Pixels> {
    point_at_clean_offset_with_dx(block, clean_offset, px(-0.5), view, vcx)
}

/// 只写入 GPUI 测试平台的模拟剪贴板，绝不触碰宿主真实剪贴板。
fn write_test_clipboard(vcx: &mut VisualTestContext, text: &str) {
    vcx.update(|_window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
    });
}

/// 发送真实 GPUI 右键按下事件并绘制一帧，触发命中块/空白的事件传播与浮层投递。
fn right_click_at(
    vcx: &mut VisualTestContext,
    view: &Entity<MarkdownView>,
    position: Point<Pixels>,
) {
    vcx.simulate_mouse_down(position, MouseButton::Right, Modifiers::none());
    render_frames(vcx, view, 1);
}

/// 断言窗口唯一 `OverlayStack` 已展示正文菜单，并核对粘贴项禁用态。
fn assert_context_menu_open(
    vcx: &mut VisualTestContext,
    workbench: &Entity<Workbench>,
    paste_disabled: bool,
) {
    vcx.read(|cx| match workbench.read(cx).overlays().transient() {
        Some(TransientOverlayState::ContextMenu(menu)) => {
            let paste = menu
                .items
                .iter()
                .find(|item| item.id.as_ref() == "markdown-ctx-paste")
                .expect("paste item");
            assert_eq!(
                paste.disabled, paste_disabled,
                "paste disabled state mismatch; items={:?}",
                menu.items
            );
        }
        other => panic!("expected OverlayStack context menu, got: {other:?}"),
    });
}

/// 模拟点击 `OverlayStack` 菜单项后的命令路由，保持与真实菜单执行同一分派链。
fn dispatch_context_command(
    vcx: &mut VisualTestContext,
    workbench: &Entity<Workbench>,
    action: &str,
) -> CommandDispatchResult {
    let custom = format!("markdown:context:{action}");
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.dispatch_document_command(DocumentCommand::Custom(custom), window, cx)
        })
    })
}

/// 模拟点击 `OverlayStack` 粘贴项后的命令路由，复用统一命令分派助手。
fn dispatch_context_paste(
    vcx: &mut VisualTestContext,
    workbench: &Entity<Workbench>,
) -> CommandDispatchResult {
    dispatch_context_command(vcx, workbench, "paste")
}

/// 读取当前上下文菜单条目快照，供验证普通右键无新增项与链接项本地化/命令。
fn context_menu_item(
    vcx: &mut VisualTestContext,
    workbench: &Entity<Workbench>,
    id: &str,
) -> Option<(String, bool, Option<DocumentCommand>)> {
    vcx.read(|cx| match workbench.read(cx).overlays().transient() {
        Some(TransientOverlayState::ContextMenu(menu)) => menu
            .items
            .iter()
            .find(|item| item.id.as_ref() == id)
            .map(|item| (item.label.to_string(), item.disabled, item.command.clone())),
        _ => None,
    })
}

/// 返回当前上下文菜单项数，用于确认普通右键没有额外增加菜单项目。
fn context_menu_item_count(vcx: &mut VisualTestContext, workbench: &Entity<Workbench>) -> usize {
    vcx.read(|cx| match workbench.read(cx).overlays().transient() {
        Some(TransientOverlayState::ContextMenu(menu)) => menu.items.len(),
        _ => 0,
    })
}

/// 记录并取出视图发出的本地链接打开事件，验证路径与锚点复用既有解析结果。
fn take_open_local_links(
    captured: &Arc<Mutex<Vec<PaneItemEvent>>>,
) -> Vec<(std::path::PathBuf, Option<String>)> {
    captured
        .lock()
        .expect("lock captured events")
        .iter()
        .filter_map(|event| match event {
            PaneItemEvent::RequestOpenLocalLink { path, anchor, .. } => {
                Some((path.clone(), anchor.clone()))
            }
            _ => None,
        })
        .collect()
}

/// 清理事件快照，避免上一次打开链接或取消操作干扰后续断言。
fn clear_captured_events(captured: &Arc<Mutex<Vec<PaneItemEvent>>>) {
    captured.lock().expect("lock captured events").clear();
}

/// 经视图浮层协议关闭当前瞬态菜单，避免全屏浮层拦截下一次右键命中。
fn dismiss_context_menu(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>) {
    vcx.update(|window, cx| {
        view.update(cx, |view, cx| view.dismiss_transient_overlay(window, cx));
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
}

/// 验证非活动块右键按真实偏移写入、选区内保留原选区、选区外清除并折叠到命中位置。
#[gpui::test]
fn right_click_targets_hit_block_offset_and_preserves_selection(cx: &mut TestAppContext) {
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-hit.md", "Alpha\n\nBravo\n\nCharlie", cx);
    render_frames(vcx, &view, 3);

    let blocks = visible_blocks(vcx, &view);
    focus_and_caret(vcx, &blocks[0], 5);
    render_frames(vcx, &view, 2);
    write_test_clipboard(vcx, "X");

    let hit = point_at_clean_offset(&blocks[1], 2, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| {
        assert_eq!(
            blocks[1].read(cx).selection_clean_range(),
            2..2,
            "right click outside selection must place caret at actual hit offset"
        );
    });
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "Alpha\n\nBrXavo\n\nCharlie",
            "context paste must write the right-clicked block, not the previously focused block"
        );
    });
    dismiss_context_menu(vcx, &view);

    // 选区内右键保留原选区，粘贴仍替换原选中文字。
    let blocks = visible_blocks(vcx, &view);
    vcx.update(|window, cx| {
        blocks[0].update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            let range = blk.clean_to_current_range(1..3);
            blk.selected_range = range;
            blk.selection_reversed = false;
            cx.emit(BlockEvent::SelectionChanged);
        });
    });
    render_frames(vcx, &view, 2);
    let hit = point_at_clean_offset(&blocks[0], 2, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).selected_text_snapshot(cx).as_deref(),
            Some("lp"),
            "right click inside selection must retain the original selection"
        );
    });
    write_test_clipboard(vcx, "Y");
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "AYha\n\nBrXavo\n\nCharlie"
        );
    });
    dismiss_context_menu(vcx, &view);

    // 选区外右键按命中块与偏移折叠光标，旧选区被清除。
    let blocks = visible_blocks(vcx, &view);
    let hit = point_at_clean_offset(&blocks[2], 2, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| {
        assert_eq!(view.read(cx).selected_text_snapshot(cx), None);
        assert_eq!(blocks[2].read(cx).selection_clean_range(), 2..2);
    });
    write_test_clipboard(vcx, "Z");
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "AYha\n\nBrXavo\n\nChZarlie"
        );
    });
}

/// 验证空白区右键与菜单打开后修订变化的目标都被拒绝，绝不回退写入活动块或首块。
#[gpui::test]
fn right_click_blank_and_stale_target_never_paste(cx: &mut TestAppContext) {
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-blank-stale.md", "One\n\nTwo", cx);
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    focus_and_caret(vcx, &blocks[0], 3);
    render_frames(vcx, &view, 2);
    write_test_clipboard(vcx, "BAD");

    let (viewport, last_bottom) = vcx.read(|cx| {
        (
            view.read(cx).rendered_viewport_bounds(),
            blocks[1]
                .read(cx)
                .visual_bounds()
                .expect("last block bounds")
                .bottom(),
        )
    });
    let blank_y = (last_bottom + px(48.0)).min(viewport.bottom() - px(12.0));
    assert!(
        blank_y > last_bottom,
        "fixture must leave blank space below the last block"
    );
    let blank = point(viewport.center().x, blank_y);
    right_click_at(vcx, &view, blank);
    assert_context_menu_open(vcx, &workbench, true);
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Ignored
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(view.read(cx).markdown_source_snapshot(cx), "One\n\nTwo");
    });
    dismiss_context_menu(vcx, &view);

    let blocks = visible_blocks(vcx, &view);
    let hit = point_at_clean_offset(&blocks[1], 1, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.update(|_window, cx| {
        view.update(cx, |view, _cx| {
            view.document()
                .commit_minimal_text_change("One!\n\nTwo")
                .expect("mutate document after menu opened");
        });
    });
    write_test_clipboard(vcx, "BAD");
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Ignored,
        "stale right-click target must be rejected after document revision changes"
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "One!\n\nTwo",
            "stale target must not fall back to active/first block"
        );
    });
}

/// 验证 Preview 只读与 IME 组合中的右键不改选区、不打断输入，粘贴明确拒绝。
#[gpui::test]
fn right_click_read_only_and_ime_are_safe(cx: &mut TestAppContext) {
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-ro-ime.md", "Left\n\nRight", cx);
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    focus_and_caret(vcx, &blocks[0], 4);
    render_frames(vcx, &view, 2);

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_view_mode(MarkdownViewMode::Preview, cx)
        });
    });
    render_frames(vcx, &view, 3);
    write_test_clipboard(vcx, "NO");
    let blocks = visible_blocks(vcx, &view);
    let hit = point_at_clean_offset(&blocks[1], 2, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, true);
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Ignored
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "Left\n\nRight",
            "read-only right-click paste must not mutate document"
        );
    });
    dismiss_context_menu(vcx, &view);

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_view_mode(MarkdownViewMode::Live, cx)
        });
    });
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    vcx.update(|window, cx| {
        blocks[0].update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            blk.composition_started(window, cx);
            blk.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
        });
    });
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert!(view.read(cx).has_active_ime_composition(cx));
    });
    write_test_clipboard(vcx, "NO");
    let hit = point_at_clean_offset(&blocks[1], 2, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, true);
    vcx.read(|cx| {
        assert!(
            blocks[0].read(cx).has_ime_composition(),
            "right click during IME must not cancel or rewrite composition"
        );
    });
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Ignored
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(view.read(cx).markdown_source_snapshot(cx), "Left\n\nRight");
        assert!(view.read(cx).has_active_ime_composition(cx));
    });
    vcx.update(|window, cx| {
        blocks[0].update(cx, |blk, cx| {
            blk.composition_ended(CompositionEnd::Cancelled, window, cx);
        });
    });
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(view.read(cx).markdown_source_snapshot(cx), "Left\n\nRight");
    });
}

/// 验证表格单元格与代码块右键各自命中真实实体和偏移，不会串写到相邻段落。
#[gpui::test]
fn right_click_targets_table_cells_and_code_blocks(cx: &mut TestAppContext) {
    let source =
        "| Name | Value |\n| --- | --- |\n| one | two |\n\nLeft\n\n```rust\nlet target = 1;\n```";
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-table-code.md", source, cx);
    render_frames(vcx, &view, 3);

    let (cell, paragraph) = vcx.read(|cx| {
        let blocks = view.read(cx).tree().visible_blocks();
        let table = blocks
            .iter()
            .find(|visible| visible.entity.read(cx).kind() == BlockKind::Table)
            .expect("table block")
            .entity
            .clone();
        let runtime = table.read(cx).table_runtime.clone().expect("table runtime");
        let cell = runtime.rows[0][1].clone();
        let paragraph = blocks
            .iter()
            .find(|visible| visible.entity.read(cx).display_text() == "Left")
            .expect("paragraph block")
            .entity
            .clone();
        (cell, paragraph)
    });
    focus_and_caret(vcx, &paragraph, 4);
    render_frames(vcx, &view, 2);
    write_test_clipboard(vcx, "X");

    let hit = point_at_clean_offset(&cell, 2, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| assert_eq!(cell.read(cx).selection_clean_range(), 2..2));
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        let md = view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.contains("| one | twXo |"),
            "table cell paste missed: {md}"
        );
        assert!(md.contains("Left"), "paragraph must stay untouched: {md}");
        assert!(md.contains("let target = 1;"));
    });
    dismiss_context_menu(vcx, &view);

    let code = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| matches!(visible.entity.read(cx).kind(), BlockKind::CodeBlock { .. }))
            .expect("code block")
            .entity
            .clone()
    });
    render_frames(vcx, &view, 1);
    let hit = point_at_clean_offset(&code, 4, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        let md = view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.contains("let Xtarget = 1;"),
            "code paste must use the clicked offset: {md}"
        );
        assert!(md.contains("| one | twXo |"));
        assert!(md.contains("Left"));
    });
}

/// 验证滚动后右键按当前帧可见块几何命中与偏移粘贴，不写首块或离屏旧目标。
#[gpui::test]
fn right_click_after_scroll_hits_current_visible_block(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..60 {
        if index > 0 {
            source.push_str("\n\n");
        }
        source.push_str(&format!("Entry {index:02} tail"));
    }
    let (_dir, workbench, view, vcx) = open_markdown_in_workbench("context-scroll.md", &source, cx);
    render_frames(vcx, &view, 3);
    vcx.update(|_window, cx| {
        view.read(cx)
            .rendered_scroll_handle()
            .set_offset(point(px(0.0), px(-900.0)));
    });
    render_frames(vcx, &view, 4);

    let (target_block, target_text) = vcx
        .read(|cx| {
            let view = view.read(cx);
            let viewport = view.rendered_viewport_bounds();
            view.rendered_viewport_root_ids(cx)
                .into_iter()
                .filter_map(|record_id| {
                    let entity = view.tree().block_entity_by_record_id(record_id)?;
                    let block = entity.read(cx);
                    let bounds = block.visual_bounds()?;
                    let text = block.selectable_clean_text();
                    if text.starts_with("Entry ")
                        && bounds.top() >= viewport.top() + px(20.0)
                        && bounds.bottom() <= viewport.bottom() - px(20.0)
                    {
                        Some((entity, text.to_owned()))
                    } else {
                        None
                    }
                })
                .find(|(_, text)| text != "Entry 00 tail")
        })
        .expect("visible block after scroll");
    assert!(target_text.starts_with("Entry "));
    write_test_clipboard(vcx, "X");
    let hit = point_at_clean_offset(&target_block, 2, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| assert_eq!(target_block.read(cx).selection_clean_range(), 2..2));
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    let expected = format!("{}{}{}", &target_text[..2], "X", &target_text[2..]);
    vcx.read(|cx| {
        let md = view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.contains(&expected),
            "scrolled hit offset mismatch: expected {expected}, got {md}"
        );
        assert!(
            md.contains("Entry 00 tail"),
            "first block must stay untouched: {md}"
        );
        assert_eq!(
            md.matches('X').count(),
            1,
            "only the right-clicked visible block may change: {md}"
        );
    });
}

/// 验证空文档首块右键仍可粘贴，保留空文档兜底能力而无需盲写其它块。
#[gpui::test]
fn right_click_empty_document_pastes_at_first_block(cx: &mut TestAppContext) {
    let (_dir, workbench, view, vcx) = open_markdown_in_workbench("context-empty.md", "", cx);
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    assert_eq!(blocks.len(), 1);
    write_test_clipboard(vcx, "Hello");
    let hit = point_at_clean_offset(&blocks[0], 0, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(view.read(cx).markdown_source_snapshot(cx), "Hello");
    });
}

/// 验证原键盘 Ctrl+V 聚焦块粘贴与无右键直派菜单命令的活动块兜底不回归。
#[gpui::test]
fn keyboard_paste_and_direct_context_menu_regression(cx: &mut TestAppContext) {
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-keyboard-menu.md", "Alpha\n\nBravo", cx);
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    focus_and_caret(vcx, &blocks[1], 2);
    render_frames(vcx, &view, 2);
    write_test_clipboard(vcx, "K");
    vcx.simulate_keystrokes("ctrl-v");
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "Alpha\n\nBrKavo",
            "focused-block keyboard paste must remain on the focused block"
        );
    });

    let blocks = visible_blocks(vcx, &view);
    vcx.update(|window, cx| {
        blocks[0].update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            let range = blk.clean_to_current_range(1..3);
            blk.selected_range = range;
            blk.selection_reversed = false;
            cx.emit(BlockEvent::SelectionChanged);
        });
    });
    render_frames(vcx, &view, 2);
    write_test_clipboard(vcx, "M");
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "AMha\n\nBrKavo",
            "direct context-menu command without a right-click must keep the legacy active-block fallback"
        );
    });
}

/// 验证跨块选区内右键保留整段选区并整体替换，区外右键清除跨块选区后按命中落点粘贴。
#[gpui::test]
fn right_click_preserves_and_replaces_cross_block_selection(cx: &mut TestAppContext) {
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-cross.md", "First\n\nSecond\n\nThird\n\nFourth", cx);
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    let third_len = vcx.read(|cx| blocks[2].read(cx).selectable_clean_text().len());
    let selection = CrossBlockSelection {
        anchor_block: blocks[0].entity_id(),
        anchor_offset: 0,
        head_block: blocks[2].entity_id(),
        head_offset: third_len,
    };
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_cross_block_selection(Some(selection.clone()), cx);
        });
    });
    render_frames(vcx, &view, 2);
    write_test_clipboard(vcx, "X");
    let hit = point_at_clean_offset(&blocks[1], 2, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).cross_block_selection(),
            Some(&selection),
            "right click inside cross-block selection must preserve it"
        );
    });
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        let md = view.read(cx).markdown_source_snapshot(cx);
        assert!(md.contains('X'), "cross-block paste missing: {md}");
        assert!(!md.contains("First"), "cross prefix must be replaced: {md}");
        assert!(!md.contains("Second"), "cross body must be replaced: {md}");
        assert!(!md.contains("Third"), "cross suffix must be replaced: {md}");
        assert!(md.contains("Fourth"), "following block must remain: {md}");
    });
    dismiss_context_menu(vcx, &view);

    let blocks = visible_blocks(vcx, &view);
    assert!(
        blocks.len() >= 2,
        "expected remaining blocks after cross paste"
    );
    let first_text = vcx.read(|cx| blocks[0].read(cx).selectable_clean_text().to_owned());
    let target_text = vcx.read(|cx| blocks[1].read(cx).selectable_clean_text().to_owned());
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            let selection = CrossBlockSelection {
                anchor_block: blocks[0].entity_id(),
                anchor_offset: 0,
                head_block: blocks[1].entity_id(),
                head_offset: 1.min(target_text.len()),
            };
            view.set_cross_block_selection(Some(selection), cx);
        });
    });
    render_frames(vcx, &view, 2);
    let blocks = visible_blocks(vcx, &view);
    let hit = point_at_clean_offset(&blocks[1], 2, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| {
        assert!(
            view.read(cx).cross_block_selection().is_none(),
            "right click outside cross-block selection must clear it"
        );
        assert_eq!(blocks[1].read(cx).selection_clean_range(), 2..2);
    });
    write_test_clipboard(vcx, "Z");
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    let expected = format!("{}{}{}", &target_text[..2], "Z", &target_text[2..]);
    vcx.read(|cx| {
        let md = view.read(cx).markdown_source_snapshot(cx);
        assert!(md.contains(&expected), "target block paste missing: {md}");
        assert!(
            md.contains(&first_text),
            "block outside cross selection must remain: {md}"
        );
    });
}

/// 验证右键仅在实际链接命中时增加本地化“打开链接”项，普通右键项目数与基线一致。
#[gpui::test]
fn right_click_open_link_item_is_localized_and_requires_real_link_hit(cx: &mut TestAppContext) {
    let (_dir, workbench, view, vcx, _captured) = open_markdown_in_workbench_capturing_events(
        "context-link-menu.md",
        "# Link A\n\nBefore [GoLinkB](link-b.md#target) After",
        cx,
    );
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    let link_block = blocks[1].clone();
    let clean = vcx.read(|cx| link_block.read(cx).selectable_clean_text().to_owned());
    let link_offset = clean.find("GoLinkB").expect("link label") + 2;
    let plain_offset = clean.find("Before").expect("plain text") + 2;
    let baseline_items = build_editor_context_menu_items(false, false, false).len();

    vcx.update(|_window, cx| {
        cx.set_global(I18nManager::new_with_language_id("zh-CN"));
    });
    let hit = point_at_clean_offset(&link_block, link_offset, &view, vcx);
    right_click_at(vcx, &view, hit);
    let (label, disabled, command) = context_menu_item(vcx, &workbench, "markdown-ctx-open-link")
        .expect("link right-click must add Open Link");
    assert_eq!(label, "打开链接");
    assert!(!disabled);
    assert_eq!(
        command,
        Some(DocumentCommand::Custom(
            "markdown:context:open_link".to_owned()
        ))
    );
    dismiss_context_menu(vcx, &view);

    vcx.update(|_window, cx| {
        cx.set_global(I18nManager::new_with_language_id("en-US"));
    });
    let hit_plain = point_at_clean_offset(&link_block, plain_offset, &view, vcx);
    right_click_at(vcx, &view, hit_plain);
    assert!(
        context_menu_item(vcx, &workbench, "markdown-ctx-open-link").is_none(),
        "plain right-click must not add Open Link"
    );
    assert_eq!(context_menu_item_count(vcx, &workbench), baseline_items);
    dismiss_context_menu(vcx, &view);

    let hit_link = point_at_clean_offset(&link_block, link_offset, &view, vcx);
    right_click_at(vcx, &view, hit_link);
    let (label, disabled, _) = context_menu_item(vcx, &workbench, "markdown-ctx-open-link")
        .expect("English link menu item");
    assert_eq!(label, "Open Link");
    assert!(!disabled);
}

/// 验证右键链接复用同一命中目标与解析目标打开流程，跨块选区保留，取消/过期/旧目标不误开。
#[gpui::test]
fn right_click_open_link_preserves_cross_selection_and_rejects_stale_or_cancelled_target(
    cx: &mut TestAppContext,
) {
    let (dir, workbench, view, vcx, captured) = open_markdown_in_workbench_capturing_events(
        "context-link-open.md",
        "First [GoLinkB](link-b.md#target) tail\n\nSecond",
        cx,
    );
    let target_path = dir.path().join("link-b.md");
    std::fs::write(&target_path, "# Target\n").expect("write target file");
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    let link_block = blocks[0].clone();
    let second_block = blocks[1].clone();
    focus_and_caret(vcx, &link_block, 0);
    render_frames(vcx, &view, 2);
    let clean = vcx.read(|cx| link_block.read(cx).selectable_clean_text().to_owned());
    let link_offset = clean.find("GoLinkB").expect("link label") + 2;
    let plain_offset = clean.find("First").expect("plain prefix") + 2;
    let second_len = vcx.read(|cx| second_block.read(cx).selectable_clean_text().len());
    let selection = CrossBlockSelection {
        anchor_block: link_block.entity_id(),
        anchor_offset: 0,
        head_block: second_block.entity_id(),
        head_offset: second_len,
    };
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_cross_block_selection(Some(selection.clone()), cx);
        });
    });
    render_frames(vcx, &view, 2);
    clear_captured_events(&captured);

    let hit = point_at_clean_offset(&link_block, link_offset, &view, vcx);
    right_click_at(vcx, &view, hit);
    let (_, disabled, command) = context_menu_item(vcx, &workbench, "markdown-ctx-open-link")
        .expect("link right-click item in cross selection");
    assert!(!disabled);
    assert_eq!(
        command,
        Some(DocumentCommand::Custom(
            "markdown:context:open_link".to_owned()
        ))
    );
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).cross_block_selection(),
            Some(&selection),
            "link right-click inside cross selection must preserve it"
        );
    });
    assert_eq!(
        dispatch_context_command(vcx, &workbench, "open_link"),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.run_until_parked();
    let expected_path = dunce::canonicalize(&target_path).unwrap_or(target_path.clone());
    assert_eq!(
        take_open_local_links(&captured),
        vec![(expected_path.clone(), Some("target".to_owned()))],
        "right-click open link must reuse parsed local target routing"
    );
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "First [GoLinkB](link-b.md#target) tail\n\nSecond"
        );
        assert_eq!(view.read(cx).cross_block_selection(), Some(&selection));
    });
    dismiss_context_menu(vcx, &view);
    vcx.update(|window, cx| {
        assert!(
            link_block.read(cx).focus_handle.is_focused(window),
            "closing the menu must return focus to the original block"
        );
    });

    // 普通单块右键目标同样复用解析目标打开流程，不依赖跨块选区。
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_cross_block_selection(None, cx);
        });
    });
    render_frames(vcx, &view, 2);
    clear_captured_events(&captured);
    let hit = point_at_clean_offset(&link_block, link_offset, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert!(context_menu_item(vcx, &workbench, "markdown-ctx-open-link").is_some());
    assert_eq!(
        dispatch_context_command(vcx, &workbench, "open_link"),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.run_until_parked();
    assert_eq!(
        take_open_local_links(&captured),
        vec![(expected_path, Some("target".to_owned()))]
    );
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "First [GoLinkB](link-b.md#target) tail\n\nSecond"
        );
    });
    dismiss_context_menu(vcx, &view);
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_cross_block_selection(Some(selection.clone()), cx);
        });
    });
    render_frames(vcx, &view, 2);

    clear_captured_events(&captured);
    let hit = point_at_clean_offset(&link_block, link_offset, &view, vcx);
    right_click_at(vcx, &view, hit);
    vcx.simulate_keystrokes("escape");
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert!(
            workbench.read(cx).overlays().transient().is_none(),
            "escape must dismiss the context menu"
        );
        assert_eq!(
            view.read(cx).cross_block_selection(),
            Some(&selection),
            "cancel must preserve cross-block selection"
        );
    });
    assert!(take_open_local_links(&captured).is_empty());
    assert_eq!(
        dispatch_context_command(vcx, &workbench, "open_link"),
        CommandDispatchResult::Ignored,
        "cancelled menu target must not open stale link"
    );
    assert!(take_open_local_links(&captured).is_empty());

    let hit_plain = point_at_clean_offset(&link_block, plain_offset, &view, vcx);
    right_click_at(vcx, &view, hit_plain);
    assert!(
        context_menu_item(vcx, &workbench, "markdown-ctx-open-link").is_none(),
        "non-link right-click must overwrite and hide old link item"
    );
    assert_eq!(
        dispatch_context_command(vcx, &workbench, "open_link"),
        CommandDispatchResult::Ignored,
        "non-link right-click target must not open previous link"
    );
    assert!(take_open_local_links(&captured).is_empty());
    dismiss_context_menu(vcx, &view);

    clear_captured_events(&captured);
    let hit = point_at_clean_offset(&link_block, link_offset, &view, vcx);
    right_click_at(vcx, &view, hit);
    vcx.update(|_window, cx| {
        view.update(cx, |view, _cx| {
            view.document()
                .commit_minimal_text_change("First [GoLinkB](link-b.md#target) tail!\n\nSecond")
                .expect("mutate after menu opened");
        });
    });
    assert_eq!(
        dispatch_context_command(vcx, &workbench, "open_link"),
        CommandDispatchResult::Ignored,
        "stale link target must be rejected after revision changes"
    );
    assert!(take_open_local_links(&captured).is_empty());
}

/// 验证选中文本后在右缘外/左缘外紧邻处右键会折叠选区，粘贴按命中偏移插入而不是覆盖原选区。
#[gpui::test]
fn right_click_just_outside_selection_edges_inserts_instead_of_replacing(cx: &mut TestAppContext) {
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-selection-edges.md", "Alpha\n\nBravo", cx);
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    let select_block = |blocks: &[Entity<Block>], vcx: &mut VisualTestContext| {
        vcx.update(|window, cx| {
            blocks[0].update(cx, |blk, cx| {
                blk.focus_handle.focus(window, cx);
                let range = blk.clean_to_current_range(1..3);
                blk.selected_range = range;
                blk.selection_reversed = false;
                cx.emit(BlockEvent::SelectionChanged);
            });
        });
    };
    select_block(&blocks, vcx);
    render_frames(vcx, &view, 2);
    assert_eq!(
        vcx.read(|cx| view.read(cx).selected_text_snapshot(cx)),
        Some("lp".to_owned())
    );

    // 右缘外 0.5px 仍命中 end=3，必须按选区外折叠并插入。
    let hit_right = point_at_clean_offset_with_dx(&blocks[0], 3, px(0.5), &view, vcx);
    right_click_at(vcx, &view, hit_right);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| {
        assert_eq!(view.read(cx).selected_text_snapshot(cx), None);
        assert_eq!(blocks[0].read(cx).selection_clean_range(), 3..3);
    });
    write_test_clipboard(vcx, "X");
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "AlpXha\n\nBravo"
        );
    });
    dismiss_context_menu(vcx, &view);

    // 左缘外 0.5px 仍命中 start=1，同样必须折叠并原位插入。
    let blocks = visible_blocks(vcx, &view);
    select_block(&blocks, vcx);
    render_frames(vcx, &view, 2);
    let hit_left = point_at_clean_offset_with_dx(&blocks[0], 1, px(-0.5), &view, vcx);
    right_click_at(vcx, &view, hit_left);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| {
        assert_eq!(view.read(cx).selected_text_snapshot(cx), None);
        assert_eq!(blocks[0].read(cx).selection_clean_range(), 1..1);
    });
    write_test_clipboard(vcx, "Y");
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "AYlpXha\n\nBravo"
        );
    });
}

/// 验证跨块选区末端右缘外右键不保留跨块选区，粘贴只按命中位置插入而不覆盖选区内容。
#[gpui::test]
fn right_click_just_outside_cross_selection_edge_inserts_instead_of_replacing(
    cx: &mut TestAppContext,
) {
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-cross-edge.md", "First\n\nSecond\n\nThird", cx);
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    let first_len = vcx.read(|cx| blocks[0].read(cx).selectable_clean_text().len());
    let second_len = vcx.read(|cx| blocks[1].read(cx).selectable_clean_text().len());
    let selection = CrossBlockSelection {
        anchor_block: blocks[0].entity_id(),
        anchor_offset: 0,
        head_block: blocks[1].entity_id(),
        head_offset: second_len,
    };
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_cross_block_selection(Some(selection.clone()), cx);
        });
    });
    render_frames(vcx, &view, 2);
    assert!(first_len > 0 && second_len > 0);

    let hit = point_at_clean_offset_with_dx(&blocks[1], second_len, px(0.5), &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| {
        assert!(view.read(cx).cross_block_selection().is_none());
        assert_eq!(
            blocks[1].read(cx).selection_clean_range(),
            second_len..second_len
        );
    });
    write_test_clipboard(vcx, "X");
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "First\n\nSecondX\n\nThird"
        );
    });
}

/// 验证模态弹窗取消后焦点回到实际聚焦块而非视图根，Ctrl+V 与输入仍作用于原块。
#[gpui::test]
fn modal_cancel_restores_focused_block_and_keyboard_paste(cx: &mut TestAppContext) {
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-modal-focus.md", "Alpha\n\nBravo", cx);
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    focus_and_caret(vcx, &blocks[0], 2);
    render_frames(vcx, &view, 2);
    vcx.update(|window, cx| {
        assert!(blocks[0].read(cx).focus_handle.is_focused(window));
        workbench.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::Info(InfoModal {
                    title: "Info".into(),
                    body: "modal body".into(),
                    warning: false,
                }),
                cx,
            );
        });
    });
    render_frames(vcx, &view, 2);
    vcx.update(|window, cx| {
        assert!(!blocks[0].read(cx).focus_handle.is_focused(window));
    });
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    render_frames(vcx, &view, 1);
    vcx.update(|window, cx| {
        assert!(
            blocks[0].read(cx).focus_handle.is_focused(window),
            "closing modal must restore focus to the focused block for keyboard input"
        );
    });
    write_test_clipboard(vcx, "X");
    vcx.simulate_keystrokes("ctrl-v");
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "AlXpha\n\nBravo"
        );
    });
}

/// 按正文目标段重新定位块实体，使三个入口和撤销后的再次粘贴都基于当前块树。
fn target_block(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>) -> Entity<Block> {
    let blocks = visible_blocks(vcx, view);
    vcx.read(|cx| {
        blocks
            .into_iter()
            .find(|block| block.read(cx).selectable_clean_text() == "Target")
            .expect("Target paragraph")
    })
}

/// 统一三个入口的焦点与选区前提，按 clean 偏移换算投影选区并通知块事件。
fn select_clean_range(vcx: &mut VisualTestContext, block: &Entity<Block>, range: Range<usize>) {
    vcx.update(|window, cx| {
        block.update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            blk.selected_range = blk.clean_to_current_range(range);
            blk.selection_reversed = false;
            cx.emit(BlockEvent::SelectionChanged);
        });
    });
}

/// 挂载真实自绘菜单栏并把 `shell:paste` 接到桌面组合根同款 `Paste` 动作派发，
/// 让菜单回归实际经过抢焦恢复、壳层指令和焦点块动作路由而非直接调用视图内部方法。
fn attach_shell_paste_menu(
    vcx: &mut VisualTestContext,
    workbench: &Entity<Workbench>,
) -> Entity<MenuBarView> {
    vcx.update(|_window, cx| {
        let weak_wb = workbench.downgrade();
        let menu_bar = cx.new(|cx| {
            let mut bar = MenuBarView::new(weak_wb.clone(), cx);
            bar.set_on_shell_action(Arc::new(|action, window, cx| {
                if let ShellChromeAction::Custom(command) = action
                    && command.as_ref() == "shell:paste"
                {
                    window.dispatch_action(Box::new(Paste), cx);
                }
            }));
            bar
        });
        workbench.update(cx, |wb, cx| {
            wb.set_chrome_slot(
                Box::new(
                    StandardChromeSlot::for_workbench(weak_wb).with_menu_bar(menu_bar.clone()),
                ),
                cx,
            );
        });
        menu_bar
    })
}

/// 点击真实“编辑 > 粘贴”菜单项触发 `shell:paste`，保留自绘菜单的焦点保存/恢复流程。
fn activate_shell_paste_menu(vcx: &mut VisualTestContext, menu_bar: &Entity<MenuBarView>) {
    vcx.update(|window, cx| {
        menu_bar.update(cx, |bar, cx| {
            let menu_index = bar
                .menus()
                .iter()
                .position(|menu| menu.id.as_ref() == "menu.edit")
                .expect("edit menu");
            let item_index = bar
                .find_item_index(menu_index, "menu.edit.paste")
                .expect("paste menu item");
            bar.toggle_menu_with_focus(menu_index, window, cx);
            assert!(bar.activate_item(menu_index, item_index, window, cx));
        });
    });
    vcx.run_until_parked();
}

/// 通过工作台撤销命令执行一次撤销并绘制一帧，核对粘贴只生成一个不可拆分的撤销步骤。
fn undo_once(
    vcx: &mut VisualTestContext,
    workbench: &Entity<Workbench>,
    view: &Entity<MarkdownView>,
) {
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Undo, window, cx),
                CommandDispatchResult::Handled,
                "one paste must be a single undo step"
            );
        });
    });
    render_frames(vcx, view, 1);
}

/// 同一窗口和 TestAppContext 剪贴板依次经真实 Ctrl+V、自绘 shell:paste 菜单与右键命中执行，
/// 断言三入口得到同一正文且每次只占一个撤销步骤，其它段落始终不变。
fn assert_three_smart_entry_paths(
    cx: &mut TestAppContext,
    file_name: &str,
    clipboard: &str,
    expected: &str,
) {
    let original = "Lead\n\nTarget\n\nEnd";
    let (_dir, workbench, view, vcx) = open_markdown_in_workbench(file_name, original, cx);
    let menu_bar = attach_shell_paste_menu(vcx, &workbench);
    render_frames(vcx, &view, 3);
    write_test_clipboard(vcx, clipboard);

    for path in ["keyboard", "shell-menu", "right-click"] {
        let block = target_block(vcx, &view);
        let len = vcx.read(|cx| block.read(cx).selectable_clean_text().len());
        assert_eq!(len, "Target".len());
        select_clean_range(vcx, &block, 0..len);
        render_frames(vcx, &view, 2);
        match path {
            "keyboard" => {
                vcx.simulate_keystrokes("ctrl-v");
                render_frames(vcx, &view, 1);
            }
            "shell-menu" => {
                activate_shell_paste_menu(vcx, &menu_bar);
                render_frames(vcx, &view, 1);
            }
            _ => {
                let hit = point_at_clean_offset(&block, len / 2, &view, vcx);
                right_click_at(vcx, &view, hit);
                assert_context_menu_open(vcx, &workbench, false);
                assert_eq!(
                    dispatch_context_paste(vcx, &workbench),
                    CommandDispatchResult::Handled
                );
                render_frames(vcx, &view, 1);
                dismiss_context_menu(vcx, &view);
            }
        }
        vcx.read(|cx| {
            assert_eq!(
                view.read(cx).markdown_source_snapshot(cx),
                expected,
                "entry path {path} must produce identical smart paste result"
            );
        });
        undo_once(vcx, &workbench, &view);
        vcx.read(|cx| {
            assert_eq!(
                view.read(cx).markdown_source_snapshot(cx),
                original,
                "entry path {path} must undo in one step and preserve other paragraphs"
            );
        });
    }
}

/// TSV 矩阵经键盘、shell:paste 菜单和右键三入口都必须生成同一原生表格，保留前后段落并单次撤销。
#[gpui::test]
fn smart_paste_tsv_matrix_matches_three_entries_and_single_undo(cx: &mut TestAppContext) {
    assert_three_smart_entry_paths(
        cx,
        "context-smart-tsv-paths.md",
        "Name\tAge\nAlice\t30\nBob\t41",
        "Lead\n\n| Name | Age |\n| --- | --- |\n| Alice | 30 |\n| Bob | 41 |\n\nEnd",
    );
}

/// URL 粘贴在选中文字上经三个真实入口都必须生成同一 Markdown 链接，保留其它段落并单次撤销。
#[gpui::test]
fn smart_paste_url_selection_matches_three_entries_and_single_undo(cx: &mut TestAppContext) {
    assert_three_smart_entry_paths(
        cx,
        "context-smart-url-paths.md",
        "https://example.com/docs",
        "Lead\n\n[Target](https://example.com/docs)\n\nEnd",
    );
}

/// 真实 Alt 组合快捷键必须绕过 TSV 与 URL 转换，按纯文本覆盖选区且每次仅占一次撤销。
#[gpui::test]
fn plain_text_shortcut_bypasses_tsv_and_url_with_single_undo(cx: &mut TestAppContext) {
    let original = "Lead\n\nTarget\n\nEnd";
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-plain-shortcut.md", original, cx);
    render_frames(vcx, &view, 3);
    let tsv = "Name\tAge\nAlice\t30\nBob\t41";
    write_test_clipboard(vcx, tsv);
    let block = target_block(vcx, &view);
    let len = vcx.read(|cx| block.read(cx).selectable_clean_text().len());
    select_clean_range(vcx, &block, 0..len);
    render_frames(vcx, &view, 2);
    vcx.simulate_keystrokes("ctrl-alt-shift-v");
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "Lead\n\nName\tAge\n\nAlice\t30\n\nBob\t41\n\nEnd",
            "explicit plain text must keep raw TSV rows and tabs without table conversion"
        );
    });
    undo_once(vcx, &workbench, &view);
    vcx.read(|cx| assert_eq!(view.read(cx).markdown_source_snapshot(cx), original));

    write_test_clipboard(vcx, "https://example.com/docs");
    let block = target_block(vcx, &view);
    select_clean_range(vcx, &block, 0..len);
    render_frames(vcx, &view, 2);
    vcx.simulate_keystrokes("ctrl-alt-shift-v");
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "Lead\n\nhttps://example.com/docs\n\nEnd",
            "explicit plain text must replace selected label with raw URL, not a Markdown link"
        );
    });
    undo_once(vcx, &workbench, &view);
    vcx.read(|cx| assert_eq!(view.read(cx).markdown_source_snapshot(cx), original));
}
