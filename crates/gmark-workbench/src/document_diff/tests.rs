// @author kongweiguang

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gmark_document_core::{
    DocumentMutationMap, DocumentRevision, SourceAffinity, SourceAnchor, SourceSelection,
    Transaction,
};
use gmark_document_runtime::{DocumentId, FileIdentity};

use super::*;

/// 构造稳定文件身份，覆盖路径、长度、修改时间与平台文件 ID 四类比较字段。
fn identity(path: &str, len: u64, modified: u128, platform: &str) -> FileIdentity {
    FileIdentity {
        canonical_path: PathBuf::from(path),
        len,
        modified_nanos: Some(modified),
        platform_id: Some(Arc::from(platform)),
    }
}

/// 运行默认预算差异并在非完整结果时直接失败，避免测试把降级结果当成完整差异。
fn complete(outcome: DiffOutcome) -> DiffResult {
    match outcome {
        DiffOutcome::Complete(result) => result,
        DiffOutcome::Degraded(degraded) => {
            panic!(
                "expected complete diff, got degraded: {:?}",
                degraded.reason()
            )
        }
    }
}

/// 运行默认预算差异并断言返回降级结果。
fn degraded(outcome: DiffOutcome) -> DegradedDiff {
    match outcome {
        DiffOutcome::Degraded(degraded) => degraded,
        DiffOutcome::Complete(_) => panic!("expected degraded diff"),
    }
}

/// 同步生成并安装审阅预览，保持既有纯模型测试不依赖 GPUI 后台任务。
fn install_preview_now(review: &mut DiffReview) {
    let result = match review.outcome().complete() {
        Some(result) => result,
        None => panic!("readonly review cannot build preview"),
    };
    let choices = review.choices().to_vec();
    let draft = match build_merge_draft(result, &choices) {
        Ok(draft) => draft,
        Err(error) => panic!("preview build failed: {error:?}"),
    };
    assert!(review.install_preview(&choices, Ok(draft)));
}

/// 以默认预算和未取消标记运行纯文本差异。
fn run_diff(old: &str, new: &str) -> DiffOutcome {
    let cancellation = DiffCancellation::new();
    match compute_diff(
        &DiffSnapshot::plain(old),
        &DiffSnapshot::plain(new),
        &DEFAULT_DIFF_BUDGET,
        &cancellation,
    ) {
        Ok(outcome) => outcome,
        Err(error) => panic!("unexpected diff error: {error:?}"),
    }
}

/// 以指定预算运行纯文本差异，供降级边界测试复用。
fn run_diff_with_budget(old: &str, new: &str, budget: &DiffBudget) -> DiffOutcome {
    let cancellation = DiffCancellation::new();
    match compute_diff(
        &DiffSnapshot::plain(old),
        &DiffSnapshot::plain(new),
        budget,
        &cancellation,
    ) {
        Ok(outcome) => outcome,
        Err(error) => panic!("unexpected diff error: {error:?}"),
    }
}

/// 安全转换 u64 源码偏移到 usize；测试中失败直接报错而不是静默截断。
fn usize_from(value: u64) -> usize {
    match usize::try_from(value) {
        Ok(converted) => converted,
        Err(_) => panic!("offset does not fit usize"),
    }
}

/// 查找测试语料中的精确字节偏移，避免手写偏移随示例调整而漂移。
fn offset_in(text: &str, needle: &str) -> usize {
    match text.find(needle) {
        Some(offset) => offset,
        None => panic!("needle not found: {needle:?}"),
    }
}

/// 按 UTF-8 范围切片，断言范围始终落在字符边界并返回文本。
fn slice<'a>(text: &'a str, range: &Range<u64>) -> &'a str {
    let start = usize_from(range.start);
    let end = usize_from(range.end);
    match text.get(start..end) {
        Some(slice) => slice,
        None => panic!("invalid UTF-8 slice {start}..{end}"),
    }
}

/// 提取块内每个行内片段的类型与两侧文本，便于直接断言词/中文高亮粒度。
fn inline_texts(block: &DiffBlock, old: &str, new: &str) -> Vec<(InlineSpanKind, String, String)> {
    block
        .inline
        .iter()
        .map(|span| {
            (
                span.kind,
                slice(old, &span.old_range).to_owned(),
                slice(new, &span.new_range).to_owned(),
            )
        })
        .collect()
}

/// 验证行内片段连续覆盖整个块范围，且只有 Equal 两侧文本相同、其他类型满足空侧约束。
fn assert_inline_covers(block: &DiffBlock, old: &str, new: &str) {
    let mut old_cursor = usize_from(block.old_range.start);
    let mut new_cursor = usize_from(block.new_range.start);
    for span in &block.inline {
        let old_start = usize_from(span.old_range.start);
        let old_end = usize_from(span.old_range.end);
        let new_start = usize_from(span.new_range.start);
        let new_end = usize_from(span.new_range.end);
        assert_eq!(old_start, old_cursor);
        assert_eq!(new_start, new_cursor);
        assert!(old_end >= old_start);
        assert!(new_end >= new_start);
        let old_piece = match old.get(old_start..old_end) {
            Some(piece) => piece,
            None => panic!("old inline span is not valid UTF-8 boundary"),
        };
        let new_piece = match new.get(new_start..new_end) {
            Some(piece) => piece,
            None => panic!("new inline span is not valid UTF-8 boundary"),
        };
        match span.kind {
            InlineSpanKind::Equal => assert_eq!(old_piece, new_piece),
            InlineSpanKind::Delete => assert!(new_start == new_end),
            InlineSpanKind::Insert => assert!(old_start == old_end),
            InlineSpanKind::Replace => {
                assert!(old_start < old_end && new_start < new_end);
            }
        }
        old_cursor = old_end;
        new_cursor = new_end;
    }
    assert_eq!(old_cursor, usize_from(block.old_range.end));
    assert_eq!(new_cursor, usize_from(block.new_range.end));
}

/// 模拟共享文档在基线修订上应用单事务；仅用于独立核对编辑范围与预览一致。
fn apply_transaction(local: &str, transaction: &Transaction) -> String {
    let mut text = local.to_owned();
    let mut previous_end = 0usize;
    for edit in &transaction.edits {
        let start = usize_from(edit.range.start);
        let end = usize_from(edit.range.end);
        assert!(start >= previous_end);
        previous_end = end;
    }
    for edit in transaction.edits.iter().rev() {
        let start = usize_from(edit.range.start);
        let end = usize_from(edit.range.end);
        assert!(text.is_char_boundary(start));
        assert!(text.is_char_boundary(end));
        text.replace_range(start..end, &edit.replacement);
    }
    text
}

/// 合并测试基础差异与目标绑定，避免测试直接散落重复的身份字段。
struct SampleSetup {
    outcome: DiffOutcome,
    target: MergeTarget,
}

/// 构造带两个文档身份差异的合并夹具，供确认与落盘门禁测试重复使用。
fn sample_merge_setup() -> SampleSetup {
    let document_id = DocumentId::new();
    let base_revision = DocumentRevision(9);
    let local_identity = identity("C:\\docs\\note.md", 100, 10, "local-file");
    let disk_identity = identity("C:\\docs\\note.md", 120, 20, "disk-file");
    let old = "alpha\r\nbeta\r\ngamma\r\n";
    let new = "alpha\r\nBETA\r\ngamma\r\ndelta\r\n";
    let old_snapshot = DiffSnapshot::shared(document_id, base_revision, local_identity, old);
    let new_snapshot = DiffSnapshot::plain(new).with_identity(disk_identity.clone());
    let cancellation = DiffCancellation::new();
    let outcome = match compute_diff(
        &old_snapshot,
        &new_snapshot,
        &DEFAULT_DIFF_BUDGET,
        &cancellation,
    ) {
        Ok(outcome) => outcome,
        Err(error) => panic!("sample diff failed: {error:?}"),
    };
    let target = MergeTarget {
        document_id,
        target_path: PathBuf::from("C:\\docs\\note.md"),
        base_revision,
        disk_identity,
    };
    SampleSetup { outcome, target }
}

/// 生成与夹具差异块数量匹配的全部保留传入内容的选择列表。
fn incoming_choices(outcome: &DiffOutcome) -> Vec<BlockChoice> {
    let count = match outcome.complete() {
        Some(result) => result.blocks().len(),
        None => panic!("sample diff must be complete"),
    };
    vec![BlockChoice::KeepIncoming; count]
}

/// 构造与夹具目标一致的目标观察，减少确认门禁测试的样板。
fn matching_observation(
    document_id: DocumentId,
    target_path: &Path,
    revision: DocumentRevision,
    disk_identity: &FileIdentity,
) -> TargetObservation {
    TargetObservation {
        document_id,
        target_path: target_path.to_path_buf(),
        local_revision: revision,
        disk_identity: Some(disk_identity.clone()),
    }
}

