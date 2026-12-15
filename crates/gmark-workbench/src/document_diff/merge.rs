// @author kongweiguang

use super::*;

/// 合并预览内部实现；取消只在块边界和重放编辑边界检查，保证内存有界且及时停止。
pub(super) fn build_merge_draft_inner(
    result: &DiffResult,
    choices: &[BlockChoice],
    cancellation: Option<&dyn CancellationCheck>,
) -> Result<MergeDraft, MergeError> {
    check_preview_cancelled(cancellation)?;
    let blocks = result.blocks();
    if choices.len() != blocks.len() {
        return Err(MergeError::ChoiceCountMismatch {
            expected: blocks.len(),
            actual: choices.len(),
        });
    }
    let old_text: &str = &result.old_snapshot().text;
    let new_text: &str = &result.new_snapshot().text;
    let mut merged = String::new();
    let mut edits = Vec::new();
    let mut old_cursor = 0usize;
    let mut new_cursor = 0usize;
    for (block, choice) in blocks.iter().zip(choices.iter().copied()) {
        check_preview_cancelled(cancellation)?;
        let old_start = usize::try_from(block.old_range.start)
            .map_err(|_| MergeError::UnsafeMerge("旧范围溢出"))?;
        let old_end = usize::try_from(block.old_range.end)
            .map_err(|_| MergeError::UnsafeMerge("旧范围溢出"))?;
        let new_start = usize::try_from(block.new_range.start)
            .map_err(|_| MergeError::UnsafeMerge("新范围溢出"))?;
        let new_end = usize::try_from(block.new_range.end)
            .map_err(|_| MergeError::UnsafeMerge("新范围溢出"))?;
        if old_start < old_cursor
            || new_start < new_cursor
            || old_end < old_start
            || new_end < new_start
        {
            return Err(MergeError::UnsafeMerge("块范围交叠或倒序"));
        }
        let equal_old = old_text
            .get(old_cursor..old_start)
            .ok_or(MergeError::UnsafeMerge("旧相等区不是有效 UTF-8 范围"))?;
        let equal_new = new_text
            .get(new_cursor..new_start)
            .ok_or(MergeError::UnsafeMerge("新相等区不是有效 UTF-8 范围"))?;
        if equal_old != equal_new {
            return Err(MergeError::UnsafeMerge("未编辑区两侧不一致"));
        }
        push_str_checked(&mut merged, equal_old)?;
        let old_piece = old_text
            .get(old_start..old_end)
            .ok_or(MergeError::UnsafeMerge("旧块不是有效 UTF-8 范围"))?;
        let new_piece = new_text
            .get(new_start..new_end)
            .ok_or(MergeError::UnsafeMerge("新块不是有效 UTF-8 范围"))?;
        match choice {
            BlockChoice::KeepLocal => {
                push_str_checked(&mut merged, old_piece)?;
            }
            BlockChoice::KeepIncoming => {
                push_str_checked(&mut merged, new_piece)?;
                if new_piece != old_piece {
                    edits.push(SourceEdit::new(block.old_range.clone(), new_piece));
                }
            }
            BlockChoice::KeepBoth => {
                push_str_checked(&mut merged, old_piece)?;
                push_str_checked(&mut merged, new_piece)?;
                let mut combined = String::new();
                push_str_checked(&mut combined, old_piece)?;
                push_str_checked(&mut combined, new_piece)?;
                if combined != old_piece {
                    edits.push(SourceEdit::new(block.old_range.clone(), combined));
                }
            }
        }
        old_cursor = old_end;
        new_cursor = new_end;
    }
    let tail_old = old_text
        .get(old_cursor..)
        .ok_or(MergeError::UnsafeMerge("旧尾部不是有效 UTF-8 范围"))?;
    let tail_new = new_text
        .get(new_cursor..)
        .ok_or(MergeError::UnsafeMerge("新尾部不是有效 UTF-8 范围"))?;
    if tail_old != tail_new {
        return Err(MergeError::UnsafeMerge("未编辑尾部两侧不一致"));
    }
    push_str_checked(&mut merged, tail_old)?;
    verify_conservative_edits(old_text, &edits, &merged, cancellation)?;
    Ok(MergeDraft {
        merged_text: merged,
        edits,
    })
}

/// 在预览构建中响应取消标记；取消不返回部分预览，也不伪装成普通无效范围。
pub(super) fn check_preview_cancelled(
    cancellation: Option<&dyn CancellationCheck>,
) -> Result<(), MergeError> {
    if let Some(cancellation) = cancellation
        && cancellation.is_cancelled()
    {
        return Err(MergeError::PreviewCancelled);
    }
    Ok(())
}

