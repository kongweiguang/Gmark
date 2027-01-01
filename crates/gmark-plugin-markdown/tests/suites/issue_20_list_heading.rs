// @author kongweiguang

//! GitHub Issue #20 Regression: Semantic titles of list items, boundary for lazy continuation of
//! lines, standard indentation for lists, synchronization between outline/fold/incremental changes
//! and editing commands for list item headings. End-to-end.

use gmark_document::{FormatId, ResidentTransaction, SourceDocument};
use gmark_plugin_markdown::blocks::HeadingListMarker;
use gmark_plugin_markdown::{
    Block, BlockEvent, BlockKind, DocumentTree, EditingCommandId, InlineTextTree,
    MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView,
    PreparedBlockNode, PreparedSplitProjection, SharedMarkdownViewState, SharedRenderAssetManager,
    build_source_target_mappings, compute_heading_anchors, minimal_projection_edit,
    prepare_projection_nodes, scan_projection_regions,
};
use gmark_plugin_sdk::{CommandDispatchResult, DocumentCommand};
use gmark_session::OpenEntryPoint;
use gmark_ui::actions::{DeleteBack, Newline};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::DocumentOpenRequest;
use gpui::{
    App, AppContext as _, Context, Entity, EntityInputHandler as _, IntoElement, ParentElement,
    Render, Styled, TestAppContext, VisualTestContext, Window, div, px,
};
use tempfile::TempDir;

fn prepared_kinds(source: &str) -> Vec<BlockKind> {
    fn visit(node: &PreparedBlockNode, out: &mut Vec<BlockKind>) {
        out.push(node.record.kind.clone());
        for child in &node.children {
            visit(child, out);
        }
    }
    let lines = source
        .split('\n')
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let regions = scan_projection_regions(&lines);
    let slots = prepare_projection_nodes(&lines, &regions);
    let mut out = Vec::new();
    for slot in slots.into_iter().flatten() {
        for node in slot.iter() {
            visit(node, &mut out);
        }
    }
    out
}

fn prepared_tree(source: &str) -> Vec<PreparedBlockNode> {
    let lines = source
        .split('\n')
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let regions = scan_projection_regions(&lines);
    let slots = prepare_projection_nodes(&lines, &regions);
    let mut out = Vec::new();
    for slot in slots.into_iter().flatten() {
        for node in slot.iter() {
            out.push(node.clone());
        }
    }
    out
}

fn materialize_prepared_node(node: &PreparedBlockNode, cx: &mut App) -> Entity<Block> {
    let children = node
        .children
        .iter()
        .map(|child| materialize_prepared_node(child, cx))
        .collect::<Vec<_>>();
    cx.new(|cx| {
        let mut block = Block::with_record(cx, node.record.clone());
        block.children = children;
        block
    })
}

fn build_tree_from_markdown(source: &str, cx: &mut App) -> DocumentTree {
    let mut roots = Vec::new();
    for node in prepared_tree(source) {
        roots.push(materialize_prepared_node(&node, cx));
    }
    let mut tree = DocumentTree::new(roots);
    tree.rebuild_metadata_and_snapshot(cx);
    tree
}

fn init_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

fn open_view<'a>(
    content: &str,
    cx: &'a mut TestAppContext,
) -> (TempDir, Entity<MarkdownView>, &'a mut VisualTestContext) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("issue-20.md");
    std::fs::write(&path, content).expect("write markdown fixture");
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
            .expect("open markdown view");
        handle.markdown_view().clone()
    });
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);
    vcx.run_until_parked();
    (dir, view, vcx)
}

fn find_block_by_kind(
    view: &Entity<MarkdownView>,
    vcx: &VisualTestContext,
    predicate: impl Fn(&BlockKind) -> bool,
) -> Entity<Block> {
    vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| predicate(&visible.entity.read(cx).kind()))
            .expect("matching block")
            .entity
            .clone()
    })
}

