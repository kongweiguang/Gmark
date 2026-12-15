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

#[path = "diff_calculation_cases.rs"]
mod calculation_cases;
#[path = "diff_merge_cases.rs"]
mod merge_cases;
#[path = "diff_review_cases.rs"]
mod review_cases;
