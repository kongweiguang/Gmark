// @author kongweiguang

//! Contract testing for Markdown block parsing, projection round-trip, view state isolation, and line editing.

use gmark_document::{ResidentTransaction, SourceDocument};
use gmark_plugin_markdown::{
    Block, BlockKind, BlockRecord, CalloutVariant, DocumentTree, InlineTextTree, LineOperation,
    MarkdownTabIdentity, MarkdownViewStateManager, PreparedBlockNode, PreparedSplitProjection,
    build_source_target_mappings, callout_view_key, heading_view_key, minimal_projection_edit,
    plan_line_operation, prepare_projection_nodes, scan_projection_regions, table_view_key,
};
use gpui::{App, AppContext, Entity, TestAppContext};
use uuid::Uuid;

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
    let lines = source
        .split('\n')
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let regions = scan_projection_regions(&lines);
    let prepared = prepare_projection_nodes(&lines, &regions);
    let mut roots = Vec::new();
    for slot in prepared.into_iter().flatten() {
        for node in slot.iter() {
            roots.push(materialize_prepared_node(node, cx));
        }
    }
    let mut tree = DocumentTree::new(roots);
    tree.rebuild_metadata_and_snapshot(cx);
    tree
}

fn flatten_prepared_kinds(slots: &[Option<std::sync::Arc<[PreparedBlockNode]>>]) -> Vec<BlockKind> {
    fn visit(node: &PreparedBlockNode, out: &mut Vec<BlockKind>) {
        out.push(node.record.kind.clone());
        for child in &node.children {
            visit(child, out);
        }
    }
    let mut out = Vec::new();
    for slot in slots.iter().flatten() {
        for node in slot.iter() {
            visit(node, &mut out);
        }
    }
    out
}

#[gpui::test]
async fn markdown_document_tree_roundtrip_preserves_rich_block_kinds(cx: &mut TestAppContext) {
    let source = concat!(
        "---\n",
        "title: GMark Demo\n",
        "---\n\n",
        "# 主标题\n\n",
        "正文包含 **粗体**、*斜体*、`行内代码` 与 [链接](https://example.org)。\n\n",
        "> [!NOTE] 提示标题\n",
        "> Callout 正文内容\n\n",
        "- [x] 已完成任务\n",
        "- [ ] 未完成任务\n\n",
        "```rust\n",
        "fn main() {}\n",
        "```\n\n",
        "$$\n",
        "\\frac{a}{b}\n",
        "$$\n\n",
        "```mermaid\n",
        "flowchart TD\n",
        "  A --> B\n",
        "```\n\n",
        "| 列A | 列B |\n",
        "| --- | ---: |\n",
        "| 1 | 2 |\n\n",
        "[^1]: 脚注定义内容\n",
    );

    let lines = source
        .split('\n')
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let regions = scan_projection_regions(&lines);
    assert!(
        regions.len() >= 9,
        "expected rich regions scanned, got {}",
        regions.len()
    );

    let prepared = prepare_projection_nodes(&lines, &regions);
    let kinds = flatten_prepared_kinds(&prepared);
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, BlockKind::Heading { level: 1 })),
        "heading block must be prepared"
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, BlockKind::Callout(CalloutVariant::Note))),
        "callout block must be prepared"
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, BlockKind::TaskListItem { checked: true })),
        "checked task item must be prepared"
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, BlockKind::CodeBlock { .. })),
        "code block must be prepared"
    );
    assert!(
        kinds.contains(&BlockKind::MathBlock),
        "math block must be prepared"
    );
    assert!(
        kinds.contains(&BlockKind::MermaidBlock),
        "mermaid block must be prepared"
    );
    assert!(
        kinds.contains(&BlockKind::Table),
        "table block must be prepared"
    );
    assert!(
        kinds.contains(&BlockKind::FootnoteDefinition),
        "footnote definition must be prepared"
    );

    cx.update(|cx| {
        let tree = build_tree_from_markdown(source, cx);
        let serialized = tree.markdown_text(cx);
        assert!(serialized.contains("title: GMark Demo"));
        assert!(serialized.contains("# 主标题"));
        assert!(serialized.contains("> [!NOTE] 提示标题"));
        assert!(serialized.contains("- [x] 已完成任务"));
        assert!(serialized.contains("```rust\nfn main() {}\n```"));
        assert!(serialized.contains("\\frac{a}{b}"));
        assert!(serialized.contains("```mermaid\nflowchart TD\n  A --> B\n```"));
        assert!(serialized.contains("| 列A | 列B |"));
        assert!(serialized.contains("[^1]: 脚注定义内容"));

        // The round-trip operations of quadratic analysis must remain idempotent.
        let tree_again = build_tree_from_markdown(&serialized, cx);
        assert_eq!(tree_again.markdown_text(cx), serialized);

        let mappings = build_source_target_mappings(&tree, cx);
        assert!(
            !mappings.is_empty(),
            "source target mappings must cover visible blocks"
        );
    });
}