#[gpui::test]
async fn list_heading_semantics_strict_tasks_and_canonical_serialization(cx: &mut TestAppContext) {
    let source = concat!(
        "- ## Bullet Heading\n",
        "  正文\n",
        "1. ## Ordered **Heading**\n",
        "   子段落\n",
        "- [ ] ## Not a heading\n",
    );
    cx.update(|cx| {
        let tree = build_tree_from_markdown(source, cx);
        let roots = tree.root_blocks().to_vec();
        assert_eq!(roots.len(), 3);
        assert_eq!(
            roots[0].read(cx).kind(),
            BlockKind::HeadingListItem {
                level: 2,
                marker: HeadingListMarker::Bulleted,
            }
        );
        assert_eq!(
            roots[1].read(cx).kind(),
            BlockKind::HeadingListItem {
                level: 2,
                marker: HeadingListMarker::Numbered,
            }
        );
        assert_eq!(
            roots[2].read(cx).kind(),
            BlockKind::TaskListItem { checked: false }
        );
        assert_eq!(roots[0].read(cx).children.len(), 1);
        assert_eq!(
            roots[0].read(cx).children[0].read(cx).kind(),
            BlockKind::Paragraph
        );
        assert_eq!(roots[1].read(cx).children.len(), 1);
        assert_eq!(
            roots[1].read(cx).children[0].read(cx).kind(),
            BlockKind::Paragraph
        );

        let serialized = tree.markdown_text(cx);
        assert!(
            serialized.contains("- ## Bullet Heading\n  正文"),
            "{serialized}"
        );
        assert!(
            serialized.contains("1. ## Ordered **Heading**\n   子段落"),
            "{serialized}"
        );
        // Task item is never promoted into a heading list item.
        assert!(
            serialized.contains("- [ ] ## Not a heading"),
            "{serialized}"
        );
        let again = build_tree_from_markdown(&serialized, cx);
        assert_eq!(again.markdown_text(cx), serialized);
    });
}

#[gpui::test]
async fn ordered_list_heading_interrupts_and_heading_list_lazy_continuation_rules(
    _cx: &mut TestAppContext,
) {
    let source = concat!(
        "1. 第一项\n",
        "   续行段落\n",
        "2. 第二项\n",
        "## 标题\n",
        "\n",
        "- ## 标题项\n",
        "不缩进懒续行\n",
    );
    let kinds = prepared_kinds(source);
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, BlockKind::Heading { level: 2 }))
    );
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        BlockKind::HeadingListItem {
            level: 2,
            marker: HeadingListMarker::Numbered
        }
    ) | matches!(kind, BlockKind::NumberedListItem)));
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        BlockKind::HeadingListItem {
            level: 2,
            marker: HeadingListMarker::Bulleted
        }
    )));

    let nodes = prepared_tree(source);
    let parser_root_headings = nodes
        .iter()
        .filter(|node| matches!(node.record.kind, BlockKind::Heading { level: 2 }))
        .count();
    assert!(
        parser_root_headings >= 1,
        "## after an ordered list must be a root Heading, got {:?}",
        nodes
            .iter()
            .map(|node| node.record.kind.clone())
            .collect::<Vec<_>>()
    );
    let bullet_heading = nodes
        .iter()
        .find(|node| {
            matches!(
                node.record.kind,
                BlockKind::HeadingListItem {
                    marker: HeadingListMarker::Bulleted,
                    ..
                }
            )
        })
        .expect("bullet heading list item");
    assert!(
        bullet_heading.children.is_empty(),
        "heading list item cannot lazily absorb unindented continuation"
    );
    assert!(
        nodes
            .iter()
            .any(|node| matches!(node.record.kind, BlockKind::Paragraph)
                && node.record.title.visible_text() == "不缩进懒续行")
    );
}

