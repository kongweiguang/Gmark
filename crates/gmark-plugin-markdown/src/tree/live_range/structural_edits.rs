// @author kongweiguang

use super::*;

/// 规划结构变更事务：保留未变化根块的原始字节，只在受影响锚点区间做删除/插入/替换。
///
/// 结构不确定（根块重叠、非 UTF-8 边界或 LCS 预算超限）返回 `None`，由调用方决定
/// 保守回退或进入待恢复状态，绝不能静默改写未编辑区域。
pub(crate) fn plan_structural_edits(
    old_document: &str,
    baseline: &[LiveRootBaseline],
    updates: &[LiveRootUpdate],
) -> Option<LiveCommitPlan> {
    validate_baseline(old_document, baseline)?;
    let pairs = align_roots(baseline, updates)?;
    let mut raw_edits: Vec<RawEdit> = Vec::new();
    let mut new_sources: Vec<Option<NewRootSource>> = vec![None; updates.len()];

    for &(old_index, new_index) in &pairs {
        let old_root = baseline.get(old_index)?;
        let update = updates.get(new_index)?;
        if old_root.block_id != update.block_id {
            return None;
        }
        if root_update_unchanged(old_root, update) {
            new_sources[new_index] = Some(NewRootSource::UnchangedOld {
                old_range: old_root.range.clone(),
                source_hash: old_root.source_hash,
            });
            continue;
        }
        let source = old_document.get(
            usize::try_from(old_root.range.start).ok()?
                ..usize::try_from(old_root.range.end).ok()?,
        )?;
        if source.len() as u64 != old_root.source_len
            || hash_source_text(source) != old_root.source_hash
        {
            return None;
        }
        let Some((local_range, replacement)) = minimal_utf8_edit(source, &update.serialized) else {
            new_sources[new_index] = Some(NewRootSource::UnchangedOld {
                old_range: old_root.range.clone(),
                source_hash: old_root.source_hash,
            });
            continue;
        };
        let start = old_root.range.start.checked_add(local_range.start as u64)?;
        let edit_end = old_root.range.start.checked_add(local_range.end as u64)?;
        new_sources[new_index] = Some(NewRootSource::MatchedChanged {
            old_root_start: old_root.range.start,
            source_len: update.serialized.len() as u64,
        });
        raw_edits.push(RawEdit {
            range: start..edit_end,
            replacement,
            root_block_id: old_root.block_id,
            root_range: old_root.range.clone(),
            root_expected_source: source.to_owned(),
            kind: RawEditKind::MatchedContent { new_index },
            no_op: false,
        });
    }

    for boundary in 0..=pairs.len() {
        let left = boundary
            .checked_sub(1)
            .and_then(|idx| pairs.get(idx).copied());
        let right = pairs.get(boundary).copied();
        let old_begin = left.map(|(old_index, _)| old_index + 1).unwrap_or(0);
        let old_end = right
            .map(|(old_index, _)| old_index)
            .unwrap_or(baseline.len());
        let new_begin = left.map(|(_, new_index)| new_index + 1).unwrap_or(0);
        let new_end = right
            .map(|(_, new_index)| new_index)
            .unwrap_or(updates.len());
        if old_begin > old_end
            || new_begin > new_end
            || old_begin > baseline.len()
            || new_begin > updates.len()
        {
            return None;
        }
        let old_between = &baseline[old_begin..old_end];
        let new_between: Vec<(usize, &LiveRootUpdate)> = updates[new_begin..new_end]
            .iter()
            .enumerate()
            .map(|(offset, update)| (new_begin + offset, update))
            .collect();
        if old_between.is_empty() && new_between.is_empty() {
            continue;
        }
        let left_root = left.map(|(old_index, _)| &baseline[old_index]);
        let right_root = right.map(|(old_index, _)| &baseline[old_index]);
        if old_between.is_empty() {
            // 纯插入：插在左锚点末尾（保留原锚点间距给新块尾部）或右锚点起点之前。
            let mut sequence = RootSequenceBuilder::new(left_root);
            for (new_index, update) in new_between.iter() {
                sequence.push_update(*new_index, update);
            }
            if left_root.is_none()
                && let Some(right_root) = right_root
            {
                sequence.push_right_anchor(right_root);
            }
            let insert_at = if let Some(left_root) = left_root {
                left_root.range.end
            } else if let Some(right_root) = right_root {
                right_root.range.start
            } else {
                0
            };
            raw_edits.push(RawEdit {
                range: insert_at..insert_at,
                replacement: sequence.output,
                root_block_id: new_between
                    .first()
                    .map(|(_, update)| update.block_id)
                    .unwrap_or(0),
                root_range: insert_at..insert_at,
                root_expected_source: String::new(),
                kind: RawEditKind::Segment {
                    pieces: sequence.pieces,
                },
                no_op: false,
            });
        } else if new_between.is_empty() {
            // 纯删除：吸收一侧锚点间隔，避免留下重复空行。
            let (range, replacement) = match (left_root, right_root) {
                (Some(left_root), Some(right_root)) => (
                    left_root.range.end..right_root.range.start,
                    separator(
                        left_root.is_list_item,
                        left_root.is_empty_paragraph,
                        right_root.is_list_item,
                        right_root.is_empty_paragraph,
                    ),
                ),
                (Some(left_root), None) => (
                    left_root.range.end..old_between.last()?.range.end,
                    String::new(),
                ),
                (None, Some(right_root)) => (
                    old_between.first()?.range.start..right_root.range.start,
                    String::new(),
                ),
                (None, None) => (
                    old_between.first()?.range.start..old_between.last()?.range.end,
                    String::new(),
                ),
            };
            raw_edits.push(RawEdit {
                range,
                replacement,
                root_block_id: old_between.first().map(|root| root.block_id).unwrap_or(0),
                root_range: old_between
                    .first()
                    .map(|root| root.range.clone())
                    .unwrap_or_default(),
                root_expected_source: String::new(),
                kind: RawEditKind::Segment { pieces: Vec::new() },
                no_op: false,
            });
        } else {
            // 删除与插入相邻或移动造成的中段替换。
            let range = match (left_root, right_root) {
                (Some(left_root), Some(right_root)) => left_root.range.end..right_root.range.start,
                (Some(left_root), None) => left_root.range.end..old_between.last()?.range.end,
                (None, Some(right_root)) => {
                    old_between.first()?.range.start..right_root.range.start
                }
                (None, None) => old_between.first()?.range.start..old_between.last()?.range.end,
            };
            let mut sequence = RootSequenceBuilder::new(left_root);
            for (new_index, update) in new_between.iter() {
                sequence.push_update(*new_index, update);
            }
            if let Some(right_root) = right_root {
                sequence.push_right_anchor(right_root);
            }
            raw_edits.push(RawEdit {
                range,
                replacement: sequence.output,
                root_block_id: new_between
                    .first()
                    .map(|(_, update)| update.block_id)
                    .unwrap_or(0),
                root_range: old_between
                    .first()
                    .map(|root| root.range.clone())
                    .unwrap_or_default(),
                root_expected_source: String::new(),
                kind: RawEditKind::Segment {
                    pieces: sequence.pieces,
                },
                no_op: false,
            });
        }
    }

    raw_edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
    for window in raw_edits.windows(2) {
        if window[1].range.start < window[0].range.end {
            return None;
        }
    }

    let mut delta = 0_i128;
    let mut new_bindings: Vec<Option<LiveRootBaseline>> = vec![None; updates.len()];
    let mut planned_edits = Vec::new();
    for edit in &mut raw_edits {
        let expected_source = old_document
            .get(usize::try_from(edit.range.start).ok()?..usize::try_from(edit.range.end).ok()?)?;
        edit.no_op = expected_source == edit.replacement;
        let new_edit_start = shift_offset(edit.range.start, delta)?;
        match &edit.kind {
            RawEditKind::MatchedContent { new_index } => {
                let Some(NewRootSource::MatchedChanged {
                    old_root_start,
                    source_len,
                }) = new_sources
                    .get(*new_index)
                    .and_then(|source| source.as_ref())
                else {
                    return None;
                };
                let start = shift_offset(*old_root_start, delta)?;
                let end = start.checked_add(*source_len)?;
                let update = updates.get(*new_index)?;
                new_bindings[*new_index] = Some(LiveRootBaseline {
                    block_id: update.block_id,
                    range: start..end,
                    source_len: *source_len,
                    source_hash: hash_source_text(&update.serialized),
                    baseline_epoch: update.content_epoch,
                    is_list_item: update.is_list_item,
                    is_empty_paragraph: update.is_empty_paragraph,
                    meta_tag: update.meta_tag,
                });
            }
            RawEditKind::Segment { pieces } => {
                for piece in pieces {
                    let update = updates.get(piece.update_index)?;
                    let source_len = update.serialized.len() as u64;
                    let start = new_edit_start.checked_add(piece.offset_in_replacement as u64)?;
                    let end = start.checked_add(source_len)?;
                    if new_bindings[piece.update_index].is_some() {
                        return None;
                    }
                    new_bindings[piece.update_index] = Some(LiveRootBaseline {
                        block_id: update.block_id,
                        range: start..end,
                        source_len,
                        source_hash: hash_source_text(&update.serialized),
                        baseline_epoch: update.content_epoch,
                        is_list_item: update.is_list_item,
                        is_empty_paragraph: update.is_empty_paragraph,
                        meta_tag: update.meta_tag,
                    });
                }
            }
        }
        if !edit.no_op {
            let (root_range, root_expected_source) = match &edit.kind {
                RawEditKind::MatchedContent { .. } => {
                    (edit.root_range.clone(), edit.root_expected_source.clone())
                }
                RawEditKind::Segment { .. } => (edit.range.clone(), expected_source.to_owned()),
            };
            planned_edits.push(LiveEditPlan {
                root_block_id: edit.root_block_id,
                root_range,
                root_expected_source,
                edit_range: edit.range.clone(),
                expected_source: expected_source.to_owned(),
                replacement: edit.replacement.clone(),
            });
        }
        delta += edit.replacement.len() as i128 - (edit.range.end - edit.range.start) as i128;
    }

    for (new_index, source) in new_sources.into_iter().enumerate() {
        let Some(NewRootSource::UnchangedOld {
            old_range,
            source_hash,
        }) = source
        else {
            continue;
        };
        let old_start = old_range.start;
        let old_end = old_range.end;
        let mut mapped_delta = 0_i128;
        for edit in &raw_edits {
            if edit.range.end <= old_start {
                mapped_delta +=
                    edit.replacement.len() as i128 - (edit.range.end - edit.range.start) as i128;
            } else if edit.range.start >= old_end {
                continue;
            } else if !edit.no_op {
                return None;
            }
        }
        let start = shift_offset(old_start, mapped_delta)?;
        let end = shift_offset(old_end, mapped_delta)?;
        let update = updates.get(new_index)?;
        let source_len = end.checked_sub(start)?;
        new_bindings[new_index] = Some(LiveRootBaseline {
            block_id: update.block_id,
            range: start..end,
            source_len,
            source_hash,
            baseline_epoch: update.content_epoch,
            is_list_item: update.is_list_item,
            is_empty_paragraph: update.is_empty_paragraph,
            meta_tag: update.meta_tag,
        });
    }

    // 用规划结果回放新正文并校验每个新根块的源码归属，任何偏差都回退保守路径。
    let mut new_document = String::new();
    let mut cursor = 0usize;
    for edit in &raw_edits {
        let start = usize::try_from(edit.range.start).ok()?;
        let end = usize::try_from(edit.range.end).ok()?;
        if start < cursor {
            return None;
        }
        new_document.push_str(old_document.get(cursor..start)?);
        new_document.push_str(&edit.replacement);
        cursor = end;
    }
    new_document.push_str(old_document.get(cursor..)?);
    let mut ordered_bindings = Vec::with_capacity(updates.len());
    for binding in new_bindings {
        let binding = binding?;
        let start = usize::try_from(binding.range.start).ok()?;
        let end = usize::try_from(binding.range.end).ok()?;
        let actual = new_document.get(start..end)?;
        if actual.len() as u64 != binding.source_len
            || hash_source_text(actual) != binding.source_hash
        {
            return None;
        }
        ordered_bindings.push(binding);
    }
    for window in ordered_bindings.windows(2) {
        if window[1].range.start < window[0].range.end {
            return None;
        }
    }
    Some(LiveCommitPlan {
        edits: planned_edits,
        new_bindings: ordered_bindings,
    })
}

