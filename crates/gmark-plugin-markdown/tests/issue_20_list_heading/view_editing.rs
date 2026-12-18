// @author kongweiguang

use super::*;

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

struct HeadingListHarness {
    blocks: Vec<Entity<Block>>,
}

impl Render for HeadingListHarness {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(760.0))
            .px(px(64.0))
            .py(px(24.0))
            .flex()
            .flex_col()
            .children(self.blocks.iter().cloned())
    }
}

#[gpui::test]
async fn heading_list_fold_control_stays_in_left_gutter_and_marker_column_aligns(
    cx: &mut TestAppContext,
) {
    cx.update(init_globals);
    let (heading, paragraph) = cx.update(|cx| {
        let heading = cx.new(|cx| {
            let mut block = Block::with_record(
                cx,
                BlockRecord::new(
                    BlockKind::HeadingListItem {
                        level: 2,
                        marker: HeadingListMarker::Numbered,
                    },
                    InlineTextTree::plain("列表标题"),
                ),
            );
            block.list_ordinal = Some(9);
            block.presentation_fold_key = Some("heading:2:列表标题:0".into());
            block.presentation_fold_heading = true;
            block
        });
        let paragraph = cx.new(|cx| Block::with_record(cx, BlockRecord::paragraph("正文对齐锚点")));
        (heading, paragraph)
    });
    let (_harness, vcx) = cx.add_window_view(|_window, _cx| HeadingListHarness {
        blocks: vec![heading.clone(), paragraph.clone()],
    });
    vcx.run_until_parked();
    let fold_slot = vcx.debug_bounds("heading-fold-slot").expect("fold slot");
    let item = vcx
        .debug_bounds("heading-list-item")
        .expect("heading list item");
    let marker = vcx.debug_bounds("heading-list-marker").expect("marker");
    let title = vcx.debug_bounds("heading-list-title").expect("title");
    assert!(
        fold_slot.right() <= item.left(),
        "fold must stay in left gutter"
    );
    assert!(
        fold_slot.right() <= marker.left(),
        "fold must not overlap marker"
    );
    assert!(
        marker.right() <= title.left(),
        "marker column must precede title column"
    );
    let paragraph_left = vcx.read(|cx| {
        paragraph
            .read(cx)
            .last_bounds
            .expect("paragraph bounds")
            .left()
    });
    assert!((f32::from(marker.left()) - f32::from(paragraph_left)).abs() <= 1.0);
    let _ = title;
}
