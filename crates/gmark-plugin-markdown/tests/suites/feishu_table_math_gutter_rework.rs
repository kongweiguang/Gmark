// @author kongweiguang

//! Review of reentrancy regression tests for Lane C: 1) The `BlockActionMenu` coordinate has no
//! double offsets (narrow window/wide window/Callout/secondary submenu flipping and sibling
//! mounts); 2) The wide table `visible_right_edge` and column `⋯` have a consistent X-axis
//! position; 3) The `Escape`/click to close mechanism for `BlockActionMenuStore`,
//! `TableUiOverlayStore`, and `CalloutVariantPickerStore` is functioning correctly; 4) When exiting
//! the editing state in `BlockKind::MathBlock`, there is no reentrancy, and the inline formulas
//! return to the main text block.

use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_document::Revision;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::blocks::{
    BlockActionMenuStore, CalloutVariantPickerStore, TableUiOverlayStore,
    clamped_table_column_pill_left, compute_block_action_menu_placement, table_visible_right_edge,
};
use gmark_plugin_markdown::{
    Block, BlockKind, BlockRecord, InlineTextTree, MarkdownEditorSettings, MarkdownOpenOptions,
    MarkdownPluginFactory, MarkdownView, SharedMarkdownViewState, SharedRenderAssetManager,
    TableAxisKind,
};
use gmark_ui::actions::DismissTransientUi;
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::{DocumentOpenRequest, PaneItemEventSink, PluginFactoryRegistry, Workbench};
use gpui::{
    App, AppContext as _, Entity, Focusable, KeyDownEvent, Keystroke, Modifiers, MouseButton,
    MouseDownEvent, Render, TestAppContext, VisualTestContext, div, point, prelude::*, px, size,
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
    let file_path = dir.path().join("lane_c_rework.md");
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

#[test]
fn block_action_menu_placement_avoids_double_offset_in_narrow_callout_and_wide_windows() {
    // Narrow window layout: The block's root size is 40px, while the "capsule_left" parameter is set to -30px (meaning the capsule takes up 10–50px of space). The main menu should be positioned at a distance of 54px from the right edge of the window.
    let narrow_normal = compute_block_action_menu_placement(40.0, 120.0, -30.0, 4.0, 600.0, 800.0);
    assert!(narrow_normal.open_right);
    assert!((narrow_normal.menu_left - 14.0).abs() < 0.01);
    let narrow_normal_win_x = 40.0 + narrow_normal.menu_left;
    assert!(
        (narrow_normal_win_x - 54.0).abs() < 0.01,
        "narrow normal menu must start at 54px without overlapping 10..50px capsule, got {narrow_normal_win_x}"
    );
    // When the right side opens, the main menu will slide down to the bottom of the capsule/first line, ensuring that the heading text is not obscured. When the left side of the wide window opens, it will remain at the same level as the capsule.
    assert!(
        narrow_normal.menu_top >= 4.0 + 28.0,
        "open_right menu must drop below first line to keep heading clear, got {}",
        narrow_normal.menu_top
    );
    assert!(!narrow_normal.submenu_flip_left);

    // Narrow window area: The root of the capsule is located at 87px, while capsule_left is -77px (the capsule still occupies 10–50px). The main menu is positioned 33px away from the root of the capsule. The window's x-coordinate is 54px.
    let narrow_callout = compute_block_action_menu_placement(87.0, 120.0, -77.0, 1.0, 600.0, 800.0);
    assert!(narrow_callout.open_right);
    assert!((narrow_callout.menu_left - (-33.0)).abs() < 0.01);
    let narrow_callout_win_x = 87.0 + narrow_callout.menu_left;
    assert!(
        (narrow_callout_win_x - 54.0).abs() < 0.01,
        "narrow callout menu must start at 54px on-screen, got {narrow_callout_win_x}"
    );

    // Standard block with wide margins: The root of the block is 320px in size. Capsule_left is set to -30px, meaning the "capsule" portion of the block will be located between 290 and 330px. The main menu bar extends 52px to 284px to the left.
    let wide_normal = compute_block_action_menu_placement(320.0, 120.0, -30.0, 4.0, 1400.0, 900.0);
    assert!(!wide_normal.open_right);
    assert!((wide_normal.menu_left - (-268.0)).abs() < 0.01);
    assert!(((320.0 + wide_normal.menu_left) - 52.0).abs() < 0.01);
    assert!(!wide_normal.submenu_flip_left);

    // When the viewport is extremely narrow, the secondary insert panel automatically flips to the left without exceeding the right side of the viewport.
    let tight = compute_block_action_menu_placement(40.0, 120.0, -30.0, 4.0, 420.0, 800.0);
    assert!(tight.submenu_flip_left);
    assert!(tight.submenu_left < 0.0);

    // When approaching the bottom of the viewport, the main menu flips upward without exceeding the top safe margin.
    let bottom = compute_block_action_menu_placement(40.0, 620.0, -30.0, 4.0, 800.0, 700.0);
    assert!(bottom.open_above);
    assert!(620.0 + bottom.menu_top >= 8.0);
}

#[test]
fn wide_table_visible_right_edge_and_column_pill_clamp_within_host_width() {
    assert_eq!(table_visible_right_edge(1200.0, 600.0), 600.0);
    assert_eq!(table_visible_right_edge(600.0, 600.0), 600.0);
    assert_eq!(table_visible_right_edge(320.0, 600.0), 320.0);

    let visible_right = table_visible_right_edge(1200.0, 600.0);
    let pill_w = 26.0;
    let far_right_pill = clamped_table_column_pill_left(1000.0, 200.0, pill_w, visible_right);
    assert!(
        (far_right_pill - (visible_right - pill_w)).abs() < 0.01,
        "wide table column pill must clamp to visible_right_edge - pill_w, got {far_right_pill}"
    );
    let first_col_pill = clamped_table_column_pill_left(0.0, 120.0, pill_w, visible_right);
    assert!((first_col_pill - 47.0).abs() < 0.01);
    assert_eq!(clamped_table_column_pill_left(50.0, 100.0, 26.0, 10.0), 0.0);
}

#[gpui::test]
fn block_action_menu_renders_as_sibling_of_gutter_under_block_root(cx: &mut TestAppContext) {
    cx.update(init_globals);
    let block = cx.update(|cx| {
        cx.new(|cx| {
            Block::with_record(
                cx,
                BlockRecord::new(BlockKind::Paragraph, InlineTextTree::plain("hello")),
            )
        })
    });
    let block_id = cx.read(|cx| block.read(cx).record.id);

    cx.update(|cx| {
        let theme = cx.global::<ThemeManager>().current_arc();
        let strings = cx.global::<I18nManager>().strings_arc();
        let viewport = size(px(640.0), px(800.0));
        block.update(cx, |blk, cx| {
            let closed =
                blk.render_block_gutter(true, "block-group".into(), &theme, &strings, viewport, cx);
            assert_eq!(closed.len(), 1, "closed gutter should emit only capsule");

            BlockActionMenuStore::toggle_menu(block_id, cx);
            let open =
                blk.render_block_gutter(true, "block-group".into(), &theme, &strings, viewport, cx);
            assert_eq!(
                open.len(),
                2,
                "open BlockActionMenu must be emitted as sibling of gutter under Block root"
            );
            BlockActionMenuStore::close_menu(cx);
        });
    });
}

#[gpui::test]
fn transient_block_table_and_callout_menus_close_on_escape_and_body_click(cx: &mut TestAppContext) {
    let md = "First paragraph\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\n> [!NOTE]\n> body\n";
    let (_dir, view, vcx) = open_live_markdown(md, cx);

    let (para, table, callout) = vcx.read(|cx| {
        let blocks = view.read(cx).tree().visible_blocks();
        let para = blocks[0].entity.clone();
        let table = blocks
            .iter()
            .find(|b| b.entity.read(cx).kind() == BlockKind::Table)
            .expect("table block")
            .entity
            .clone();
        let callout = blocks
            .iter()
            .find(|b| matches!(b.entity.read(cx).kind(), BlockKind::Callout(_)))
            .expect("callout block")
            .entity
            .clone();
        (para, table, callout)
    });
    let para_id = vcx.read(|cx| para.read(cx).record.id);
    let table_entity_id = table.entity_id();
    let callout_id = vcx.read(|cx| callout.read(cx).record.id);

    // When focusing, dispatch DismissTransientUi (Escape) to close all three transient menus.
    vcx.update(|window, cx| {
        let focus = para.read(cx).focus_handle.clone();
        focus.focus(window, cx);
        BlockActionMenuStore::toggle_menu(para_id, cx);
        TableUiOverlayStore::toggle_menu_for_entity(table_entity_id, TableAxisKind::Column, 0, cx);
        CalloutVariantPickerStore::toggle(callout_id, cx);
        assert!(BlockActionMenuStore::is_menu_open(para_id, cx));
        assert!(TableUiOverlayStore::has_open_menu(cx));
        assert!(CalloutVariantPickerStore::is_open(callout_id, cx));
    });
    vcx.run_until_parked();
    vcx.dispatch_action(DismissTransientUi);
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert_eq!(BlockActionMenuStore::open_block(cx), None);
        assert!(!TableUiOverlayStore::has_open_menu(cx));
        assert_eq!(CalloutVariantPickerStore::open_block(cx), None);
    });

    // 2) When the focus is set on the root of MarkdownView, the DismissTransientUi is triggered, which also closes all three transient menus.
    vcx.update(|window, cx| {
        let focus = view.read(cx).focus_handle(cx);
        focus.focus(window, cx);
        BlockActionMenuStore::toggle_menu(para_id, cx);
        TableUiOverlayStore::toggle_menu_for_entity(table_entity_id, TableAxisKind::Row, 0, cx);
        CalloutVariantPickerStore::toggle(callout_id, cx);
    });
    vcx.run_until_parked();
    vcx.dispatch_action(DismissTransientUi);
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert_eq!(BlockActionMenuStore::open_block(cx), None);
        assert!(!TableUiOverlayStore::has_open_menu(cx));
        assert_eq!(CalloutVariantPickerStore::open_block(cx), None);
    });

    // 3) When clicking on another paragraph with the left mouse button, all three transient menus will be closed, regardless of whether there is any paragraph consumption event occurring.
    vcx.update(|window, cx| {
        BlockActionMenuStore::toggle_menu(callout_id, cx);
        TableUiOverlayStore::toggle_menu_for_entity(table_entity_id, TableAxisKind::Column, 1, cx);
        CalloutVariantPickerStore::toggle(callout_id, cx);
        let click = MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(120.0), px(40.0)),
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        };
        para.update(cx, |blk, cx| {
            blk.on_mouse_down(&click, window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert_eq!(BlockActionMenuStore::open_block(cx), None);
        assert!(!TableUiOverlayStore::has_open_menu(cx));
        assert_eq!(CalloutVariantPickerStore::open_block(cx), None);
    });
}