#[derive(Clone, Debug)]
pub(super) struct NewRootPiece {
    pub(super) update_index: usize,
    pub(super) offset_in_replacement: usize,
}

#[derive(Clone, Debug)]
pub(super) enum NewRootSource {
    UnchangedOld {
        old_range: Range<u64>,
        source_hash: u64,
    },
    MatchedChanged {
        old_root_start: u64,
        source_len: u64,
    },
}

#[derive(Clone, Debug)]
pub(super) enum RawEditKind {
    MatchedContent { new_index: usize },
    Segment { pieces: Vec<NewRootPiece> },
}

#[derive(Clone, Debug)]
pub(super) struct RawEdit {
    pub(super) range: Range<u64>,
    pub(super) replacement: String,
    pub(super) root_block_id: u128,
    pub(super) root_range: Range<u64>,
    pub(super) root_expected_source: String,
    pub(super) kind: RawEditKind,
    pub(super) no_op: bool,
}

pub(super) fn validate_baseline(old_document: &str, baseline: &[LiveRootBaseline]) -> Option<()> {
    let mut previous_end = 0u64;
    for root in baseline {
        if root.range.start > root.range.end
            || root.range.start < previous_end
            || root.range.end > u64::try_from(old_document.len()).ok()?
        {
            return None;
        }
        let start = usize::try_from(root.range.start).ok()?;
        let end = usize::try_from(root.range.end).ok()?;
        let source = old_document.get(start..end)?;
        if root.source_len != root.range.end.saturating_sub(root.range.start)
            || source.len() as u64 != root.source_len
            || hash_source_text(source) != root.source_hash
        {
            return None;
        }
        previous_end = root.range.end;
    }
    Some(())
}

