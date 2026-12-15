// @author kongweiguang

use super::*;

/// 词/中文 token 化：拉丁词连续成词，CJK 与标点逐字符，换行序列单独成 token，
/// 既保留英文词级高亮，也保证中文按字符粒度而不是整句粒度比较。
pub(super) fn tokenize<'a>(
    text: &'a str,
    start: usize,
    end: usize,
    max_tokens: usize,
    progress: &mut Progress<'_>,
) -> Result<Vec<TokenEntry<'a>>, Abort> {
    let slice = text.get(start..end).ok_or(Abort::InvalidRange)?;
    let mut tokens = Vec::new();
    let bytes = slice.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        progress.tick(1)?;
        let rest = slice.get(index..).ok_or(Abort::InvalidRange)?;
        let Some(character) = rest.chars().next() else {
            return Err(Abort::InvalidRange);
        };
        let char_len = character.len_utf8();
        let token_end = if character == '\r' {
            if bytes.get(index + 1) == Some(&b'\n') {
                index + 2
            } else {
                index + 1
            }
        } else if character == '\n' {
            index + 1
        } else if is_cjk(character) {
            index + char_len
        } else if is_word_character(character) {
            let mut cursor = index + char_len;
            while cursor < bytes.len() {
                let tail = slice.get(cursor..).ok_or(Abort::InvalidRange)?;
                let Some(next_character) = tail.chars().next() else {
                    break;
                };
                if is_word_character(next_character) && !is_cjk(next_character) {
                    progress.tick(1)?;
                    cursor += next_character.len_utf8();
                } else {
                    break;
                }
            }
            cursor
        } else if character.is_whitespace() {
            let mut cursor = index + char_len;
            while cursor < bytes.len() {
                let tail = slice.get(cursor..).ok_or(Abort::InvalidRange)?;
                let Some(next_character) = tail.chars().next() else {
                    break;
                };
                if next_character != '\r'
                    && next_character != '\n'
                    && next_character.is_whitespace()
                    && !is_cjk(next_character)
                {
                    progress.tick(1)?;
                    cursor += next_character.len_utf8();
                } else {
                    break;
                }
            }
            cursor
        } else {
            index + char_len
        };
        if tokens.len() >= max_tokens {
            return Err(Abort::Degraded(DiffDegradeReason::InlineTokensExceeded));
        }
        let token_slice = slice.get(index..token_end).ok_or(Abort::InvalidRange)?;
        tokens.push(TokenEntry {
            range: start + index..start + token_end,
            text: token_slice,
        });
        index = token_end;
    }
    Ok(tokens)
}

/// 判断字符是否属于需要逐字符高亮的中日韩文字或全角标点范围。
pub(super) fn is_cjk(character: char) -> bool {
    matches!(
        character as u32,
        0x2E80..=0x2EFF
            | 0x2F00..=0x2FDF
            | 0x3040..=0x30FF
            | 0x3100..=0x312F
            | 0x3190..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFFEF
            | 0x20000..=0x2FA1F
            | 0x30000..=0x3134F
    )
}

