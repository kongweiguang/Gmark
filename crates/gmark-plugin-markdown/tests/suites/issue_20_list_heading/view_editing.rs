// @author kongweiguang

use super::*;
use gmark_plugin_markdown::blocks::BlockActionMenuStore;
use gpui::{Bounds, Modifiers, MouseButton, Pixels, Point};

#[gpui::test]
async fn view_outline_and_editing_commands_preserve_list_heading_semantics(
    cx: &mut TestAppContext,
) {
    let source = "# 顶层\n\n1. ## 列表标题\n   子段落\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let outline = vcx.read(|cx| view.read(cx).outline_contribution(cx));
    let list_heading = outline
        .entries
        .iter()
        .find(|entry| entry.title == "列表标题")
        .expect("outline must include heading list item");
    assert_eq!(list_heading.level, 2);
    assert_eq!(list_heading.source_line, 3);
    let key = list_heading.id.to_string();
    assert!(vcx.update(|_window, cx| {
        view.update(cx, |view, cx| view.toggle_rendered_collapse(&key, true, cx))
    }));
    let heading_entity = find_block_by_kind(&view, vcx, |kind| {
        matches!(kind, BlockKind::HeadingListItem { .. })
    });
    vcx.read(|cx| {
        assert_eq!(
            heading_entity.read(cx).kind(),
            BlockKind::HeadingListItem {
                level: 2,
                marker: HeadingListMarker::Numbered,
            }
        );
        assert!(heading_entity.read(cx).presentation_collapsed);
        assert_eq!(
            heading_entity.read(cx).presentation_fold_key.as_deref(),
            Some(key.as_str())
        );
    });

    // Enter at end of heading title creates a plain ordered sibling.
    vcx.update(|window, cx| {
        heading_entity.update(cx, |blk, cx| {
            let end = blk.visible_len();
            blk.selected_range = end..end;
            blk.on_newline(&Newline, window, cx);
        });
    });
    vcx.run_until_parked();
    let active = vcx.read(|cx| {
        let view_ref = view.read(cx);
        let id = view_ref.active_block_id().expect("new sibling active");
        view_ref
            .tree()
            .block_entity_by_id(id)
            .expect("sibling entity")
    });
    vcx.read(|cx| {
        assert_eq!(active.read(cx).kind(), BlockKind::NumberedListItem);
        assert!(active.read(cx).is_empty());
    });

    // Backspace at start strips heading level, then outdents list marker.
    let (_dir2, view2, vcx2) = open_view("1. ## 标题\n", cx);
    let heading2 = find_block_by_kind(&view2, vcx2, |kind| {
        matches!(kind, BlockKind::HeadingListItem { .. })
    });
    vcx2.update(|window, cx| {
        heading2.update(cx, |blk, cx| {
            blk.selected_range = 0..0;
            blk.on_delete_back(&DeleteBack, window, cx);
        });
    });
    vcx2.run_until_parked();
    vcx2.read(|cx| {
        assert_eq!(heading2.read(cx).kind(), BlockKind::NumberedListItem);
        assert_eq!(heading2.read(cx).display_text(), "标题");
        assert!(view2.read(cx).document().text().contains("1. 标题"));
    });
    vcx2.update(|window, cx| {
        heading2.update(cx, |blk, cx| {
            blk.selected_range = 0..0;
            blk.on_delete_back(&DeleteBack, window, cx);
        });
    });
    vcx2.run_until_parked();
    vcx2.read(|cx| {
        assert_eq!(heading2.read(cx).kind(), BlockKind::Paragraph);
    });
}