/// 以前后缀裁剪 + 有界 LCS 对齐根块身份；超预算返回 `None` 由上层保守处理。
pub(super) fn align_roots(
    baseline: &[LiveRootBaseline],
    updates: &[LiveRootUpdate],
) -> Option<Vec<(usize, usize)>> {
    let old_len = baseline.len();
    let new_len = updates.len();
    let mut prefix = 0usize;
    while prefix < old_len
        && prefix < new_len
        && baseline[prefix].block_id == updates[prefix].block_id
    {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < old_len.saturating_sub(prefix)
        && suffix < new_len.saturating_sub(prefix)
        && baseline[old_len - 1 - suffix].block_id == updates[new_len - 1 - suffix].block_id
    {
        suffix += 1;
    }
    let old_mid_len = old_len - prefix - suffix;
    let new_mid_len = new_len - prefix - suffix;
    if old_mid_len.saturating_mul(new_mid_len) > 1_000_000 {
        return None;
    }
    let old_mid = &baseline[prefix..prefix + old_mid_len];
    let new_mid = &updates[prefix..prefix + new_mid_len];
    let mut lcs = vec![vec![0usize; new_mid_len + 1]; old_mid_len + 1];
    for i in (0..old_mid_len).rev() {
        for j in (0..new_mid_len).rev() {
            lcs[i][j] = if old_mid[i].block_id == new_mid[j].block_id {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let mut pairs = Vec::with_capacity(old_len.min(new_len));
    for i in 0..prefix {
        pairs.push((i, i));
    }
    let mut i = 0usize;
    let mut j = 0usize;
    while i < old_mid_len && j < new_mid_len {
        if old_mid[i].block_id == new_mid[j].block_id {
            pairs.push((prefix + i, prefix + j));
            i += 1;
            j += 1;
        } else if lcs[i + 1][j] >= lcs[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    for offset in 0..suffix {
        pairs.push((old_len - suffix + offset, new_len - suffix + offset));
    }
    Some(pairs)
}

/// 按根块实际布局拼接替换片段，保留显式空根在列表项之间只贡献一条空行的规则。
///
/// 逐对调用 `separator` 时，空根之后缺少“前一个非空根是否为列表项”的上下文，
/// 会把 `列表项 -> 空根 -> 列表项` 拼成两个空行。这里跨空根延续该上下文。
struct RootSequenceBuilder {
    output: String,
    pieces: Vec<NewRootPiece>,
    started: bool,
    last_was_empty: bool,
    last_non_empty_is_list: Option<bool>,
}

impl RootSequenceBuilder {
    fn new(left_root: Option<&LiveRootBaseline>) -> Self {
        let (started, last_was_empty, last_non_empty_is_list) = match left_root {
            Some(root) => (
                true,
                root.is_empty_paragraph,
                (!root.is_empty_paragraph).then_some(root.is_list_item),
            ),
            None => (false, false, None),
        };
        Self {
            output: String::new(),
            pieces: Vec::new(),
            started,
            last_was_empty,
            last_non_empty_is_list,
        }
    }

    fn push_boundary(&mut self, next_is_empty: bool, next_is_list: bool) {
        if !self.started {
            return;
        }
        let newlines = if next_is_empty {
            1
        } else if self.last_was_empty {
            match self.last_non_empty_is_list {
                Some(true) if next_is_list => 1,
                Some(_) => 2,
                None => 1,
            }
        } else if self.last_non_empty_is_list == Some(true) && next_is_list {
            1
        } else {
            2
        };
        for _ in 0..newlines {
            self.output.push('\n');
        }
    }

    fn push_update(&mut self, update_index: usize, update: &LiveRootUpdate) {
        self.push_boundary(update.is_empty_paragraph, update.is_list_item);
        let offset_in_replacement = self.output.len();
        self.pieces.push(NewRootPiece {
            update_index,
            offset_in_replacement,
        });
        self.output.push_str(&update.serialized);
        self.started = true;
        self.last_was_empty = update.is_empty_paragraph;
        if !update.is_empty_paragraph {
            self.last_non_empty_is_list = Some(update.is_list_item);
        }
    }

    fn push_right_anchor(&mut self, right_root: &LiveRootBaseline) {
        self.push_boundary(right_root.is_empty_paragraph, right_root.is_list_item);
    }
}

pub(super) fn separator(
    previous_is_list_item: bool,
    previous_is_empty: bool,
    next_is_list_item: bool,
    next_is_empty: bool,
) -> String {
    if next_is_empty {
        "\n".to_owned()
    } else if previous_is_empty {
        "\n\n".to_owned()
    } else if previous_is_list_item && next_is_list_item {
        "\n".to_owned()
    } else {
        "\n\n".to_owned()
    }
}

pub(super) fn shift_offset(offset: u64, delta: i128) -> Option<u64> {
    let shifted = i128::from(offset) + delta;
    u64::try_from(shifted).ok()
}