/// 判断字符是否可并入拉丁/Unicode 词 token；下划线保留在标识符词中，连字符作标点。
pub(super) fn is_word_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// 把 token 编辑步转换为连续覆盖块范围的行内片段；空侧范围落在运行游标处。
pub(super) fn assemble_inline_spans(
    old_tokens: &[TokenEntry<'_>],
    new_tokens: &[TokenEntry<'_>],
    diff: &SequenceDiff,
    old_start: usize,
    old_end: usize,
    new_start: usize,
    new_end: usize,
) -> Result<Vec<InlineSpan>, Abort> {
    let mut spans: Vec<InlineSpan> = Vec::new();
    let mut old_cursor = old_start;
    let mut new_cursor = new_start;
    if diff.prefix > 0 {
        let old_prefix_end = old_tokens
            .get(diff.prefix - 1)
            .ok_or(Abort::InvalidRange)?
            .range
            .end;
        let new_prefix_end = new_tokens
            .get(diff.prefix - 1)
            .ok_or(Abort::InvalidRange)?
            .range
            .end;
        let old_first = old_tokens.first().ok_or(Abort::InvalidRange)?;
        let new_first = new_tokens.first().ok_or(Abort::InvalidRange)?;
        if old_first.range.start != old_cursor || new_first.range.start != new_cursor {
            return Err(Abort::InvalidRange);
        }
        push_inline_span(
            &mut spans,
            InlineSpanKind::Equal,
            byte_range_to_u64(&(old_cursor..old_prefix_end))?,
            byte_range_to_u64(&(new_cursor..new_prefix_end))?,
        );
        old_cursor = old_prefix_end;
        new_cursor = new_prefix_end;
    }
    let mut pending_change: Option<(usize, usize, usize, usize)> = None;
    for op in &diff.ops {
        match *op {
            EditStep::Equal { old, new, len } => {
                flush_inline_change(&mut spans, &mut pending_change)?;
                let old_first = old_tokens.get(old).ok_or(Abort::InvalidRange)?;
                let new_first = new_tokens.get(new).ok_or(Abort::InvalidRange)?;
                if old_first.range.start != old_cursor || new_first.range.start != new_cursor {
                    return Err(Abort::InvalidRange);
                }
                let old_last = old_tokens
                    .get(
                        old.checked_add(len)
                            .and_then(|value| value.checked_sub(1))
                            .ok_or(Abort::InvalidRange)?,
                    )
                    .ok_or(Abort::InvalidRange)?;
                let new_last = new_tokens
                    .get(
                        new.checked_add(len)
                            .and_then(|value| value.checked_sub(1))
                            .ok_or(Abort::InvalidRange)?,
                    )
                    .ok_or(Abort::InvalidRange)?;
                push_inline_span(
                    &mut spans,
                    InlineSpanKind::Equal,
                    byte_range_to_u64(&(old_cursor..old_last.range.end))?,
                    byte_range_to_u64(&(new_cursor..new_last.range.end))?,
                );
                old_cursor = old_last.range.end;
                new_cursor = new_last.range.end;
            }
            EditStep::Delete { old, len } => {
                let first = old_tokens.get(old).ok_or(Abort::InvalidRange)?;
                if first.range.start != old_cursor {
                    return Err(Abort::InvalidRange);
                }
                let last_index = old
                    .checked_add(len)
                    .and_then(|value| value.checked_sub(1))
                    .ok_or(Abort::InvalidRange)?;
                let last = old_tokens.get(last_index).ok_or(Abort::InvalidRange)?;
                let end = last.range.end;
                let pending =
                    pending_change.get_or_insert((old_cursor, old_cursor, new_cursor, new_cursor));
                pending.1 = end;
                old_cursor = end;
            }
            EditStep::Insert { new, len } => {
                let first = new_tokens.get(new).ok_or(Abort::InvalidRange)?;
                if first.range.start != new_cursor {
                    return Err(Abort::InvalidRange);
                }
                let last_index = new
                    .checked_add(len)
                    .and_then(|value| value.checked_sub(1))
                    .ok_or(Abort::InvalidRange)?;
                let last = new_tokens.get(last_index).ok_or(Abort::InvalidRange)?;
                let end = last.range.end;
                let pending =
                    pending_change.get_or_insert((old_cursor, old_cursor, new_cursor, new_cursor));
                pending.3 = end;
                new_cursor = end;
            }
        }
    }
    flush_inline_change(&mut spans, &mut pending_change)?;
    if diff.suffix > 0 {
        let old_suffix_index = old_tokens
            .len()
            .checked_sub(diff.suffix)
            .ok_or(Abort::InvalidRange)?;
        let new_suffix_index = new_tokens
            .len()
            .checked_sub(diff.suffix)
            .ok_or(Abort::InvalidRange)?;
        let old_first = old_tokens
            .get(old_suffix_index)
            .ok_or(Abort::InvalidRange)?;
        let new_first = new_tokens
            .get(new_suffix_index)
            .ok_or(Abort::InvalidRange)?;
        if old_first.range.start != old_cursor || new_first.range.start != new_cursor {
            return Err(Abort::InvalidRange);
        }
        push_inline_span(
            &mut spans,
            InlineSpanKind::Equal,
            byte_range_to_u64(&(old_cursor..old_end))?,
            byte_range_to_u64(&(new_cursor..new_end))?,
        );
        old_cursor = old_end;
        new_cursor = new_end;
    }
    if old_cursor != old_end || new_cursor != new_end {
        return Err(Abort::InvalidRange);
    }
    Ok(spans)
}

/// 将当前非相等 token 运行合并为一个片段；两侧都有内容为 Replace，单侧为删除或插入。
pub(super) fn flush_inline_change(
    spans: &mut Vec<InlineSpan>,
    pending: &mut Option<(usize, usize, usize, usize)>,
) -> Result<(), Abort> {
    let Some((old_start, old_end, new_start, new_end)) = pending.take() else {
        return Ok(());
    };
    let kind = if old_start == old_end && new_start == new_end {
        return Ok(());
    } else if old_start == old_end {
        InlineSpanKind::Insert
    } else if new_start == new_end {
        InlineSpanKind::Delete
    } else {
        InlineSpanKind::Replace
    };
    push_inline_span(
        spans,
        kind,
        byte_range_to_u64(&(old_start..old_end))?,
        byte_range_to_u64(&(new_start..new_end))?,
    );
    Ok(())
}

/// 追加行内片段并合并相邻同类型片段，保持片段顺序覆盖且减少界面绘制节点。
pub(super) fn push_inline_span(
    spans: &mut Vec<InlineSpan>,
    kind: InlineSpanKind,
    old_range: Range<u64>,
    new_range: Range<u64>,
) {
    if old_range.is_empty() && new_range.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.kind == kind
        && last.old_range.end == old_range.start
        && last.new_range.end == new_range.start
    {
        last.old_range.end = old_range.end;
        last.new_range.end = new_range.end;
        return;
    }
    spans.push(InlineSpan {
        kind,
        old_range,
        new_range,
    });
}

/// 按差异块选择保留内容：左侧本地、右侧传入，或两侧按原字节顺序追加。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BlockChoice {
    KeepLocal,
    KeepIncoming,
    KeepBoth,
}

/// 合并错误。目标变化会携带具体字段变化集合并使旧确认失效，调用方必须刷新后重试。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeError {
    ReadOnlyDiff,
    ChoiceCountMismatch {
        expected: usize,
        actual: usize,
    },
    LocalDocumentMismatch,
    LocalRevisionMismatch,
    SnapshotIdentityMissing,
    IncomingIdentityMismatch,
    TargetChanged(TargetChanges),
    ReconfirmationRequired,
    InvalidAppliedRevision,
    UnexpectedAppliedRevision {
        expected: DocumentRevision,
        actual: DocumentRevision,
    },
    NoChangesToApply,
    AlreadyApplied,
    NoMergeTarget,
    UnsafeMerge(&'static str),
    CapacityExceeded,
    PreviewPending,
    PreviewCancelled,
}

/// 将计算层错误映射为内部中止原因，保持取消与超预算降级在两条路径上语义一致。
pub(super) fn map_diff_error(error: DiffError) -> Abort {
    match error {
        DiffError::Cancelled => Abort::Cancelled,
        DiffError::InvalidRange => Abort::InvalidRange,
    }
}

impl fmt::Display for MergeError {
    /// 输出具体的拒绝原因，便于界面区分只读、快照失效和二次变化并给出恢复动作。
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadOnlyDiff => formatter.write_str("差异已降级为只读摘要，不能生成合并事务"),
            Self::ChoiceCountMismatch { expected, actual } => write!(
                formatter,
                "块选择数量不匹配：期望 {expected} 个，实际 {actual} 个"
            ),
            Self::LocalDocumentMismatch => formatter.write_str("本地快照未绑定到目标文档"),
            Self::LocalRevisionMismatch => formatter.write_str("本地快照修订与合并基线不一致"),
            Self::SnapshotIdentityMissing => formatter.write_str("本地快照缺少文件身份"),
            Self::IncomingIdentityMismatch => formatter.write_str("外部快照身份与磁盘身份不一致"),
            Self::TargetChanged(changes) => {
                write!(formatter, "合并目标已变化，需要刷新并重新确认：{changes:?}")
            }
            Self::ReconfirmationRequired => {
                formatter.write_str("目标变化后旧确认已失效，需要重新确认")
            }
            Self::InvalidAppliedRevision => formatter.write_str("应用后的本地修订溢出"),
            Self::UnexpectedAppliedRevision { expected, actual } => write!(
                formatter,
                "应用后的本地修订不匹配：期望 {expected:?}，实际 {actual:?}"
            ),
            Self::NoChangesToApply => formatter.write_str("当前选择未产生任何本地修改"),
            Self::AlreadyApplied => formatter.write_str("合并事务已应用，不能重复应用"),
            Self::NoMergeTarget => formatter.write_str("当前差异对比没有可写回的共享文档目标"),
            Self::UnsafeMerge(reason) => write!(formatter, "保守合并校验失败：{reason}"),
            Self::CapacityExceeded => formatter.write_str("合并预览超出可用内存"),
            Self::PreviewPending => formatter.write_str("合并预览尚未就绪，请稍候"),
            Self::PreviewCancelled => formatter.write_str("合并预览已取消"),
        }
    }
}

