// @author kongweiguang

//! Regression testing for the Lane C Feishu-level Markdown Live editing experience: 1) Zero-jittery
//! table models, axis menus, and keyboard navigation; 2) Dual-mode simultaneous formula editing, no
//! false exit for unclosed source codes, and 2D hit tests; 3) Unified capsule design on Feishu's
//! left gutter, block-level menus, and real shortcut descriptions; 4) Fine-tuning of Mini blocks
//! and seamless replacement/ deletion of rich text within blocks, along with intuitive navigation.

use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_document::Revision;
use gmark_document_core::FormatId;
use gmark_math_edit::{MathDocument, MathVisualProjection};
use gmark_plugin_markdown::blocks::TableAxisAction;
use gmark_plugin_markdown::i18n::markdown_strings;
use gmark_plugin_markdown::{
    Block, BlockEvent, BlockKind, BlockRecord, CalloutVariant, CrossBlockSelection,
    EditingCommandId, InlineTextTree, MarkdownEditorSettings, MarkdownOpenOptions,
    MarkdownPluginFactory, MarkdownView, SharedMarkdownViewState, SharedRenderAssetManager,
    TableAxisKind, TableColumnAlignment, TableData, UndoCaptureKind,
    build_table_axis_context_menu_request_with_strings,
};
use gmark_plugin_sdk::OverlayRequest;
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::{DocumentOpenRequest, PaneItemEventSink, PluginFactoryRegistry, Workbench};
use gpui::{
    App, AppContext as _, Entity, Render, TestAppContext, VisualTestContext, div, prelude::*, px,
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
    let file_path = dir.path().join("lane_c_test.md");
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
fn table_data_duplicate_clear_move_operations() {
    let mut table = TableData {
        header: vec![InlineTextTree::plain("A"), InlineTextTree::plain("B")],
        rows: vec![
            vec![InlineTextTree::plain("1"), InlineTextTree::plain("2")],
            vec![InlineTextTree::plain("3"), InlineTextTree::plain("4")],
        ],
        alignments: vec![TableColumnAlignment::Left, TableColumnAlignment::Right],
    };

    assert!(table.duplicate_row(1));
    assert_eq!(table.rows.len(), 3);
    assert_eq!(table.rows[1][0].visible_text(), "1");
    assert_eq!(table.rows[1][1].visible_text(), "2");

    assert!(table.clear_row(1));
    assert_eq!(table.rows[0][0].visible_text(), "");
    assert_eq!(table.rows[0][1].visible_text(), "");

    assert!(table.move_row(2, -1));
    assert_eq!(table.rows[0][0].visible_text(), "1");

    assert!(table.duplicate_column(0));
    assert_eq!(table.column_count(), 3);
    assert_eq!(table.header[1].visible_text(), "A");
    assert_eq!(table.alignments[1], TableColumnAlignment::Left);

    assert!(table.clear_column(1));
    assert_eq!(table.header[1].visible_text(), "");
    assert_eq!(table.rows[0][1].visible_text(), "");

    assert!(table.move_column(0, 1));
    assert_eq!(table.header[1].visible_text(), "A");
    assert!(!table.move_column(2, 1));
}

#[test]
fn math_geometry_hit_test_cursor_resolves_fraction_slots_and_margin_fallback() {
    let doc = MathDocument::parse(r"\frac{ab}{cd}");
    let projection = MathVisualProjection::from_document(&doc);
    let bounds = projection.geometry().bounds();

    let upper = projection.hit_test_cursor(bounds.w * 0.5, bounds.h * 0.2);
    let lower = projection.hit_test_cursor(bounds.w * 0.5, bounds.h * 0.8);
    assert!(upper.is_some(), "upper fraction hit must resolve cursor");
    assert!(lower.is_some(), "lower fraction hit must resolve cursor");
    assert_ne!(
        upper.as_ref().map(|c| c.slot()),
        lower.as_ref().map(|c| c.slot()),
        "numerator and denominator clicks must resolve to distinct 2D slots"
    );

    let margin_hit = projection.hit_test_cursor(-5.0, bounds.h * 0.5);
    assert!(
        margin_hit.is_some(),
        "clicking near padding margin must still fall back to nearest valid cursor"
    );
}

#[test]
fn editing_command_registry_exposes_real_shortcut_labels() {
    assert_eq!(
        EditingCommandId::Paragraph.descriptor().shortcut,
        Some("Mod-0")
    );
    assert_eq!(
        EditingCommandId::Heading1.descriptor().shortcut,
        Some("Mod-1")
    );
    assert_eq!(
        EditingCommandId::Heading6.descriptor().shortcut,
        Some("Mod-6")
    );
    assert_eq!(
        EditingCommandId::InlineCode.descriptor().shortcut,
        Some("Mod-Shift-`")
    );
    let strike = EditingCommandId::Strikethrough.descriptor().shortcut;
    assert!(
        matches!(strike, Some("Alt+Shift+5") | Some("Cmd+Shift+X")),
        "unexpected strikethrough shortcut: {strike:?}"
    );
}

#[gpui::test]
fn table_tab_advance_axis_actions_and_overlay_menu_entries(cx: &mut TestAppContext) {
    let md = "前一段\n\n| A | B |\n| :--- | :---: |\n| 1 | 2 |\n\n后一段\n";
    let (_dir, view, vcx) = open_live_markdown(md, cx);

    vcx.read(|cx| {
        let ui = markdown_strings(cx);
        let OverlayRequest::OpenContextMenu { items, .. } =
            build_table_axis_context_menu_request_with_strings(
                TableAxisKind::Column,
                1,
                100.0,
                100.0,
                false,
                &ui,
            )
        else {
            panic!("expected OpenContextMenu");
        };
        for required in [
            "table-col-insert-left",
            "table-col-align-center",
            "table-col-duplicate",
            "table-col-clear",
            "table-col-move-left",
            "table-delete-whole",
        ] {
            assert!(
                items.iter().any(|item| item.id.as_ref() == required),
                "missing table axis menu entry: {required}"
            );
        }
    });

    // The tab key automatically adds a new row, and focuses on the first cell of the new row.
    let last_cell = vcx.read(|cx| {
        let table = view.read(cx).tree().visible_blocks()[1].entity.clone();
        let rt = table.read(cx).table_runtime.clone().expect("table runtime");
        rt.rows[0][1].clone()
    });
    vcx.update(|_window, cx| {
        last_cell.update(cx, |_cell, cx| {
            cx.emit(BlockEvent::RequestTableTabAdvance);
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let table = view.read(cx).tree().visible_blocks()[1].entity.clone();
        let rt = table
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("table runtime");
        assert_eq!(rt.rows.len(), 2, "Tab at last cell must append a body row");
        assert_eq!(
            view.read(cx).active_block_id(),
            Some(rt.rows[1][0].entity_id()),
            "Tab append must focus (new_row, 0)"
        );
    });

    // The table axis operations (including column copying) are executed through BlockEvent.
    let table_block = vcx.read(|cx| view.read(cx).tree().visible_blocks()[1].entity.clone());
    vcx.update(|_window, cx| {
        table_block.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestTableAxisAction {
                kind: TableAxisKind::Column,
                index: 0,
                action: TableAxisAction::Duplicate,
            });
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let table = view.read(cx).tree().visible_blocks()[1].entity.clone();
        assert_eq!(
            table
                .read(cx)
                .record
                .table
                .as_ref()
                .expect("table")
                .column_count(),
            3
        );
    });
}

#[gpui::test]
fn inline_math_unclosed_latex_preserves_range_and_auto_recovers(cx: &mut TestAppContext) {
    cx.update(init_globals);
    let block = cx.update(|cx| {
        cx.new(|cx| {
            Block::with_record(
                cx,
                BlockRecord::new(
                    BlockKind::Paragraph,
                    InlineTextTree::from_markdown("x $a+b$ y"),
                ),
            )
        })
    });
    let (_harness, vcx) = cx.add_window_view(|window, cx| {
        block.update(cx, |blk, cx| {
            blk.set_document_revision(Revision::from_u64(1));
            blk.begin_inline_math_edit("$a+b$", 2..7, window, cx);
        });
        struct Harness(Entity<Block>);
        impl Render for Harness {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                div().size(px(800.0)).child(self.0.clone())
            }
        }
        Harness(block.clone())
    });
    vcx.run_until_parked();

    vcx.update(|_window, cx| {
        block.update(cx, |blk, cx| {
            assert!(blk.math_edit_session().is_some());
            assert!(blk.math_edit_inline_range().is_some());
            let len = blk.math_source_text().len();
            assert!(blk.replace_math_source_text_in_range(
                0..len,
                r"\frac{",
                None,
                false,
                UndoCaptureKind::CoalescibleText,
                cx,
            ));
            assert!(blk.math_edit_session().is_none());
            assert!(
                blk.math_edit_inline_range().is_some(),
                "unclosed LaTeX must NOT clear math_edit_inline_range"
            );

            let len2 = blk.math_source_text().len();
            assert!(blk.replace_math_source_text_in_range(
                0..len2,
                r"\frac{1}{2}",
                None,
                false,
                UndoCaptureKind::CoalescibleText,
                cx,
            ));
            assert!(
                blk.math_edit_session().is_some(),
                "closing LaTeX braces must auto-recover 2D session"
            );

            let len3 = blk.math_source_text().len();
            blk.set_math_source_selection(len3..len3, false);
            assert!(blk.insert_math_source_template(r"+\sqrt{}", cx));
            let (sel, _) = blk.math_source_selection();
            assert_eq!(sel.start, sel.end);
            assert_eq!(&blk.math_source_text()[sel.start - 1..sel.start + 1], "{}");
        });
    });
}

#[gpui::test]
fn cross_block_replace_preserves_rich_style_and_backspace_handles_separator(
    cx: &mut TestAppContext,
) {
    let md = "Hello **bold** world\n\nSecond *italic* line\n\n---\n\nAfter hr\n";
    let (_dir, view, vcx) = open_live_markdown(md, cx);

    let (b0, b1) = vcx.read(|cx| {
        let vis = view.read(cx).tree().visible_blocks();
        (vis[0].entity.clone(), vis[1].entity.clone())
    });
    vcx.update(|_window, cx| {
        view.update(cx, |v, cx| {
            v.set_cross_block_selection(
                Some(CrossBlockSelection {
                    anchor_block: b0.entity_id(),
                    anchor_offset: 10,
                    head_block: b1.entity_id(),
                    head_offset: 7,
                }),
                cx,
            );
        });
        b0.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestReplaceCrossBlockSelection {
                text: " A\nB ".to_owned(),
                selected_range_relative: None,
                mark_inserted_text: false,
                undo_kind: UndoCaptureKind::NonCoalescible,
            });
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let md_out = view.read(cx).document().text();
        assert!(
            md_out.contains("**bold**"),
            "bold style must survive cross-block replace: {md_out}"
        );
        assert!(
            md_out.contains("*italic*"),
            "italic style must survive cross-block replace: {md_out}"
        );
    });

    let after_hr = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .last()
            .expect("last block")
            .entity
            .clone()
    });
    vcx.update(|_window, cx| {
        after_hr.update(cx, |blk, cx| {
            cx.emit(BlockEvent::RequestMergeIntoPrev {
                content: blk.record.title.clone(),
            });
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert!(
            !view
                .read(cx)
                .tree()
                .visible_blocks()
                .iter()
                .any(|v| v.entity.read(cx).kind() == BlockKind::Separator),
            "Backspace at start of block after Separator must delete the Separator"
        );
    });
}

#[gpui::test]
fn callout_variant_switch_and_insert_block_below_work_end_to_end(cx: &mut TestAppContext) {
    let md = "> [!NOTE]\n> body\n";
    let (_dir, view, vcx) = open_live_markdown(md, cx);
    let callout = vcx.read(|cx| view.read(cx).tree().visible_blocks()[0].entity.clone());

    vcx.update(|_window, cx| {
        callout.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestChangeCalloutVariant {
                variant: CalloutVariant::Warning,
            });
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert_eq!(
            callout.read(cx).kind(),
            BlockKind::Callout(CalloutVariant::Warning)
        );
        assert!(view.read(cx).document().text().contains("[!WARNING]"));
    });

    vcx.update(|_window, cx| {
        callout.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestInsertBlockBelow {
                command: EditingCommandId::Table,
            });
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert!(
            view.read(cx)
                .tree()
                .visible_blocks()
                .iter()
                .any(|v| v.entity.read(cx).kind() == BlockKind::Table),
            "InsertBlockBelow(Table) must insert a native Table block"
        );
    });
}
