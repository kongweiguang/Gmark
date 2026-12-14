// @author kongweiguang

//! 差异对比的接入场景、宿主桥接与可交互审阅状态。
//!
//! 该层只保存不可变快照引用、块选择与目标/写入门禁状态，不直接触碰 GPUI 或文件系统；
//! 后台磁盘读取与共享文档事务由宿主通过 `DocumentDiffHost` 完成，确保三种场景复用同一
//! 套块选择、单事务确认与落盘前二次校验约束。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gmark_document_core::{DocumentRevision, Transaction};
use gmark_document_runtime::{DocumentId, FileIdentity};

use super::{
    AppliedMerge, BlockChoice, ConfirmedMerge, DegradedDiff, DiffBlock, DiffDegradeReason,
    DiffExcerpt, DiffOutcome, DiffResult, DiffSnapshot, DiffSummary, MergeDraft, MergeError,
    MergePlan, MergeTarget, TargetObservation,
};

/// 判断某块当前选择是否会产生最小编辑；用于无需整文预览即可驱动按钮状态。
fn block_choice_has_edit(block: &DiffBlock, choice: BlockChoice, result: &DiffResult) -> bool {
    if choice == BlockChoice::KeepLocal {
        return false;
    }
    let old_text: &str = &result.old_snapshot().text;
    let new_text: &str = &result.new_snapshot().text;
    let Ok(old_start) = usize::try_from(block.old_range.start) else {
        return true;
    };
    let Ok(old_end) = usize::try_from(block.old_range.end) else {
        return true;
    };
    let Ok(new_start) = usize::try_from(block.new_range.start) else {
        return true;
    };
    let Ok(new_end) = usize::try_from(block.new_range.end) else {
        return true;
    };
    let Some(old_piece) = old_text.get(old_start..old_end) else {
        return true;
    };
    let Some(new_piece) = new_text.get(new_start..new_end) else {
        return true;
    };
    match choice {
        BlockChoice::KeepLocal => false,
        BlockChoice::KeepIncoming => new_piece != old_piece,
        BlockChoice::KeepBoth => !new_piece.is_empty(),
    }
}

/// 触发差异对比的业务场景；三者共享同一差异模型与合并确认约束。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffScenario {
    /// 本地共享文档与磁盘外部版本冲突。
    ExternalConflict,
    /// 崩溃恢复内容与原磁盘文件对比。
    RecoveryComparison,
    /// 两个普通文本或 Markdown 文件对比。
    FileComparison,
}

/// 宿主对超预算输入的只读摘要；正文只保留首个有界摘录，不把整份超大文本读入内存。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OversizeSummary {
    pub old_bytes: u64,
    pub new_bytes: u64,
    pub old_lines: u64,
    pub new_lines: u64,
    pub old_excerpt: String,
    pub new_excerpt: String,
    pub old_truncated: bool,
    pub new_truncated: bool,
}

/// 宿主捕获的差异上下文；共享场景必须携带同一时刻的文档目标绑定。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffCapture {
    pub scenario: DiffScenario,
    pub document_id: Option<DocumentId>,
    pub target_path: Option<PathBuf>,
    pub old: DiffSnapshot,
    pub new: DiffSnapshot,
    pub target: Option<MergeTarget>,
    /// 输入超过差异字节预算时由宿主给出的有界摘要，存在时跳过全量差异计算。
    pub oversize: Option<OversizeSummary>,
}

/// 最终落盘绑定错误：`SourceChanged` 表示磁盘目标身份已变化，必须刷新重新确认。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoundWriteError {
    SourceChanged,
    Rejected(String),
}

impl std::fmt::Display for BoundWriteError {
    /// 提供稳定可读的拒绝原因，便于界面区分目标变化与其它写入失败。
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SourceChanged => formatter.write_str("磁盘目标在写入前已变化"),
            Self::Rejected(reason) => formatter.write_str(reason),
        }
    }
}

impl std::error::Error for BoundWriteError {}

