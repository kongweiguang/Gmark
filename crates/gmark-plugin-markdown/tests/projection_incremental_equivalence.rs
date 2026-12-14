// @author kongweiguang

//! 局部增量投影的行为等价性与回退契约回归。
//!
//! 这些测试不启动 GPUI：直接用不可变 `DocumentSnapshot`、旧修订和
//! `DocumentMutationMap` 驱动增量更新，再与同一快照的完整解析逐项对照。

use std::fmt::Write as _;
use std::ops::Range;
use std::sync::Arc;

use gmark_document::{
    DocumentSnapshot, Revision, SourceDocument, TextEdit, Transaction as DocumentTransaction,
};
use gmark_document_core::{
    DocumentMutationMap, DocumentRevision, SourceEdit, Transaction as CoreTransaction,
};
use gmark_document_runtime::DocumentId;
use gmark_plugin_markdown::PreparedBlockNode;
use gmark_plugin_markdown::projection::{
    PreparedProjection, ProjectionBudget, ProjectionFallbackReason, ProjectionMutationError,
    ProjectionUpdate, ProjectionUpdateError, ProjectionUpdateRequest,
};

const RICH_DOCUMENT: &str = concat!(
    "---\n",
    "title: Incremental Projection 中文\n",
    "---\n\n",
    "# Heading One\n\n",
    "Paragraph with **bold**, `inline`, [link][ref], and [^note].\n\n",
    "## Subheading\n\n",
    "- item one\n",
    "- item two\n",
    "  - nested item\n",
    "1. first numbered\n",
    "2. second numbered\n\n",
    "> [!NOTE] Callout title\n",
    "> Callout body\n\n",
    "| A | B |\n",
    "| --- | --- |\n",
    "| 1 | 2 |\n\n",
    "```rust\n",
    "fn main() {}\n",
    "```\n\n",
    "$$\n",
    "x^2 + y^2\n",
    "$$\n\n",
    "<div>\n",
    "html body\n",
    "</div>\n\n",
    "[ref]: https://example.org\n\n",
    "[^note]: footnote body\n\n",
    "Final paragraph.\n",
);

/// 把测试改写压缩为单个 UTF-8 连续替换，让每个用例验证真实的最小事务范围。
fn minimal_edit(previous: &str, current: &str) -> (Range<usize>, Arc<str>) {
    assert_ne!(previous, current, "test edit must change source");
    let prefix = previous
        .as_bytes()
        .iter()
        .zip(current.as_bytes())
        .take_while(|(left, right)| left == right)
        .count();
    let mut prefix = prefix;
    while prefix > 0 && (!previous.is_char_boundary(prefix) || !current.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    let previous_tail = &previous[prefix..];
    let current_tail = &current[prefix..];
    let mut suffix = previous_tail
        .as_bytes()
        .iter()
        .rev()
        .zip(current_tail.as_bytes().iter().rev())
        .take_while(|(left, right)| left == right)
        .count();
    while suffix > 0
        && (!previous_tail.is_char_boundary(previous_tail.len() - suffix)
            || !current_tail.is_char_boundary(current_tail.len() - suffix))
    {
        suffix -= 1;
    }
    let range = prefix..previous.len() - suffix;
    let replacement: Arc<str> = Arc::from(&current[prefix..current.len() - suffix]);
    (range, replacement)
}

/// 通过真实 `SourceDocument` 事务推进修订，并生成旧坐标系的 `DocumentMutationMap`。
fn single_edit_update(
    document: &mut SourceDocument,
    next_text: &str,
) -> (Revision, DocumentSnapshot, DocumentMutationMap) {
    let old_revision = document.revision();
    let old_text = document.text();
    let (range, replacement) = minimal_edit(&old_text, next_text);
    let mutation = DocumentMutationMap::from_transaction(&CoreTransaction::new(
        DocumentRevision(old_revision.get()),
        vec![SourceEdit::new(
            range.start as u64..range.end as u64,
            Arc::clone(&replacement),
        )],
    ));
    let transaction =
        DocumentTransaction::new(old_revision, vec![TextEdit::new(range, replacement)]);
    let snapshot = document
        .apply_transaction(transaction)
        .expect("behavior test transaction must apply");
    (old_revision, snapshot, mutation)
}

/// 统一构造更新请求，避免各行为用例漏传身份、原修订或变更映射。
fn request<'a>(
    document_id: DocumentId,
    base_revision: Revision,
    snapshot: &'a DocumentSnapshot,
    mutation: &'a DocumentMutationMap,
) -> ProjectionUpdateRequest<'a> {
    ProjectionUpdateRequest {
        document_id,
        base_revision,
        snapshot,
        mutation,
        budget: ProjectionBudget::default(),
    }
}