/// 待确认计划及其目标夹具；方法统一生成基线观察，减少字段组合错误。
struct SamplePlanFixture {
    target: MergeTarget,
    plan: MergePlan,
}

impl SamplePlanFixture {
    /// 按当前目标字段生成确认前观察，供失效测试基于干净观察做局部变更。
    fn matching_observation(&self) -> TargetObservation {
        matching_observation(
            self.target.document_id,
            &self.target.target_path,
            self.target.base_revision,
            &self.target.disk_identity,
        )
    }
}

/// 构造待确认计划，便于每个字段失效测试从干净状态开始。
fn prepare_sample_plan() -> SamplePlanFixture {
    let setup = sample_merge_setup();
    let choices = incoming_choices(&setup.outcome);
    let plan = match MergePlan::prepare(&setup.outcome, &choices, setup.target.clone()) {
        Ok(plan) => plan,
        Err(error) => panic!("sample plan failed: {error:?}"),
    };
    SamplePlanFixture {
        target: setup.target,
        plan,
    }
}

/// 已确认并绑定应用后修订的落盘门禁夹具及其预期观察。
struct AppliedFixture {
    applied: AppliedMerge,
    matching: TargetObservation,
}

/// 构造已确认并绑定应用后修订的落盘门禁夹具。
fn prepare_applied_fixture() -> AppliedFixture {
    let fixture = prepare_sample_plan();
    let observation = fixture.matching_observation();
    let mut plan = fixture.plan;
    let confirmed = match plan.confirm(&observation) {
        Ok(confirmed) => confirmed,
        Err(error) => panic!("sample confirmation failed: {error:?}"),
    };
    let applied_revision = DocumentRevision(fixture.target.base_revision.0 + 1);
    let applied = match confirmed.bind_applied_revision(applied_revision) {
        Ok(applied) => applied,
        Err(error) => panic!("sample applied binding failed: {error:?}"),
    };
    AppliedFixture {
        applied,
        matching: TargetObservation {
            local_revision: applied_revision,
            ..observation
        },
    }
}

/// 测试脚本化取消探针：第 `cancel_at` 次检查开始返回取消，覆盖计算中取消路径。
struct CancelAfter {
    checks: AtomicUsize,
    cancel_at: usize,
}

impl CancellationCheck for CancelAfter {
    /// 通过原子计数让取消发生在确定的检查点，避免多线程时序导致测试抖动。
    fn is_cancelled(&self) -> bool {
        let count = self.checks.fetch_add(1, Ordering::SeqCst) + 1;
        count >= self.cancel_at
    }
}

/// 相同文本必须无差异块、摘要完整且全本地选择不产生任何写回编辑。
#[test]
fn identical_text_is_noop_and_keeps_original_bytes() {
    let text = "第一行\r\nsecond\nkeep\r";
    let result = complete(run_diff(text, text));
    assert!(result.is_identical());
    assert!(result.blocks().is_empty());
    assert_eq!(result.summary().change_blocks, Some(0));
    assert_eq!(result.summary().old_bytes, text.len() as u64);
    assert_eq!(result.summary().new_bytes, text.len() as u64);
    assert_eq!(result.summary().old_lines, 3);
    assert_eq!(result.summary().new_lines, 3);
    assert_eq!(result.summary().equal_prefix_bytes, text.len() as u64);
    assert_eq!(result.summary().equal_suffix_bytes, 0);
    assert_eq!(result.next_change(None), None);
    assert_eq!(result.previous_change(None), None);
    let draft = match build_merge_draft(&result, &[]) {
        Ok(draft) => draft,
        Err(error) => panic!("empty merge draft failed: {error:?}"),
    };
    assert!(draft.is_noop());
    assert!(draft.edits.is_empty());
    assert_eq!(draft.merged_text, text);
}

/// 行差异与合并选择必须保留 CRLF、LF、混合行尾，替换单行时不改写相邻行尾。
#[test]
fn line_diff_and_merge_preserve_mixed_line_endings() {
    let old = "alpha\r\nbeta\nkeep\r\ngamma";
    let new = "alpha\r\nBETA\nkeep\r\ngamma";
    let result = complete(run_diff(old, new));
    assert_eq!(result.summary().change_blocks, Some(1));
    let block = match result.blocks().first() {
        Some(block) => block,
        None => panic!("expected one block"),
    };
    assert_eq!(block.kind, DiffBlockKind::Modified);
    let old_line_start = offset_in(old, "beta\n");
    assert_eq!(
        block.old_range,
        old_line_start as u64..(old_line_start + "beta\n".len()) as u64
    );
    assert_eq!(
        block.new_range,
        old_line_start as u64..(old_line_start + "BETA\n".len()) as u64
    );
    assert_eq!(slice(old, &block.old_range), "beta\n");
    assert_eq!(slice(new, &block.new_range), "BETA\n");
    assert_eq!(block.old_lines, 1..2);
    assert_eq!(block.new_lines, 1..2);
    assert_inline_covers(block, old, new);
    let draft = match build_merge_draft(&result, &[BlockChoice::KeepIncoming]) {
        Ok(draft) => draft,
        Err(error) => panic!("merge draft failed: {error:?}"),
    };
    assert_eq!(draft.merged_text, new);
    assert_eq!(draft.edits.len(), 1);
    let edit = match draft.edits.first() {
        Some(edit) => edit,
        None => panic!("expected one edit"),
    };
    assert_eq!(edit.range, block.old_range);
    assert_eq!(&*edit.replacement, "BETA\n");
    let transaction = draft.transaction(DocumentRevision(3));
    assert_eq!(transaction.base_revision, DocumentRevision(3));
    assert_eq!(apply_transaction(old, &transaction), new);
}

/// 仅行尾变化也必须成为可比较差异，选择任一侧都保持该侧原始终止符字节。
#[test]
fn line_ending_only_change_preserves_selected_ending() {
    let old = "a\r\nb\r\n";
    let new = "a\nb\r\n";
    let result = complete(run_diff(old, new));
    assert_eq!(result.blocks().len(), 1);
    let block = match result.blocks().first() {
        Some(block) => block,
        None => panic!("expected block"),
    };
    assert_eq!(block.kind, DiffBlockKind::Modified);
    assert_eq!(slice(old, &block.old_range), "a\r\n");
    assert_eq!(slice(new, &block.new_range), "a\n");
    assert_inline_covers(block, old, new);
    let keep_local = match build_merge_draft(&result, &[BlockChoice::KeepLocal]) {
        Ok(draft) => draft,
        Err(error) => panic!("keep local failed: {error:?}"),
    };
    assert!(keep_local.is_noop());
    assert_eq!(keep_local.merged_text, old);
    let keep_incoming = match build_merge_draft(&result, &[BlockChoice::KeepIncoming]) {
        Ok(draft) => draft,
        Err(error) => panic!("keep incoming failed: {error:?}"),
    };
    assert_eq!(keep_incoming.merged_text, new);
    assert_eq!(keep_incoming.edits.len(), 1);
    assert_eq!(
        &*match keep_incoming.edits.first() {
            Some(edit) => edit.replacement.clone(),
            None => panic!("expected edit"),
        },
        "a\n"
    );
    let keep_both = match build_merge_draft(&result, &[BlockChoice::KeepBoth]) {
        Ok(draft) => draft,
        Err(error) => panic!("keep both failed: {error:?}"),
    };
    assert_eq!(keep_both.merged_text, "a\r\na\nb\r\n");
}

/// 英文词级差异按词与标点切分并保留未变上下文，而不是把整行标为替换。
#[test]
fn word_diff_highlights_changed_words_inside_line() {
    let old = "The quick brown fox jumps.\r\n";
    let new = "The quick red fox leaps!\r\n";
    let result = complete(run_diff(old, new));
    let block = match result.blocks().first() {
        Some(block) => block,
        None => panic!("expected block"),
    };
    assert_eq!(block.kind, DiffBlockKind::Modified);
    assert_inline_covers(block, old, new);
    let spans = inline_texts(block, old, new);
    let equal_texts: Vec<&str> = spans
        .iter()
        .filter(|(kind, _, _)| *kind == InlineSpanKind::Equal)
        .map(|(_, old_text, _)| old_text.as_str())
        .collect();
    assert!(equal_texts.contains(&"The quick "));
    assert!(equal_texts.contains(&" fox "));
    let changed: Vec<(&str, &str)> = spans
        .iter()
        .filter(|(kind, _, _)| *kind == InlineSpanKind::Replace)
        .map(|(_, old_text, new_text)| (old_text.as_str(), new_text.as_str()))
        .collect();
    assert!(changed.contains(&("brown", "red")));
    assert!(
        changed
            .iter()
            .any(|(old_text, new_text)| old_text.starts_with("jumps")
                && new_text.starts_with("leaps"))
    );
    assert!(changed.iter().all(|(old_text, new_text)| {
        !old_text.contains("The quick") && !new_text.contains("The quick")
    }));
}