/// 由宿主超限摘要构造只读降级结果；正文为空但保留快照身份与目标元数据。
pub fn degraded_oversize_outcome(capture: &DiffCapture) -> Option<DiffOutcome> {
    let oversize = capture.oversize.as_ref()?;
    let summary = DiffSummary {
        old_bytes: oversize.old_bytes,
        new_bytes: oversize.new_bytes,
        old_lines: oversize.old_lines,
        new_lines: oversize.new_lines,
        equal_prefix_bytes: 0,
        equal_suffix_bytes: 0,
        change_blocks: None,
    };
    let mut excerpts = Vec::new();
    if !oversize.old_excerpt.is_empty() || !oversize.new_excerpt.is_empty() {
        excerpts.push(DiffExcerpt {
            old_line: 1,
            new_line: 1,
            old_text: oversize.old_excerpt.clone(),
            new_text: oversize.new_excerpt.clone(),
            old_truncated: oversize.old_truncated,
            new_truncated: oversize.new_truncated,
        });
    }
    Some(DiffOutcome::Degraded(DegradedDiff {
        reason: DiffDegradeReason::InputTooLarge,
        summary,
        excerpts,
        old_snapshot: capture.old.clone(),
        new_snapshot: capture.new.clone(),
    }))
}

impl DiffCapture {
    /// 共享场景只有同时绑定文档目标时才允许生成写回事务，普通文件对比只读合并。
    pub fn is_shared_document(&self) -> bool {
        self.document_id.is_some() && self.target.is_some()
    }
}

/// 宿主桥接：读取快照/磁盘身份并应用合并事务，使 workbench 不依赖具体后端与插件实现。
pub trait DocumentDiffHost: Send + Sync {
    /// 捕获本地共享快照与当前磁盘快照；两者必须使用同一路径与读取时刻身份。
    fn capture_external_conflict(
        &self,
        document_id: DocumentId,
        path: &Path,
    ) -> Result<DiffCapture, String>;

    /// 取出待处理的崩溃恢复对比种子；无种子或原文件不可读时返回 `None`。
    fn capture_recovery_conflict(
        &self,
        document_id: DocumentId,
    ) -> Result<Option<DiffCapture>, String>;

    /// 读取两个普通文件作为对比快照；无共享目标绑定。
    fn capture_files(&self, left: &Path, right: &Path) -> Result<DiffCapture, String>;

    /// 判断指定文档是否存在待处理的恢复对比种子，避免普通打开触发无谓后台探测。
    fn has_recovery_seed(&self, _document_id: DocumentId) -> bool {
        false
    }

    /// 文档已保存、丢弃或关闭后清除恢复对比种子与路由，避免同一 `DocumentId` 重新挂载时重复弹窗。
    fn forget_document(&self, _document_id: DocumentId) {}

    /// 重新观察共享文档修订、路径与磁盘身份，用于确认前与落盘前双检。
    fn observe_target(
        &self,
        document_id: DocumentId,
        path: &Path,
    ) -> Result<TargetObservation, String>;

    /// 通过共享文档 Controller 应用单个合并事务并返回实际新修订。
    fn apply_merge_transaction(
        &self,
        document_id: DocumentId,
        transaction: &Transaction,
    ) -> Result<DocumentRevision, String>;

    /// 以预期修订和已确认磁盘身份绑定的原子覆盖写入；目标或修订变化时必须拒绝。
    fn write_bound_overwrite(
        &self,
        document_id: DocumentId,
        path: &Path,
        expected_revision: DocumentRevision,
        expected_disk_identity: &FileIdentity,
    ) -> Result<(), BoundWriteError>;
}

/// 可交互差异审阅状态：默认所有块保留本地，任何写入必须显式确认后才生效。
#[derive(Clone, Debug)]
pub struct DiffReview {
    capture: DiffCapture,
    outcome: DiffOutcome,
    choices: Vec<BlockChoice>,
    active: Option<usize>,
    draft: Option<Arc<MergeDraft>>,
    draft_error: Option<MergeError>,
    applied: Option<AppliedMerge>,
    invalidated: bool,
    preview_pending: bool,
    preview_choices: Option<Vec<BlockChoice>>,
}