/// 向字符串追加片段并显式报告容量失败，避免合并预览放大时静默溢出或中止进程。
pub(super) fn push_str_checked(output: &mut String, text: &str) -> Result<(), MergeError> {
    output
        .try_reserve(text.len())
        .map_err(|_| MergeError::CapacityExceeded)?;
    output.push_str(text);
    Ok(())
}

/// 独立重放最小编辑并与预览比对；任何范围/顺序/结果不一致都按保守回退拒绝。
pub(super) fn verify_conservative_edits(
    old_text: &str,
    edits: &[SourceEdit],
    merged_text: &str,
    cancellation: Option<&dyn CancellationCheck>,
) -> Result<(), MergeError> {
    let mut output = String::new();
    let mut cursor = 0usize;
    for edit in edits {
        check_preview_cancelled(cancellation)?;
        let start = usize::try_from(edit.range.start)
            .map_err(|_| MergeError::UnsafeMerge("编辑起点溢出"))?;
        let end =
            usize::try_from(edit.range.end).map_err(|_| MergeError::UnsafeMerge("编辑终点溢出"))?;
        if start < cursor || end < start || end > old_text.len() {
            return Err(MergeError::UnsafeMerge("编辑范围交叠或越界"));
        }
        if !old_text.is_char_boundary(start) || !old_text.is_char_boundary(end) {
            return Err(MergeError::UnsafeMerge("编辑范围不在 UTF-8 边界"));
        }
        let unchanged = old_text
            .get(cursor..start)
            .ok_or(MergeError::UnsafeMerge("未编辑区范围失效"))?;
        push_str_checked(&mut output, unchanged)?;
        push_str_checked(&mut output, &edit.replacement)?;
        cursor = end;
    }
    let tail = old_text
        .get(cursor..)
        .ok_or(MergeError::UnsafeMerge("尾部范围失效"))?;
    push_str_checked(&mut output, tail)?;
    if output != merged_text {
        return Err(MergeError::UnsafeMerge("编辑重放与预览不一致"));
    }
    Ok(())
}

/// 待确认合并计划：保存预览但只在通过确认后生成事务，避免未确认结果被直接应用。
#[derive(Clone, Debug)]
pub struct MergePlan {
    pub(super) target: MergeTarget,
    pub(super) draft: Arc<MergeDraft>,
    pub(super) invalidated: bool,
}

impl MergePlan {
    /// 从完整差异、块选择和目标绑定构造待确认计划；降级结果与快照不匹配直接拒绝。
    pub fn prepare(
        outcome: &DiffOutcome,
        choices: &[BlockChoice],
        target: MergeTarget,
    ) -> Result<Self, MergeError> {
        let outcome = match outcome {
            DiffOutcome::Complete(result) => result,
            DiffOutcome::Degraded(_) => return Err(MergeError::ReadOnlyDiff),
        };
        let old = outcome.old_snapshot();
        let new = outcome.new_snapshot();
        if old.document_id != Some(target.document_id) {
            return Err(MergeError::LocalDocumentMismatch);
        }
        if old.revision != Some(target.base_revision) {
            return Err(MergeError::LocalRevisionMismatch);
        }
        if old.identity.is_none() {
            return Err(MergeError::SnapshotIdentityMissing);
        }
        if new.identity.as_ref() != Some(&target.disk_identity) {
            return Err(MergeError::IncomingIdentityMismatch);
        }
        let draft = Arc::new(build_merge_draft(outcome, choices)?);
        Ok(Self {
            target,
            draft,
            invalidated: false,
        })
    }

    /// 复用审阅阶段已生成且与当前选择绑定的预览，避免应用前再次整文构建与重放。
    pub(crate) fn prepare_with_draft(
        outcome: &DiffOutcome,
        target: MergeTarget,
        draft: Arc<MergeDraft>,
    ) -> Result<Self, MergeError> {
        let result = match outcome {
            DiffOutcome::Complete(result) => result,
            DiffOutcome::Degraded(_) => return Err(MergeError::ReadOnlyDiff),
        };
        let old = result.old_snapshot();
        let new = result.new_snapshot();
        if old.document_id != Some(target.document_id) {
            return Err(MergeError::LocalDocumentMismatch);
        }
        if old.revision != Some(target.base_revision) {
            return Err(MergeError::LocalRevisionMismatch);
        }
        if old.identity.is_none() {
            return Err(MergeError::SnapshotIdentityMissing);
        }
        if new.identity.as_ref() != Some(&target.disk_identity) {
            return Err(MergeError::IncomingIdentityMismatch);
        }
        Ok(Self {
            target,
            draft,
            invalidated: false,
        })
    }

    /// 返回待确认预览文本与最小编辑，用于确认前展示。
    pub fn draft(&self) -> &MergeDraft {
        self.draft.as_ref()
    }

    /// 返回预览合并文本的只读引用。
    pub fn preview_text(&self) -> &str {
        &self.draft.merged_text
    }