#[gpui::test]
async fn list_heading_indent_outdent_downgrade_and_kind_commands(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("- 第一项\n- ## 第二项\n", cx);
    let heading = find_block_by_kind(&view, vcx, |kind| {
        matches!(kind, BlockKind::HeadingListItem { .. })
    });
    vcx.update(|_window, cx| {
        heading.update(cx, |_, cx| cx.emit(BlockEvent::RequestIndent));
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let loc = view
            .read(cx)
            .tree()
            .find_block_location(heading.entity_id())
            .expect("loc");
        assert!(loc.parent.is_some());
        assert_eq!(
            heading.read(cx).kind(),
            BlockKind::HeadingListItem {
                level: 2,
                marker: HeadingListMarker::Bulleted
            }
        );
    });
    // Outdent keeps HeadingListItem at top level; second outdent drops list marker -> Heading.
    for _ in 0..2 {
        vcx.update(|_window, cx| heading.update(cx, |_, cx| cx.emit(BlockEvent::RequestOutdent)));
        vcx.run_until_parked();
    }
    vcx.read(|cx| {
        assert_eq!(heading.read(cx).kind(), BlockKind::Heading { level: 2 });
        let loc = view
            .read(cx)
            .tree()
            .find_block_location(heading.entity_id())
            .expect("loc");
        assert!(loc.parent.is_none());
        assert!(view.read(cx).document().text().contains("## 第二项"));
    });

    // Indent a numbered item, then downgrade nested heading list item to child Heading.
    let (_dir2, view2, vcx2) = open_view("1. 列表\n", cx);
    let item = find_block_by_kind(&view2, vcx2, |kind| {
        matches!(
            kind,
            BlockKind::NumberedListItem | BlockKind::HeadingListItem { .. }
        )
    });
    vcx2.update(|_window, cx| {
        item.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestEditingCommand {
                command: EditingCommandId::Heading3,
            });
        });
    });
    vcx2.run_until_parked();
    vcx2.read(|cx| {
        assert_eq!(
            item.read(cx).kind(),
            BlockKind::HeadingListItem {
                level: 3,
                marker: HeadingListMarker::Numbered
            }
        );
    });
    vcx2.update(|_window, cx| {
        item.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestEditingCommand {
                command: EditingCommandId::Paragraph,
            });
        });
    });
    vcx2.run_until_parked();
    vcx2.read(|cx| {
        assert_eq!(item.read(cx).kind(), BlockKind::Paragraph);
    });

    // Nested heading list item downgrade becomes Heading child.
    let (_dir3, view3, vcx3) = open_view("- 父项\n  - ## 子标题\n", cx);
    let child = find_block_by_kind(&view3, vcx3, |kind| {
        matches!(kind, BlockKind::HeadingListItem { .. })
    });
    vcx3.update(|_window, cx| {
        child.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestDowngradeNestedListItemToChildParagraph);
        });
    });
    vcx3.run_until_parked();
    vcx3.read(|cx| {
        assert_eq!(child.read(cx).kind(), BlockKind::Heading { level: 2 });
        assert!(child.read(cx).display_text() == "子标题");
    });
}