/// 中文连续文本必须按字符切分并高亮实际变化字符，同时保留相同前缀和英文词。
#[test]
fn chinese_diff_highlights_character_level_changes() {
    let old = "你好世界，欢迎使用 GMark 文档对比。\r\n";
    let new = "你好朋友，欢迎使用 GMark 文档比较。\r\n";
    let result = complete(run_diff(old, new));
    let block = match result.blocks().first() {
        Some(block) => block,
        None => panic!("expected block"),
    };
    assert_inline_covers(block, old, new);
    let spans = inline_texts(block, old, new);
    let changed: Vec<(&str, &str)> = spans
        .iter()
        .filter(|(kind, _, _)| *kind == InlineSpanKind::Replace)
        .map(|(_, old_text, new_text)| (old_text.as_str(), new_text.as_str()))
        .collect();
    assert!(changed.contains(&("世界", "朋友")));
    // “对比”与“比较”共享“比”字；字符级差异应只删除/插入不同字而不是整词改写。
    assert!(spans.iter().any(|(kind, old_text, new_text)| {
        *kind == InlineSpanKind::Delete && old_text == "对" && new_text.is_empty()
    }));
    assert!(spans.iter().any(|(kind, old_text, new_text)| {
        *kind == InlineSpanKind::Insert && old_text.is_empty() && new_text == "较"
    }));
    let equal_texts: Vec<&str> = spans
        .iter()
        .filter(|(kind, _, _)| *kind == InlineSpanKind::Equal)
        .map(|(_, old_text, _)| old_text.as_str())
        .collect();
    assert!(equal_texts.contains(&"你好"));
    assert!(equal_texts.iter().any(|text| text.contains("GMark")));
    assert!(equal_texts.contains(&"比"));
    assert!(
        changed
            .iter()
            .all(|(old_text, _)| old_text.len() <= "世界".len())
    );

    let single_old = "你好世界";
    let single_new = "你好世纪";
    let single = complete(run_diff(single_old, single_new));
    let single_block = match single.blocks().first() {
        Some(block) => block,
        None => panic!("expected block"),
    };
    let single_spans = inline_texts(single_block, single_old, single_new);
    let single_changed: Vec<(&str, &str)> = single_spans
        .iter()
        .filter(|(kind, _, _)| *kind == InlineSpanKind::Replace)
        .map(|(_, old_text, new_text)| (old_text.as_str(), new_text.as_str()))
        .collect();
    assert!(single_changed.contains(&("界", "纪")));
    assert!(
        single_changed.iter().all(
            |(old_text, new_text)| old_text.len() == "界".len() && new_text.len() == "纪".len()
        )
    );
}

/// 多块差异的导航、块类型与行/字节范围应精确对应插入、删除和修改。
#[test]
fn blocks_navigation_and_insert_modify_ranges() {
    let old = "a\nb\nc\nd\ne\n";
    let new = "a\nB\nc\nadded\nd\nE\n";
    let result = complete(run_diff(old, new));
    assert_eq!(result.blocks().len(), 3);
    assert_eq!(result.next_change(None), Some(0));
    assert_eq!(result.next_change(Some(0)), Some(1));
    assert_eq!(result.next_change(Some(1)), Some(2));
    assert_eq!(result.next_change(Some(2)), None);
    assert_eq!(result.previous_change(None), Some(2));
    assert_eq!(result.previous_change(Some(2)), Some(1));
    assert_eq!(result.previous_change(Some(1)), Some(0));
    assert_eq!(result.previous_change(Some(0)), None);

    let first = match result.blocks().first() {
        Some(block) => block,
        None => panic!("missing block 0"),
    };
    let second = match result.blocks().get(1) {
        Some(block) => block,
        None => panic!("missing block 1"),
    };
    let third = match result.blocks().get(2) {
        Some(block) => block,
        None => panic!("missing block 2"),
    };
    assert_eq!(first.index, 0);
    assert_eq!(first.kind, DiffBlockKind::Modified);
    assert_eq!(slice(old, &first.old_range), "b\n");
    assert_eq!(slice(new, &first.new_range), "B\n");
    assert_eq!(first.old_lines, 1..2);
    assert_eq!(first.new_lines, 1..2);

    assert_eq!(second.index, 1);
    assert_eq!(second.kind, DiffBlockKind::Inserted);
    assert_eq!(slice(old, &second.old_range), "");
    assert_eq!(slice(new, &second.new_range), "added\n");
    assert_eq!(second.old_lines, 3..3);
    assert_eq!(second.new_lines, 3..4);
    assert_eq!(second.inline.len(), 1);
    assert_eq!(
        second.inline.first().map(|span| span.kind),
        Some(InlineSpanKind::Insert)
    );

    assert_eq!(third.index, 2);
    assert_eq!(third.kind, DiffBlockKind::Modified);
    assert_eq!(slice(old, &third.old_range), "e\n");
    assert_eq!(slice(new, &third.new_range), "E\n");
    assert_inline_covers(first, old, new);
    assert_inline_covers(third, old, new);
}

/// 纯删除块在旧侧携带完整删除范围和行范围，在新侧落在删除点空范围。
#[test]
fn deleted_block_has_empty_new_range_at_boundary() {
    let old = "a\r\nb\r\nc";
    let new = "a\r\nc";
    let result = complete(run_diff(old, new));
    assert_eq!(result.blocks().len(), 1);
    let block = match result.blocks().first() {
        Some(block) => block,
        None => panic!("expected delete block"),
    };
    assert_eq!(block.kind, DiffBlockKind::Deleted);
    assert_eq!(slice(old, &block.old_range), "b\r\n");
    assert_eq!(slice(new, &block.new_range), "");
    assert_eq!(block.old_lines, 1..2);
    assert_eq!(block.new_lines, 1..1);
    assert_eq!(
        block.inline.first().map(|span| span.kind),
        Some(InlineSpanKind::Delete)
    );
    let draft = match build_merge_draft(&result, &[BlockChoice::KeepIncoming]) {
        Ok(draft) => draft,
        Err(error) => panic!("delete merge failed: {error:?}"),
    };
    assert_eq!(draft.merged_text, new);
    assert_eq!(draft.edits.len(), 1);
}

/// 按块选择本地、传入或两者时，只生成变化块的最小编辑且不发明分隔符。
#[test]
fn block_selection_builds_minimal_preview_without_touching_equal_source() {
    let old = "a\r\nb\nc\rd";
    let new = "a\r\nB\nc\rD";
    let result = complete(run_diff(old, new));
    assert_eq!(result.blocks().len(), 2);
    let mixed = match build_merge_draft(
        &result,
        &[BlockChoice::KeepLocal, BlockChoice::KeepIncoming],
    ) {
        Ok(draft) => draft,
        Err(error) => panic!("mixed merge failed: {error:?}"),
    };
    assert_eq!(mixed.merged_text, "a\r\nb\nc\rD");
    assert_eq!(mixed.edits.len(), 1);
    let d_block = match result.blocks().get(1) {
        Some(block) => block,
        None => panic!("missing second block"),
    };
    let edit = match mixed.edits.first() {
        Some(edit) => edit,
        None => panic!("expected edit"),
    };
    assert_eq!(edit.range, d_block.old_range);
    assert_eq!(&*edit.replacement, "D");

    let reversed = match build_merge_draft(
        &result,
        &[BlockChoice::KeepIncoming, BlockChoice::KeepLocal],
    ) {
        Ok(draft) => draft,
        Err(error) => panic!("reversed merge failed: {error:?}"),
    };
    assert_eq!(reversed.merged_text, "a\r\nB\nc\rd");

    let both = match build_merge_draft(&result, &[BlockChoice::KeepBoth, BlockChoice::KeepBoth]) {
        Ok(draft) => draft,
        Err(error) => panic!("both merge failed: {error:?}"),
    };
    assert_eq!(both.merged_text, "a\r\nb\nB\nc\rdD");
    assert_eq!(both.edits.len(), 2);

    let mismatch = build_merge_draft(&result, &[BlockChoice::KeepLocal]);
    assert_eq!(
        mismatch,
        Err(MergeError::ChoiceCountMismatch {
            expected: 2,
            actual: 1
        })
    );
}

