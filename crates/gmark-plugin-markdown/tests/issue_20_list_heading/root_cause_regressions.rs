// @author kongweiguang

use super::*;
use gmark_ui::actions::Paste;
use gpui::ClipboardItem;

fn find_block_by_text(
    view: &Entity<MarkdownView>,
    vcx: &VisualTestContext,
    text: &str,
) -> Entity<Block> {
    fn search(entity: &Entity<Block>, cx: &App, text: &str) -> Option<Entity<Block>> {
        if entity.read(cx).display_text() == text {
            return Some(entity.clone());
        }
        let children = entity.read(cx).children.clone();
        children.iter().find_map(|child| search(child, cx, text))
    }
    vcx.read(|cx| {
        let roots = view.read(cx).tree().root_blocks();
        if let Some(found) = roots.iter().find_map(|root| search(root, cx, text)) {
            return found;
        }
        fn collect(entity: &Entity<Block>, cx: &App, out: &mut Vec<String>) {
            let block = entity.read(cx);
            out.push(format!("{:?}:{:?}", block.kind(), block.display_text()));
            for child in &block.children {
                collect(child, cx, out);
            }
        }
        let mut available = Vec::new();
        for root in roots {
            collect(root, cx, &mut available);
        }
        panic!("block with display text {text:?}; available: {available:?}");
    })
}

fn root_block(view: &Entity<MarkdownView>, vcx: &VisualTestContext) -> Entity<Block> {
    vcx.read(|cx| {
        view.read(cx)
            .tree()
            .root_blocks()
            .first()
            .cloned()
            .expect("document root block")
    })
}

fn paste_into_block(block: &Entity<Block>, text: &str, vcx: &mut VisualTestContext) {
    let text = text.to_owned();
    vcx.update(|window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        block.update(cx, |blk, cx| blk.on_paste(&Paste, window, cx));
    });
    vcx.run_until_parked();
}

fn emit_text_change(block: &Entity<Block>, text: &str, vcx: &mut VisualTestContext) {
    let text = text.to_owned();
    vcx.update(|_window, cx| {
        block.update(cx, |blk, cx| {
            blk.record.set_title(InlineTextTree::plain(text));
            blk.sync_render_cache();
            cx.emit(BlockEvent::Changed);
        });
    });
    vcx.run_until_parked();
}

fn opened_document_text(source: &str, cx: &mut TestAppContext) -> String {
    let (_dir, view, vcx) = open_view(source, cx);
    vcx.read(|cx| view.read(cx).document().text())
}

fn edit_block_text(
    source: &str,
    target: &str,
    replacement: &str,
    cx: &mut TestAppContext,
) -> String {
    let (_dir, view, vcx) = open_view(source, cx);
    let block = find_block_by_text(&view, vcx, target);
    emit_text_change(&block, replacement, vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(!view_ref.has_pending_recovery_input());
        view_ref.document().text()
    })
}

fn full_parse_heading_line(source: &str, title: &str) -> Option<usize> {
    let snapshot = SourceDocument::new(source).snapshot();
    let split = PreparedSplitProjection::from_snapshot(snapshot);
    fn visit(
        node: &PreparedBlockNode,
        region_start: usize,
        title: &str,
        found: &mut Option<usize>,
    ) {
        if found.is_some() {
            return;
        }
        if node.record.title.visible_text() == title
            && node.record.kind.heading_level().is_some()
            && let Some(lines) = node.source_lines.as_ref()
        {
            *found = Some(region_start + lines.start);
            return;
        }
        for child in &node.children {
            visit(child, region_start, title, found);
        }
    }
    for (region, slot) in split.regions.iter().zip(split.nodes.iter()) {
        let Some(nodes) = slot else {
            continue;
        };
        let mut found = None;
        for node in nodes.iter() {
            visit(node, region.lines.start, title, &mut found);
            if found.is_some() {
                return found;
            }
        }
    }
    None
}

