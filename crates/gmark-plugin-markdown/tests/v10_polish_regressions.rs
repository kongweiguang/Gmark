// @author kongweiguang

//! 终审清零回归测试：
//! 1) 未聚焦段落单击行内公式 `$E = mc^2$` 直接弹出 440px 双模公式面板；
//! 2) 表格左侧行 `⋯` 句柄悬停移入不闪烁不消失、点击可打开行菜单且表格 Y 严格 0 跳动；
//!    同时验证表格静止态隐藏 `+` 细条、悬停态淡显；
//! 3) `BlockActionMenu` 右开时下移至首行下方不遮挡标题正文；
//! 4) Callout 标题图标与正文严格左对齐且折叠按钮位于右侧；
//! 5) Markdown 右键菜单快捷键由 `ShortcutCommand` 动态派生（行内代码不为 `"Ctrl+E"`）；
//! 6) `Block` 释放时自动清理全局瞬态 Store 条目。

use std::collections::BTreeMap;
use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::blocks::{
    BlockActionMenuStore, CalloutVariantPickerStore, TableUiOverlayStore,
    compute_block_action_menu_placement,
};
use gmark_plugin_markdown::{
    Block, BlockKind, BlockRecord, InlineTextTree, MarkdownEditorSettings, MarkdownOpenOptions,
    MarkdownPluginFactory, MarkdownView, SharedMarkdownViewState, SharedRenderAssetManager,
    TableAxisKind, build_editor_context_menu_items,
};
use gmark_ui::actions::{ShortcutCommand, format_shortcut_for_display, resolved_shortcut_keys};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::{DocumentOpenRequest, PaneItemEventSink, PluginFactoryRegistry, Workbench};
use gpui::{
    App, AppContext as _, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point,
    px, size,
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

fn open_live_markdown<'a>(
    source: &str,
    cx: &'a mut TestAppContext,
) -> (TempDir, Entity<MarkdownView>, &'a mut VisualTestContext) {
    let dir = TempDir::new().expect("tempdir");
    let file_path = dir.path().join("v10_polish.md");
    std::fs::write(&file_path, source).expect("write markdown");
    cx.update(init_globals);
    let (workbench, vcx) = cx.add_window_view(|_window, cx| {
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
                .expect("markdown view")
        })
    });
    vcx.run_until_parked();
    (dir, md_view, vcx)
}