/// 共享文档合并计划要绑定原快照与目标身份，确认后产出单事务与可用的选区映射。
#[test]
fn merge_plan_confirms_single_transaction_and_maps_selection() {
    let document_id = DocumentId::new();
    let base_revision = DocumentRevision(41);
    let local_identity = identity("C:\\docs\\note.md", 90, 1, "local");
    let disk_identity = identity("C:\\docs\\note.md", 95, 2, "disk");
    let old = "head\r\nold one\r\nkeep\r\nold two\r\ntail\r\n";
    let new = "head\r\nnewer\r\nkeep\r\nnew two\r\ntail\r\n";
    let old_snapshot = DiffSnapshot::shared(document_id, base_revision, local_identity, old);
    let new_snapshot = DiffSnapshot::plain(new).with_identity(disk_identity.clone());
    let cancellation = DiffCancellation::new();
    let outcome = match compute_diff(
        &old_snapshot,
        &new_snapshot,
        &DEFAULT_DIFF_BUDGET,
        &cancellation,
    ) {
        Ok(outcome) => outcome,
        Err(error) => panic!("diff failed: {error:?}"),
    };
    let result = match outcome.complete() {
        Some(result) => result,
        None => panic!("expected complete result"),
    };
    assert_eq!(result.blocks().len(), 2);
    let target = MergeTarget {
        document_id,
        target_path: PathBuf::from("C:\\docs\\note.md"),
        base_revision,
        disk_identity: disk_identity.clone(),
    };
    let choices = [BlockChoice::KeepIncoming, BlockChoice::KeepLocal];
    let mut plan = match MergePlan::prepare(&outcome, &choices, target.clone()) {
        Ok(plan) => plan,
        Err(error) => panic!("plan failed: {error:?}"),
    };
    assert_eq!(
        plan.preview_text(),
        "head\r\nnewer\r\nkeep\r\nold two\r\ntail\r\n"
    );
    assert_eq!(plan.draft().merged_text, plan.preview_text());
    assert_eq!(plan.target(), &target);
    let observation = matching_observation(
        document_id,
        &target.target_path,
        base_revision,
        &disk_identity,
    );
    let confirmed = match plan.confirm(&observation) {
        Ok(confirmed) => confirmed,
        Err(error) => panic!("confirm failed: {error:?}"),
    };
    assert_eq!(confirmed.transaction().base_revision, base_revision);
    assert_eq!(confirmed.transaction().edits, confirmed.draft().edits);
    assert_eq!(confirmed.transaction().edits.len(), 1);
    let edit = match confirmed.transaction().edits.first() {
        Some(edit) => edit,
        None => panic!("expected edit"),
    };
    let old_start = offset_in(old, "old one\r\n");
    assert_eq!(
        edit.range,
        old_start as u64..(old_start + "old one\r\n".len()) as u64
    );
    assert_eq!(&*edit.replacement, "newer\r\n");
    assert_eq!(
        apply_transaction(old, confirmed.transaction()),
        confirmed.draft().merged_text
    );
    assert_eq!(
        confirmed.draft().merged_text,
        "head\r\nnewer\r\nkeep\r\nold two\r\ntail\r\n"
    );
    assert!(!confirmed.draft().merged_text.contains("new two"));
    assert_eq!(confirmed.mutation_map().edits().len(), 1);
    assert_eq!(confirmed.mutation_map().edits()[0].range, edit.range);
    assert_eq!(
        confirmed.mutation_map().edits()[0].replacement_len,
        edit.replacement.len() as u64
    );

    let head_anchor = SourceAnchor::new(2, SourceAffinity::Before);
    let mapped_head = confirmed.mutation_map().map_anchor(head_anchor);
    assert_eq!(mapped_head, head_anchor);

    let inside_old = SourceAnchor::new(old_start as u64 + 2, SourceAffinity::Before);
    let inside_new = SourceAnchor::new(old_start as u64 + 2, SourceAffinity::After);
    let mapped_before = confirmed.mutation_map().map_anchor(inside_old);
    let mapped_after = confirmed.mutation_map().map_anchor(inside_new);
    assert_eq!(mapped_before.byte_offset, old_start as u64);
    assert_eq!(
        mapped_after.byte_offset,
        old_start as u64 + "newer\r\n".len() as u64
    );

    let tail_old = offset_in(old, "tail\r\n") as u64;
    let tail_new = offset_in(&confirmed.draft().merged_text, "tail\r\n") as u64;
    let selection = SourceSelection::from_range(0..old.len() as u64, false);
    let mapped_selection = confirmed.map_selection(selection);
    assert_eq!(mapped_selection.range().start, 0);
    assert_eq!(
        mapped_selection.range().end,
        confirmed.draft().merged_text.len() as u64
    );
    let tail_anchor = SourceAnchor::new(tail_old, SourceAffinity::Before);
    assert_eq!(
        confirmed.mutation_map().map_anchor(tail_anchor).byte_offset,
        tail_new
    );
}

/// 预算耗尽、编辑距离超限、输入规模或 token 超限都必须降级为有界只读摘要且不能合并。
#[test]
fn budget_overrun_degrades_to_bounded_readonly_summary() {
    let old = "a\nb\nc\nd\ne\n";
    let new = "a\nB\nc\nD\ne\n";

    let work_budget = DiffBudget {
        max_work: 3,
        max_summary_excerpt_bytes: 3,
        ..DiffBudget::default()
    };
    let degraded_work = degraded(run_diff_with_budget(old, new, &work_budget));
    assert_eq!(
        degraded_work.reason(),
        DiffDegradeReason::WorkBudgetExceeded
    );
    assert_eq!(degraded_work.summary().old_bytes, old.len() as u64);
    assert_eq!(degraded_work.summary().new_bytes, new.len() as u64);
    assert_eq!(degraded_work.summary().old_lines, 5);
    assert_eq!(degraded_work.summary().new_lines, 5);
    assert_eq!(degraded_work.summary().equal_prefix_bytes, 2);
    assert_eq!(degraded_work.summary().equal_suffix_bytes, 3);
    assert_eq!(degraded_work.summary().change_blocks, None);
    assert!(degraded_work.excerpts().len() <= 1);
    for excerpt in degraded_work.excerpts() {
        assert!(excerpt.old_text.len() <= 3);
        assert!(excerpt.new_text.len() <= 3);
        assert!(excerpt.old_line >= 1);
    }
    let outcome = DiffOutcome::Degraded(degraded_work.clone());
    assert!(outcome.is_readonly());
    assert!(outcome.complete().is_none());
    assert!(outcome.degraded().is_some());
    assert_eq!(outcome.old_snapshot().text.as_ref(), old);
    assert_eq!(outcome.new_snapshot().text.as_ref(), new);
    assert_eq!(outcome.summary(), degraded_work.summary());
    assert_eq!(degraded_work.old_snapshot().text.as_ref(), old);
    assert_eq!(degraded_work.new_snapshot().text.as_ref(), new);
    let setup = sample_merge_setup();
    assert_eq!(
        MergePlan::prepare(&outcome, &[], setup.target).err(),
        Some(MergeError::ReadOnlyDiff)
    );

    let distance_budget = DiffBudget {
        max_edit_distance: 0,
        ..DiffBudget::default()
    };
    let degraded_distance = degraded(run_diff_with_budget("a\nb\n", "a\nB\n", &distance_budget));
    assert_eq!(
        degraded_distance.reason(),
        DiffDegradeReason::EditDistanceExceeded
    );
    assert_eq!(degraded_distance.summary().change_blocks, None);

    let blocks_budget = DiffBudget {
        max_blocks: 0,
        ..DiffBudget::default()
    };
    let degraded_blocks = degraded(run_diff_with_budget("a\nb\n", "a\nB\n", &blocks_budget));
    assert_eq!(degraded_blocks.reason(), DiffDegradeReason::TooManyBlocks);
    assert_eq!(degraded_blocks.summary().change_blocks, None);

    let bytes_budget = DiffBudget {
        max_input_bytes_per_side: 4,
        max_summary_items: 0,
        ..DiffBudget::default()
    };
    let degraded_bytes = degraded(run_diff_with_budget("12345", "1234", &bytes_budget));
    assert_eq!(degraded_bytes.reason(), DiffDegradeReason::InputTooLarge);
    assert_eq!(degraded_bytes.summary().old_bytes, 5);
    assert_eq!(degraded_bytes.summary().new_bytes, 4);
    assert_eq!(degraded_bytes.summary().old_lines, 1);
    assert_eq!(degraded_bytes.summary().new_lines, 1);
    assert!(degraded_bytes.excerpts().is_empty());

    let lines_budget = DiffBudget {
        max_input_lines_per_side: 1,
        ..DiffBudget::default()
    };
    let degraded_lines = degraded(run_diff_with_budget("a\nb\n", "a\n", &lines_budget));
    assert_eq!(
        degraded_lines.reason(),
        DiffDegradeReason::TooManyInputLines
    );
    assert_eq!(degraded_lines.summary().old_lines, 2);
    assert_eq!(degraded_lines.summary().new_lines, 1);

    let token_budget = DiffBudget {
        max_inline_tokens_per_block: 2,
        ..DiffBudget::default()
    };
    let degraded_tokens = degraded(run_diff_with_budget(
        "abcdefghij\n",
        "ABCDEFGHIJ\n",
        &token_budget,
    ));
    assert_eq!(
        degraded_tokens.reason(),
        DiffDegradeReason::InlineTokensExceeded
    );
    assert!(degraded_tokens.excerpts().len() <= 1);
}