#[gpui::test]
async fn typing_heading_shortcut_on_list_item_promotes_to_heading_list_item(
    cx: &mut TestAppContext,
) {
    let (_dir, view, vcx) = open_view("1. 标题\n", cx);
    let item = find_block_by_kind(&view, vcx, |kind| *kind == BlockKind::NumberedListItem);
    vcx.update(|window, cx| {
        item.update(cx, |blk, cx| {
            blk.selected_range = 0..0;
            blk.replace_text_in_range(None, "## ", window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert_eq!(
            item.read(cx).kind(),
            BlockKind::HeadingListItem {
                level: 2,
                marker: HeadingListMarker::Numbered
            }
        );
        assert_eq!(item.read(cx).display_text(), "标题");
        assert!(view.read(cx).document().text().contains("1. ## 标题"));
    });
}

#[gpui::test]
async fn jumping_to_nested_same_level_heading_expands_collapsed_heading_list_ancestor(
    cx: &mut TestAppContext,
) {
    let (_dir, view, vcx) = open_view("1. ## Outer\n   1. ## Inner\n", cx);
    let (outer, inner, outer_key) = vcx.read(|cx| {
        let visible = view.read(cx).tree().visible_blocks();
        let outer = visible
            .iter()
            .find(|v| v.entity.read(cx).display_text() == "Outer")
            .expect("outer heading")
            .entity
            .clone();
        let inner = visible
            .iter()
            .find(|v| v.entity.read(cx).display_text() == "Inner")
            .expect("inner heading")
            .entity
            .clone();
        let key = outer
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("outer fold key")
            .to_string();
        (outer, inner, key)
    });
    vcx.read(|cx| {
        assert!(matches!(
            outer.read(cx).kind(),
            BlockKind::HeadingListItem { level: 2, .. }
        ));
        assert!(matches!(
            inner.read(cx).kind(),
            BlockKind::HeadingListItem { level: 2, .. }
        ));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.toggle_rendered_collapse(&outer_key, true, cx));
        });
    });
    assert!(vcx.read(|cx| outer.read(cx).presentation_collapsed));
    vcx.update(|window, cx| {
        view.update(cx, |view, cx| {
            assert_eq!(
                view.dispatch_document_command(
                    DocumentCommand::Custom("workspace:jump_heading_anchor:inner".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.read(|cx| {
        assert!(
            !outer.read(cx).presentation_collapsed,
            "nested same-level outer list heading must expand when jumping to inner"
        );
        assert_eq!(view.read(cx).active_block_id(), Some(inner.entity_id()));
    });
}

#[gpui::test]
async fn virtual_heading_list_child_metas_and_anchor_jump_use_actual_source_line(
    cx: &mut TestAppContext,
) {
    let mut source = String::from("1. ## Title\n   ## Sub\n\n");
    for index in 0..600 {
        source.push_str(&format!(
            "Paragraph {index} keeps the document virtual with enough filler text.\n\n"
        ));
    }
    let (_dir, view, vcx) = open_view(&source, cx);
    assert!(vcx.read(|cx| view.read(cx).tree().is_virtual()));
    let outline = vcx.read(|cx| view.read(cx).outline_contribution(cx));
    let sub_entry = outline
        .entries
        .iter()
        .find(|entry| entry.title == "Sub")
        .expect("virtual outline must include list child heading");
    assert_eq!(sub_entry.source_line, 2);
    let sub_meta = vcx
        .read(|cx| {
            view.read(cx)
                .tree()
                .virtual_visible_block_metas(None)
                .into_iter()
                .find(|meta| meta.fold_text.as_deref() == Some("Sub"))
        })
        .expect("virtual meta for list child heading");
    assert_eq!(sub_meta.source_line, 1);
    assert_eq!(sub_meta.source_byte_start, 12);
    vcx.update(|window, cx| {
        view.update(cx, |view, cx| {
            assert_eq!(
                view.dispatch_document_command(
                    DocumentCommand::Custom("workspace:jump_heading_anchor:sub".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.read(|cx| {
        let selection = view.read(cx).document().selection();
        let line = view
            .read(cx)
            .document()
            .line_for_offset(selection.range().start)
            .expect("source line for selection");
        assert_eq!(
            line, 1,
            "virtual anchor jump must target line 2 (zero-based 1)"
        );
    });
}

struct RenderedMarkdownHarness {
    view: Entity<MarkdownView>,
}

impl Render for RenderedMarkdownHarness {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().w(px(760.0)).h(px(600.0)).child(self.view.clone())
    }
}

pub(super) fn open_rendered_view<'a>(
    content: &str,
    cx: &'a mut TestAppContext,
) -> (TempDir, Entity<MarkdownView>, &'a mut VisualTestContext) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("issue-20-rendered.md");
    std::fs::write(&path, content).expect("write rendered markdown fixture");
    cx.update(init_globals);
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let view = cx.update(|cx| {
        let handle = factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open rendered markdown view");
        handle.markdown_view().clone()
    });
    let view_for_window = view.clone();
    let (_, vcx) = cx.add_window_view(move |_window, _cx| RenderedMarkdownHarness {
        view: view_for_window,
    });
    vcx.run_until_parked();
    (dir, view, vcx)
}

pub(super) fn block_by_text(
    view: &Entity<MarkdownView>,
    vcx: &VisualTestContext,
    text: &str,
) -> Entity<Block> {
    vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| visible.entity.read(cx).display_text() == text)
            .unwrap_or_else(|| panic!("block with text {text:?}"))
            .entity
            .clone()
    })
}

pub(super) fn capsule_bounds(vcx: &mut VisualTestContext) -> Bounds<Pixels> {
    vcx.debug_bounds("focused-block-context-actions")
        .or_else(|| vcx.debug_bounds("block-context-actions"))
        .or_else(|| vcx.debug_bounds("block-context-gutter"))
        .expect("block gutter capsule")
}

fn heading_is_collapsed(vcx: &mut VisualTestContext, heading: &Entity<Block>) -> bool {
    vcx.read(|cx| heading.read(cx).presentation_collapsed)
}

fn block_menu_is_open(vcx: &mut VisualTestContext, block_id: uuid::Uuid) -> bool {
    vcx.read(|cx| BlockActionMenuStore::is_menu_open(block_id, cx))
}

fn close_block_menu(view: &Entity<MarkdownView>, vcx: &mut VisualTestContext) {
    vcx.update(|_window, cx| {
        BlockActionMenuStore::close_menu(cx);
    });
    vcx.update(|_window, cx| view.update(cx, |_, cx| cx.notify()));
    vcx.run_until_parked();
}

fn visible_ids_after_folds(
    view: &Entity<MarkdownView>,
    vcx: &mut VisualTestContext,
) -> Vec<gpui::EntityId> {
    vcx.read(|cx| {
        view.read(cx)
            .visible_blocks_after_folds(cx)
            .into_iter()
            .map(|visible| visible.entity.entity_id())
            .collect()
    })
}

pub(super) fn click_at(vcx: &mut VisualTestContext, position: Point<Pixels>) {
    vcx.simulate_mouse_move(position, None, Modifiers::none());
    vcx.run_until_parked();
    vcx.simulate_mouse_down(position, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(position, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
}

#[gpui::test]
async fn heading_list_controls_have_separated_hit_targets_and_content_alignment(
    cx: &mut TestAppContext,
) {
    let source = "9. ## 列表标题\n   正文对齐锚点\n";
    let (_dir, view, vcx) = open_rendered_view(source, cx);
    let heading = find_block_by_kind(&view, vcx, |kind| {
        matches!(kind, BlockKind::HeadingListItem { .. })
    });
    let paragraph = find_block_by_kind(&view, vcx, |kind| *kind == BlockKind::Paragraph);
    vcx.update(|window, cx| {
        heading.update(cx, |block, cx| {
            block.focus_handle.focus(window, cx);
        });
    });
    vcx.run_until_parked();

    let fold_slot = vcx.debug_bounds("heading-fold-slot").expect("fold slot");
    let marker = vcx.debug_bounds("heading-list-marker").expect("marker");
    let title = vcx.debug_bounds("heading-list-title").expect("title");
    let capsule = vcx
        .debug_bounds("focused-block-context-actions")
        .expect("focused heading gutter capsule");
    let gap = 2.0_f32;
    assert!(
        f32::from(capsule.right()) + gap <= f32::from(fold_slot.left()),
        "capsule {:?} must stay clear of fold slot {:?}",
        capsule,
        fold_slot
    );
    assert!(
        f32::from(fold_slot.right()) + gap <= f32::from(marker.left()),
        "fold slot {:?} must stay clear of marker {:?}",
        fold_slot,
        marker
    );
    let marker_gap = 8.0_f32;
    assert!(
        f32::from(marker.right()) + marker_gap <= f32::from(title.left()) + 0.01,
        "marker {:?} + gap must not overlap title {:?}",
        marker,
        title
    );
    let paragraph_left = vcx.read(|cx| {
        paragraph
            .read(cx)
            .last_bounds
            .expect("paragraph bounds")
            .left()
    });
    assert!(
        (f32::from(paragraph_left) - f32::from(title.left())).abs() <= 0.5,
        "child paragraph left {paragraph_left:?} must align with heading title left {:?}",
        title.left()
    );
    let capsule_center_y = f32::from(capsule.center().y);
    let fold_center_y = f32::from(fold_slot.center().y);
    let title_center_y = f32::from(title.center().y);
    assert!(
        (capsule_center_y - fold_center_y).abs() <= 1.0,
        "capsule center {capsule_center_y} must align with fold center {fold_center_y}"
    );
    assert!(
        (title_center_y - fold_center_y).abs() <= 1.5,
        "title center {title_center_y} must align with fold center {fold_center_y}"
    );
    let _ = heading;
}

#[gpui::test]
async fn heading_fold_button_and_gutter_capsule_hit_targets_do_not_collide(
    cx: &mut TestAppContext,
) {
    let (_dir, view, vcx) = open_rendered_view("1. ## 标题\n   子段落\n", cx);
    let heading = find_block_by_kind(&view, vcx, |kind| {
        matches!(kind, BlockKind::HeadingListItem { .. })
    });
    let block_id = vcx.read(|cx| heading.read(cx).record.id);

    // 1. If not hovering/focused, clicking directly on the center of the fold button will fold the block menu without opening it.
    let fold_center = vcx
        .debug_bounds("heading-fold-slot")
        .expect("fold slot")
        .center();
    vcx.simulate_mouse_down(fold_center, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(fold_center, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert!(
        heading_is_collapsed(vcx, &heading),
        "inactive fold click must collapse heading"
    );
    assert!(
        !block_menu_is_open(vcx, block_id),
        "fold click must not open block menu"
    );

    // 2. In the fold state, hover over the fold button and click it in the center: The block menu will expand, but it will not be opened yet.
    click_at(vcx, fold_center);
    assert!(
        !heading_is_collapsed(vcx, &heading),
        "hovered fold click must expand heading"
    );
    assert!(
        !block_menu_is_open(vcx, block_id),
        "expand click must not open block menu"
    );

    // 3. Hover over the fold button: The menu will remain closed.
    click_at(vcx, fold_center);
    assert!(
        heading_is_collapsed(vcx, &heading),
        "hovered fold click must collapse heading"
    );
    assert!(!block_menu_is_open(vcx, block_id));

    // 4. Focused state: Click the fold button. The menu remains closed.
    vcx.update(|window, cx| {
        heading.update(cx, |block, _cx| {
            block.focus_handle.focus(window, _cx);
        });
    });
    vcx.run_until_parked();
    click_at(vcx, fold_center);
    assert!(
        !heading_is_collapsed(vcx, &heading),
        "focused fold click must toggle heading"
    );
    assert!(!block_menu_is_open(vcx, block_id));

    // 5. Click on `H2 :::` at the center of the fold: This will open the block menu without changing the fold state.
    click_at(vcx, fold_center);
    assert!(heading_is_collapsed(vcx, &heading));
    let capsule_center = capsule_bounds(vcx).center();
    click_at(vcx, capsule_center);
    assert!(
        heading_is_collapsed(vcx, &heading),
        "capsule click must not toggle folding"
    );
    assert!(
        block_menu_is_open(vcx, block_id),
        "capsule click must open block menu"
    );
    close_block_menu(&view, vcx);

    // 6. Focus on the center of the capsule: Similarly, only the menu is displayed, without folding or unfolding.
    let capsule_center = capsule_bounds(vcx).center();
    click_at(vcx, capsule_center);
    assert!(
        heading_is_collapsed(vcx, &heading),
        "focused capsule click must not toggle folding"
    );
    assert!(
        block_menu_is_open(vcx, block_id),
        "focused capsule click must open block menu"
    );
    close_block_menu(&view, vcx);

    // 7. After expanding, click on the capsule again: The menu will open, and it will remain expanded.
    let fold_center = vcx
        .debug_bounds("heading-fold-slot")
        .expect("fold slot after menu close")
        .center();
    click_at(vcx, fold_center);
    assert!(!heading_is_collapsed(vcx, &heading));
    vcx.update(|window, cx| {
        heading.update(cx, |block, cx| {
            block.focus_handle.focus(window, cx);
        });
    });
    vcx.run_until_parked();
    let capsule_center = capsule_bounds(vcx).center();
    click_at(vcx, capsule_center);
    assert!(
        !heading_is_collapsed(vcx, &heading),
        "expanded capsule click must not collapse heading"
    );
    assert!(block_menu_is_open(vcx, block_id));
}

#[gpui::test]
async fn outline_jumps_expand_collapsed_list_and_section_heading_ancestors(
    cx: &mut TestAppContext,
) {
    for source in [
        "1. ## Outer\n   - ## Inner\n",
        "## Outer\n\n1. ## Inner\n   body\n",
    ] {
        let (_dir, view, vcx) = open_view(source, cx);
        let outline = vcx.read(|cx| view.read(cx).outline_contribution(cx));
        let outer = outline
            .entries
            .iter()
            .find(|entry| entry.title == "Outer")
            .expect("outer outline entry")
            .clone();
        let inner = outline
            .entries
            .iter()
            .find(|entry| entry.title == "Inner")
            .expect("inner outline entry")
            .clone();
        let outer_entity = block_by_text(&view, vcx, "Outer");
        let inner_entity = block_by_text(&view, vcx, "Inner");
        vcx.update(|_window, cx| {
            view.update(cx, |view, cx| {
                assert!(view.toggle_rendered_collapse(outer.id.as_ref(), true, cx));
            });
        });
        vcx.run_until_parked();
        assert!(
            vcx.read(|cx| outer_entity.read(cx).presentation_collapsed),
            "outer must start collapsed for {source:?}"
        );
        vcx.update(|window, cx| {
            view.update(cx, |view, cx| {
                let command = DocumentCommand::Custom(format!(
                    "outline:jump:{}:{}",
                    inner.source_line, inner.id
                ));
                assert_eq!(
                    view.dispatch_document_command(command, window, cx),
                    CommandDispatchResult::Handled,
                    "outline jump must be handled for {source:?}"
                );
            });
        });
        vcx.run_until_parked();
        vcx.read(|cx| {
            assert!(
                !outer_entity.read(cx).presentation_collapsed,
                "outline jump must expand collapsed ancestor for {source:?}"
            );
            assert_eq!(
                view.read(cx).active_block_id(),
                Some(inner_entity.entity_id()),
                "outline jump must activate inner heading for {source:?}"
            );
        });
    }
}

#[gpui::test]
async fn folding_heading_list_item_hides_child_heading_in_materialized_and_virtual_paths(
    cx: &mut TestAppContext,
) {
    let materialized = "1. ## Parent\n   ### Child\n   body\n";
    let (_dir, view, vcx) = open_rendered_view(materialized, cx);
    assert!(!vcx.read(|cx| view.read(cx).tree().is_virtual()));
    assert!(
        vcx.debug_bounds("heading-level-3").is_some(),
        "child heading must render before folding"
    );
    let parent = find_block_by_kind(&view, vcx, |kind| {
        matches!(kind, BlockKind::HeadingListItem { .. })
    });
    let key = vcx.read(|cx| {
        parent
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("parent fold key")
            .to_string()
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.toggle_rendered_collapse(&key, true, cx));
        });
    });
    vcx.run_until_parked();
    assert!(
        vcx.debug_bounds("heading-level-3").is_none(),
        "materialized path must hide child heading under collapsed list heading"
    );

    let mut virtual_source = String::from("1. ## Parent\n   ### Child\n   body\n\n");
    for index in 0..600 {
        virtual_source.push_str(&format!(
            "Paragraph {index} keeps the document virtual with enough filler text.\n\n"
        ));
    }
    let (_dir2, view2, vcx2) = open_rendered_view(&virtual_source, cx);
    assert!(vcx2.read(|cx| view2.read(cx).tree().is_virtual()));
    assert!(vcx2.debug_bounds("heading-level-3").is_some());
    let parent2 = find_block_by_kind(&view2, vcx2, |kind| {
        matches!(kind, BlockKind::HeadingListItem { .. })
    });
    let key2 = vcx2.read(|cx| {
        parent2
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("virtual parent fold key")
            .to_string()
    });
    vcx2.update(|_window, cx| {
        view2.update(cx, |view, cx| {
            assert!(view.toggle_rendered_collapse(&key2, true, cx));
        });
    });
    vcx2.run_until_parked();
    assert!(
        vcx2.debug_bounds("heading-level-3").is_none(),
        "virtual path must hide child heading under collapsed list heading"
    );
}

#[gpui::test]
async fn folding_body_heading_inside_ordinary_list_item_stays_scoped(cx: &mut TestAppContext) {
    let source = "- outer\n  ## Inner\n  body\n- sibling\n\noutside\n";
    let (_dir, view, vcx) = open_rendered_view(source, cx);
    let inner = find_block_by_kind(&view, vcx, |kind| {
        matches!(kind, BlockKind::Heading { level: 2 })
    });
    let body = block_by_text(&view, vcx, "body");
    let sibling = block_by_text(&view, vcx, "sibling");
    let outside = block_by_text(&view, vcx, "outside");
    let inner_key = vcx.read(|cx| {
        inner
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("body heading fold key")
            .to_string()
    });
    let body_id = body.entity_id();
    let sibling_id = sibling.entity_id();
    let outside_id = outside.entity_id();
    let before_visible = visible_ids_after_folds(&view, vcx);
    assert!(before_visible.contains(&body_id));
    assert!(before_visible.contains(&sibling_id));
    assert!(before_visible.contains(&outside_id));
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.toggle_rendered_collapse(&inner_key, true, cx));
        });
    });
    vcx.run_until_parked();
    let after_visible = visible_ids_after_folds(&view, vcx);
    assert!(
        !after_visible.contains(&body_id),
        "body under folded body heading must hide"
    );
    assert!(
        after_visible.contains(&sibling_id),
        "sibling list item must remain visible"
    );
    assert!(
        after_visible.contains(&outside_id),
        "outside paragraph must remain visible"
    );
}