#[gpui::test]
fn unfocused_paragraph_click_inline_math_opens_dual_mode_panel(cx: &mut TestAppContext) {
    let (_dir, md_view, vcx) = open_live_markdown(
        "# Heading\n\n普通段落支持 **粗体** 以及行内公式 $E = mc^2$。\n",
        cx,
    );
    vcx.simulate_resize(size(px(1200.0), px(800.0)));
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 确保含行内公式的段落初始处于未聚焦态。
    let para_block = vcx.read(|cx| {
        md_view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|b| b.entity.read(cx).kind() == BlockKind::Paragraph)
            .expect("paragraph block")
            .entity
            .clone()
    });
    let target_bounds = vcx
        .debug_bounds("inline-math-editor-target")
        .expect("inline math target must render in unfocused paragraph");
    let center = target_bounds.center();

    // 真实模拟鼠标左键按下 + 抬起：不得因冒泡切源码而吞掉 click。
    vcx.simulate_mouse_down(center, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    vcx.simulate_mouse_up(center, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    vcx.read(|cx| {
        let blk = para_block.read(cx);
        assert!(
            blk.math_edit_inline_range().is_some(),
            "clicking inline math in unfocused paragraph must enter inline math edit"
        );
        assert!(
            blk.math_edit_session().is_some(),
            "valid inline math $E = mc^2$ must open structured 2D math session"
        );
        assert_eq!(blk.math_source_text(), "E = mc^2");
    });
    assert!(
        vcx.debug_bounds("math-structure-toolbar").is_some(),
        "440px dual-mode math structure toolbar must be visible"
    );
    assert!(
        vcx.debug_bounds("math-inline-stage").is_some(),
        "enlarged 2D inline math stage must be visible"
    );
    assert!(
        vcx.debug_bounds("math-source-editor").is_some(),
        "LaTeX source editor must be visible"
    );
    assert!(
        vcx.debug_bounds("inline-math-visual-editor").is_some(),
        "inline math visual editor must be active"
    );
}

#[gpui::test]
fn table_hover_reaches_left_row_capsule_opens_menu_and_hides_append_bars_when_idle(
    cx: &mut TestAppContext,
) {
    let (_dir, md_view, vcx) = open_live_markdown(
        "| Col A | Col B |\n| --- | --- |\n| Alpha | Beta |\n| Gamma | Delta |\n",
        cx,
    );
    vcx.simulate_resize(size(px(1200.0), px(800.0)));
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let table_entity_id = vcx.read(|cx| {
        md_view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|b| b.entity.read(cx).kind() == BlockKind::Table)
            .expect("table block")
            .entity
            .entity_id()
    });

    // 静止态：表格 `+` 细条隐藏，记录初始表格表面 Y 坐标。
    assert!(
        vcx.debug_bounds("table-append-column-button").is_none(),
        "append column bar must stay hidden while table is idle"
    );
    assert!(
        vcx.debug_bounds("table-append-row-button").is_none(),
        "append row bar must stay hidden while table is idle"
    );
    let surface_before = vcx
        .debug_bounds("table-surface")
        .expect("table-surface bounds");

    // 1. 悬停表格首体行单元格：行/列句柄与 `+` 细条显现，表格 Y 坐标严格 0 跳动。
    let cell_pt = point(
        surface_before.origin.x + px(40.0),
        surface_before.origin.y + px(50.0),
    );
    vcx.simulate_mouse_move(cell_pt, None, Modifiers::none());
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    assert!(vcx.debug_bounds("table-append-column-button").is_some());
    assert!(vcx.debug_bounds("table-append-row-button").is_some());
    let row_capsule = vcx
        .debug_bounds("table-row-axis-capsule")
        .expect("left row capsule must appear on cell hover");

    // 2. 平滑向左穿过 4px 间隙移至左侧行 `⋯` 句柄：句柄绝不消失！
    let gap_pt = point(surface_before.origin.x - px(2.0), row_capsule.center().y);
    vcx.simulate_mouse_move(gap_pt, None, Modifiers::none());
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("table-row-axis-capsule").is_some(),
        "row capsule must NOT disappear when crossing the 4px gap left of table"
    );

    vcx.simulate_mouse_move(row_capsule.center(), None, Modifiers::none());
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let row_capsule_hovered = vcx
        .debug_bounds("table-row-axis-capsule")
        .expect("row capsule must remain mounted when hovered");

    // 3. 点击左侧行 `⋯` 句柄：成功打开行菜单且表格 Y 严格 0 跳动。
    vcx.simulate_mouse_down(
        row_capsule_hovered.center(),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        row_capsule_hovered.center(),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let open = vcx.read(|cx| TableUiOverlayStore::open_menu_for_entity(table_entity_id, cx));
    assert!(
        matches!(open, Some((TableAxisKind::Row, _))),
        "clicking left row capsule must open Row axis menu, got {open:?}"
    );
    let surface_after = vcx
        .debug_bounds("table-surface")
        .expect("table-surface after row menu");
    assert!(
        (f32::from(surface_after.origin.y) - f32::from(surface_before.origin.y)).abs() < 0.5,
        "table Y must not shift: before={:?} after={:?}",
        surface_before.origin.y,
        surface_after.origin.y
    );
}

#[gpui::test]
fn callout_icon_aligns_left_with_callout_body_and_fold_button_sits_on_right(
    cx: &mut TestAppContext,
) {
    let (_dir, _md_view, vcx) =
        open_live_markdown("> [!NOTE]\n> Callout 正文与图标严格左对齐。\n", cx);
    vcx.simulate_resize(size(px(1200.0), px(800.0)));
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let surface = vcx
        .debug_bounds("callout-surface")
        .expect("callout-surface");
    let icon = vcx
        .debug_bounds("callout-icon-note")
        .expect("callout-icon-note");
    // 图标左缘紧贴 Callout 内边距（不再因前置折叠按钮右偏 ~24-40px）。
    let left_offset = f32::from(icon.left()) - f32::from(surface.left());
    assert!(
        left_offset <= 22.0,
        "callout icon must sit at inner left padding (<=22px), got {left_offset}px"
    );
    if let Some(fold) = vcx.debug_bounds("callout-fold-button") {
        assert!(
            fold.left() > icon.right(),
            "callout fold button ({:?}) must sit to the right of callout icon ({:?})",
            fold.left(),
            icon.right()
        );
    }
}

