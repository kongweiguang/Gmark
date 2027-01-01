// @author kongweiguang

use super::view_editing::{block_by_text, capsule_bounds, click_at, open_rendered_view};
use super::*;
use gmark_plugin_markdown::blocks::{BlockActionMenuStore, kind_matches_grid_command};

#[gpui::test]
async fn leaf_list_heading_has_no_fold_affordance_or_command_eligibility(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_rendered_view("1. ## Solo\n2. Next\n", cx);
    let solo = find_block_by_kind(&view, vcx, |kind| {
        matches!(kind, BlockKind::HeadingListItem { .. })
    });
    assert!(vcx.debug_bounds("heading-fold-slot").is_none());
    vcx.read(|cx| {
        assert!(!solo.read(cx).is_foldable_heading());
    });
    vcx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(0, None, cx);
            assert_eq!(
                view.dispatch_document_command(DocumentCommand::CollapseFold, window, cx),
                CommandDispatchResult::Ignored,
                "leaf list heading must not be keyboard foldable"
            );
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert!(!solo.read(cx).presentation_collapsed);
    });
}

#[gpui::test]
async fn keyboard_folding_targets_active_or_nearest_ancestor_and_syncs_shared_state(
    cx: &mut TestAppContext,
) {
    let source = "# Header\n\n1. ## Parent\n   child body\n\n2. ## Leaf\n";
    let (dir, view, vcx) = open_rendered_view(source, cx);
    let header = block_by_text(&view, vcx, "Header");
    let parent = block_by_text(&view, vcx, "Parent");
    let leaf = block_by_text(&view, vcx, "Leaf");
    let parent_key = vcx.read(|cx| {
        parent
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("parent fold key")
            .to_string()
    });

    // Activate list item subparagraphs: The keyboard fold should hit the nearest parent element upwards, rather than the first header of the document.
    vcx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(3, None, cx);
            assert_eq!(
                view.dispatch_document_command(DocumentCommand::CollapseFold, window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert!(
            parent.read(cx).presentation_collapsed,
            "nearest foldable ancestor must collapse"
        );
        assert!(
            !header.read(cx).presentation_collapsed,
            "unrelated first heading must not collapse"
        );
        assert!(!leaf.read(cx).presentation_collapsed);
        assert!(
            view.read(cx)
                .serialize_view_state(cx)
                .markdown_folds
                .iter()
                .any(|fold| fold["key"] == parent_key && fold["collapsed"] == true),
            "local state must record parent fold"
        );
    });

    // Shared state synchronization: New views on the same path should inherit the fold from the default snapshot of SharedMarkdownViewState.
    let path = dir.path().join("issue-20-rendered.md");
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let shared_view = vcx.update(|_window, cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open shared-state view")
            .markdown_view()
            .clone()
    });
    vcx.run_until_parked();
    let shared_parent = block_by_text(&shared_view, vcx, "Parent");
    vcx.read(|cx| {
        assert!(
            shared_parent.read(cx).presentation_collapsed,
            "keyboard fold must publish to SharedMarkdownViewState"
        );
    });

    // Activate regular paragraphs without fold ancestors: The command must return unavailable; never fall back to fold documents for other headings.
    let (_dir2, view2, vcx2) = open_rendered_view("# Unrelated\n\nplain paragraph\n", cx);
    let unrelated = block_by_text(&view2, vcx2, "Unrelated");
    vcx2.update(|window, cx| {
        view2.update(cx, |view, cx| {
            view.jump_to_source_line(2, None, cx);
            assert_eq!(
                view.dispatch_document_command(DocumentCommand::CollapseFold, window, cx),
                CommandDispatchResult::Ignored,
                "folding without active heading/ancestor must be unavailable"
            );
        });
    });
    vcx2.run_until_parked();
    vcx2.read(|cx| {
        assert!(!unrelated.read(cx).presentation_collapsed);
    });
}