#[gpui::test]
async fn clipboard_paste_issue_20_snippet_and_single_line_heading_list_items(
    cx: &mut TestAppContext,
) {
    let snippet = concat!(
        "1. ## 实现线程的方式有哪些?\n",
        "   - 继承Thread类\n",
        "   - 实现Runnable接口\n",
        "2. 兄弟项\n",
        "3.**通过线程池**\n",
        "4.## 使用Executors 创建线程池\n",
        "# 顶层标题\n",
        "顶层内容",
    );
    let (_dir, view, vcx) = open_view("", cx);
    let root = root_block(&view, vcx);
    paste_into_block(&root, snippet, vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let text = view_ref.document().text();
        assert!(
            text.contains("1. ## 实现线程的方式有哪些?"),
            "pasted document lost heading item: {text}"
        );
        assert!(text.contains("- 继承Thread类"), "{text}");
        assert!(text.contains("- 实现Runnable接口"), "{text}");
        assert!(text.contains("使用Executors 创建线程池"), "{text}");
        assert!(text.contains("# 顶层标题"), "{text}");
        assert!(view_ref.tree().root_blocks().iter().any(|block| {
            matches!(
                block.read(cx).kind(),
                BlockKind::HeadingListItem {
                    level: 2,
                    marker: HeadingListMarker::Numbered
                }
            )
        }));
    });

    for (input, marker) in [
        ("1. ## Title", HeadingListMarker::Numbered),
        ("- ## Title", HeadingListMarker::Bulleted),
    ] {
        let (_dir, view, vcx) = open_view("", cx);
        let root = root_block(&view, vcx);
        paste_into_block(&root, input, vcx);
        vcx.read(|cx| {
            let view_ref = view.read(cx);
            assert_eq!(view_ref.document().text().trim_end(), input);
            let block = view_ref
                .tree()
                .root_blocks()
                .iter()
                .find(|block| {
                    matches!(
                        block.read(cx).kind(),
                        BlockKind::HeadingListItem { level: 2, .. }
                    )
                })
                .expect("single-line paste must become a heading list item");
            assert_eq!(
                block.read(cx).kind(),
                BlockKind::HeadingListItem { level: 2, marker }
            );
            assert_eq!(block.read(cx).display_text(), "Title");
        });
    }
    for (input, expected_kind, expected_text) in [
        (
            "## Standalone",
            BlockKind::Heading { level: 2 },
            "Standalone",
        ),
        ("> quote", BlockKind::Quote, "quote"),
    ] {
        let (_dir, view, vcx) = open_view("", cx);
        let root = root_block(&view, vcx);
        paste_into_block(&root, input, vcx);
        vcx.read(|cx| {
            let view_ref = view.read(cx);
            assert_eq!(view_ref.document().text().trim_end(), input);
            let roots = view_ref.tree().root_blocks();
            assert_eq!(roots.len(), 1, "single-line paste roots for {input:?}");
            let block = roots[0].read(cx);
            assert_eq!(block.kind(), expected_kind, "input={input:?}");
            assert_eq!(block.display_text(), expected_text, "input={input:?}");
        });
    }
}

#[gpui::test]
async fn clipboard_paste_loose_sibling_list_items_preserves_blank_line(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("", cx);
    let root = root_block(&view, vcx);
    paste_into_block(&root, "1. ## A\n\n2. ## B", vcx);
    vcx.read(|cx| {
        let text = view.read(cx).document().text();
        assert_eq!(text.trim_end(), "1. ## A\n\n2. ## B");
        assert!(
            text.contains("1. ## A\n\n2. ## B"),
            "loose list blank line collapsed: {text:?}"
        );
    });
}

#[gpui::test]
async fn descendant_content_edit_commits_to_shared_document_and_survives_reopen(
    cx: &mut TestAppContext,
) {
    for (source, target, replacement, expected) in [
        ("1. ## A\n   body\n", "body", "bodyX", "1. ## A\n   bodyX"),
        (
            "- outer\n  1. ## Inner\n     body\n",
            "body",
            "bodyX",
            "     bodyX",
        ),
        ("> [!NOTE] title\n> body\n", "body", "bodyX", "> bodyX"),
        ("> intro\n>\n> - child\n", "child", "childX", "> - childX"),
    ] {
        let updated = edit_block_text(source, target, replacement, cx);
        assert!(
            updated.contains(expected),
            "descendant edit dropped from shared document for {source:?}: {updated:?}"
        );
        let reopened = opened_document_text(&updated, cx);
        assert_eq!(reopened, updated);
        assert!(reopened.contains(expected));
    }

    let (_dir, view, vcx) = open_view("1. ## A\n   body\n", cx);
    let before = vcx.read(|cx| view.read(cx).document().revision());
    let body = find_block_by_text(&view, vcx, "body");
    emit_text_change(&body, "bodyX", vcx);
    vcx.read(|cx| {
        assert!(view.read(cx).document().revision() > before);
    });
}