/// 调用增量入口并把调用方契约错误转成测试失败；回退保持原样返回供断言。
fn apply_incremental(
    previous: &PreparedProjection,
    document_id: DocumentId,
    base_revision: Revision,
    snapshot: &DocumentSnapshot,
    mutation: &DocumentMutationMap,
) -> ProjectionUpdate {
    PreparedProjection::try_update_incremental(
        previous,
        request(document_id, base_revision, snapshot, mutation),
    )
    .expect("valid update request must not be rejected")
}

/// 递归对照节点类型、层级、表格/HTML/资源语义与可见文本，忽略新建 UUID。
fn assert_node_equivalent(actual: &PreparedBlockNode, expected: &PreparedBlockNode) {
    let actual_record = &actual.record;
    let expected_record = &expected.record;
    assert_eq!(actual_record.kind, expected_record.kind);
    assert_eq!(actual_record.title, expected_record.title);
    assert_eq!(actual_record.raw_fallback, expected_record.raw_fallback);
    assert_eq!(
        actual_record.ordered_list_start,
        expected_record.ordered_list_start
    );
    assert_eq!(actual_record.table, expected_record.table);
    assert_eq!(actual_record.html, expected_record.html);
    assert_eq!(actual_record.resource, expected_record.resource);
    assert_eq!(
        actual_record.is_source_blank(),
        expected_record.is_source_blank()
    );
    assert_eq!(actual.children.len(), expected.children.len());
    for (actual_child, expected_child) in actual.children.iter().zip(&expected.children) {
        assert_node_equivalent(actual_child, expected_child);
    }
}

/// 对照单个区域槽位解析出的全部顶层节点。
fn assert_node_slots_equivalent(
    actual: Option<&Arc<[PreparedBlockNode]>>,
    expected: Option<&Arc<[PreparedBlockNode]>>,
) {
    match (actual, expected) {
        (None, None) => {}
        (Some(actual_nodes), Some(expected_nodes)) => {
            assert_eq!(actual_nodes.len(), expected_nodes.len());
            for (actual_node, expected_node) in actual_nodes.iter().zip(expected_nodes.iter()) {
                assert_node_equivalent(actual_node, expected_node);
            }
        }
        (actual, expected) => {
            panic!(
                "node slot presence diverged: actual={}, expected={}",
                actual.is_some(),
                expected.is_some()
            )
        }
    }
}

/// 逐项对照完整区域索引、节点语义、引用定义与快照一致性（不逐行读取源码）。
fn assert_projection_entries_equivalent(
    actual: &PreparedProjection,
    expected: &PreparedProjection,
    expected_text: &str,
) {
    assert_eq!(actual.document_id(), expected.document_id());
    assert_eq!(actual.revision(), expected.revision());
    assert_eq!(actual.line_count(), expected.line_count());
    assert_eq!(actual.region_count(), expected.region_count());
    assert!(
        actual.snapshot().matches_text(expected_text),
        "projection snapshot must stay aligned with authoritative source"
    );
    let mut actual_entries = actual.entries();
    let mut expected_entries = expected.entries();
    loop {
        match (actual_entries.next(), expected_entries.next()) {
            (None, None) => break,
            (Some(actual_entry), Some(expected_entry)) => {
                assert_eq!(actual_entry.index, expected_entry.index);
                assert_eq!(
                    actual_entry.region, expected_entry.region,
                    "region kind/line/byte range must match full parse at index {}",
                    actual_entry.index
                );
                assert_eq!(
                    actual_entry.forward_dependency, expected_entry.forward_dependency,
                    "forward dependency flag must match full parse at index {}",
                    actual_entry.index
                );
                assert_node_slots_equivalent(actual_entry.node, expected_entry.node);
            }
            (actual_entry, expected_entry) => panic!(
                "projection entry count diverged: actual_present={}, expected_present={}",
                actual_entry.is_some(),
                expected_entry.is_some()
            ),
        }
    }
    assert_eq!(
        actual.link_reference_definitions(),
        expected.link_reference_definitions(),
        "link reference definitions must match full parse"
    );
    assert_eq!(
        actual.image_reference_definitions(),
        expected.image_reference_definitions(),
        "image reference definitions must match full parse"
    );
}

/// 对照完整条目语义，并逐行/逐区域核对从快照读取的权威源码文本。
fn assert_projection_equivalent(
    actual: &PreparedProjection,
    expected: &PreparedProjection,
    expected_text: &str,
) {
    assert_projection_entries_equivalent(actual, expected, expected_text);
    let lines = expected_text.split('\n').collect::<Vec<_>>();
    assert_eq!(lines.len(), actual.line_count());
    for (index, line) in lines.iter().enumerate() {
        let actual_line = actual
            .line_text(index)
            .expect("line index within projection must be readable");
        assert_eq!(&actual_line, line, "line {index} must match source");
    }
    for index in 0..expected.region_count() {
        let region = expected
            .region(index)
            .expect("expected region index must exist");
        let actual_region = actual
            .region_markdown(index)
            .expect("region index within projection must be readable");
        let expected_region = &expected_text[region.bytes.clone()];
        assert_eq!(
            actual_region, expected_region,
            "region {index} source range must match authoritative bytes"
        );
    }
}