/// 取消检查必须优先于降级摘要，预取消、计算中取消和摘要扫描取消都返回取消错误。
#[test]
fn cancellation_aborts_without_partial_or_degraded_result() {
    let cancellation = DiffCancellation::new();
    cancellation.cancel();
    assert!(cancellation.is_cancelled());
    let pre_cancelled = compute_diff(
        &DiffSnapshot::plain("a\nb\n"),
        &DiffSnapshot::plain("a\nB\n"),
        &DEFAULT_DIFF_BUDGET,
        &cancellation,
    );
    assert_eq!(pre_cancelled, Err(DiffError::Cancelled));

    let immediate = CancelAfter {
        checks: AtomicUsize::new(0),
        cancel_at: 1,
    };
    let immediate_result = compute_diff(
        &DiffSnapshot::plain("a\nb\n"),
        &DiffSnapshot::plain("a\nB\n"),
        &DEFAULT_DIFF_BUDGET,
        &immediate,
    );
    assert_eq!(immediate_result, Err(DiffError::Cancelled));

    let mid_run = CancelAfter {
        checks: AtomicUsize::new(0),
        cancel_at: 5,
    };
    let mid_result = compute_diff(
        &DiffSnapshot::plain("a\nb\nc\nd\n"),
        &DiffSnapshot::plain("a\nB\nc\nD\n"),
        &DEFAULT_DIFF_BUDGET,
        &mid_run,
    );
    assert_eq!(mid_result, Err(DiffError::Cancelled));
    assert!(mid_run.checks.load(Ordering::SeqCst) >= 5);

    let during_summary = CancelAfter {
        checks: AtomicUsize::new(0),
        cancel_at: 3,
    };
    let budget = DiffBudget {
        max_input_bytes_per_side: 1,
        ..DiffBudget::default()
    };
    let summary_result = compute_diff(
        &DiffSnapshot::plain("ab"),
        &DiffSnapshot::plain("cd"),
        &budget,
        &during_summary,
    );
    assert_eq!(summary_result, Err(DiffError::Cancelled));
}

/// 构造计划前必须拒绝本地文档、修订、缺失身份或外部身份与目标不匹配的快照。
#[test]
fn merge_plan_rejects_snapshot_identity_mismatches() {
    let setup = sample_merge_setup();
    let outcome = setup.outcome;
    let target = setup.target;
    let choices = incoming_choices(&outcome);
    let mut wrong_document = target.clone();
    wrong_document.document_id = DocumentId::new();
    assert_eq!(
        MergePlan::prepare(&outcome, &choices, wrong_document).err(),
        Some(MergeError::LocalDocumentMismatch)
    );
    let mut wrong_revision = target.clone();
    wrong_revision.base_revision = DocumentRevision(target.base_revision.0 + 1);
    assert_eq!(
        MergePlan::prepare(&outcome, &choices, wrong_revision).err(),
        Some(MergeError::LocalRevisionMismatch)
    );
    let mut wrong_incoming = target.clone();
    wrong_incoming.disk_identity = identity("C:\\docs\\note.md", 121, 20, "disk-file");
    assert_eq!(
        MergePlan::prepare(&outcome, &choices, wrong_incoming).err(),
        Some(MergeError::IncomingIdentityMismatch)
    );

    let document_id = DocumentId::new();
    let revision = DocumentRevision(5);
    let disk_identity = identity("C:\\docs\\note.md", 12, 2, "disk");
    let old_without_identity = DiffSnapshot {
        text: Arc::from("old\r\n"),
        document_id: Some(document_id),
        revision: Some(revision),
        identity: None,
    };
    let new_with_identity = DiffSnapshot::plain("new\r\n").with_identity(disk_identity.clone());
    let cancellation = DiffCancellation::new();
    let outcome_without_identity = match compute_diff(
        &old_without_identity,
        &new_with_identity,
        &DEFAULT_DIFF_BUDGET,
        &cancellation,
    ) {
        Ok(outcome) => outcome,
        Err(error) => panic!("diff failed: {error:?}"),
    };
    let target_without_identity = MergeTarget {
        document_id,
        target_path: PathBuf::from("C:\\docs\\note.md"),
        base_revision: revision,
        disk_identity,
    };
    assert_eq!(
        MergePlan::prepare(
            &outcome_without_identity,
            &[BlockChoice::KeepIncoming],
            target_without_identity,
        )
        .err(),
        Some(MergeError::SnapshotIdentityMissing)
    );
}

/// 确认前复核文档、路径、本地修订与磁盘身份；任一变化拒绝并使旧计划永久失效。
#[test]
fn merge_confirmation_rejects_stale_target_and_requires_reconfirmation() {
    type Mutation = fn(&mut TargetObservation);
    let cases: [(&str, Mutation, TargetChanges); 4] = [
        (
            "document",
            |observation| observation.document_id = DocumentId::new(),
            TargetChanges {
                document_changed: true,
                ..TargetChanges::default()
            },
        ),
        (
            "path",
            |observation| observation.target_path = PathBuf::from("C:\\docs\\other.md"),
            TargetChanges {
                path_changed: true,
                ..TargetChanges::default()
            },
        ),
        (
            "revision",
            |observation| observation.local_revision = DocumentRevision(999),
            TargetChanges {
                revision_changed: true,
                ..TargetChanges::default()
            },
        ),
        (
            "disk",
            |observation| observation.disk_identity = None,
            TargetChanges {
                disk_identity_changed: true,
                ..TargetChanges::default()
            },
        ),
    ];
    for (_name, mutate, expected_changes) in cases {
        let mut fixture = prepare_sample_plan();
        let plan_matching = fixture.matching_observation();
        let mut stale = plan_matching.clone();
        mutate(&mut stale);
        let before = fixture.plan.clone();
        let failure = fixture.plan.confirm(&stale);
        match failure {
            Err(MergeError::TargetChanged(changes)) => {
                assert_eq!(changes, expected_changes);
                assert!(changes.any());
                assert!(!changes.unchanged());
            }
            other => panic!("unexpected stale result: {other:?}"),
        }
        assert!(!before.is_invalidated());
        assert!(fixture.plan.is_invalidated());
        assert_eq!(
            fixture.plan.confirm(&plan_matching).err(),
            Some(MergeError::ReconfirmationRequired)
        );
    }

    let mut fresh_fixture = prepare_sample_plan();
    let fresh_matching = fresh_fixture.matching_observation();
    let mut altered_disk = fresh_fixture.target.disk_identity.clone();
    altered_disk.len += 1;
    let mut disk_changed = fresh_matching.clone();
    disk_changed.disk_identity = Some(altered_disk);
    match fresh_fixture.plan.confirm(&disk_changed) {
        Err(MergeError::TargetChanged(changes)) => {
            assert!(changes.disk_identity_changed);
            assert!(!changes.document_changed);
            assert!(!changes.path_changed);
            assert!(!changes.revision_changed);
        }
        other => panic!("unexpected disk change result: {other:?}"),
    }
    assert_eq!(
        fresh_fixture.plan.confirm(&fresh_matching).err(),
        Some(MergeError::ReconfirmationRequired)
    );
}