#[test]
fn block_action_menu_open_right_clears_heading_and_flips_above_near_bottom() {
    let open_right = compute_block_action_menu_placement(40.0, 120.0, -30.0, 6.0, 800.0, 900.0);
    assert!(open_right.open_right);
    assert!(!open_right.open_above);
    assert!(open_right.menu_top >= 6.0 + 28.0);

    let wide = compute_block_action_menu_placement(340.0, 120.0, -30.0, 6.0, 1400.0, 900.0);
    assert!(!wide.open_right);
    assert!((wide.menu_top - 6.0).abs() < 0.01);

    let near_bottom = compute_block_action_menu_placement(40.0, 620.0, -30.0, 6.0, 800.0, 700.0);
    assert!(near_bottom.open_right);
    assert!(near_bottom.open_above);
    assert!(near_bottom.menu_top < 6.0);
}

#[test]
fn markdown_context_menu_derives_platform_shortcuts_for_all_commands() {
    let expected = |cmd| {
        resolved_shortcut_keys(&BTreeMap::new(), cmd)
            .first()
            .map(|raw| format_shortcut_for_display(raw))
    };
    let items = build_editor_context_menu_items(false, true, true);
    let find_shortcut = |id: &str| {
        items
            .iter()
            .find(|item| item.id.as_ref() == id)
            .and_then(|item| item.shortcut.as_ref().map(|s| s.to_string()))
    };
    assert_eq!(
        find_shortcut("markdown-ctx-cut"),
        expected(ShortcutCommand::Cut)
    );
    assert_eq!(
        find_shortcut("markdown-ctx-copy"),
        expected(ShortcutCommand::Copy)
    );
    assert_eq!(
        find_shortcut("markdown-ctx-paste"),
        expected(ShortcutCommand::Paste)
    );
    assert_eq!(
        find_shortcut("markdown-ctx-select-all"),
        expected(ShortcutCommand::SelectAll)
    );
    assert_eq!(
        find_shortcut("markdown-ctx-bold"),
        expected(ShortcutCommand::BoldSelection)
    );
    assert_eq!(
        find_shortcut("markdown-ctx-italic"),
        expected(ShortcutCommand::ItalicSelection)
    );
    assert_eq!(
        find_shortcut("markdown-ctx-inline-code"),
        expected(ShortcutCommand::CodeSelection)
    );
    assert_ne!(
        find_shortcut("markdown-ctx-inline-code").as_deref(),
        Some("Ctrl+E")
    );
}

#[gpui::test]
fn block_release_cleans_up_global_transient_stores(cx: &mut TestAppContext) {
    cx.update(init_globals);
    let block_id = cx.update(|cx| {
        let entity = cx.new(|cx| {
            Block::with_record(
                cx,
                BlockRecord::new(BlockKind::Paragraph, InlineTextTree::plain("ephemeral")),
            )
        });
        let id = entity.read(cx).record.id;
        let table_entity_id = entity.entity_id();
        BlockActionMenuStore::set_capsule_hovered(id, true, cx);
        BlockActionMenuStore::toggle_menu(id, cx);
        TableUiOverlayStore::toggle_menu_for_entity(table_entity_id, TableAxisKind::Row, 0, cx);
        CalloutVariantPickerStore::toggle(id, cx);
        assert!(BlockActionMenuStore::is_menu_open(id, cx));
        assert!(TableUiOverlayStore::open_menu_for_entity(table_entity_id, cx).is_some());
        assert!(CalloutVariantPickerStore::is_open(id, cx));
        drop(entity);
        (id, table_entity_id)
    });
    cx.run_until_parked();
    cx.read(|cx| {
        assert!(!BlockActionMenuStore::is_block_highlighted(block_id.0, cx));
        assert!(!BlockActionMenuStore::is_menu_open(block_id.0, cx));
        assert!(TableUiOverlayStore::open_menu_for_entity(block_id.1, cx).is_none());
        assert!(!CalloutVariantPickerStore::is_open(block_id.0, cx));
    });
}