/// 回退原因必须是显式可分类原因，防止后续新增未覆盖的回退分支静默通过。
fn assert_fallback_reason(reason: ProjectionFallbackReason) {
    match reason {
        ProjectionFallbackReason::EmptyMutationWithChangedRevision
        | ProjectionFallbackReason::MutationSpanExceedsBudget
        | ProjectionFallbackReason::BudgetExceeded
        | ProjectionFallbackReason::ForwardDependencyUnresolved
        | ProjectionFallbackReason::FootnoteDefinitionChanged
        | ProjectionFallbackReason::ReferenceDefinitionChanged => {}
    }
}

/// 普通段落改写只局部重扫，复用前后缀，并逐项对齐完整解析与后缀偏移。
#[test]
fn ordinary_paragraph_edit_reuses_both_sides_and_matches_full_parse() {
    let document_id = DocumentId::new();
    let mut document = SourceDocument::new(RICH_DOCUMENT);
    let initial_snapshot = document.snapshot();
    let previous = PreparedProjection::from_snapshot(document_id, initial_snapshot);
    let original_regions = previous
        .entries()
        .map(|entry| entry.region)
        .collect::<Vec<_>>();

    let next_text = RICH_DOCUMENT.replace(
        "Paragraph with **bold**, `inline`, [link][ref], and [^note].",
        "Paragraph with **bold**, `inline`, 中文与 emoji 🚀, [link][ref], and [^note].",
    );
    let (base_revision, next_snapshot, mutation) = single_edit_update(&mut document, &next_text);
    assert_eq!(
        document.text(),
        next_text,
        "test edit must only change the target paragraph"
    );

    let outcome = apply_incremental(
        &previous,
        document_id,
        base_revision,
        &next_snapshot,
        &mutation,
    );
    let ProjectionUpdate::Applied {
        projection,
        stats,
        dependencies,
    } = outcome
    else {
        panic!("ordinary paragraph edit must take the local incremental path");
    };
    let projection = *projection;
    assert!(
        stats.reused_prefix_regions >= 1,
        "regions before the edited paragraph must be reused"
    );
    assert!(
        stats.reused_suffix_regions >= 1,
        "regions after the edited paragraph must be reused"
    );
    assert!(
        stats.rescanned_regions <= 3,
        "ordinary paragraph edit should only rescan its local neighborhood"
    );
    assert!(dependencies.footnote_markers_touched);

    let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
    assert_projection_equivalent(&projection, &expected, &next_text);
    assert_eq!(
        projection
            .entries_in(2..5)
            .map(|entry| entry.index)
            .collect::<Vec<_>>(),
        vec![2, 3, 4],
        "local entry iteration must start directly at the requested index"
    );
    assert_eq!(
        projection
            .entry(2)
            .map(|entry| entry.region)
            .expect("indexed entry must exist"),
        expected.region(2).expect("full entry must exist")
    );

    let byte_delta = next_text.len() as isize - RICH_DOCUMENT.len() as isize;
    let line_delta =
        next_text.matches('\n').count() as isize - RICH_DOCUMENT.matches('\n').count() as isize;
    assert_ne!(
        byte_delta, 0,
        "fixture replacement changes UTF-8 byte length"
    );
    assert_eq!(
        line_delta, 0,
        "fixture replacement keeps line count unchanged"
    );
    assert_eq!(
        projection.region_count(),
        original_regions.len(),
        "local paragraph edit must not alter unrelated region count"
    );
    let old_tail = original_regions
        .last()
        .expect("fixture must have a trailing region");
    let new_tail = projection
        .region(projection.region_count().saturating_sub(1))
        .expect("updated projection must have a trailing region");
    assert_eq!(new_tail.lines, old_tail.lines);
    assert_eq!(
        new_tail.bytes.start as isize - old_tail.bytes.start as isize,
        byte_delta,
        "suffix byte offsets must shift by the accumulated UTF-8 delta"
    );
}