/// 合并目标绑定：文档身份、路径、基线本地修订以及读取外部内容时的磁盘身份。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeTarget {
    pub document_id: DocumentId,
    pub target_path: PathBuf,
    pub base_revision: DocumentRevision,
    pub disk_identity: FileIdentity,
}

/// 确认或落盘前重新观察到的目标状态；磁盘缺失用 `None` 表示并触发身份变化。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetObservation {
    pub document_id: DocumentId,
    pub target_path: PathBuf,
    pub local_revision: DocumentRevision,
    pub disk_identity: Option<FileIdentity>,
}

/// 目标变化的细分标志，方便界面精确提示哪一项需要刷新或重新确认。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TargetChanges {
    pub document_changed: bool,
    pub path_changed: bool,
    pub revision_changed: bool,
    pub disk_identity_changed: bool,
}

impl TargetChanges {
    /// 任一字段变化即需要重新确认。
    pub fn any(self) -> bool {
        self.document_changed
            || self.path_changed
            || self.revision_changed
            || self.disk_identity_changed
    }

    /// 目标完全未变时返回 true，供调用方断言字段语义。
    pub fn unchanged(self) -> bool {
        !self.any()
    }
}

impl MergeTarget {
    /// 对比当前观察与期望修订，分别报告文档、路径、本地修订和磁盘身份变化。
    pub fn detect_changes(
        &self,
        expected_local_revision: DocumentRevision,
        observation: &TargetObservation,
    ) -> TargetChanges {
        TargetChanges {
            document_changed: observation.document_id != self.document_id,
            path_changed: observation.target_path != self.target_path,
            revision_changed: observation.local_revision != expected_local_revision,
            disk_identity_changed: observation.disk_identity.as_ref() != Some(&self.disk_identity),
        }
    }
}