#[test]
fn canonical_list_layout_handles_nested_heading_items_ordinal_width_and_incremental_equivalence() {
    let source = concat!(
        "# 顶层\n",
        "\n",
        "9. 第九项\n",
        "   1. 子项\n",
        "10. ## 第十项标题\n",
        "    - 孙项\n",
    );
    let split = PreparedSplitProjection::from_snapshot(
        gmark_document::SourceDocument::new(source).snapshot(),
    );
    let kinds = split
        .nodes
        .iter()
        .flatten()
        .flat_map(|nodes| nodes.iter())
        .map(|node| node.record.kind.clone())
        .collect::<Vec<_>>();
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        BlockKind::HeadingListItem {
            level: 2,
            marker: HeadingListMarker::Numbered
        }
    )));

    let updated = source.replace("## 第十项标题", "## 第十项新标题");
    let mut doc = SourceDocument::new(source);
    let base_snapshot = doc.snapshot();
    let base = PreparedSplitProjection::from_snapshot(base_snapshot.clone());
    let edit = minimal_projection_edit(source, &updated).expect("minimal edit");
    doc.apply_transaction(ResidentTransaction::new(
        base_snapshot.revision(),
        vec![edit],
    ))
    .expect("apply edit");
    let snapshot = doc.snapshot();
    let incremental = PreparedSplitProjection::from_snapshot_incremental(snapshot.clone(), &base);
    let full = PreparedSplitProjection::from_snapshot(snapshot);
    assert!(incremental.reused_prefix_regions >= 1);
    let flatten = |nodes: &[Option<std::sync::Arc<[PreparedBlockNode]>>]| {
        let mut out = Vec::new();
        fn visit(node: &PreparedBlockNode, out: &mut Vec<BlockKind>) {
            out.push(node.record.kind.clone());
            for child in &node.children {
                visit(child, out);
            }
        }
        for slot in nodes.iter().flatten() {
            for node in slot.iter() {
                visit(node, &mut out);
            }
        }
        out
    };
    assert_eq!(flatten(&incremental.nodes), flatten(&full.nodes));
}

#[gpui::test]
async fn original_issue_fixture_roundtrips_and_outline_excludes_pseudo_headings(
    cx: &mut TestAppContext,
) {
    let source = concat!(
        "1. ## 实现线程的方式有哪些?\n",
        "   - 继承Thread类\n",
        "   - 实现Runnable接口\n",
        "2. 兄弟项\n",
        "3.**通过线程池**\n",
        "4.## 使用Executors 创建线程池\n",
        "# 顶层标题\n",
        "顶层内容\n",
    );
    let (_dir, view, vcx) = open_view(source, cx);
    let titles = vcx.read(|cx| {
        view.read(cx)
            .outline_contribution(cx)
            .entries
            .into_iter()
            .map(|entry| (entry.level, entry.title.to_string()))
            .collect::<Vec<_>>()
    });
    assert_eq!(
        titles,
        vec![
            (2, "实现线程的方式有哪些?".to_owned()),
            (1, "顶层标题".to_owned())
        ]
    );
    let serialized = vcx.read(|cx| view.read(cx).tree().markdown_text(cx));
    assert!(serialized.contains("1. ## 实现线程的方式有哪些?"));
    assert!(serialized.contains("- 继承Thread类"));
    assert!(serialized.contains("   3.**通过线程池**"));
    assert!(serialized.contains("   4.## 使用Executors 创建线程池"));
    assert!(!serialized.contains("\n## 使用Executors"));
    vcx.update(|_window, cx| {
        let tree = build_tree_from_markdown(&serialized, cx);
        assert_eq!(tree.markdown_text(cx), serialized);
    });
}

#[gpui::test]
async fn indented_code_and_short_indent_after_heading_item_follow_commonmark(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        let code_tree = build_tree_from_markdown("1. ## Title\n       ## code", cx);
        let roots = code_tree.root_blocks();
        assert_eq!(roots.len(), 1);
        assert_eq!(
            roots[0].read(cx).kind(),
            BlockKind::HeadingListItem {
                level: 2,
                marker: HeadingListMarker::Numbered
            }
        );
        let children = roots[0].read(cx).children.clone();
        assert_eq!(children.len(), 1);
        assert!(
            matches!(children[0].read(cx).kind(), BlockKind::CodeBlock { .. }),
            "4 relative spaces after content indent must be indented code, got {:?}",
            children[0].read(cx).kind()
        );
        assert_eq!(children[0].read(cx).display_text(), "## code");
        let serialized = code_tree.markdown_text(cx);
        let reparsed = build_tree_from_markdown(&serialized, cx);
        assert_eq!(reparsed.markdown_text(cx), serialized);

        let short_tree = build_tree_from_markdown("10. ## Title\n   outside", cx);
        let roots = short_tree.root_blocks();
        assert_eq!(
            roots.len(),
            2,
            "short indent after heading item must end the item"
        );
        assert_eq!(
            roots[0].read(cx).kind(),
            BlockKind::HeadingListItem {
                level: 2,
                marker: HeadingListMarker::Numbered
            }
        );
        assert_eq!(roots[0].read(cx).display_text(), "Title");
        assert!(roots[0].read(cx).children.is_empty());
        assert_eq!(roots[1].read(cx).kind(), BlockKind::Paragraph);
        assert_eq!(roots[1].read(cx).display_text().trim(), "outside");

        // Legacy two-space nested-list compatibility remains for actual markers.
        let legacy = build_tree_from_markdown("1. Item\n  - nested", cx);
        let roots = legacy.root_blocks();
        assert_eq!(roots.len(), 1);
        let children = roots[0].read(cx).children.clone();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].read(cx).kind(), BlockKind::BulletedListItem);
        assert_eq!(children[0].read(cx).display_text(), "nested");
    });
}