/// 插入换行后，复用后缀必须同步平移行号与 UTF-8 字节范围。
#[test]
fn newline_insertion_shifts_suffix_line_and_byte_ranges() {
    let document_id = DocumentId::new();
    let mut document = SourceDocument::new(RICH_DOCUMENT);
    let previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
    let next_text = RICH_DOCUMENT.replace(
        "Paragraph with **bold**",
        "Paragraph with **bold**\ninserted line 中文",
    );
    let (base_revision, next_snapshot, mutation) = single_edit_update(&mut document, &next_text);
    let byte_delta = next_text.len() as isize - RICH_DOCUMENT.len() as isize;
    let line_delta = 1isize;

    let outcome = apply_incremental(
        &previous,
        document_id,
        base_revision,
        &next_snapshot,
        &mutation,
    );
    let ProjectionUpdate::Applied {
        projection, stats, ..
    } = outcome
    else {
        panic!("single-line insertion must stay local");
    };
    let projection = *projection;
    assert!(stats.reused_suffix_regions >= 1);

    let old_suffix = previous
        .entries()
        .map(|entry| entry.region)
        .find(|region| region.lines.start >= 20)
        .expect("fixture must contain a suffix region");
    let expected_lines = (old_suffix.lines.start as isize + line_delta) as usize;
    let expected_bytes_start = (old_suffix.bytes.start as isize + byte_delta) as usize;
    assert!(
        projection.entries().any(|entry| {
            entry.region.lines.start == expected_lines
                && entry.region.bytes.start == expected_bytes_start
        }),
        "all reused suffix regions must shift by cumulative line and byte deltas"
    );
    assert_eq!(projection.line_count(), previous.line_count() + 1);
    let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
    assert_projection_equivalent(&projection, &expected, &next_text);
}

/// 标题、列表、表格、围栏、公式、Callout 和 HTML 边界变化不得套用旧区域。
#[test]
fn special_block_boundaries_are_locally_reparsed_or_explicitly_fallback() {
    let cases = [
        ("heading level", "# Heading One", "## Heading One"),
        (
            "list indentation and numbering",
            "- item one\n- item two\n  - nested item\n1. first numbered",
            "- item one\n  - reindented item\n    - nested item\n7. first numbered",
        ),
        (
            "table alignment row",
            "| A | B |\n| --- | --- |\n| 1 | 2 |",
            "| A | B |\n| :--- | ---: |\n| 1 | 2 |",
        ),
        (
            "fenced code fence extension",
            "```rust\nfn main() {}\n```",
            "```rust\nfn main() {}\n```\n\n```rust\nfn second() {}\n```",
        ),
        (
            "display math body",
            "$$\nx^2 + y^2\n$$",
            "$$\nx^3 + y^2\n$$",
        ),
        (
            "callout body",
            "> [!NOTE] Callout title\n> Callout body",
            "> [!WARNING] Callout title\n> Callout body changed",
        ),
        (
            "html close tag",
            "<div>\nhtml body\n</div>",
            "<div>\nhtml body\n<span>inner</span>\n</div>",
        ),
    ];

    for (name, old_fragment, new_fragment) in cases {
        let document_id = DocumentId::new();
        let source = RICH_DOCUMENT.replace(old_fragment, new_fragment);
        let mut document = SourceDocument::new(RICH_DOCUMENT);
        let previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
        let (base_revision, next_snapshot, mutation) = single_edit_update(&mut document, &source);
        assert_eq!(document.text(), source, "case {name} must update document");

        let outcome = apply_incremental(
            &previous,
            document_id,
            base_revision,
            &next_snapshot,
            &mutation,
        );
        let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
        match outcome {
            ProjectionUpdate::Applied { projection, .. } => {
                let projection = *projection;
                assert_projection_equivalent(&projection, &expected, &source);
            }
            ProjectionUpdate::Fallback(reason) => {
                assert_fallback_reason(reason);
                // 保守回退必须只读同一权威快照，不得改写任何未编辑源码。
                assert_eq!(
                    document.text(),
                    source,
                    "case {name} source changed on fallback"
                );
            }
        }
    }
}

/// 列表项跨空行的延续判定需要回看前一个 List，而不是只重扫 Blank。
#[test]
fn list_lookahead_across_blank_region_keeps_boundaries_equivalent() {
    let document_id = DocumentId::new();
    let source = "- item\n\nparagraph\n\ntail\n";
    let mut document = SourceDocument::new(source);
    let previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
    let next_text = source.replace("paragraph", "  continuation");
    let (base_revision, next_snapshot, mutation) = single_edit_update(&mut document, &next_text);

    let outcome = apply_incremental(
        &previous,
        document_id,
        base_revision,
        &next_snapshot,
        &mutation,
    );
    let ProjectionUpdate::Applied {
        projection, stats, ..
    } = outcome
    else {
        panic!("list continuation edit should be locally reparsed");
    };
    let projection = *projection;
    assert!(
        stats.reused_suffix_regions >= 1,
        "tail after the list must still be reused"
    );
    let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
    assert_projection_equivalent(&projection, &expected, &next_text);
    let projection_first = projection.region(0).expect("first region must exist");
    let expected_first = expected.region(0).expect("first region must exist");
    assert_eq!(projection_first.kind, expected_first.kind);
    assert_eq!(projection_first.lines, expected_first.lines);
}