impl DiffReview {
    /// 以捕获上下文和差异结果初始化审阅；默认 `KeepLocal` 避免初始预览误覆盖本地内容。
    pub fn new(capture: DiffCapture, outcome: DiffOutcome) -> Self {
        let block_count = outcome.complete().map_or(0, |result| result.blocks().len());
        let choices = vec![BlockChoice::KeepLocal; block_count];
        let active = outcome
            .complete()
            .and_then(|result| result.next_change(None));
        // 默认全保留本地时不预先生成整文预览，避免打开大文档冲突即复制整份正文。
        Self {
            capture,
            outcome,
            choices,
            active,
            draft: None,
            draft_error: None,
            applied: None,
            invalidated: false,
            preview_pending: false,
            preview_choices: None,
        }
    }

    /// 返回捕获上下文（快照、场景与目标绑定）。
    pub fn capture(&self) -> &DiffCapture {
        &self.capture
    }

    /// 返回当前场景。
    pub fn scenario(&self) -> DiffScenario {
        self.capture.scenario
    }

    /// 返回完整或降级差异结果。
    pub fn outcome(&self) -> &DiffOutcome {
        &self.outcome
    }

    /// 降级结果只能只读查看，不能选择块或生成事务。
    pub fn is_readonly(&self) -> bool {
        self.outcome.is_readonly()
    }

    /// 返回完整结果中的差异块数量；降级或错误结果返回 0。
    pub fn block_count(&self) -> usize {
        self.blocks().len()
    }

    /// 返回差异块列表；降级结果返回空切片。
    pub fn blocks(&self) -> &[DiffBlock] {
        self.outcome
            .complete()
            .map_or(&[][..], |result| result.blocks())
    }

    /// 返回当前活动块索引，供导航与高亮。
    pub fn active_index(&self) -> Option<usize> {
        self.active
    }

    /// 返回当前活动块。
    pub fn active_block(&self) -> Option<&DiffBlock> {
        self.active.and_then(|index| self.blocks().get(index))
    }

    /// 选中指定差异块；越界或降级结果返回 false。
    pub fn select_block(&mut self, index: usize) -> bool {
        if self.outcome.is_readonly() || index >= self.blocks().len() {
            return false;
        }
        self.active = Some(index);
        true
    }

    /// 导航到下一差异块；到末尾返回 None，不隐式回绕。
    pub fn next_block(&mut self) -> Option<usize> {
        let result = self.outcome.complete()?;
        let next = result.next_change(self.active)?;
        self.active = Some(next);
        Some(next)
    }

    /// 导航到上一差异块；到开头返回 None，不隐式回绕。
    pub fn previous_block(&mut self) -> Option<usize> {
        let result = self.outcome.complete()?;
        let previous = result.previous_change(self.active)?;
        self.active = Some(previous);
        Some(previous)
    }

    /// 返回指定块的选择；越界返回 None。
    pub fn choice(&self, index: usize) -> Option<BlockChoice> {
        self.choices.get(index).copied()
    }

    /// 返回所有块的当前选择，供界面和预览核对。
    pub fn choices(&self) -> &[BlockChoice] {
        &self.choices
    }

    /// 修改指定块选择并标记预览待生成；只读、已应用、越界或失效后拒绝修改。
    pub fn set_choice(&mut self, index: usize, choice: BlockChoice) -> bool {
        if self.outcome.is_readonly()
            || self.applied.is_some()
            || self.invalidated
            || index >= self.choices.len()
        {
            return false;
        }
        if self.choices[index] == choice {
            return true;
        }
        self.choices[index] = choice;
        self.clear_preview_state();
        let has_changes = self.has_changes();
        self.preview_pending = has_changes;
        true
    }

    /// 清除已安装预览及其绑定的选择，下一次安装必须匹配新的选择快照。
    fn clear_preview_state(&mut self) {
        self.draft = None;
        self.draft_error = None;
        self.preview_choices = None;
    }

    /// 返回是否有待完成的合并预览；期间应用/另存为必须等待或取消。
    pub fn is_preview_pending(&self) -> bool {
        self.preview_pending
    }

