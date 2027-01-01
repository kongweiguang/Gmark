// @author kongweiguang

//! End-to-end GPUI integration tests: verifies the full BUG-05/06/07 closed loop under a real `Workbench + MarkdownPluginFactory` environment.
//!
//! Covers:
//! - BUG-07: two Markdown panes independently keep their `Source` / `Live` view modes, never overwriting each other across frames and focus switches;
//! - BUG-05 / BUG-06: the focused Markdown pane dispatches Find/Replace/Save/Undo/Redo and command-palette capability gating takes effect precisely.

use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    BlockKind, MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView,
    MarkdownViewMode, SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::chrome::{
    CommandCapabilityRequirement, default_command_palette_catalog, resolve_palette_commands,
};
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, PaneItemEventSink,
    PaneSplitDirection, PluginFactoryRegistry, Workbench,
};
use gpui::{App, TestAppContext, px, size};
use tempfile::TempDir;

fn init_workbench_test_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

fn build_workbench_with_markdown(
    options: MarkdownOpenOptions,
    cx: &mut TestAppContext,
) -> (gpui::Entity<Workbench>, &mut gpui::VisualTestContext) {
    cx.update(init_workbench_test_globals);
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
            .expect("register markdown plugin factory");
        Workbench::with_factories(Arc::new(registry), cx)
    })
}

/// BUG-07: two Markdown panes (left Source / right Live) must not broadcast over each other across real render frames and repeated focus switches.
#[gpui::test]
fn bug07_dual_markdown_panes_keep_independent_view_modes_across_renders_and_focus(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let doc_path = dir.path().join("architecture.md");
    std::fs::write(&doc_path, "# Heading\n\nParagraph content.\n").expect("write md");

    let (workbench, vcx) = build_workbench_with_markdown(MarkdownOpenOptions::default(), cx);
    vcx.simulate_resize(size(px(1200.0), px(760.0)));

    let (pane_left, pane_right) = vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let (left, _) = wb
                .open_document(
                    DocumentOpenRequest::for_path(
                        FormatId::MARKDOWN,
                        doc_path.clone(),
                        OpenEntryPoint::WorkspaceTree,
                    ),
                    None,
                    window,
                    cx,
                )
                .expect("open left markdown");
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::SetViewMode("source".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
            let (right, _) = wb
                .split_focused(PaneSplitDirection::Right, true, None, window, cx)
                .expect("split right forked markdown");
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::SetViewMode("live".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
            (left, right)
        })
    });

    // Triggers multiple rounds of real rendering and back-and-forth focus switching; left/right view modes must never contaminate each other.
    for _ in 0..3 {
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
            workbench.update(cx, |wb, cx| {
                wb.focus_pane(pane_left, window, cx).expect("focus left");
            });
            let _ = window.draw(cx);
        });
        vcx.read(|cx| {
            let wb = workbench.read(cx);
            assert_eq!(
                wb.chrome_snapshot(cx)
                    .status_bar
                    .mode_label
                    .as_ref()
                    .map(gpui::SharedString::as_ref),
                Some("Source")
            );
            let left_view = wb
                .focused_item()
                .expect("left item")
                .view()
                .downcast::<MarkdownView>()
                .expect("left markdown view");
            assert_eq!(left_view.read(cx).view_mode(), MarkdownViewMode::Source);
        });

        vcx.update(|window, cx| {
            workbench.update(cx, |wb, cx| {
                wb.focus_pane(pane_right, window, cx).expect("focus right");
            });
            let _ = window.draw(cx);
        });
        vcx.read(|cx| {
            let wb = workbench.read(cx);
            assert_eq!(
                wb.chrome_snapshot(cx)
                    .status_bar
                    .mode_label
                    .as_ref()
                    .map(gpui::SharedString::as_ref),
                Some("Live")
            );
            let right_view = wb
                .focused_item()
                .expect("right item")
                .view()
                .downcast::<MarkdownView>()
                .expect("right markdown view");
            assert_eq!(right_view.read(cx).view_mode(), MarkdownViewMode::Live);
        });
    }
}