/// 先前未闭合围栏可能被后续编辑关闭，必须回退而不是复用旧前缀。
#[test]
fn unclosed_forward_construct_forces_fallback_when_later_edit_closes_it() {
    let document_id = DocumentId::new();
    let source = "```rust\nunclosed\n\nlater paragraph\n";
    let mut document = SourceDocument::new(source);
    let previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
    let next_text = source.replace("later paragraph", "```\n\nlater paragraph");
    let (base_revision, next_snapshot, mutation) = single_edit_update(&mut document, &next_text);

    let outcome = apply_incremental(
        &previous,
        document_id,
        base_revision,
        &next_snapshot,
        &mutation,
    );
    assert!(
        matches!(
            outcome,
            ProjectionUpdate::Fallback(
                ProjectionFallbackReason::ForwardDependencyUnresolved
                    | ProjectionFallbackReason::BudgetExceeded
            )
        ),
        "closing an earlier potentially-open fence must not reuse stale prefix"
    );
    let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
    assert!(expected.snapshot().matches_text(&next_text));
    assert_eq!(document.text(), next_text);
}

/// 链接/图片引用定义与脚注定义变化必须触发跨块依赖回退。
#[test]
fn reference_and_footnote_definition_changes_require_fallback() {
    let mutations = [
        (
            "[ref]: https://example.org",
            "[ref]: https://changed.example.org",
            "link target",
        ),
        (
            "[^note]: footnote body",
            "[^other]: footnote body",
            "footnote id",
        ),
        (
            "Final paragraph.\n",
            "Final paragraph.\n\n[new]: https://new.example.org\n",
            "added definition",
        ),
    ];

    for (old_fragment, new_fragment, name) in mutations {
        let document_id = DocumentId::new();
        let source = RICH_DOCUMENT.replace(old_fragment, new_fragment);
        let mut document = SourceDocument::new(RICH_DOCUMENT);
        let previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
        let (base_revision, next_snapshot, mutation) = single_edit_update(&mut document, &source);

        let outcome = apply_incremental(
            &previous,
            document_id,
            base_revision,
            &next_snapshot,
            &mutation,
        );
        match outcome {
            ProjectionUpdate::Fallback(
                ProjectionFallbackReason::ReferenceDefinitionChanged
                | ProjectionFallbackReason::FootnoteDefinitionChanged,
            ) => {}
            ProjectionUpdate::Fallback(other) => {
                panic!("case {name} returned unexpected fallback {other:?}");
            }
            ProjectionUpdate::Applied { projection, .. } => {
                let projection = *projection;
                let expected =
                    PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
                assert_projection_equivalent(&projection, &expected, &source);
                panic!("case {name} reused stale cross-block dependency state");
            }
        }
        let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
        assert_ne!(
            previous.link_reference_definitions(),
            expected.link_reference_definitions(),
            "case {name} must change a cross-block definition dependency"
        );
        assert_eq!(document.text(), source);
    }
}

/// 文档身份、原修订与非法 UTF-8 变更必须明确报错而不是静默回退。
#[test]
fn document_identity_revision_and_mutation_contract_failures_are_explicit() {
    let document_id = DocumentId::new();
    let other_id = DocumentId::new();
    let mut document = SourceDocument::new(RICH_DOCUMENT);
    let previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
    let next_text = RICH_DOCUMENT.replace("Final paragraph.", "Final paragraph edited.");
    let (base_revision, next_snapshot, mutation) = single_edit_update(&mut document, &next_text);

    let identity_error = PreparedProjection::try_update_incremental(
        &previous,
        request(other_id, base_revision, &next_snapshot, &mutation),
    )
    .expect_err("document identity mismatch must be an error");
    assert_eq!(
        identity_error,
        ProjectionUpdateError::DocumentIdentityMismatch {
            previous: document_id,
            requested: other_id,
        }
    );

    let revision_error = PreparedProjection::try_update_incremental(
        &previous,
        request(
            document_id,
            Revision::from_u64(base_revision.get() + 99),
            &next_snapshot,
            &mutation,
        ),
    )
    .expect_err("base revision mismatch must be an error");
    assert_eq!(
        revision_error,
        ProjectionUpdateError::BaseRevisionMismatch {
            previous: base_revision,
            base_revision: Revision::from_u64(base_revision.get() + 99),
        }
    );

    let out_of_bounds = DocumentMutationMap::from_transaction(&CoreTransaction::new(
        DocumentRevision(base_revision.get()),
        vec![SourceEdit::new(
            (RICH_DOCUMENT.len() as u64 - 1)..(RICH_DOCUMENT.len() as u64 + 5),
            "x",
        )],
    ));
    let bounds_error = PreparedProjection::try_update_incremental(
        &previous,
        request(document_id, base_revision, &next_snapshot, &out_of_bounds),
    )
    .expect_err("out-of-bounds mutation must be rejected");
    assert!(matches!(
        bounds_error,
        ProjectionUpdateError::InvalidMutation(ProjectionMutationError::RangeOutOfBounds { .. })
    ));

    let mid_char = RICH_DOCUMENT.find('中').expect("fixture contains CJK") + 1;
    let bad_mutation = DocumentMutationMap::from_transaction(&CoreTransaction::new(
        DocumentRevision(base_revision.get()),
        vec![SourceEdit::new(mid_char as u64..mid_char as u64, "x")],
    ));
    let boundary_error = PreparedProjection::try_update_incremental(
        &previous,
        request(document_id, base_revision, &next_snapshot, &bad_mutation),
    )
    .expect_err("non-UTF-8 boundary mutation must be rejected");
    assert!(matches!(
        boundary_error,
        ProjectionUpdateError::InvalidMutation(ProjectionMutationError::NonUtf8Boundary { .. })
    ));
}

