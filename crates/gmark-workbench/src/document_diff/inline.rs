// @author kongweiguang

use super::*;

/// Tokenization of words/chinese characters: Latin words are converted into tokens, while CJK
/// characters and punctuation marks are processed character by character. Line wrap sequences are
/// treated as separate tokens. This ensures that English words are highlighted appropriately, while
/// Chinese characters are compared at the character level rather than the sentence level.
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

/// Determine whether a character falls within the range of characters that require highlighting individually. These characters include Chinese, Japanese, and Korean letters, as well as full-width punctuation marks.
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

/// Determine whether a character can be incorporated into a Latin/Unicode word token. Underscores are retained within identifier words, while hyphens are used as punctuation marks.
pub(super) fn is_word_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// Convert the token editing steps into inline segments that overwrite the entire block range; the empty side range falls within the running cursor position.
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

/// Combine the operations for those tokens that are not equal to each other into a single operation. Both sides of the operation will have the "Replace" option; however, one side will involve deletion or insertion operations.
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

/// Add inline segments and merge adjacent segments of the same type, maintaining the order of segments while reducing the number of interface rendering nodes.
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

/// Select the content to be retained based on the difference between the two blocks: either by choosing from the local files on the left side, or by selecting the files that were uploaded on the right side. Alternatively, the files can be added in their original byte order on both sides.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BlockChoice {
    KeepLocal,
    KeepIncoming,
    KeepBoth,
}

/// Merge error occurred. Any changes to the target will include a set of specific fields that need to be updated, and the old confirmations will become invalid. The caller must refresh the data and try again.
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

/// Map the calculation layer errors to internal abort reasons, ensuring that the semantics of cancel and degrade due to budget exceeded are consistent on both paths.
pub(super) fn map_diff_error(error: DiffError) -> Abort {
    match error {
        DiffError::Cancelled => Abort::Cancelled,
        DiffError::InvalidRange => Abort::InvalidRange,
    }
}

impl fmt::Display for MergeError {
    /// Specify the specific reasons for the rejection, so that it is easy to distinguish between read-only status, invalid snapshot, and other changes. Also, provide instructions on how to restore the situation.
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

/// Combined target bindings: document identity, path, local revisions of baselines, as well as disk identity during the reading of external content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeTarget {
    pub document_id: DocumentId,
    pub target_path: PathBuf,
    pub base_revision: DocumentRevision,
    pub disk_identity: FileIdentity,
}

/// The target state observed again before confirmation or persist to disk; disk loss is represented by `None`, which triggers an identity change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetObservation {
    pub document_id: DocumentId,
    pub target_path: PathBuf,
    pub local_revision: DocumentRevision,
    pub disk_identity: Option<FileIdentity>,
}

/// Detailed indicators for changes in targets, enabling the interface to accurately indicate which items need to be refreshed or reconfirmed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TargetChanges {
    pub document_changed: bool,
    pub path_changed: bool,
    pub revision_changed: bool,
    pub disk_identity_changed: bool,
}

impl TargetChanges {
    /// Any changes to any field require reconfirmation.
    pub fn any(self) -> bool {
        self.document_changed
            || self.path_changed
            || self.revision_changed
            || self.disk_identity_changed
    }

    /// Returns true when the target remains unchanged, allowing the caller to assert the semantics of the field.
    pub fn unchanged(self) -> bool {
        !self.any()
    }
}

impl MergeTarget {
    /// Compare the current state with the desired revisions. Report differences regarding documents, paths, local changes, and disk identities.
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

/// Merge preview functionality with minimal source editing capabilities. During compilation, it is ensured that these edits are applied byte by byte, ensuring that unedited areas remain unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeDraft {
    pub merged_text: String,
    pub edits: Vec<SourceEdit>,
}

impl MergeDraft {
    /// Determine whether to keep the selected text in its original local format, or perform a write-back edit.
    pub fn is_noop(&self) -> bool {
        self.edits.is_empty()
    }

    /// Generate a single shared document transaction using the specified baseline revision; the editing range comes from immutable snapshot UTF-8 coordinates.
    pub fn transaction(&self, base_revision: DocumentRevision) -> Transaction {
        Transaction::new(base_revision, self.edits.clone())
    }

    /// Generate the `DocumentMutationMap` corresponding to the transaction, so that each view can reposition the selection according to the original contract.
    pub fn mutation_map(&self, base_revision: DocumentRevision) -> DocumentMutationMap {
        DocumentMutationMap::from_transaction(&self.transaction(base_revision))
    }
}

/// Generate a preview draft based on complete differences and block-by-block selection. Since there are no complete blocks in the degrade result, this entry cannot be called.
pub fn build_merge_draft(
    result: &DiffResult,
    choices: &[BlockChoice],
) -> Result<MergeDraft, MergeError> {
    build_merge_draft_inner(result, choices, None)
}

/// The background merging preview build can be canceled. Each time the block selection changes, old tasks should be canceled to prevent late preview overwriting of the new selections.
pub fn build_merge_draft_cancellable(
    result: &DiffResult,
    choices: &[BlockChoice],
    cancellation: &dyn CancellationCheck,
) -> Result<MergeDraft, MergeError> {
    build_merge_draft_inner(result, choices, Some(cancellation))
}
