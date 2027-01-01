// @author kongweiguang

//! BUG-08: End-to-end integration testing for the overlay routing and outline navigation.
//!
//! Covering:
//! - `TableInsert` / `TableFragmentMerge` / `DiagramOverlay` / `ResourceTitle` /
//!   `WorkspaceLinkCompletion` All enter `PaneItemEvent::RequestOverlay`, and only `OverlayStack` is
//!   allowed. Strictly follow modal/temporary mutual exclusion rules.
//! - `outline_contribution` is generated from the projection of `DocumentTree`'s heading. It supports `JumpToOutline` and navigation history records.

use std::path::PathBuf;
use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    BlockEvent, MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView,
    MermaidSvgRender, SharedMarkdownViewState, SharedRenderAssetManager, TableAxisKind,
    overlay_kind,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::overlay::{ModalDialogState, OverlayDismissOutcome, TransientOverlayState};
use gmark_workbench::workspace::build_outline_jump_command;
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, PaneItemEventSink,
    PluginFactoryRegistry, Workbench,
};
use gpui::{App, TestAppContext, point, px};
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

/// BUG-08: TableInsert, TableFragmentMerge, DiagramOverlay, ResourceTitle, and
/// WorkspaceLinkCompletion all go through `PaneItemEvent::RequestOverlay` and are routed to
/// `Workbench` using the unique `OverlayStack`. They also satisfy the mutual exclusion constraints.
#[gpui::test]
fn bug08_markdown_modals_and_link_completion_route_exclusively_through_workbench_overlay_stack(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let main_md = dir.path().join("index.md");
    let target_md = dir.path().join("guide.md");
    std::fs::write(&main_md, "See [[gui\n").expect("write index");
    std::fs::write(&target_md, "# Guide\n").expect("write guide");

    let root_path = dir.path().to_path_buf();
    let provider_paths = vec![main_md.clone(), target_md.clone()];
    let options = MarkdownOpenOptions {
        workspace_markdown_provider: Some(Arc::new(move || {
            Some((root_path.clone(), provider_paths.clone()))
        })),
        ..MarkdownOpenOptions::default()
    };

    let (workbench, vcx) = build_workbench_with_markdown(options, cx);

    let md_view = vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_document(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    main_md.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                None,
                window,
                cx,
            )
            .expect("open index.md");
            wb.focused_item()
                .expect("focused item")
                .view()
                .downcast::<MarkdownView>()
                .expect("downcast markdown view")
        })
    });

    // 1. Trigger the completion of the workspace link for `[[gui`, which is automatically enqueued by refresh_workspace_link_completion and enters the OverlayStack during the render frame.
    vcx.update(|window, cx| {
        let first_block = md_view
            .read(cx)
            .tree()
            .visible_blocks()
            .first()
            .expect("first block")
            .entity
            .clone();
        first_block.update(cx, |blk, _| {
            let end = blk.display_text().len();
            blk.selected_range = end..end;
        });
        window.activate_window();
        let handle = first_block.read(cx).focus_handle.clone();
        handle.focus(window, cx);
        md_view.update(cx, |view, cx| {
            view.refresh_workspace_link_completion(&first_block, cx);
            assert!(view.link_completion().is_some());
        });
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();

    vcx.read(|cx| {
        let transient = workbench.read(cx).overlays().transient();
        assert!(
            matches!(
                transient,
                Some(TransientOverlayState::ContextMenu(menu))
                    if menu.title.as_ref().map(gpui::SharedString::as_ref) == Some("Workspace Links")
            ),
            "WorkspaceLinkCompletion must enter Workbench OverlayStack transient slot: {transient:?}"
        );
    });

    // 2. Open the TableInsert modal: Automatically collapse the transient overlay and occupy the unique modal slot (BUG-08 mutual exclusion invariant).
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:table_insert:4x3".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.run_until_parked();

    vcx.read(|cx| {
        let overlays = workbench.read(cx).overlays();
        assert!(
            !overlays.has_transient(),
            "opening modal must dismiss transient overlay"
        );
        assert!(
            matches!(overlays.modal(), Some(ModalDialogState::TableInsert(m)) if m.rows == 4 && m.columns == 3),
            "TableInsert modal must live in Workbench OverlayStack"
        );
    });

    // 3. Trigger TableFragmentMerge, DiagramOverlay, and ResourceTitle in sequence. Also, verify that Escape is disabled after the processes are completed.
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:table_merge".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::TableFragmentMerge(_))
        ));
    });

    vcx.update(|window, cx| {
        md_view.update(cx, |view, cx| {
            view.request_diagram_overlay("System Flow", "mermaid", window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert!(
            matches!(workbench.read(cx).overlays().modal(), Some(ModalDialogState::Custom(m)) if m.kind.as_ref() == overlay_kind::DIAGRAM_OVERLAY)
        );
    });

    vcx.update(|window, cx| {
        let asset_path = PathBuf::from("assets/spec.pdf");
        md_view.update(cx, |view, cx| {
            view.request_resource_title_overlay(&asset_path, "Spec", window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::ResourceTitle(m)) if m.default_title.as_ref() == "Spec"
        ));
    });

    vcx.update(|window, cx| {
        let outcome = workbench.update(cx, |wb, cx| wb.dismiss_escape(window, cx));
        assert_eq!(outcome, OverlayDismissOutcome::DismissedModal);
        assert!(workbench.read(cx).overlays().is_empty());
    });

    // 4. Complete the distribution link by selecting the command: Replace `[[gui` with `[guide](guide.md)`.
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:link_complete:0".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.read(|cx| {
        assert!(
            md_view
                .read(cx)
                .document()
                .text()
                .contains("[guide](guide.md)"),
            "expected completed markdown link, got: {}",
            md_view.read(cx).document().text()
        );
    });
}