#[gpui::test]
async fn lazy_continuation_interrupts_and_heading_title_never_absorbs_lines(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        for source in [
            "1. ## Title\n   inside\n<div>x</div>",
            "1. ## Title\n   inside\n$$\nx\n$$",
            "1. ## Title\n   inside\n[^n]: note",
            "1. ## Title\n   inside\n[ref]: https://example.com",
        ] {
            let tree = build_tree_from_markdown(source, cx);
            let roots = tree.root_blocks();
            assert!(
                roots.len() >= 2,
                "block start must terminate lazy continuation for {source:?}"
            );
            let heading = roots
                .iter()
                .find(|root| matches!(root.read(cx).kind(), BlockKind::HeadingListItem { .. }))
                .expect("heading list item root");
            assert_eq!(
                heading.read(cx).display_text(),
                "Title",
                "source {source:?}"
            );
            let children = heading.read(cx).children.clone();
            assert_eq!(children.len(), 1, "source {source:?}");
            assert_eq!(children[0].read(cx).kind(), BlockKind::Paragraph);
            assert_eq!(children[0].read(cx).display_text(), "inside");
        }

        let source = "1. ## Title\n   inside\noutside";
        let tree = build_tree_from_markdown(source, cx);
        let roots = tree.root_blocks();
        assert_eq!(roots.len(), 1);
        let heading = roots[0].clone();
        assert_eq!(heading.read(cx).display_text(), "Title");
        let children = heading.read(cx).children.clone();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].read(cx).display_text(), "inside\noutside");
        let mappings = build_source_target_mappings(&tree, cx);
        let heading_mapping = mappings
            .iter()
            .find(|mapping| mapping.entity.entity_id() == heading.entity_id())
            .expect("heading mapping");
        assert_eq!(
            &source[heading_mapping.full_source_range.clone()],
            "1. ## Title"
        );
        let paragraph_mapping = mappings
            .iter()
            .find(|mapping| mapping.entity.entity_id() == children[0].entity_id())
            .expect("child paragraph mapping");
        assert_eq!(
            &source[paragraph_mapping.full_source_range.clone()],
            "   inside\noutside"
        );
        assert_eq!(paragraph_mapping.content_to_source[0], 3);
        let outside_offset = "inside\n".len();
        assert_eq!(paragraph_mapping.content_to_source[outside_offset], 10);
        let absolute = paragraph_mapping.full_source_range.start
            + paragraph_mapping.content_to_source[outside_offset];
        assert_eq!(&source[absolute..absolute + "outside".len()], "outside");
    });
}

#[gpui::test]
async fn source_mappings_cover_heading_list_item_and_children(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let tree = build_tree_from_markdown("1. ## 标题\n   子段落\n", cx);
        let mappings = build_source_target_mappings(&tree, cx);
        assert!(mappings.len() >= 2, "heading + child mappings expected");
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
        let source = "1. ## 标题\n   子段落\n";
        let range = heading.full_source_range.clone();
        assert_eq!(&source[range], "1. ## 标题");
        assert!(!heading.content_to_source.is_empty());
        let child = mappings
            .iter()
            .find(|mapping| mapping.entity.read(cx).kind() == BlockKind::Paragraph)
            .expect("child mapping");
        assert_eq!(&source[child.full_source_range.clone()], "   子段落");
    });
}

#[path = "issue_20_list_heading/view_editing.rs"]
mod view_editing;

#[path = "issue_20_list_heading/ui_polish.rs"]
mod ui_polish;

#[path = "issue_20_list_heading/root_cause_regressions.rs"]
mod root_cause_regressions;