    /// 安装后台预览结果；仅当选择快照与当前选择完全一致时生效，迟到/取消结果不得覆盖。
    pub fn install_preview(
        &mut self,
        choices: &[BlockChoice],
        result: Result<MergeDraft, MergeError>,
    ) -> bool {
        if self.invalidated || self.applied.is_some() || choices != self.choices.as_slice() {
            return false;
        }
        self.preview_pending = false;
        match result {
            Ok(draft) => {
                self.draft = Some(Arc::new(draft));
                self.draft_error = None;
                self.preview_choices = Some(self.choices.clone());
            }
            Err(MergeError::PreviewCancelled) => {
                self.clear_preview_state();
            }
            Err(error) => {
                self.draft = None;
                self.draft_error = Some(error);
                self.preview_choices = None;
            }
        }
        true
    }

    /// 修改当前活动块选择，减少界面重复传递索引；预览由调用方在后台生成后安装。
    pub fn set_active_choice(&mut self, choice: BlockChoice) -> bool {
        let Some(index) = self.active else {
            return false;
        };
        self.set_choice(index, choice)
    }

    /// 返回当前保守合并预览；尚未生成、降级或预览失败时为 None。
    pub fn draft(&self) -> Option<&MergeDraft> {
        self.draft.as_deref()
    }

    /// 返回当前预览错误（若有）。
    pub fn draft_error(&self) -> Option<&MergeError> {
        self.draft_error.as_ref()
    }

    /// 返回待确认合并文本，供界面在应用前展示。
    pub fn preview_text(&self) -> Option<&str> {
        self.draft.as_ref().map(|draft| draft.merged_text.as_str())
    }

    /// 是否存在实际待写回差异；不依赖整文预览，选择变化后仍可立即判断。
    pub fn has_changes(&self) -> bool {
        let Some(result) = self.outcome.complete() else {
            return false;
        };
        result
            .blocks()
            .iter()
            .zip(self.choices.iter().copied())
            .any(|(block, choice)| block_choice_has_edit(block, choice, result))
    }

    /// 返回已经成功应用并绑定修订的落盘门禁状态。
    pub fn applied(&self) -> Option<&AppliedMerge> {
        self.applied.as_ref()
    }

    /// 是否已应用合并事务；应用后选择被锁定，只允许落盘/另存为/取消。
    pub fn is_applied(&self) -> bool {
        self.applied.is_some()
    }

    /// 目标是否曾变化导致旧确认失效；失效后必须由宿主重新捕获快照刷新审阅。
    pub fn is_invalidated(&self) -> bool {
        self.invalidated
    }

    /// 两份快照是否无差异（用于恢复对比自动打开时静默跳过）。
    pub fn is_identical(&self) -> bool {
        self.outcome
            .complete()
            .is_some_and(DiffResult::is_identical)
    }

    /// 返回共享文档目标绑定（普通文件对比为 None）。
    pub fn target(&self) -> Option<&MergeTarget> {
        self.capture.target.as_ref()
    }

    /// 确认前复核目标并生成唯一事务；目标变化会永久失效当前审阅直到刷新。
    pub fn confirm_merge(
        &mut self,
        observation: &TargetObservation,
    ) -> Result<ConfirmedMerge, MergeError> {
        if self.outcome.is_readonly() {
            return Err(MergeError::ReadOnlyDiff);
        }
        if self.invalidated {
            return Err(MergeError::ReconfirmationRequired);
        }
        if self.applied.is_some() {
            return Err(MergeError::AlreadyApplied);
        }
        let target = self
            .capture
            .target
            .clone()
            .ok_or(MergeError::NoMergeTarget)?;
        if self.preview_pending {
            return Err(MergeError::PreviewPending);
        }
        if let Some(error) = &self.draft_error {
            return Err(error.clone());
        }
        if self.preview_choices.as_deref() != Some(self.choices.as_slice()) {
            return Err(MergeError::PreviewPending);
        }
        let draft = self.draft.clone().ok_or(MergeError::PreviewPending)?;
        let mut plan = match MergePlan::prepare_with_draft(&self.outcome, target, draft) {
            Ok(plan) => plan,
            Err(error) => {
                self.preview_pending = false;
                self.draft = None;
                self.preview_choices = None;
                self.draft_error = Some(error.clone());
                return Err(error);
            }
        };
        match plan.confirm(observation) {
            Ok(confirmed) => Ok(confirmed),
            Err(error) => {
                self.invalidated = true;
                self.preview_pending = false;
                self.clear_preview_state();
                Err(error)
            }
        }
    }