/// The `RequestOpenMermaidOverlay` emitted by the real `Block` and the `RequestOpenTableAxisMenu` are automatically routed to `Workbench` `OverlayStack` during the render process.
#[gpui::test]
fn block_events_mermaid_and_table_axis_route_through_render_frame_to_workbench_overlay_stack(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let md_path = dir.path().join("blocks_overlay.md");
    std::fs::write(&md_path, "# Demo\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n").expect("write md");

    let (workbench, vcx) = build_workbench_with_markdown(MarkdownOpenOptions::default(), cx);
    let md_view = vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_document(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    md_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                None,
                window,
                cx,
            )
            .expect("open blocks_overlay.md");
            wb.focused_item()
                .expect("focused")
                .view()
                .downcast::<MarkdownView>()
                .expect("markdown view")
        })
    });

    // 1. Block emission: RequestOpenTableAxisMenu -> Render frame refresh -> OverlayStack receives the ContextMenu.
    vcx.update(|_window, cx| {
        let block = md_view
            .read(cx)
            .tree()
            .visible_blocks()
            .first()
            .expect("first block")
            .entity
            .clone();
        block.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestOpenTableAxisMenu {
                kind: TableAxisKind::Column,
                index: 1,
                position: point(px(240.0), px(180.0)),
            });
        });
    });
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let transient = workbench.read(cx).overlays().transient();
        assert!(
            matches!(
                transient,
                Some(TransientOverlayState::ContextMenu(menu))
                    if menu.title.as_ref().map(gpui::SharedString::as_ref) == Some("Column 2")
                        && (menu.anchor_x - 240.0).abs() < 0.5
                        && (menu.anchor_y - 180.0).abs() < 0.5
            ),
            "BlockEvent::RequestOpenTableAxisMenu must open Workbench ContextMenu: {transient:?}"
        );
    });

    // 2. Block-based rendering: RequestOpenMermaidOverlay -> Refresh the rendered frame -> The OverlayStack automatically collapses the transient state and displays the DIAGRAM_OVERLAY modal.
    vcx.update(|_window, cx| {
        let block = md_view
            .read(cx)
            .tree()
            .visible_blocks()
            .first()
            .expect("first block")
            .entity
            .clone();
        block.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestOpenMermaidOverlay {
                preview_key: 42,
                rendered: MermaidSvgRender {
                    svg: "<svg></svg>".to_owned(),
                    path: dir.path().join("fake.svg"),
                    display_width: 320.0,
                    display_height: 180.0,
                    display_scale: 1.0,
                },
            });
        });
    });
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let overlays = workbench.read(cx).overlays();
        assert!(
            !overlays.has_transient(),
            "Mermaid modal must dismiss prior table context menu"
        );
        assert!(
            matches!(
                overlays.modal(),
                Some(ModalDialogState::Custom(m))
                    if m.kind.as_ref() == overlay_kind::MERMAID_SVG
                        && m.detail.as_ref() != "mermaid"
                        && (m.detail.contains(".svg") || m.detail.contains("<svg"))
            ),
            "BlockEvent::RequestOpenMermaidOverlay must open Workbench MERMAID_SVG modal with real SVG payload: {:?}",
            overlays.modal()
        );
    });
}

/// The outline is generated by `DocumentTree` heading projection. It supports navigation through `build_outline_jump_command` and records the navigation history.
#[gpui::test]
fn outline_contribution_and_jump_to_outline_sync_navigation_history(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let md_path = dir.path().join("outline.md");
    std::fs::write(
        &md_path,
        "# Top Title\n\nIntro\n\n## Architecture\n\nDetails\n\n### Deep Dive\n\nBody\n",
    )
    .expect("write outline md");

    let (workbench, vcx) = build_workbench_with_markdown(MarkdownOpenOptions::default(), cx);
    let outline = vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_document(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    md_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                None,
                window,
                cx,
            )
            .expect("open outline.md");
            wb.focused_item().expect("focused").outline_contribution(cx)
        })
    });

    assert_eq!(outline.entries.len(), 3);
    assert_eq!(outline.entries[0].title.as_ref(), "Top Title");
    assert_eq!(outline.entries[0].level, 1);
    assert_eq!(outline.entries[1].title.as_ref(), "Architecture");
    assert_eq!(outline.entries[1].level, 2);
    assert_eq!(outline.entries[2].title.as_ref(), "Deep Dive");
    assert_eq!(outline.entries[2].level, 3);

    vcx.update(|window, cx| {
        let jump_cmd = build_outline_jump_command(&outline.entries[2]);
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(jump_cmd, window, cx),
                CommandDispatchResult::Handled
            );
        });
        let md_view = workbench
            .read(cx)
            .focused_item()
            .expect("focused")
            .view()
            .downcast::<MarkdownView>()
            .expect("markdown view");
        let view = md_view.read(cx);
        assert_eq!(view.back_history().len(), 1);
        assert_eq!(
            view.cursor_line_and_column().0,
            outline.entries[2].source_line
        );
    });
}
