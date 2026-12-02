// @author kongweiguang

//! Lane C 审查返工回归测试：
//! 1) `BlockActionMenu` 坐标无双重偏移（窄窗/宽窗/Callout/二级子菜单翻转与兄弟挂载）；
//! 2) 宽表 `visible_right_edge` 与列 `⋯` 胶囊 X 轴收敛；
//! 3) `BlockActionMenuStore`、`TableUiOverlayStore`、`CalloutVariantPickerStore` 的 `Escape`/点击关闭闭环；
//! 4) `BlockKind::MathBlock` 退出编辑态不重入、行内公式退出回焦正文块。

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
    // 窄窗普通块：块根在 40px，capsule_left = -30px（胶囊占 10..50px），主菜单右开应落在 54px。
    let narrow_normal = compute_block_action_menu_placement(40.0, 120.0, -30.0, 4.0, 600.0, 800.0);
    assert!(narrow_normal.open_right);
    assert!((narrow_normal.menu_left - 14.0).abs() < 0.01);
    let narrow_normal_win_x = 40.0 + narrow_normal.menu_left;
    assert!(
        (narrow_normal_win_x - 54.0).abs() < 0.01,
        "narrow normal menu must start at 54px without overlapping 10..50px capsule, got {narrow_normal_win_x}"
    );
    // 右开时主菜单下移至胶囊/首行下方，避免遮挡标题正文；宽窗左开则保持与胶囊齐平。
    assert!(
        narrow_normal.menu_top >= 4.0 + 28.0,
        "open_right menu must drop below first line to keep heading clear, got {}",
        narrow_normal.menu_top
    );
    assert!(!narrow_normal.submenu_flip_left);

    // 窄窗 Callout：块根在 87px，capsule_left = -77px（胶囊仍占 10..50px），主菜单相对块根为 -33px，窗口 X 为 54px。
    let narrow_callout = compute_block_action_menu_placement(87.0, 120.0, -77.0, 1.0, 600.0, 800.0);
    assert!(narrow_callout.open_right);
    assert!((narrow_callout.menu_left - (-33.0)).abs() < 0.01);
    let narrow_callout_win_x = 87.0 + narrow_callout.menu_left;
    assert!(
        (narrow_callout_win_x - 54.0).abs() < 0.01,
        "narrow callout menu must start at 54px on-screen, got {narrow_callout_win_x}"
    );

    // 宽窗普通块：块根在 320px，capsule_left = -30px（胶囊 290..330px），主菜单左开落在 52..284px。
    let wide_normal = compute_block_action_menu_placement(320.0, 120.0, -30.0, 4.0, 1400.0, 900.0);
    assert!(!wide_normal.open_right);
    assert!((wide_normal.menu_left - (-268.0)).abs() < 0.01);
    assert!(((320.0 + wide_normal.menu_left) - 52.0).abs() < 0.01);
    assert!(!wide_normal.submenu_flip_left);

    // 极窄视口下二级插入面板自动向左翻转，不超出视口右侧。
    let tight = compute_block_action_menu_placement(40.0, 120.0, -30.0, 4.0, 420.0, 800.0);
    assert!(tight.submenu_flip_left);
    assert!(tight.submenu_left < 0.0);

    // 接近视口底部时主菜单向上翻转且不超出顶部安全边距。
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
            let closed = blk.render_block_gutter(
                true,
                "block-group".into(),
                &theme,
                &strings,
                viewport,
                cx,
            );
            assert_eq!(closed.len(), 1, "closed gutter should emit only capsule");

            BlockActionMenuStore::toggle_menu(block_id, cx);
            let open = blk.render_block_gutter(
                true,
                "block-group".into(),
                &theme,
                &strings,
                viewport,
                cx,
            );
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
fn transient_block_table_and_callout_menus_close_on_escape_and_body_click(
    cx: &mut TestAppContext,
) {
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
    let table_id = vcx.read(|cx| table.read(cx).record.id);
    let callout_id = vcx.read(|cx| callout.read(cx).record.id);

    // 1) 在块聚焦时派发 DismissTransientUi（Escape）关闭全部三个瞬态菜单。
    vcx.update(|window, cx| {
        let focus = para.read(cx).focus_handle.clone();
        focus.focus(window, cx);
        BlockActionMenuStore::toggle_menu(para_id, cx);
        TableUiOverlayStore::toggle_menu(table_id, TableAxisKind::Column, 0, cx);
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

    // 2) 在 MarkdownView 根聚焦时派发 DismissTransientUi 同样关闭全部三个瞬态菜单。
    vcx.update(|window, cx| {
        let focus = view.read(cx).focus_handle(cx);
        focus.focus(window, cx);
        BlockActionMenuStore::toggle_menu(para_id, cx);
        TableUiOverlayStore::toggle_menu(table_id, TableAxisKind::Row, 0, cx);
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

    // 3) 左键点击另一块正文时，即使块消费事件也统一关闭三个瞬态菜单。
    vcx.update(|window, cx| {
        BlockActionMenuStore::toggle_menu(callout_id, cx);
        TableUiOverlayStore::toggle_menu(table_id, TableAxisKind::Column, 1, cx);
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

    // 1) MathBlock 聚焦进入 2D 编辑态，按 Escape 后不得在下一帧重入编辑态。
    vcx.update(|window, cx| {
        let focus = math_block.read(cx).focus_handle.clone();
        focus.focus(window, cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let blk = math_block.read(cx);
        assert!(blk.math_edit_session.is_some());
        assert!(blk.math_structure_focus_handle.is_focused(window));
        math_block.update(cx, |blk, cx| {
            blk.on_math_structure_key_down(&escape_event, window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let blk = math_block.read(cx);
        assert!(
            blk.math_edit_session.is_none(),
            "MathBlock must stay exited after Escape from 2D structure view"
        );
        assert!(!blk.focus_handle.is_focused(window));
        assert!(!blk.math_structure_focus_handle.is_focused(window));
        assert!(!blk.math_source_focus_handle.is_focused(window));
    });

    // 2) MathBlock 在源码框按 Escape 后同样不重入编辑态。
    vcx.update(|window, cx| {
        let focus = math_block.read(cx).focus_handle.clone();
        focus.focus(window, cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let focus = math_block.read(cx).math_source_focus_handle.clone();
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
            blk.math_edit_session.is_none(),
            "MathBlock must stay exited after Escape from source editor"
        );
        assert!(!blk.focus_handle.is_focused(window));
    });

    // 3) MathBlock 点击「完成/×」（exit_math_edit）后不重入编辑态。
    vcx.update(|window, cx| {
        let focus = math_block.read(cx).focus_handle.clone();
        focus.focus(window, cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        assert!(math_block.read(cx).math_edit_session.is_some());
        math_block.update(cx, |blk, cx| {
            blk.exit_math_edit(window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let blk = math_block.read(cx);
        assert!(
            blk.math_edit_session.is_none(),
            "MathBlock must stay exited after Done/Close button"
        );
        assert!(!blk.focus_handle.is_focused(window));
    });

    // 4) 行内公式退出编辑态时仍回焦正文块 `self.focus_handle`。
    vcx.update(|window, cx| {
        inline_block.update(cx, |blk, cx| {
            blk.begin_inline_math_edit("$a+b$", 2..7, window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        assert!(inline_block.read(cx).math_edit_session.is_some());
        inline_block.update(cx, |blk, cx| {
            blk.exit_math_edit(window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let blk = inline_block.read(cx);
        assert!(blk.math_edit_session.is_none());
        assert!(blk.math_edit_inline_range.is_none());
        assert!(
            blk.focus_handle.is_focused(window),
            "inline math exit must refocus owning Paragraph block"
        );
    });
}