/// 一个 mutation map 内的多段编辑要按累计偏移同时重扫并保持等价。
#[test]
fn multiple_edits_in_one_mutation_map_preserve_equivalence() {
    let document_id = DocumentId::new();
    let mut document = SourceDocument::new(RICH_DOCUMENT);
    let previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
    let old_revision = document.revision();

    let first = RICH_DOCUMENT
        .find("# Heading One")
        .expect("fixture heading exists");
    let second = RICH_DOCUMENT
        .find("Final paragraph.")
        .expect("fixture tail exists");
    let first_range = first..first + "# Heading One".len();
    let second_range = second..second + "Final paragraph.".len();
    let edits = vec![
        SourceEdit::new(
            first_range.start as u64..first_range.end as u64,
            "# Renamed Heading",
        ),
        SourceEdit::new(
            second_range.start as u64..second_range.end as u64,
            "Final paragraph edited.",
        ),
    ];
    let mutation = DocumentMutationMap::from_transaction(&CoreTransaction::new(
        DocumentRevision(old_revision.get()),
        edits.clone(),
    ));
    let text_edits = edits
        .iter()
        .map(|edit| {
            TextEdit::new(
                edit.range.start as usize..edit.range.end as usize,
                Arc::clone(&edit.replacement),
            )
        })
        .collect();
    let next_snapshot = document
        .apply_transaction(DocumentTransaction::new(old_revision, text_edits))
        .expect("multi-edit transaction must apply");
    let next_text = document.text();

    let outcome = apply_incremental(
        &previous,
        document_id,
        old_revision,
        &next_snapshot,
        &mutation,
    );
    match outcome {
        ProjectionUpdate::Applied { projection, .. } => {
            let projection = *projection;
            let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
            assert_projection_equivalent(&projection, &expected, &next_text);
        }
        ProjectionUpdate::Fallback(reason) => {
            assert_fallback_reason(reason);
        }
    }
}

/// 预算耗尽返回显式回退原因，权威快照与文档正文保持不变。
#[test]
fn budget_exhaustion_returns_explicit_fallback_without_touching_source() {
    let document_id = DocumentId::new();
    let long_source = (0..400)
        .map(|index| format!("paragraph {index}\n\n"))
        .collect::<String>();
    let mut document = SourceDocument::new(&long_source);
    let previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
    let edited = long_source.replace("paragraph 5\n", "paragraph 5 edited\n");
    let (base_revision, next_snapshot, mutation) = single_edit_update(&mut document, &edited);

    let mut update_request = request(document_id, base_revision, &next_snapshot, &mutation);
    update_request.budget = ProjectionBudget {
        max_scan_bytes: 0,
        max_scan_lines: 0,
        max_rescanned_regions: 0,
    };
    let outcome = PreparedProjection::try_update_incremental(&previous, update_request)
        .expect("budget exhaustion is a fallback, not a contract error");
    match outcome {
        ProjectionUpdate::Fallback(reason) => {
            assert!(matches!(
                reason,
                ProjectionFallbackReason::BudgetExceeded
                    | ProjectionFallbackReason::MutationSpanExceedsBudget
            ));
        }
        ProjectionUpdate::Applied { .. } => panic!("zero budget must not apply incremental scan"),
    }
    assert_eq!(document.text(), edited);
    assert!(
        next_snapshot.matches_text(&edited),
        "fallback path must leave authoritative snapshot untouched"
    );
}

/// 同修订无变更直接复用旧投影，不产生任何重扫工作。
#[test]
fn unchanged_revision_without_edits_reuses_projection() {
    let document_id = DocumentId::new();
    let document = SourceDocument::new(RICH_DOCUMENT);
    let snapshot = document.snapshot();
    let previous = PreparedProjection::from_snapshot(document_id, snapshot.clone());
    let outcome = PreparedProjection::try_update_incremental(
        &previous,
        request(
            document_id,
            snapshot.revision(),
            &snapshot,
            &DocumentMutationMap::empty(),
        ),
    )
    .expect("same snapshot without edits is a valid no-op");
    let ProjectionUpdate::Applied {
        projection, stats, ..
    } = outcome
    else {
        panic!("no-op update must reuse previous projection");
    };
    let projection = *projection;
    assert_eq!(stats.rescanned_regions, 0);
    assert_eq!(stats.reused_prefix_regions, previous.region_count());
    assert_eq!(stats.reused_suffix_regions, 0);
    assert_projection_equivalent(&projection, &previous, RICH_DOCUMENT);
}