#[gpui::test]
async fn noncanonical_list_spelling_maps_exact_source_bytes_without_utf8_drift(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        let source = "1. ## A\n\n    中";
        let tree = build_tree_from_markdown(source, cx);
        let mappings = build_source_target_mappings(&tree, cx);
        for mapping in &mappings {
            assert!(
                source.get(mapping.full_source_range.clone()).is_some(),
                "mapping range must stay on source boundaries: {:?}",
                mapping.full_source_range
            );
        }
        let paragraph = mappings
            .iter()
            .find(|mapping| mapping.entity.read(cx).kind() == BlockKind::Paragraph)
            .expect("child paragraph mapping");
        assert_eq!(&source[paragraph.full_source_range.clone()], "    中");
        assert_eq!(paragraph.content_to_source[0], 4);
        let absolute = paragraph.full_source_range.start + paragraph.content_to_source[0];
        assert_eq!(
            source.get(absolute..absolute + "中".len()),
            Some("中"),
            "content mapping must not slice inside UTF-8 characters"
        );

        let source = "1. ## Title ##\n   body";
        let tree = build_tree_from_markdown(source, cx);
        let mappings = build_source_target_mappings(&tree, cx);
        for mapping in &mappings {
            assert!(
                source.get(mapping.full_source_range.clone()).is_some(),
                "mapping range must stay on source boundaries: {:?}",
                mapping.full_source_range
            );
        }
        let heading = mappings
            .iter()
            .find(|mapping| {
                matches!(
                    mapping.entity.read(cx).kind(),
                    BlockKind::HeadingListItem {
                        level: 2,
                        marker: HeadingListMarker::Numbered
                    }
                )
            })
            .expect("heading mapping");
        assert_eq!(&source[heading.full_source_range.clone()], "1. ## Title ##");
        assert_eq!(heading.content_to_source[0], 6);
        let title_start = heading.full_source_range.start + heading.content_to_source[0];
        assert_eq!(
            source.get(title_start..title_start + "Title".len()),
            Some("Title")
        );
        let body = mappings
            .iter()
            .find(|mapping| mapping.entity.read(cx).display_text() == "body")
            .expect("body mapping");
        assert_eq!(&source[body.full_source_range.clone()], "   body");
        assert_eq!(body.content_to_source[0], 3);
        let body_start = body.full_source_range.start + body.content_to_source[0];
        assert_eq!(source.get(body_start..body_start + 4), Some("body"));
    });
}

#[test]
fn atx_heading_variants_are_commonmark_compliant_in_list_items() {
    for (source, expected_title) in [
        ("1. ##", Some("")),
        ("1. ##   ", Some("")),
        ("1. ##\tTitle", Some("Title")),
        ("1. ## ##", Some("")),
        ("1. ## Title ##", Some("Title")),
    ] {
        let nodes = prepared_tree(source);
        assert_eq!(nodes.len(), 1, "source={source:?}");
        assert!(
            matches!(
                nodes[0].record.kind,
                BlockKind::HeadingListItem {
                    level: 2,
                    marker: HeadingListMarker::Numbered
                }
            ),
            "source={source:?} kind={:?}",
            nodes[0].record.kind
        );
        assert_eq!(
            nodes[0].record.title.visible_text(),
            expected_title.unwrap_or_default(),
            "source={source:?}"
        );
    }
    let literal = prepared_tree("1. ##Title");
    assert_eq!(literal.len(), 1);
    assert_eq!(literal[0].record.kind, BlockKind::NumberedListItem);
    assert_eq!(literal[0].record.title.visible_text(), "##Title");
}

#[test]
fn indented_code_after_heading_list_item_does_not_use_nested_heading_fast_path() {
    let nodes = prepared_tree("1. ## Outer\n       - ## code");
    assert_eq!(nodes.len(), 1);
    assert!(matches!(
        nodes[0].record.kind,
        BlockKind::HeadingListItem {
            level: 2,
            marker: HeadingListMarker::Numbered
        }
    ));
    assert_eq!(nodes[0].children.len(), 1);
    assert!(
        matches!(
            nodes[0].children[0].record.kind,
            BlockKind::CodeBlock { .. }
        ),
        "expected indented code child, got {:?}",
        nodes[0].children[0].record.kind
    );
    assert_eq!(
        nodes[0].children[0].record.title.visible_text(),
        "- ## code"
    );
}