#[gpui::test]
fn math_block_escape_and_done_blur_without_reentering_while_inline_math_refocuses_block(
    cx: &mut TestAppContext,
) {
    cx.update(init_globals);
    let math_block = cx.update(|cx| {
        cx.new(|cx| {
            let mut record = BlockRecord::new(
                BlockKind::MathBlock,
                InlineTextTree::plain("$$\n\\frac{a}{b}\n$$"),
            );
            record.raw_fallback = Some("$$\n\\frac{a}{b}\n$$".to_owned());
            let mut blk = Block::with_record(cx, record);
            blk.set_document_revision(Revision::from_u64(1));
            blk
        })
    });
    let inline_block = cx.update(|cx| {
        cx.new(|cx| {
            let mut blk = Block::with_record(
                cx,
                BlockRecord::new(
                    BlockKind::Paragraph,
                    InlineTextTree::from_markdown("x $a+b$ y"),
                ),
            );
            blk.set_document_revision(Revision::from_u64(1));
            blk
        })
    });

    struct DualHarness {
        math_block: Entity<Block>,
        inline_block: Entity<Block>,
    }
    impl Render for DualHarness {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            div()
                .size(px(800.0))
                .flex()
                .flex_col()
                .child(self.math_block.clone())
                .child(self.inline_block.clone())
        }
    }

    let (_harness, vcx) = cx.add_window_view(|_window, _cx| DualHarness {
        math_block: math_block.clone(),
        inline_block: inline_block.clone(),
    });
    vcx.run_until_parked();

    let escape_event = KeyDownEvent {
        keystroke: Keystroke::parse("escape").expect("escape keystroke"),
        is_held: false,
        prefer_character_input: false,
    };

    // 1) MathBlock focuses back into the 2D editing mode. After pressing Escape, it cannot reenter the editing mode in the next frame.
    vcx.update(|window, cx| {
        let focus = math_block.read(cx).focus_handle.clone();
        focus.focus(window, cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let blk = math_block.read(cx);
        assert!(blk.math_edit_session().is_some());
        assert!(blk.is_math_structure_focused(window));
        math_block.update(cx, |blk, cx| {
            blk.on_math_structure_key_down(&escape_event, window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let blk = math_block.read(cx);
        assert!(
            blk.math_edit_session().is_none(),
            "MathBlock must stay exited after Escape from 2D structure view"
        );
        assert!(!blk.focus_handle.is_focused(window));
        assert!(!blk.is_math_structure_focused(window));
        assert!(!blk.is_math_source_focused(window));
    });

    // 2) When the MathBlock is selected in the source code box and the Escape key is pressed, it still does not reenter the editing state.
    vcx.update(|window, cx| {
        let focus = math_block.read(cx).focus_handle.clone();
        focus.focus(window, cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let focus = math_block
            .read(cx)
            .math_source_focus_handle()
            .expect("math source focus handle");
        focus.focus(window, cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        math_block.update(cx, |blk, cx| {
            blk.on_math_source_key_down(&escape_event, window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let blk = math_block.read(cx);
        assert!(
            blk.math_edit_session().is_none(),
            "MathBlock must stay exited after Escape from source editor"
        );
        assert!(!blk.focus_handle.is_focused(window));
    });

    // 3) After clicking "Complete/×" (exit_math_edit) on MathBlock, the editing state will not be reentranced.
    vcx.update(|window, cx| {
        let focus = math_block.read(cx).focus_handle.clone();
        focus.focus(window, cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        assert!(math_block.read(cx).math_edit_session().is_some());
        math_block.update(cx, |blk, cx| {
            blk.exit_math_edit(window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let blk = math_block.read(cx);
        assert!(
            blk.math_edit_session().is_none(),
            "MathBlock must stay exited after Done/Close button"
        );
        assert!(!blk.focus_handle.is_focused(window));
    });

    // 4) When the inline formula exits the editing state, it still returns to the main text block `self.focus_handle`.
    vcx.update(|window, cx| {
        inline_block.update(cx, |blk, cx| {
            blk.begin_inline_math_edit("$a+b$", 2..7, window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        assert!(inline_block.read(cx).math_edit_session().is_some());
        inline_block.update(cx, |blk, cx| {
            blk.exit_math_edit(window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let blk = inline_block.read(cx);
        assert!(blk.math_edit_session().is_none());
        assert!(blk.math_edit_inline_range().is_none());
        assert!(
            blk.focus_handle.is_focused(window),
            "inline math exit must refocus owning Paragraph block"
        );
    });
}