/// 构造精确 100,000 行、50,000 个段落区域的稳定语料。
fn hundred_thousand_line_source() -> String {
    let mut source = String::with_capacity(2 * 1024 * 1024);
    for index in 0..50_000usize {
        if index > 0 {
            source.push_str("\n\n");
        }
        write!(&mut source, "paragraph {index}").expect("writing to String cannot fail");
    }
    source.push('\n');
    source
}

/// 10 万行文首/文中/文末编辑必须保持本地工作量，并与完整解析逐项语义对照。
#[test]
fn hundred_thousand_line_edits_at_begin_middle_end_stay_local() {
    let source = hundred_thousand_line_source();
    assert_eq!(source.split('\n').count(), 100_000);
    let document_id = DocumentId::new();
    let base_document = SourceDocument::new(&source);
    let baseline = PreparedProjection::from_snapshot(document_id, base_document.snapshot());
    assert_eq!(baseline.line_count(), 100_000);
    let base_regions = baseline.region_count();
    assert!(base_regions >= 100_000);

    let targets = [0usize, 25_000, 49_999];
    let mut measured = Vec::new();
    for target in targets {
        let mut document = SourceDocument::new(&source);
        let needle = format!("paragraph {target}");
        let replacement = format!("paragraph {target} edited");
        let next_text = source.replacen(&needle, &replacement, 1);
        assert_ne!(next_text, source);
        let (base_revision, next_snapshot, mutation) =
            single_edit_update(&mut document, &next_text);

        let outcome = apply_incremental(
            &baseline,
            document_id,
            base_revision,
            &next_snapshot,
            &mutation,
        );
        let (projection, stats) = match outcome {
            ProjectionUpdate::Applied {
                projection, stats, ..
            } => (*projection, stats),
            ProjectionUpdate::Fallback(reason) => {
                panic!("target {target} must use local incremental path, got {reason:?}")
            }
        };
        assert!(
            stats.rescanned_regions <= 4,
            "target {target} rescanned too many regions: {stats:?}"
        );
        assert!(
            stats.scanned_lines <= 2_048,
            "target {target} scanned too many lines: {stats:?}"
        );
        assert!(
            stats.scanned_bytes <= 64 * 1024,
            "target {target} scanned too many bytes: {stats:?}"
        );
        assert!(
            stats.structural_entries <= 2_048,
            "target {target} cloned too many region entries: {stats:?}"
        );
        assert!(
            stats.tree_nodes_allocated <= 512,
            "target {target} allocated too many tree nodes: {stats:?}"
        );
        assert!(
            stats.tree_nodes_allocated > 0,
            "target {target} must report tree update work"
        );
        assert!(
            stats.reused_prefix_regions + stats.reused_suffix_regions >= base_regions - 4,
            "target {target} must reuse almost all regions: {stats:?}"
        );

        let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
        assert_projection_entries_equivalent(&projection, &expected, &next_text);

        let target_line = target * 2;
        let expected_line = next_text
            .split('\n')
            .nth(target_line)
            .expect("edited line must exist");
        assert_eq!(
            projection
                .line_text(target_line)
                .expect("edited line must be readable"),
            expected_line
        );
        let target_region = projection
            .entry_for_line(target_line)
            .expect("edited line must resolve to a region");
        let expected_region = expected
            .entry_for_line(target_line)
            .expect("edited line must resolve in full parse");
        assert_eq!(target_region.index, expected_region.index);
        assert_eq!(target_region.region, expected_region.region);
        let target_byte = next_text
            .find(&replacement)
            .expect("replacement must exist in updated source");
        let by_byte = projection
            .entry_for_byte(target_byte)
            .expect("edited byte must resolve to a region");
        let expected_by_byte = expected
            .entry_for_byte(target_byte)
            .expect("edited byte must resolve in full parse");
        assert_eq!(by_byte.index, expected_by_byte.index);
        assert_eq!(by_byte.region, expected_by_byte.region);
        let last_index = projection.region_count().saturating_sub(1);
        assert_eq!(
            projection
                .region_markdown(last_index)
                .expect("last region must be readable"),
            expected
                .region_markdown(last_index)
                .expect("last region must be readable in full parse")
        );
        measured.push(stats);
    }
    for stats in measured {
        assert!(stats.tree_nodes_allocated <= 512);
        assert!(stats.structural_entries <= 2_048);
    }
}

