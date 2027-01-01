// @author kongweiguang

//! Final-review zero-defect regression tests:
//! 1) Single-clicking the inline formula `$E = mc^2$` in an unfocused paragraph directly pops the 440px dual-mode formula panel;
//! 2) The table left-row `...` handle does not flicker or disappear when hovered into, clicking opens the row menu, and table Y jumps by strictly 0;
//!    also verifies the table hides the `+` strip at rest and fades it in on hover;
//! 3) `BlockActionMenu` opening to the right moves below the first line so it does not cover heading text;
//! 4) The Callout title icon aligns strictly left with the body and the collapse button sits on the right;
//! 5) Markdown context-menu shortcuts derive dynamically from `ShortcutCommand` (inline code is not `"Ctrl+E"`);
//! 6) Releasing a `Block` automatically cleans up its global transient Store entries.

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

    // Ensure the paragraph containing the inline formula starts in the unfocused state.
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

    // Real simulation of mouse left-button press + release: the click must not be swallowed because bubbling switches to source.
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

    // At rest: the table `+` strip is hidden; record the initial table surface Y coordinate.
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

    // 1. Hover the first body-row cell of the table: row/column handles and the `+` strip appear, with table Y jumping by strictly 0.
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

    // 2. Slide smoothly left across the 4px gap onto the left row `...` handle: the handle must never disappear!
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

    // 3. Click the left row `...` handle: the row menu opens successfully and table Y jumps by strictly 0.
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
    // The icon left edge hugs the Callout inner padding (no longer offset ~24-40px right by a leading collapse button).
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
