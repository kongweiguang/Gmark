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

#[path = "context_menu_paste_hit/paste_targets.rs"]
mod paste_targets;
#[path = "context_menu_paste_hit/scroll_and_links.rs"]
mod scroll_and_links;