/// BUG-05 / BUG-06: the focused Markdown pane dispatches Find/Replace/Save/Undo/Redo precisely, and command-palette capabilities accurately reflect the read-only state.
#[gpui::test]
fn bug05_06_focused_pane_commands_find_replace_save_undo_redo_and_palette_capabilities(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let left_path = dir.path().join("left.md");
    let right_path = dir.path().join("right.md");
    std::fs::write(&left_path, "# Left Doc\n\nAlpha beta alpha.\n").expect("write left");
    std::fs::write(
        &right_path,
        "# Right Doc\n\nTarget word and target again.\n",
    )
    .expect("write right");

    let (workbench, vcx) = build_workbench_with_markdown(MarkdownOpenOptions::default(), cx);
    let (pane_left, pane_right) = vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let (left, _) = wb
                .open_document(
                    DocumentOpenRequest::for_path(
                        FormatId::MARKDOWN,
                        left_path.clone(),
                        OpenEntryPoint::WorkspaceTree,
                    ),
                    None,
                    window,
                    cx,
                )
                .expect("open left");
            let (right, _) = wb
                .split_focused(
                    PaneSplitDirection::Right,
                    false,
                    Some(DocumentOpenRequest::for_path(
                        FormatId::MARKDOWN,
                        right_path.clone(),
                        OpenEntryPoint::WorkspaceTree,
                    )),
                    window,
                    cx,
                )
                .expect("split right");
            (left, right)
        })
    });

    // Focus on the right pane: dispatching Find / Replace affects only the right pane with zero side effects on the left pane.
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_right, window, cx).expect("focus right");
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Find, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Replace, window, cx),
                CommandDispatchResult::Handled
            );
        });
    });

    let (left_view, right_view) = vcx.read(|cx| {
        let wb = workbench.read(cx);
        let left_item = wb
            .pane_tree()
            .pane(pane_left)
            .and_then(|pane| pane.active_tab())
            .expect("left tab")
            .item
            .clone();
        let right_item = wb
            .pane_tree()
            .pane(pane_right)
            .and_then(|pane| pane.active_tab())
            .expect("right tab")
            .item
            .clone();
        (
            left_item
                .view()
                .downcast::<MarkdownView>()
                .expect("left view"),
            right_item
                .view()
                .downcast::<MarkdownView>()
                .expect("right view"),
        )
    });

    // The right pane types the search term and replacement through TextInput; after the GPUI event stream flushes, verify block-level find highlight and Replace/Undo/Redo/Save.
    vcx.update(|_window, cx| {
        assert!(!left_view.read(cx).find_state().visible);
        assert!(right_view.read(cx).find_state().visible);
        assert!(right_view.read(cx).find_state().replace_visible);

        let query_input = right_view.read(cx).find_state().query_input.clone();
        let replace_input = right_view.read(cx).find_state().replace_input.clone();
        query_input.update(cx, |input, cx| input.set_text("target", cx));
        replace_input.update(cx, |input, cx| input.set_text("REPLACED", cx));
    });
    vcx.run_until_parked();

    vcx.update(|window, cx| {
        right_view.update(cx, |view, cx| {
            assert_eq!(view.find_state().matches.len(), 2);
            let total_block_highlights: usize = view
                .tree()
                .visible_blocks()
                .iter()
                .map(|blk| blk.entity.read(cx).find_match_ranges.len())
                .sum();
            assert_eq!(
                total_block_highlights, 2,
                "find_match_ranges must project active & inactive highlights onto visible blocks"
            );
            let replaced = view.replace_all_matches(cx);
            assert_eq!(replaced, 2);
            assert!(
                view.document()
                    .text()
                    .contains("REPLACED word and REPLACED again.")
            );
            assert!(view.is_dirty());
        });

        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Undo, window, cx),
                CommandDispatchResult::Handled
            );
        });
        assert!(
            right_view
                .read(cx)
                .document()
                .text()
                .contains("Target word and target again.")
        );

        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Redo, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Save, window, cx),
                CommandDispatchResult::Handled
            );
        });
        assert!(!right_view.read(cx).is_dirty());
        assert!(!left_view.read(cx).is_dirty());
    });

    let saved_disk = std::fs::read_to_string(&right_path).expect("read saved right");
    assert!(saved_disk.contains("REPLACED word and REPLACED again."));

    // BUG-06: verify command-palette capabilities strictly follow the focused Markdown pane's current mode (Live can replace, Preview disables replace).
    let catalog = default_command_palette_catalog();
    vcx.update(|window, cx| {
        let live_caps = workbench
            .read(cx)
            .focused_item()
            .expect("focused")
            .capabilities(cx);
        let live_resolved = resolve_palette_commands(&catalog, live_caps);
        assert!(
            live_resolved
                .iter()
                .find(|entry| entry.descriptor.requirement
                    == CommandCapabilityRequirement::Replaceable)
                .expect("replace cmd")
                .enabled
        );
        assert!(
            live_resolved
                .iter()
                .find(|entry| entry.descriptor.requirement
                    == CommandCapabilityRequirement::Searchable)
                .expect("find cmd")
                .enabled
        );

        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::SetViewMode("preview".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
        let preview_caps = workbench
            .read(cx)
            .focused_item()
            .expect("focused")
            .capabilities(cx);
        let preview_resolved = resolve_palette_commands(&catalog, preview_caps);
        assert!(
            !preview_resolved
                .iter()
                .find(|entry| entry.descriptor.requirement
                    == CommandCapabilityRequirement::Replaceable)
                .expect("replace cmd")
                .enabled,
            "Preview mode must disable Replace in command palette"
        );
        assert!(
            preview_resolved
                .iter()
                .find(|entry| entry.descriptor.requirement
                    == CommandCapabilityRequirement::Searchable)
                .expect("find cmd")
                .enabled,
            "Preview mode must keep Find enabled"
        );

        // Preview read-only mode must synchronously intercept Replace / Undo / Redo write commands and replace operations, and collapse the replace row.
        assert!(
            !right_view.read(cx).find_state().replace_visible,
            "switching to Preview mode must collapse replace row"
        );
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Replace, window, cx),
                CommandDispatchResult::Ignored
            );
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Undo, window, cx),
                CommandDispatchResult::Ignored
            );
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Redo, window, cx),
                CommandDispatchResult::Ignored
            );
        });
        let before_preview_replace = right_view.read(cx).document().text();
        right_view.update(cx, |view, cx| {
            assert_eq!(view.replace_all_matches(cx), 0);
            assert!(!view.insert_gfm_table(2, 2, cx));
        });
        assert_eq!(
            right_view.read(cx).document().text(),
            before_preview_replace
        );
    });
}