/// 应用后修订必须前进；落盘前门禁复用同一目标字段校验并在失效后拒绝重复放行。
#[test]
fn applied_merge_gate_rechecks_revision_and_target_before_disk_write() {
    let mut fixture = prepare_applied_fixture();
    let applied_revision = fixture.matching.local_revision;
    let target_path = fixture.matching.target_path.clone();
    assert_eq!(fixture.applied.applied_revision(), applied_revision);
    assert_eq!(fixture.applied.target().target_path, target_path);
    assert_eq!(
        fixture
            .applied
            .validate_before_disk_write(&fixture.matching),
        Ok(())
    );
    assert_eq!(
        fixture
            .applied
            .validate_before_disk_write(&fixture.matching),
        Ok(())
    );

    let mut invalid_fixture = prepare_sample_plan();
    let base_observation = invalid_fixture.matching_observation();
    let invalid_base = invalid_fixture.target.base_revision;
    let confirmed = match invalid_fixture.plan.confirm(&base_observation) {
        Ok(confirmed) => confirmed,
        Err(error) => panic!("confirm failed: {error:?}"),
    };
    assert_eq!(
        confirmed.bind_applied_revision(invalid_base).err(),
        Some(MergeError::UnexpectedAppliedRevision {
            expected: DocumentRevision(invalid_base.0 + 1),
            actual: invalid_base,
        })
    );
    assert_eq!(
        confirmed.bind_applied_revision(DocumentRevision(0)).err(),
        Some(MergeError::UnexpectedAppliedRevision {
            expected: DocumentRevision(invalid_base.0 + 1),
            actual: DocumentRevision(0),
        })
    );
    assert_eq!(
        confirmed
            .bind_applied_revision(DocumentRevision(invalid_base.0 + 2))
            .err(),
        Some(MergeError::UnexpectedAppliedRevision {
            expected: DocumentRevision(invalid_base.0 + 1),
            actual: DocumentRevision(invalid_base.0 + 2),
        })
    );

    let mut newer_fixture = prepare_sample_plan();
    let newer_base_observation = newer_fixture.matching_observation();
    let newer_base = newer_fixture.target.base_revision;
    let newer_confirmed = match newer_fixture.plan.confirm(&newer_base_observation) {
        Ok(confirmed) => confirmed,
        Err(error) => panic!("confirm failed: {error:?}"),
    };
    let next_revision = DocumentRevision(newer_base.0 + 1);
    let mut newer_applied = match newer_confirmed.bind_applied_revision(next_revision) {
        Ok(applied) => applied,
        Err(error) => panic!("bind applied failed: {error:?}"),
    };
    let newer_matching = TargetObservation {
        local_revision: next_revision,
        ..newer_fixture.matching_observation()
    };
    assert_eq!(
        newer_applied.validate_before_disk_write(&newer_matching),
        Ok(())
    );

    type ObservationMutation = fn(&mut TargetObservation);
    type ObservationCase = (&'static str, ObservationMutation, TargetChanges);
    let cases: [ObservationCase; 4] = [
        (
            "document",
            |observation| observation.document_id = DocumentId::new(),
            TargetChanges {
                document_changed: true,
                ..TargetChanges::default()
            },
        ),
        (
            "path",
            |observation| observation.target_path = PathBuf::from("C:\\docs\\other.md"),
            TargetChanges {
                path_changed: true,
                ..TargetChanges::default()
            },
        ),
        (
            "revision",
            |observation| observation.local_revision = DocumentRevision(99),
            TargetChanges {
                revision_changed: true,
                ..TargetChanges::default()
            },
        ),
        (
            "disk",
            |observation| observation.disk_identity = None,
            TargetChanges {
                disk_identity_changed: true,
                ..TargetChanges::default()
            },
        ),
    ];
    for (_name, mutate, expected_changes) in cases {
        let fixture = prepare_applied_fixture();
        let mut candidate = fixture.applied;
        let matching_candidate = fixture.matching;
        assert_eq!(
            candidate.validate_before_disk_write(&matching_candidate),
            Ok(())
        );
        let mut stale = matching_candidate.clone();
        mutate(&mut stale);
        match candidate.validate_before_disk_write(&stale) {
            Err(MergeError::TargetChanged(changes)) => assert_eq!(changes, expected_changes),
            other => panic!("unexpected write gate result: {other:?}"),
        }
        assert!(candidate.is_invalidated());
        assert_eq!(
            candidate.validate_before_disk_write(&matching_candidate),
            Err(MergeError::ReconfirmationRequired)
        );
    }
}

/// 手工构造损坏的差异块时，保守合并校验必须拒绝而不是重写未编辑源码。
#[test]
fn conservative_merge_rejects_equal_region_mismatch_and_invalid_boundaries() {
    let summary = DiffSummary {
        old_bytes: 4,
        new_bytes: 4,
        old_lines: 1,
        new_lines: 1,
        equal_prefix_bytes: 0,
        equal_suffix_bytes: 0,
        change_blocks: Some(1),
    };
    let mismatched = DiffResult {
        blocks: vec![DiffBlock {
            index: 0,
            kind: DiffBlockKind::Modified,
            old_range: 2..4,
            new_range: 2..4,
            old_lines: 0..1,
            new_lines: 0..1,
            inline: Vec::new(),
        }],
        summary: summary.clone(),
        old_snapshot: DiffSnapshot::plain("aaa\n"),
        new_snapshot: DiffSnapshot::plain("bbb\n"),
    };
    assert!(matches!(
        build_merge_draft(&mismatched, &[BlockChoice::KeepIncoming]),
        Err(MergeError::UnsafeMerge(_))
    ));

    let invalid_boundary = DiffResult {
        blocks: vec![DiffBlock {
            index: 0,
            kind: DiffBlockKind::Modified,
            old_range: 1..2,
            new_range: 0..1,
            old_lines: 0..1,
            new_lines: 0..1,
            inline: Vec::new(),
        }],
        summary,
        old_snapshot: DiffSnapshot::plain("é"),
        new_snapshot: DiffSnapshot::plain("x"),
    };
    assert!(matches!(
        build_merge_draft(&invalid_boundary, &[BlockChoice::KeepIncoming]),
        Err(MergeError::UnsafeMerge(_))
    ));
}

/// 从差异结果与目标构造审阅捕获上下文，测试三种场景共用同一审阅状态机。
fn capture_for_outcome(
    outcome: &DiffOutcome,
    scenario: DiffScenario,
    target: Option<MergeTarget>,
) -> DiffCapture {
    let (old, new) = match outcome {
        DiffOutcome::Complete(result) => {
            (result.old_snapshot().clone(), result.new_snapshot().clone())
        }
        DiffOutcome::Degraded(degraded) => (
            degraded.old_snapshot().clone(),
            degraded.new_snapshot().clone(),
        ),
    };
    DiffCapture {
        scenario,
        document_id: target.as_ref().map(|target| target.document_id),
        target_path: target.as_ref().map(|target| target.target_path.clone()),
        old,
        new,
        target,
        oversize: None,
    }
}

/// 无变化选择不能生成已应用修订；显式覆盖门禁仍按基线修订验证并可被二次变化失效。
#[test]
fn noop_selection_rejects_applied_binding_and_guards_explicit_write() {
    let setup = sample_merge_setup();
    let result = match &setup.outcome {
        DiffOutcome::Complete(result) => result,
        DiffOutcome::Degraded(_) => panic!("expected complete"),
    };
    let block_count = result.blocks().len();
    let target = setup.target.clone();
    let old_snapshot = result.old_snapshot().clone();
    let new_snapshot = result.new_snapshot().clone();
    let capture = DiffCapture {
        scenario: DiffScenario::ExternalConflict,
        document_id: Some(target.document_id),
        target_path: Some(target.target_path.clone()),
        old: old_snapshot,
        new: new_snapshot,
        target: Some(target.clone()),
        oversize: None,
    };
    let review = DiffReview::new(capture, setup.outcome);
    assert!(!review.is_readonly());
    assert_eq!(review.choices(), &vec![BlockChoice::KeepLocal; block_count]);
    assert!(!review.has_changes());
    let mut plan = match MergePlan::prepare(review.outcome(), review.choices(), target.clone()) {
        Ok(plan) => plan,
        Err(error) => panic!("plan failed: {error:?}"),
    };
    let observation = matching_observation(
        target.document_id,
        &target.target_path,
        target.base_revision,
        &target.disk_identity,
    );
    let confirmed = match plan.confirm(&observation) {
        Ok(confirmed) => confirmed,
        Err(error) => panic!("confirm failed: {error:?}"),
    };
    assert!(confirmed.is_noop());
    assert_eq!(confirmed.expected_applied_revision(), Ok(None));
    assert_eq!(
        confirmed
            .bind_applied_revision(DocumentRevision(target.base_revision.0 + 1))
            .err(),
        Some(MergeError::NoChangesToApply)
    );

    let mut review = DiffReview::new(
        capture_for_outcome(
            review.outcome(),
            DiffScenario::ExternalConflict,
            Some(target.clone()),
        ),
        review.outcome().clone(),
    );
    assert_eq!(review.validate_before_disk_write(&observation), Ok(()));
    let mut changed = observation.clone();
    changed.disk_identity = None;
    assert!(matches!(
        review.validate_before_disk_write(&changed),
        Err(MergeError::TargetChanged(_))
    ));
    assert!(review.is_invalidated());
    assert_eq!(
        review.validate_before_disk_write(&observation),
        Err(MergeError::ReconfirmationRequired)
    );
}

/// 交互审阅默认不覆盖、支持块导航与选择、精确修订绑定并在写入前二次复核。
#[test]
fn diff_review_navigation_apply_and_write_gate_are_shared() {
    let setup = sample_merge_setup();
    let target = setup.target.clone();
    let capture = capture_for_outcome(
        &setup.outcome,
        DiffScenario::ExternalConflict,
        Some(target.clone()),
    );
    let mut review = DiffReview::new(capture, setup.outcome);
    assert_eq!(review.block_count(), 2);
    assert_eq!(review.active_index(), Some(0));
    assert!(review.next_block() == Some(1));
    assert_eq!(review.active_index(), Some(1));
    assert_eq!(review.next_block(), None);
    assert_eq!(review.previous_block(), Some(0));
    assert!(review.set_active_choice(BlockChoice::KeepIncoming));
    assert!(review.is_preview_pending());
    assert!(review.preview_text().is_none());
    install_preview_now(&mut review);
    assert!(review.has_changes());
    assert!(review.preview_text().is_some());
    assert_eq!(review.choice(0), Some(BlockChoice::KeepIncoming));
    let observation = matching_observation(
        target.document_id,
        &target.target_path,
        target.base_revision,
        &target.disk_identity,
    );
    let confirmed = match review.confirm_merge(&observation) {
        Ok(confirmed) => confirmed,
        Err(error) => panic!("confirm failed: {error:?}"),
    };
    assert!(!confirmed.is_noop());
    assert_eq!(
        confirmed.expected_applied_revision(),
        Ok(Some(DocumentRevision(target.base_revision.0 + 1)))
    );
    assert_eq!(
        review
            .mark_applied(
                confirmed.clone(),
                DocumentRevision(target.base_revision.0 + 2)
            )
            .err(),
        Some(MergeError::UnexpectedAppliedRevision {
            expected: DocumentRevision(target.base_revision.0 + 1),
            actual: DocumentRevision(target.base_revision.0 + 2),
        })
    );
    let applied_revision = DocumentRevision(target.base_revision.0 + 1);
    assert_eq!(review.mark_applied(confirmed, applied_revision), Ok(()));
    assert!(review.is_applied());
    assert!(!review.set_choice(1, BlockChoice::KeepBoth));
    assert_eq!(
        review.confirm_merge(&observation).err(),
        Some(MergeError::AlreadyApplied)
    );
    let applied_observation = matching_observation(
        target.document_id,
        &target.target_path,
        applied_revision,
        &target.disk_identity,
    );
    assert_eq!(
        review.validate_before_disk_write(&applied_observation),
        Ok(())
    );
    let mut stale_revision = applied_observation.clone();
    stale_revision.local_revision = DocumentRevision(applied_revision.0 + 1);
    assert!(matches!(
        review.validate_before_disk_write(&stale_revision),
        Err(MergeError::TargetChanged(changes)) if changes.revision_changed
    ));
    assert!(review.is_invalidated());
    assert_eq!(
        review.validate_before_disk_write(&applied_observation),
        Err(MergeError::ReconfirmationRequired)
    );
}

/// 目标再次变化会使确认前审阅失效；刷新前不能凭旧观察重新确认。
#[test]
fn diff_review_stale_target_requires_refresh_and_file_comparison_has_no_target() {
    let setup = sample_merge_setup();
    let target = setup.target.clone();
    let capture = capture_for_outcome(
        &setup.outcome,
        DiffScenario::ExternalConflict,
        Some(target.clone()),
    );
    let mut review = DiffReview::new(capture, setup.outcome);
    assert!(review.set_active_choice(BlockChoice::KeepIncoming));
    install_preview_now(&mut review);
    let matching = matching_observation(
        target.document_id,
        &target.target_path,
        target.base_revision,
        &target.disk_identity,
    );
    let mut stale_path = matching.clone();
    stale_path.target_path = PathBuf::from("C:\\docs\\other.md");
    assert!(matches!(
        review.confirm_merge(&stale_path),
        Err(MergeError::TargetChanged(changes)) if changes.path_changed
    ));
    assert!(review.is_invalidated());
    assert_eq!(
        review.confirm_merge(&matching).err(),
        Some(MergeError::ReconfirmationRequired)
    );

    let file_setup = sample_merge_setup();
    let file_capture = capture_for_outcome(&file_setup.outcome, DiffScenario::FileComparison, None);
    let mut file_review = DiffReview::new(file_capture, file_setup.outcome);
    assert!(!file_review.capture().is_shared_document());
    assert!(file_review.set_active_choice(BlockChoice::KeepIncoming));
    install_preview_now(&mut file_review);
    assert!(file_review.has_changes());
    assert_eq!(
        file_review.confirm_merge(&matching).err(),
        Some(MergeError::NoMergeTarget)
    );
}

/// 选择只标记预览待生成，错误选择快照不得安装，确认必须等待匹配预览。
#[test]
fn preview_install_requires_matching_choices_and_confirmation() {
    let setup = sample_merge_setup();
    let target = setup.target.clone();
    let capture = capture_for_outcome(
        &setup.outcome,
        DiffScenario::ExternalConflict,
        Some(target.clone()),
    );
    let mut review = DiffReview::new(capture, setup.outcome);
    assert!(!review.has_changes());
    assert!(review.set_active_choice(BlockChoice::KeepIncoming));
    assert!(review.is_preview_pending());
    assert!(review.has_changes());
    assert!(review.preview_text().is_none());
    let observation = matching_observation(
        target.document_id,
        &target.target_path,
        target.base_revision,
        &target.disk_identity,
    );
    assert_eq!(
        review.confirm_merge(&observation).err(),
        Some(MergeError::PreviewPending)
    );

    let result = review.outcome().complete().expect("complete outcome");
    let choices = review.choices().to_vec();
    let draft = build_merge_draft(result, &choices).expect("draft");
    let mut stale_choices = choices.clone();
    stale_choices[0] = BlockChoice::KeepLocal;
    assert!(!review.install_preview(&stale_choices, Ok(draft.clone())));
    assert!(review.is_preview_pending());
    assert!(review.install_preview(&choices, Ok(draft)));
    assert!(!review.is_preview_pending());
    assert!(review.draft().is_some());
    assert!(review.confirm_merge(&observation).is_ok());
}

/// 预览取消不产生可应用草稿；目标变化后选择与旧预览一并失效，必须重新确认。
#[test]
fn preview_cancellation_and_invalidation_lock_choices() {
    let setup = sample_merge_setup();
    let target = setup.target.clone();
    let capture = capture_for_outcome(
        &setup.outcome,
        DiffScenario::ExternalConflict,
        Some(target.clone()),
    );
    let mut review = DiffReview::new(capture, setup.outcome);
    assert!(review.set_active_choice(BlockChoice::KeepIncoming));
    install_preview_now(&mut review);
    let observation = matching_observation(
        target.document_id,
        &target.target_path,
        target.base_revision,
        &target.disk_identity,
    );
    let stale = TargetObservation {
        target_path: PathBuf::from("C:\\docs\\other.md"),
        ..observation.clone()
    };
    assert!(matches!(
        review.confirm_merge(&stale),
        Err(MergeError::TargetChanged(changes)) if changes.path_changed
    ));
    assert!(review.is_invalidated());
    assert!(!review.is_preview_pending());
    assert!(review.preview_text().is_none());
    assert!(!review.set_choice(0, BlockChoice::KeepBoth));
    assert_eq!(
        review.confirm_merge(&observation).err(),
        Some(MergeError::ReconfirmationRequired)
    );

    struct Cancelled;
    impl CancellationCheck for Cancelled {
        fn is_cancelled(&self) -> bool {
            true
        }
    }
    let result = review.outcome().complete().expect("complete outcome");
    let choices = vec![BlockChoice::KeepIncoming; result.blocks().len()];
    assert_eq!(
        build_merge_draft_cancellable(result, &choices, &Cancelled),
        Err(MergeError::PreviewCancelled)
    );
}

/// 降级审阅只读、禁止块选择且不能生成确认事务。
#[test]
fn degraded_review_is_readonly_and_rejects_selection_and_merge() {
    let budget = DiffBudget {
        max_work: 1,
        ..DiffBudget::default()
    };
    let outcome =
        DiffOutcome::Degraded(degraded(run_diff_with_budget("a\nb\n", "a\nB\n", &budget)));
    let capture = capture_for_outcome(&outcome, DiffScenario::FileComparison, None);
    let mut review = DiffReview::new(capture, outcome);
    assert!(review.is_readonly());
    assert_eq!(review.block_count(), 0);
    assert!(!review.set_active_choice(BlockChoice::KeepIncoming));
    assert!(review.preview_text().is_none());
    assert_eq!(
        review.confirm_merge(&matching_observation(
            DocumentId::new(),
            &PathBuf::new(),
            DocumentRevision(0),
            &identity("C:\\docs\\x.md", 0, 0, "x"),
        )),
        Err(MergeError::ReadOnlyDiff)
    );
}

/// 宿主超限摘要必须转为有界只读降级结果，不尝试全量计算或构造可写事务。
#[test]
fn oversize_capture_builds_bounded_readonly_summary() {
    let capture = DiffCapture {
        scenario: DiffScenario::FileComparison,
        document_id: None,
        target_path: None,
        old: DiffSnapshot::plain(""),
        new: DiffSnapshot::plain(""),
        target: None,
        oversize: Some(OversizeSummary {
            old_bytes: 70_000_000,
            new_bytes: 80_000_000,
            old_lines: 10,
            new_lines: 12,
            old_excerpt: "old-prefix".to_owned(),
            new_excerpt: "new-prefix".to_owned(),
            old_truncated: true,
            new_truncated: true,
        }),
    };
    let outcome = match degraded_oversize_outcome(&capture) {
        Some(outcome) => outcome,
        None => panic!("expected degraded oversize outcome"),
    };
    let degraded = match &outcome {
        DiffOutcome::Degraded(degraded) => degraded,
        DiffOutcome::Complete(_) => panic!("oversize capture must not be complete"),
    };
    assert_eq!(degraded.reason(), DiffDegradeReason::InputTooLarge);
    assert_eq!(degraded.summary().old_bytes, 70_000_000);
    assert_eq!(degraded.summary().new_bytes, 80_000_000);
    assert_eq!(degraded.summary().old_lines, 10);
    assert_eq!(degraded.summary().new_lines, 12);
    assert_eq!(degraded.summary().change_blocks, None);
    assert_eq!(degraded.excerpts().len(), 1);
    let mut review = DiffReview::new(capture, outcome);
    assert!(review.is_readonly());
    assert_eq!(review.block_count(), 0);
    assert!(!review.set_active_choice(BlockChoice::KeepIncoming));
    assert!(review.preview_text().is_none());
}

/// 两个普通文本/Markdown 文件无需共享目标也可复用差异与合并预览，并产出基线事务草案。
#[test]
fn plain_two_file_merge_reuses_diff_and_transaction_draft() {
    let old = "# 标题\r\n\r\n旧内容\n";
    let new = "# 标题\r\n\r\n新内容\r\n";
    let old_snapshot = DiffSnapshot::plain(old)
        .with_identity(identity("C:\\docs\\left.md", old.len() as u64, 1, "left"))
        .with_revision(DocumentRevision(7));
    let new_snapshot = DiffSnapshot::plain(new)
        .with_identity(identity("C:\\docs\\right.md", new.len() as u64, 2, "right"))
        .with_revision(DocumentRevision(8));
    let cancellation = DiffCancellation::new();
    let outcome = match compute_diff(
        &old_snapshot,
        &new_snapshot,
        &DEFAULT_DIFF_BUDGET,
        &cancellation,
    ) {
        Ok(outcome) => outcome,
        Err(error) => panic!("two-file diff failed: {error:?}"),
    };
    assert_eq!(outcome.summary().old_bytes, old.len() as u64);
    assert_eq!(
        outcome.old_snapshot().identity.as_ref(),
        old_snapshot.identity.as_ref()
    );
    assert_eq!(
        outcome.new_snapshot().identity.as_ref(),
        new_snapshot.identity.as_ref()
    );
    let result = complete(outcome);
    assert_eq!(result.old_snapshot().revision, Some(DocumentRevision(7)));
    assert_eq!(result.new_snapshot().revision, Some(DocumentRevision(8)));
    let choices = vec![BlockChoice::KeepIncoming; result.blocks().len()];
    let draft = match build_merge_draft(&result, &choices) {
        Ok(draft) => draft,
        Err(error) => panic!("two-file draft failed: {error:?}"),
    };
    assert_eq!(draft.merged_text, new);
    assert_eq!(draft.edits.len(), 1);
    let edit = match draft.edits.first() {
        Some(edit) => edit,
        None => panic!("expected edit"),
    };
    assert_eq!(slice(old, &edit.range), "旧内容\n");
    assert_eq!(&*edit.replacement, "新内容\r\n");
    let transaction = draft.transaction(DocumentRevision(12));
    assert_eq!(apply_transaction(old, &transaction), new);
    let mutation = draft.mutation_map(DocumentRevision(12));
    assert_eq!(mutation.edits().len(), 1);
    assert_eq!(
        DocumentMutationMap::from_transaction(&transaction),
        mutation
    );
}

/// 空文本、末尾换行与孤立 CR 的切分必须准确，不得丢失或伪造终止符。
#[test]
fn empty_trailing_newline_and_lone_cr_blocks_are_exact() {
    let empty_to_text = complete(run_diff("", "x"));
    let block = match empty_to_text.blocks().first() {
        Some(block) => block,
        None => panic!("expected insert block"),
    };
    assert_eq!(block.kind, DiffBlockKind::Inserted);
    assert_eq!(block.old_range, 0..0);
    assert_eq!(block.new_range, 0..1);
    assert_eq!(block.old_lines, 0..0);
    assert_eq!(block.new_lines, 0..1);
    let draft = match build_merge_draft(&empty_to_text, &[BlockChoice::KeepIncoming]) {
        Ok(draft) => draft,
        Err(error) => panic!("empty merge failed: {error:?}"),
    };
    assert_eq!(draft.merged_text, "x");
    let edit = match draft.edits.first() {
        Some(edit) => edit,
        None => panic!("expected insert edit"),
    };
    assert_eq!(edit.range, 0..0);
    assert_eq!(&*edit.replacement, "x");

    let trailing = complete(run_diff("a\r\n", "a\r\nb\r\n"));
    let trailing_block = match trailing.blocks().first() {
        Some(block) => block,
        None => panic!("expected trailing insert block"),
    };
    assert_eq!(trailing_block.kind, DiffBlockKind::Inserted);
    assert_eq!(trailing_block.old_range, 3..3);
    assert_eq!(trailing_block.new_range, 3..6);
    let trailing_draft = match build_merge_draft(&trailing, &[BlockChoice::KeepIncoming]) {
        Ok(draft) => draft,
        Err(error) => panic!("trailing merge failed: {error:?}"),
    };
    assert_eq!(trailing_draft.merged_text, "a\r\nb\r\n");

    let cr_old = "x\ry\r";
    let cr_new = "x\ry\rz";
    let cr_result = complete(run_diff(cr_old, cr_new));
    let cr_block = match cr_result.blocks().first() {
        Some(block) => block,
        None => panic!("expected CR insert block"),
    };
    assert_eq!(cr_block.kind, DiffBlockKind::Inserted);
    assert_eq!(cr_block.old_range, 4..4);
    assert_eq!(cr_block.new_range, 4..5);
    assert_eq!(slice(cr_new, &cr_block.new_range), "z");
    let cr_draft = match build_merge_draft(&cr_result, &[BlockChoice::KeepIncoming]) {
        Ok(draft) => draft,
        Err(error) => panic!("CR merge failed: {error:?}"),
    };
    assert_eq!(cr_draft.merged_text, "x\ry\rz");
    assert_eq!(cr_result.summary().old_lines, 2);
    assert_eq!(cr_result.summary().new_lines, 3);
}

/// 宿主输入规范化必须只剥离首个 BOM 并把 CRLF/CR 统一为 LF，保留正文其余字符。
#[test]
fn normalize_diff_text_strips_bom_and_unifies_line_endings() {
    assert_eq!(&*normalize_diff_text("\u{feff}a\r\nb\rc\n"), "a\nb\nc\n");
    assert_eq!(&*normalize_diff_text("plain\n"), "plain\n");
    assert_eq!(&*normalize_diff_text("\u{feff}only-bom"), "only-bom");
    assert_eq!(
        &*normalize_diff_text("keep\u{feff}inner"),
        "keep\u{feff}inner"
    );
}

/// 归一后的 CRLF+BOM 磁盘文本不得产生整篇差异，且合并编辑只能写入 LF。
#[test]
fn normalized_crlf_bom_disk_snapshot_produces_lf_only_merge_edits() {
    let local = normalize_diff_text("\u{feff}alpha\r\nbeta\r\n").into_owned();
    let incoming = normalize_diff_text("\u{feff}alpha\r\nBETA\r\n").into_owned();
    let result = complete(run_diff(&local, &incoming));
    assert_eq!(result.blocks().len(), 1);
    let block = match result.blocks().first() {
        Some(block) => block,
        None => panic!("expected single modified block"),
    };
    assert_eq!(slice(&local, &block.old_range), "beta\n");
    assert_eq!(slice(&incoming, &block.new_range), "BETA\n");
    let draft = match build_merge_draft(&result, &[BlockChoice::KeepIncoming]) {
        Ok(draft) => draft,
        Err(error) => panic!("normalized merge failed: {error:?}"),
    };
    assert_eq!(draft.merged_text, "alpha\nBETA\n");
    assert_eq!(draft.edits.len(), 1);
    let edit = match draft.edits.first() {
        Some(edit) => edit,
        None => panic!("expected edit"),
    };
    assert_eq!(&*edit.replacement, "BETA\n");
    assert!(
        draft
            .edits
            .iter()
            .all(|edit| !edit.replacement.contains('\r') && !edit.replacement.contains('\u{feff}'))
    );
}