    /// 在共享文档成功应用事务后绑定精确的新修订；无变化选择不接受伪造的“已应用”状态。
    pub fn mark_applied(
        &mut self,
        confirmed: ConfirmedMerge,
        actual_revision: DocumentRevision,
    ) -> Result<(), MergeError> {
        if self.outcome.is_readonly() {
            return Err(MergeError::ReadOnlyDiff);
        }
        if self.invalidated {
            return Err(MergeError::ReconfirmationRequired);
        }
        if self.applied.is_some() {
            return Err(MergeError::AlreadyApplied);
        }
        if self.draft_error.is_some() {
            return Err(MergeError::UnsafeMerge("预览无效"));
        }
        let applied = confirmed.bind_applied_revision(actual_revision)?;
        self.applied = Some(applied);
        Ok(())
    }

    /// 确认后与落盘前复用同一目标复核；已合并走精确修订门禁，显式覆盖走基线修订门禁。
    pub fn validate_before_disk_write(
        &mut self,
        observation: &TargetObservation,
    ) -> Result<(), MergeError> {
        if self.invalidated {
            return Err(MergeError::ReconfirmationRequired);
        }
        let target = self
            .capture
            .target
            .clone()
            .ok_or(MergeError::NoMergeTarget)?;
        let outcome = if let Some(applied) = self.applied.as_mut() {
            applied.validate_before_disk_write(observation)
        } else {
            let changes = target.detect_changes(target.base_revision, observation);
            if changes.any() {
                Err(MergeError::TargetChanged(changes))
            } else {
                Ok(())
            }
        };
        if matches!(
            outcome,
            Err(MergeError::TargetChanged(_)) | Err(MergeError::ReconfirmationRequired)
        ) {
            self.invalidated = true;
            self.preview_pending = false;
            self.clear_preview_state();
        }
        outcome
    }
}

/// 窗口差异弹窗的纯数据视图；`loading`/`error` 与 `review` 互斥，避免陈旧任务覆盖新审阅。
#[derive(Clone, Debug)]
pub(crate) struct DiffDialogState {
    pub(crate) scenario: DiffScenario,
    pub(crate) document_id: Option<DocumentId>,
    pub(crate) target_path: PathBuf,
    pub(crate) loading: bool,
    pub(crate) error: Option<String>,
    pub(crate) status: Option<String>,
    pub(crate) review: Option<DiffReview>,
}

impl DiffDialogState {
    /// 构造后台捕获/计算中的加载态，界面只显示可取消进度而不展示旧结果。
    pub(crate) fn loading(
        scenario: DiffScenario,
        document_id: Option<DocumentId>,
        target_path: PathBuf,
    ) -> Self {
        Self {
            scenario,
            document_id,
            target_path,
            loading: true,
            error: None,
            status: None,
            review: None,
        }
    }

    /// 构造文件读取或捕获失败状态，提供错误文本与重试入口而不会错误写回。
    pub(crate) fn failed(
        scenario: DiffScenario,
        document_id: Option<DocumentId>,
        target_path: PathBuf,
        error: String,
    ) -> Self {
        Self {
            scenario,
            document_id,
            target_path,
            loading: false,
            error: Some(error),
            status: None,
            review: None,
        }
    }

    /// 返回当前就绪审阅（加载中或失败时为 None）。
    pub(crate) fn review(&self) -> Option<&DiffReview> {
        self.review.as_ref()
    }

    /// 返回当前就绪审阅的可变引用，供界面选择与导航原地更新。
    pub(crate) fn review_mut(&mut self) -> Option<&mut DiffReview> {
        self.review.as_mut()
    }
}