    /// 返回计划绑定的目标身份。
    pub fn target(&self) -> &MergeTarget {
        &self.target
    }

    /// 目标曾经变化后旧计划永久失效，只能重新比较和重新确认。
    pub fn is_invalidated(&self) -> bool {
        self.invalidated
    }

    /// 确认前复核文档、路径、磁盘身份与本地基线修订；通过后才生成单事务与映射表。
    pub fn confirm(
        &mut self,
        observation: &TargetObservation,
    ) -> Result<ConfirmedMerge, MergeError> {
        if self.invalidated {
            return Err(MergeError::ReconfirmationRequired);
        }
        let changes = self
            .target
            .detect_changes(self.target.base_revision, observation);
        if changes.any() {
            self.invalidated = true;
            return Err(MergeError::TargetChanged(changes));
        }
        let transaction = self.draft.transaction(self.target.base_revision);
        let mutation = DocumentMutationMap::from_transaction(&transaction);
        Ok(ConfirmedMerge {
            target: self.target.clone(),
            draft: Arc::clone(&self.draft),
            transaction,
            mutation,
        })
    }
}

/// 已确认合并结果：是可交给共享文档的唯一单事务入口，并附带选区重定位映射。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmedMerge {
    pub(super) target: MergeTarget,
    pub(super) draft: Arc<MergeDraft>,
    pub(super) transaction: Transaction,
    pub(super) mutation: DocumentMutationMap,
}

impl ConfirmedMerge {
    /// 返回已确认的预览草稿，用于应用前展示或核对。
    pub fn draft(&self) -> &MergeDraft {
        self.draft.as_ref()
    }

    /// 返回以基线修订构造的单个事务；应用时必须走共享文档命令入口。
    pub fn transaction(&self) -> &Transaction {
        &self.transaction
    }

    /// 返回与事务对应的 `DocumentMutationMap`。
    pub fn mutation_map(&self) -> &DocumentMutationMap {
        &self.mutation
    }

    /// 按原映射规则重定位基线选区或锚点，避免各视图自行计算偏移。
    pub fn map_selection(&self, selection: SourceSelection) -> SourceSelection {
        self.mutation.map_selection(selection)
    }

    /// 判断确认结果是否保持本地原文；无变化选择不能冒充已应用事务。
    pub fn is_noop(&self) -> bool {
        self.draft.is_noop()
    }

    /// 单个非空事务成功后 revision 必须精确前进 1；无变化选择不产生可绑定修订。
    pub fn expected_applied_revision(&self) -> Result<Option<DocumentRevision>, MergeError> {
        if self.draft.edits.is_empty() {
            return Ok(None);
        }
        self.target
            .base_revision
            .0
            .checked_add(1)
            .map(|revision| Some(DocumentRevision(revision)))
            .ok_or(MergeError::InvalidAppliedRevision)
    }

    /// 绑定共享文档实际应用后的修订；只接受精确的基线 + 1，不接受任意更大修订。
    pub fn bind_applied_revision(
        &self,
        applied_revision: DocumentRevision,
    ) -> Result<AppliedMerge, MergeError> {
        let Some(expected) = self.expected_applied_revision()? else {
            return Err(MergeError::NoChangesToApply);
        };
        if applied_revision != expected {
            return Err(MergeError::UnexpectedAppliedRevision {
                expected,
                actual: applied_revision,
            });
        }
        Ok(AppliedMerge {
            target: self.target.clone(),
            applied_revision,
            invalidated: false,
        })
    }
}

/// 已应用事务的落盘门禁。保存、关闭和退出触发的冲突都复用同一目标与修订复核。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppliedMerge {
    pub(super) target: MergeTarget,
    pub(super) applied_revision: DocumentRevision,
    pub(super) invalidated: bool,
}

impl AppliedMerge {
    /// 返回合并事务应用后绑定的本地修订。
    pub fn applied_revision(&self) -> DocumentRevision {
        self.applied_revision
    }

    /// 返回仍然生效的目标绑定。
    pub fn target(&self) -> &MergeTarget {
        &self.target
    }

    /// 记录一次目标变化后门禁永久失效，避免同一确认在变化回退后被重复放行。
    pub fn is_invalidated(&self) -> bool {
        self.invalidated
    }

    /// 落盘前统一复核目标文档、路径、磁盘身份和应用后的本地修订；变化后必须刷新重确认。
    pub fn validate_before_disk_write(
        &mut self,
        observation: &TargetObservation,
    ) -> Result<(), MergeError> {
        if self.invalidated {
            return Err(MergeError::ReconfirmationRequired);
        }
        let changes = self
            .target
            .detect_changes(self.applied_revision, observation);
        if changes.any() {
            self.invalidated = true;
            return Err(MergeError::TargetChanged(changes));
        }
        Ok(())
    }
}