#[test]
fn prepared_split_projection_incremental_update_matches_full_build() {
    let initial = "# Section\n\nFirst paragraph.\n\nSecond paragraph.\n";
    let updated = "# Section\n\nFirst paragraph edited.\n\nSecond paragraph.\n";

    let mut doc = SourceDocument::new(initial);
    let base_snapshot = doc.snapshot();
    let base = PreparedSplitProjection::from_snapshot(base_snapshot.clone());

    let edit = minimal_projection_edit(initial, updated).expect("diff should exist");
    let tx = ResidentTransaction::new(base_snapshot.revision(), vec![edit]);
    doc.apply_transaction(tx)
        .expect("minimal projection edit must apply");
    let updated_snapshot = doc.snapshot();

    let incremental =
        PreparedSplitProjection::from_snapshot_incremental(updated_snapshot.clone(), &base);
    let full = PreparedSplitProjection::from_snapshot(updated_snapshot);

    assert!(
        incremental.reused_prefix_regions >= 1,
        "unchanged leading heading region should be reused"
    );
    assert_eq!(
        flatten_prepared_kinds(&incremental.nodes),
        flatten_prepared_kinds(&full.nodes)
    );
}

#[test]
fn view_state_manager_isolates_fold_and_table_widths_from_markdown_source() {
    let mut manager = MarkdownViewStateManager::default();
    let tab_a_id = Uuid::new_v4();
    let tab_b_id = Uuid::new_v4();
    let tab_a = MarkdownTabIdentity::untitled(tab_a_id);
    let tab_b = MarkdownTabIdentity::untitled(tab_b_id);
    manager.open_tab(tab_a);
    manager.open_tab(tab_b);

    let h_key = heading_view_key(&[], "架构设计", 0);
    let c_key = callout_view_key(&[], "NOTE", "约束说明", 0);
    let t_key = table_view_key(&[], &["字段", "类型"], 0);

    manager.set_heading_collapsed(tab_a_id, h_key.clone(), true);
    manager.set_callout_collapsed(tab_a_id, c_key.clone(), true);
    manager.set_table_layout(tab_a_id, t_key.clone(), vec![0.4, 0.6]);

    let state_a = manager.state_for_tab(tab_a_id).expect("tab A state");
    assert_eq!(state_a.collapsed_headings.get(&h_key), Some(&true));
    assert_eq!(state_a.collapsed_callouts.get(&c_key), Some(&true));
    assert_eq!(
        state_a.table_column_widths.get(&t_key),
        Some(&vec![0.4, 0.6])
    );

    // Different tabs are isolated from each other.
    let state_b = manager.state_for_tab(tab_b_id).expect("tab B state");
    assert!(!state_b.collapsed_headings.contains_key(&h_key));
    assert!(!state_b.table_column_widths.contains_key(&t_key));

    // The view state has no impact on the serialization of BlockRecord / Markdown.
    let heading_record = BlockRecord::new(
        BlockKind::Heading { level: 1 },
        InlineTextTree::plain("架构设计"),
    );
    assert_eq!(heading_record.title.serialize_markdown(), "架构设计");

    // The column width will be restored to the state it was in before the columns were expanded or cleared.
    manager.set_heading_collapsed(tab_a_id, h_key.clone(), false);
    manager.remove_table_layout(tab_a_id, &t_key);
    let state_a = manager.state_for_tab(tab_a_id).expect("tab A state");
    assert_eq!(state_a.collapsed_headings.get(&h_key), Some(&false));
    assert!(!state_a.table_column_widths.contains_key(&t_key));
}

#[test]
fn inline_text_tree_formatting_links_math_and_line_edit_roundtrip() {
    let mut tree = InlineTextTree::from_markdown("Hello **world** and $x^2$ plus H~2~O");
    assert_eq!(tree.visible_text(), "Hello world and $x^2$ plus H2O");
    assert!(tree.fragments.iter().any(|frag| frag.math.is_some()));
    assert!(tree.fragments.iter().any(|frag| frag.style.has_script()));

    let applied = tree.toggle_italic(0..5);
    assert!(applied);
    assert!(tree.serialize_markdown().starts_with("*Hello*"));

    assert!(tree.set_inline_link_destination(0..5, Some("https://gmark.dev".to_owned())));
    assert!(tree.selection_has_link(0..5));
    assert_eq!(
        tree.selection_link_destination(0..5).as_deref(),
        Some("https://gmark.dev")
    );

    // The verification involves directly reusing the line editing primitive provided by gmark-ui.
    let edit = plan_line_operation("first\nsecond\nthird", 7..7, false, LineOperation::MoveDown)
        .expect("moving middle line down should produce an edit");
    let mut text = "first\nsecond\nthird".to_owned();
    text.replace_range(edit.range, &edit.replacement);
    assert_eq!(text, "first\nthird\nsecond");
}