#[gpui::test]
async fn list_commands_preserve_heading_level_and_menu_dual_active_state(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_rendered_view("1. ## Title\n", cx);
    let heading = find_block_by_kind(&view, vcx, |kind| {
        matches!(kind, BlockKind::HeadingListItem { .. })
    });
    let send = |command: EditingCommandId, vcx: &mut VisualTestContext| {
        vcx.update(|_window, cx| {
            heading.update(cx, |_block, cx| {
                cx.emit(BlockEvent::RequestEditingCommand { command });
            });
        });
        vcx.run_until_parked();
    };
    let kind = |vcx: &VisualTestContext| vcx.read(|cx| heading.read(cx).kind());
    let doc_text = |vcx: &VisualTestContext| vcx.read(|cx| view.read(cx).document().text());

    send(EditingCommandId::BulletedList, vcx);
    assert_eq!(
        kind(vcx),
        BlockKind::HeadingListItem {
            level: 2,
            marker: HeadingListMarker::Bulleted,
        }
    );
    assert!(doc_text(vcx).contains("- ## Title"));
    assert!(kind_matches_grid_command(
        &kind(vcx),
        EditingCommandId::Heading2
    ));
    assert!(kind_matches_grid_command(
        &kind(vcx),
        EditingCommandId::BulletedList
    ));

    // Repeating selection of the same list marker remains idempotent; `##` must not be removed.
    send(EditingCommandId::NumberedList, vcx);
    assert_eq!(
        kind(vcx),
        BlockKind::HeadingListItem {
            level: 2,
            marker: HeadingListMarker::Numbered,
        }
    );
    assert!(doc_text(vcx).contains("1. ## Title"));
    assert!(kind_matches_grid_command(
        &kind(vcx),
        EditingCommandId::Heading2
    ));
    assert!(kind_matches_grid_command(
        &kind(vcx),
        EditingCommandId::NumberedList
    ));
    send(EditingCommandId::NumberedList, vcx);
    assert_eq!(
        kind(vcx),
        BlockKind::HeadingListItem {
            level: 2,
            marker: HeadingListMarker::Numbered,
        }
    );
    assert!(doc_text(vcx).contains("1. ## Title"));

    // Explicit paragraph conversion also removes the semantics of headings and lists.
    send(EditingCommandId::Paragraph, vcx);
    assert_eq!(kind(vcx), BlockKind::Paragraph);
    assert!(!doc_text(vcx).contains("##"));
    assert!(!kind_matches_grid_command(
        &kind(vcx),
        EditingCommandId::Heading2
    ));
    assert!(!kind_matches_grid_command(
        &kind(vcx),
        EditingCommandId::NumberedList
    ));
}

#[gpui::test]
async fn block_menu_numbered_and_bullet_actions_keep_heading_level(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_rendered_view("1. ## Menu Title\n", cx);
    let heading = find_block_by_kind(&view, vcx, |kind| {
        matches!(kind, BlockKind::HeadingListItem { .. })
    });
    let block_id = vcx.read(|cx| heading.read(cx).record.id);
    let capsule_center = capsule_bounds(vcx).center();
    click_at(vcx, capsule_center);
    assert!(vcx.read(|cx| BlockActionMenuStore::is_menu_open(block_id, cx)));
    let bullet_button = vcx
        .debug_bounds("block-menu-grid-BulletedList")
        .expect("bullet menu button");
    click_at(vcx, bullet_button.center());
    assert_eq!(
        vcx.read(|cx| heading.read(cx).kind()),
        BlockKind::HeadingListItem {
            level: 2,
            marker: HeadingListMarker::Bulleted,
        }
    );
    assert!(
        vcx.read(|cx| view.read(cx).document().text())
            .contains("- ## Menu Title")
    );

    let capsule_center = capsule_bounds(vcx).center();
    click_at(vcx, capsule_center);
    let numbered_button = vcx
        .debug_bounds("block-menu-grid-NumberedList")
        .expect("numbered menu button");
    click_at(vcx, numbered_button.center());
    assert_eq!(
        vcx.read(|cx| heading.read(cx).kind()),
        BlockKind::HeadingListItem {
            level: 2,
            marker: HeadingListMarker::Numbered,
        }
    );
    assert!(
        vcx.read(|cx| view.read(cx).document().text())
            .contains("1. ## Menu Title")
    );
}