#[test]
fn unterminated_fence_inside_list_item_ends_at_container_boundary() {
    let nodes = prepared_tree("1. ## A\n   ```\n   code\n# Outside");
    assert_eq!(
        nodes.len(),
        2,
        "roots={:?}",
        nodes.iter().map(|n| &n.record.kind).collect::<Vec<_>>()
    );
    assert!(matches!(
        nodes[0].record.kind,
        BlockKind::HeadingListItem {
            level: 2,
            marker: HeadingListMarker::Numbered
        }
    ));
    assert_eq!(nodes[1].record.kind, BlockKind::Heading { level: 1 });
    assert_eq!(nodes[1].record.title.visible_text(), "Outside");
}

#[gpui::test]
async fn incremental_line_insertion_before_reused_virtual_nested_heading_keeps_outline_location(
    cx: &mut TestAppContext,
) {
    let mut source = String::from("Prefix\n\n1. ## Title\n   ## Sub\n\n");
    for index in 0..600 {
        source.push_str(&format!(
            "Paragraph {index} keeps the document virtual with enough filler text.\n\n"
        ));
    }
    let (_dir, view, vcx) = open_view(&source, cx);
    assert!(vcx.read(|cx| view.read(cx).tree().is_virtual()));
    let prefix = find_block_by_text(&view, vcx, "Prefix");
    emit_text_change(&prefix, "Prefix\nInserted line", vcx);
    let updated = vcx.read(|cx| view.read(cx).document().text());
    let expected_line =
        full_parse_heading_line(&updated, "Sub").expect("full parse nested heading");
    let expected_byte_start = updated
        .split('\n')
        .take(expected_line)
        .map(|line| line.len() + 1)
        .sum::<usize>();
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.tree().is_virtual());
        let outline = view_ref.outline_contribution(cx);
        let entry = outline
            .entries
            .iter()
            .find(|entry| entry.title == "Sub")
            .expect("virtual outline nested heading");
        assert_eq!(entry.source_line, expected_line + 1);
        let meta = view_ref
            .tree()
            .virtual_visible_block_metas(None)
            .into_iter()
            .find(|meta| meta.fold_text.as_deref() == Some("Sub"))
            .expect("virtual nested heading meta");
        assert_eq!(meta.source_line as usize, expected_line);
        assert_eq!(meta.source_byte_start as usize, expected_byte_start);
    });
}

#[gpui::test]
async fn body_line_heading_inside_ordinary_list_item_tracks_list_scope(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let tree =
            build_tree_from_markdown("- outer\n  ## Inner\n  body\n- sibling\n\noutside", cx);
        let roots = tree.root_blocks().to_vec();
        assert_eq!(roots.len(), 3);
        let outer = roots[0].read(cx);
        assert_eq!(outer.kind(), BlockKind::BulletedListItem);
        let outer_id = outer.record.id;
        assert_eq!(outer.children.len(), 2);
        let inner = outer.children[0].read(cx);
        assert_eq!(inner.kind(), BlockKind::Heading { level: 2 });
        assert_eq!(inner.list_heading_anchor, Some(outer_id));
        let body = outer.children[1].read(cx);
        assert_eq!(body.kind(), BlockKind::Paragraph);
        assert_eq!(body.list_heading_anchor, Some(outer_id));
        assert_eq!(roots[1].read(cx).list_heading_anchor, None);
        assert_eq!(roots[2].read(cx).list_heading_anchor, None);

        assert_eq!(
            BlockKind::HeadingListItem {
                level: 3,
                marker: HeadingListMarker::Bulleted
            }
            .with_list_marker(HeadingListMarker::Numbered),
            BlockKind::HeadingListItem {
                level: 3,
                marker: HeadingListMarker::Numbered
            }
        );
        assert_eq!(
            BlockKind::Heading { level: 2 }.with_list_marker(HeadingListMarker::Bulleted),
            BlockKind::HeadingListItem {
                level: 2,
                marker: HeadingListMarker::Bulleted
            }
        );
    });
}

#[test]
fn shared_slug_allocator_and_container_aware_heading_completion() {
    let headings = compute_heading_anchors([
        (2, "A".to_owned()),
        (2, "A".to_owned()),
        (2, "A-1".to_owned()),
    ]);
    assert_eq!(
        headings
            .iter()
            .map(|heading| heading.anchor.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "a-1", "a-2"]
    );
    let indexed = gmark_plugin_markdown::link_completion::standard::index_markdown_headings(
        "10. outer\n    - ## Inner\n\n> 1. ## Title\n",
    );
    let actual = indexed
        .iter()
        .map(|heading| {
            (
                heading.level,
                heading.title.as_str(),
                heading.anchor.as_str(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(actual, vec![(2, "Inner", "inner"), (2, "Title", "title")]);
}