/// 固定种子随机编辑允许快路径或显式回退，但绝不与完整解析分叉。
#[test]
fn seeded_random_edits_never_diverge_from_full_parse() {
    let document_id = DocumentId::new();
    let mut document = SourceDocument::new(RICH_DOCUMENT);
    let mut previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut applied = 0usize;
    let mut fallback = 0usize;
    let replacements = [
        "x", "文", "🚀", "\n", "`", "```", "- ", "> ", "[", "]", "# ", " ",
    ];

    for step in 0..80 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let current = document.text();
        let boundaries = current
            .char_indices()
            .map(|(index, _)| index)
            .chain(std::iter::once(current.len()))
            .collect::<Vec<_>>();
        let pick = |salt: u64| -> usize {
            let raw = state
                .wrapping_add(salt.wrapping_mul(0xBF58_476D_1CE4_E5B9))
                .rotate_left(17) as usize;
            boundaries[raw % boundaries.len()]
        };
        let start = pick(1);
        let end = match step % 4 {
            0 => {
                let next_index = boundaries
                    .iter()
                    .position(|boundary| *boundary > start)
                    .unwrap_or(boundaries.len() - 1);
                boundaries[next_index]
            }
            1 => start,
            _ => {
                let raw_end = pick(2);
                raw_end.max(start)
            }
        };
        let replacement = replacements[(state as usize + step) % replacements.len()];
        let mut next = String::with_capacity(current.len() + replacement.len());
        next.push_str(&current[..start]);
        next.push_str(replacement);
        next.push_str(&current[end..]);
        if next == current {
            continue;
        }

        let old_revision = document.revision();
        let mutation = DocumentMutationMap::from_transaction(&CoreTransaction::new(
            DocumentRevision(old_revision.get()),
            vec![SourceEdit::new(start as u64..end as u64, replacement)],
        ));
        let snapshot = document
            .apply_transaction(DocumentTransaction::new(
                old_revision,
                vec![TextEdit::new(start..end, replacement)],
            ))
            .expect("random edit must apply to SourceDocument");
        assert_eq!(document.text(), next);

        let outcome = apply_incremental(&previous, document_id, old_revision, &snapshot, &mutation);
        match outcome {
            ProjectionUpdate::Applied { projection, .. } => {
                applied += 1;
                let projection = *projection;
                let expected = PreparedProjection::from_snapshot(document_id, snapshot.clone());
                assert_projection_equivalent(&projection, &expected, &next);
                previous = projection;
            }
            ProjectionUpdate::Fallback(reason) => {
                fallback += 1;
                assert_fallback_reason(reason);
                // 回退后由权威快照完整重建，再继续下一轮随机编辑。
                previous = PreparedProjection::from_snapshot(document_id, snapshot.clone());
                assert_projection_equivalent(&previous, &previous, &next);
            }
        }
        assert_eq!(previous.revision(), snapshot.revision());
        assert!(previous.snapshot().matches_text(&next));
    }
    assert!(
        applied > 0,
        "seeded edits should exercise the local fast path (fallback={fallback})"
    );
}

/// 混排文档中标题/Setext/脚注附近的普通改写与真正引用变化，增量结果必须逐项等价于
/// 完整解析；脚注定义变化仍显式回退，避免把局部行门控与投影全量语义割裂。
#[test]
fn mixed_heading_setext_footnote_edits_match_full_parse() {
    let source = "# Heading One\n\nSetext Title\n---\n\nPlain paragraph with [^note] reference.\n\n---\n\n[^note]: footnote body\n";
    let document_id = DocumentId::new();
    let mut document = SourceDocument::new(source);
    let mut previous = PreparedProjection::from_snapshot(document_id, document.snapshot());
    let mut current_text = source.to_owned();

    for (old, new) in [
        ("Plain paragraph", "Plain paragraph edited"),
        ("reference.", "changed reference."),
        ("Setext Title", "Setext Renamed"),
        ("Heading One", "Heading Renamed"),
    ] {
        let next_text = current_text.replacen(old, new, 1);
        assert_ne!(next_text, current_text, "{old} edit must change source");
        let (base_revision, next_snapshot, mutation) =
            single_edit_update(&mut document, &next_text);
        let outcome = apply_incremental(
            &previous,
            document_id,
            base_revision,
            &next_snapshot,
            &mutation,
        );
        let ProjectionUpdate::Applied { projection, .. } = outcome else {
            panic!("mixed local edit {old:?} must stay on the incremental path");
        };
        let projection = *projection;
        let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
        assert_projection_equivalent(&projection, &expected, &next_text);
        previous = projection;
        current_text = next_text;
    }

    let next_text = current_text.replacen("[^note]: footnote body", "[^note]: footnote changed", 1);
    assert_ne!(next_text, current_text);
    let (base_revision, next_snapshot, mutation) = single_edit_update(&mut document, &next_text);
    let outcome = apply_incremental(
        &previous,
        document_id,
        base_revision,
        &next_snapshot,
        &mutation,
    );
    match outcome {
        ProjectionUpdate::Fallback(ProjectionFallbackReason::FootnoteDefinitionChanged) => {
            let expected = PreparedProjection::from_snapshot(document_id, next_snapshot.clone());
            assert_projection_equivalent(&expected, &expected, &next_text);
        }
        other => panic!("footnote definition change must explicitly fall back, got {other:?}"),
    }
    assert_eq!(document.text(), next_text);
}