#[gpui::test]
async fn context_copy_markdown_preserves_ordinal_and_child_subtree(cx: &mut TestAppContext) {
    let source = "9. ## Title\n   child\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let outline = vcx.read(|cx| view.read(cx).outline_contribution(cx));
    let title = outline
        .entries
        .iter()
        .find(|entry| entry.title == "Title")
        .expect("title entry")
        .clone();
    vcx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let jump =
                DocumentCommand::Custom(format!("outline:jump:{}:{}", title.source_line, title.id));
            assert_eq!(
                view.dispatch_document_command(jump, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                view.dispatch_document_command(
                    DocumentCommand::Custom("markdown:context:copy_markdown".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.run_until_parked();
    let clipboard = vcx.read(|cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(clipboard.as_deref(), Some("9. ## Title\n   child"));
}

#[gpui::test]
async fn typing_list_prefix_at_start_of_heading_promotes_to_heading_list_item(
    cx: &mut TestAppContext,
) {
    for (source, prefix, marker) in [
        ("## Title\n", "1. ", HeadingListMarker::Numbered),
        ("## Title\n", "- ", HeadingListMarker::Bulleted),
    ] {
        let (_dir, view, vcx) = open_view(source, cx);
        let heading = find_block_by_kind(&view, vcx, |kind| {
            matches!(kind, BlockKind::Heading { level: 2 })
        });
        vcx.update(|window, cx| {
            heading.update(cx, |block, cx| {
                block.selected_range = 0..0;
                block.replace_text_in_range(None, prefix, window, cx);
            });
        });
        vcx.run_until_parked();
        vcx.read(|cx| {
            assert_eq!(
                heading.read(cx).kind(),
                BlockKind::HeadingListItem { level: 2, marker }
            );
            assert_eq!(heading.read(cx).display_text(), "Title");
            assert_eq!(heading.read(cx).selected_range, 0..0);
            let expected = if marker == HeadingListMarker::Numbered {
                "1. ## Title"
            } else {
                "- ## Title"
            };
            assert!(view.read(cx).document().text().contains(expected));
        });
    }

    // Keep the original inline format.
    let (_dir, view, vcx) = open_view("## **Bold** Title\n", cx);
    let formatted = find_block_by_kind(&view, vcx, |kind| {
        matches!(kind, BlockKind::Heading { level: 2 })
    });
    vcx.update(|window, cx| {
        formatted.update(cx, |block, cx| {
            block.selected_range = 0..0;
            block.replace_text_in_range(None, "1. ", window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert_eq!(
            formatted.read(cx).kind(),
            BlockKind::HeadingListItem {
                level: 2,
                marker: HeadingListMarker::Numbered,
            }
        );
        assert!(
            formatted
                .read(cx)
                .record
                .title
                .serialize_markdown()
                .contains("**Bold** Title")
        );
        assert!(
            view.read(cx)
                .document()
                .text()
                .contains("1. ## **Bold** Title")
        );
    });

    // Positions that are not related to prefixes cannot be redefined. Existing literals should not be altered in this way.
    let (_dir, view, vcx) = open_view("## - Literal\n", cx);
    let literal = find_block_by_kind(&view, vcx, |kind| {
        matches!(kind, BlockKind::Heading { level: 2 })
    });
    vcx.update(|window, cx| {
        literal.update(cx, |block, cx| {
            let end = block.visible_len();
            block.selected_range = end..end;
            block.replace_text_in_range(None, "X", window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert_eq!(literal.read(cx).kind(), BlockKind::Heading { level: 2 });
        assert!(view.read(cx).document().text().contains("## - LiteralX"));
    });

    let (_dir, view, vcx) = open_view("## Title\n", cx);
    let heading = find_block_by_kind(&view, vcx, |kind| {
        matches!(kind, BlockKind::Heading { level: 2 })
    });
    vcx.update(|window, cx| {
        heading.update(cx, |block, cx| {
            block.selected_range = 1..1;
            block.replace_text_in_range(None, "1. ", window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert_eq!(heading.read(cx).kind(), BlockKind::Heading { level: 2 });
        assert!(view.read(cx).document().text().contains("## T1. itle"));
    });
}