/// 合并预览与最小源编辑；构建时验证应用这些编辑能逐字节还原预览，绝不重写未编辑区。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeDraft {
    pub merged_text: String,
    pub edits: Vec<SourceEdit>,
}

impl MergeDraft {
    /// 判断当前选择是否保持本地原文、无写回编辑。
    pub fn is_noop(&self) -> bool {
        self.edits.is_empty()
    }

    /// 以指定基线修订生成单个共享文档事务；编辑范围来自不可变快照 UTF-8 坐标。
    pub fn transaction(&self, base_revision: DocumentRevision) -> Transaction {
        Transaction::new(base_revision, self.edits.clone())
    }

    /// 生成与事务对应的 `DocumentMutationMap`，供各视图按原有契约重定位选区。
    pub fn mutation_map(&self, base_revision: DocumentRevision) -> DocumentMutationMap {
        DocumentMutationMap::from_transaction(&self.transaction(base_revision))
    }
}

/// 依据完整差异与逐块选择生成预览草稿；降级结果无完整块，因此不能调用此入口。
pub fn build_merge_draft(
    result: &DiffResult,
    choices: &[BlockChoice],
) -> Result<MergeDraft, MergeError> {
    build_merge_draft_inner(result, choices, None)
}

/// 可取消的后台合并预览构建；每次块选择变化都应取消旧任务，避免迟到预览覆盖新选择。
pub fn build_merge_draft_cancellable(
    result: &DiffResult,
    choices: &[BlockChoice],
    cancellation: &dyn CancellationCheck,
) -> Result<MergeDraft, MergeError> {
    build_merge_draft_inner(result, choices, Some(cancellation))
}