/// Regression: when opening the real `00-rendering-showcase.md` in `Workbench` at the `1280x800` first frame,
/// the Tab bar spans the full 1280px width, and in Live/Split code blocks, GFM tables, and Mermaid top bars all span the content column with no overlapping buttons.
#[gpui::test]
async fn showcase_in_workbench_1280x800_first_frame_keeps_tab_and_blocks_full_width(
    cx: &mut TestAppContext,
) {
    use gpui::AppContext as _;
    use std::cell::RefCell;
    use std::rc::Rc;
    cx.update(init_workbench_test_globals);
    let showcase = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../gmark-docs/markdown/00-rendering-showcase.md");
    let options = gpui::WindowOptions {
        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
            gpui::point(px(0.0), px(0.0)),
            size(px(1280.0), px(800.0)),
        ))),
        ..gpui::WindowOptions::default()
    };
    let pane_id_out = Rc::new(RefCell::new(None));
    let wb_out = Rc::new(RefCell::new(None));
    let pane_id_slot = Rc::clone(&pane_id_out);
    let wb_slot = Rc::clone(&wb_out);
    let window = cx
        .update(|cx| {
            cx.open_window(options, move |window, cx| {
                let mut registry = PluginFactoryRegistry::new();
                registry
                    .register(MarkdownPluginFactory::new(MarkdownOpenOptions::default()).into_arc())
                    .expect("register markdown factory");
                let wb = cx.new(|cx| Workbench::with_factories(Arc::new(registry), cx));
                wb.update(cx, |this, cx| {
                    let req = DocumentOpenRequest::for_path(
                        FormatId::MARKDOWN,
                        showcase.clone(),
                        OpenEntryPoint::WorkspaceTree,
                    );
                    *pane_id_slot.borrow_mut() =
                        Some(this.open_document(req, None, window, cx).unwrap().0);
                });
                *wb_slot.borrow_mut() = Some(wb.clone());
                wb
            })
        })
        .await
        .expect("open 1280x800 workbench window");
    let (pane_id, wb) = (
        pane_id_out.borrow_mut().take().expect("pane id"),
        wb_out.borrow_mut().take().expect("workbench"),
    );
    let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
    vcx.update(|window, cx| window.draw(cx).clear(cx)); // Strict first-frame draw, zero second resize.

    let strip_sel: &'static str =
        Box::leak(format!("wb-pane-tabs-{}", pane_id.as_uuid()).into_boxed_str());
    let strip = vcx.debug_bounds(strip_sel).expect("tab strip");
    assert!(strip.size.width >= px(1279.0), "strip={strip:?}");

    // After viewport virtualization, the first frame materializes only rows near the viewport; scroll the table, code block, and
    // Mermaid into view by stable block UUID one at a time, then verify the real 1280px full width and non-overlapping buttons, keeping the original physical-bounds assertions.
    let md_view = vcx.update(|_window, cx| {
        wb.update(cx, |this, _cx| {
            this.focused_item()
                .expect("focused markdown")
                .view()
                .downcast::<MarkdownView>()
                .expect("downcast markdown")
        })
    });
    let (table_id, code_id, mermaid_id) = vcx.read(|cx| {
        let view = md_view.read(cx);
        let (mut table_id, mut code_id, mut mermaid_id) = (None, None, None);
        for visible in view.tree().visible_blocks() {
            let block = visible.entity.read(cx);
            match block.kind() {
                BlockKind::Table if table_id.is_none() => table_id = Some(block.record.id),
                BlockKind::CodeBlock { .. } if code_id.is_none() => code_id = Some(block.record.id),
                BlockKind::MermaidBlock if mermaid_id.is_none() => {
                    mermaid_id = Some(block.record.id)
                }
                _ => {}
            }
        }
        (
            table_id.expect("showcase table"),
            code_id.expect("showcase code"),
            mermaid_id.expect("showcase mermaid"),
        )
    });
    let scroll_and_draw = |vcx: &mut gpui::VisualTestContext, record_id: uuid::Uuid| {
        assert!(
            vcx.read(|cx| md_view.read(cx).scroll_to_rendered_root(record_id)),
            "showcase root {record_id} must exist in virtual plan"
        );
        for _ in 0..3 {
            vcx.update(|window, cx| {
                md_view.update(cx, |_, cx| cx.notify());
                window.refresh();
                window.draw(cx).clear(cx);
            });
            vcx.run_until_parked();
        }
    };

    scroll_and_draw(&mut vcx, table_id);
    let table = vcx.debug_bounds("table-surface").expect("table surface");
    assert!(table.size.width >= px(1050.0), "table collapsed: {table:?}");

    scroll_and_draw(&mut vcx, code_id);
    let code = vcx.debug_bounds("code-block-surface").expect("code block");
    assert!(code.size.width >= px(1050.0), "code collapsed: {code:?}");

    scroll_and_draw(&mut vcx, mermaid_id);
    let mermaid = vcx.debug_bounds("mermaid-workbench-frame").unwrap();
    let mode_sw = vcx.debug_bounds("mermaid-view-mode-switch").unwrap();
    let actions = vcx.debug_bounds("mermaid-toolbar-actions").unwrap();
    assert!(
        mermaid.size.width >= px(1050.0),
        "mermaid collapsed: {mermaid:?}"
    );
    assert!(
        mode_sw.right() + px(100.0) < actions.left(),
        "mermaid toolbar buttons overlap: switch={mode_sw:?} actions={actions:?}"
    );

    // The Split-mode right column must likewise not suffer code-block/Mermaid collapse.
    vcx.update(|window, cx| {
        wb.update(cx, |this, cx| {
            let cmd = DocumentCommand::SetViewMode("split".to_owned());
            assert_eq!(
                this.dispatch_document_command(cmd, window, cx),
                CommandDispatchResult::Handled
            );
        });
        window.draw(cx).clear(cx);
    });
    scroll_and_draw(&mut vcx, code_id);
    let split_code = vcx.debug_bounds("code-block-surface").expect("split code");
    scroll_and_draw(&mut vcx, mermaid_id);
    let split_mermaid = vcx.debug_bounds("mermaid-workbench-frame").unwrap();
    assert!(
        split_code.size.width >= px(480.0) && split_mermaid.size.width >= px(480.0),
        "split blocks collapsed: code={split_code:?} mermaid={split_mermaid:?}"
    );
}
