// @author kongweiguang

//! Live 范围事务的纯数据规划：顶层根块源码归属、最小 UTF-8 差异与结构变更回退。
//!
//! 这里不依赖 GPUI 或文档控制器，便于把“未编辑源码保持原字节”“结构变更只替换受影响组”
//! 等高风险规则固定为可独立执行的纯逻辑测试；视图层只负责把块树序列化为更新描述，
//! 再交给共享文档按原 revision 与源码范围校验提交。

use std::ops::Range;

use gmark_document::DocumentSnapshot;
use gmark_document_core::{DocumentMutationMap, SourceAffinity, SourceAnchor};

/// 计算根块原文的轻量指纹，替代常驻源码副本校验旧修订与错误文档。
pub(crate) fn hash_source_text(text: &str) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// 沿连续 mutation 链平移根块范围；链中任一编辑触碰范围即拒绝，保持保守重定位。
pub(crate) fn map_live_range_through_chain(
    range: &Range<u64>,
    chain: &[DocumentMutationMap],
) -> Option<Range<u64>> {
    let mut mapped = range.clone();
    if mapped.start > mapped.end {
        return None;
    }
    for mutation in chain {
        let edits = mutation.edits();
        for window in edits.windows(2) {
            if window[1].range.start < window[0].range.end {
                return None;
            }
        }
        for edit in edits {
            if edit.range.start == edit.range.end {
                if edit.range.start >= mapped.start && edit.range.start <= mapped.end {
                    return None;
                }
            } else if edit.range.start < mapped.end && edit.range.end > mapped.start {
                return None;
            }
        }
        let start = mutation
            .map_anchor(SourceAnchor::new(mapped.start, SourceAffinity::After))
            .byte_offset;
        let end = mutation
            .map_anchor(SourceAnchor::new(mapped.end, SourceAffinity::Before))
            .byte_offset;
        if start > end {
            return None;
        }
        mapped = start..end;
    }
    Some(mapped)
}

/// 按根块范围读取权威源码的只读抽象。
///
/// Live 规划不再把每个根块的 `source_text` 与规范化序列化各存一份：未变化根块只保存
/// 范围与内容代次，真正编辑时才从共享不可变快照按范围读取目标根块，避免整文副本常驻。
pub(crate) trait LiveSourceText {
    fn source_range(&self, range: Range<u64>) -> Option<String>;
}

impl LiveSourceText for str {
    fn source_range(&self, range: Range<u64>) -> Option<String> {
        let start = usize::try_from(range.start).ok()?;
        let end = usize::try_from(range.end).ok()?;
        self.get(start..end).map(str::to_owned)
    }
}

impl LiveSourceText for DocumentSnapshot {
    /// 仅在根块真正变化时物化该范围的不可变快照文本，不复制整篇正文。
    fn source_range(&self, range: Range<u64>) -> Option<String> {
        let start = usize::try_from(range.start).ok()?;
        let end = usize::try_from(range.end).ok()?;
        if start > end || end > self.len() {
            return None;
        }
        self.text_for_range(start..end).ok()
    }
}

/// 顶层根块在权威快照中的基线归属。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LiveRootBaseline {
    /// 根块稳定身份，用于识别移动、删除与新增根块。
    pub block_id: u128,
    /// 该根块在基线快照中的 UTF-8 字节范围（不含根间分隔空行与文末换行）。
    pub range: Range<u64>,
    /// 根块当前源码长度；本地编辑只更新长度与偏移，不再克隆源码文本。
    pub source_len: u64,
    /// 根块原文指纹；结构规划与错误文档校验无需常驻源码副本。
    pub source_hash: u64,
    /// 基线安装时实体的内容代次；代次与元数据指纹不变即可判定“仅聚焦/未改内容”。
    pub baseline_epoch: u64,
    /// 根块是否为列表项，决定相邻根块之间使用单换行还是空行分隔。
    pub is_list_item: bool,
    /// 根块是否为空段落代理，结构插入时用于保持空段落语义。
    pub is_empty_paragraph: bool,
    /// 轻量元数据指纹（种类/表格形状/表格内容/子块数等），用于定位受影响根块。
    pub meta_tag: u64,
}

/// 当前块树中单个根块的序列化更新描述。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LiveRootUpdate {
    pub block_id: u128,
    pub serialized: String,
    /// 块实体当前内容代次；未变化根块可跳过规范化序列化比较。
    pub content_epoch: u64,
    pub is_empty_paragraph: bool,
    pub is_list_item: bool,
    pub meta_tag: u64,
}

/// 判断根块是否与基线完全一致，避免为仅聚焦或未变根块读取快照与做序列化差异。
pub(crate) fn root_update_unchanged(baseline: &LiveRootBaseline, update: &LiveRootUpdate) -> bool {
    baseline.block_id == update.block_id
        && baseline.baseline_epoch == update.content_epoch
        && baseline.meta_tag == update.meta_tag
        && baseline.is_list_item == update.is_list_item
        && baseline.is_empty_paragraph == update.is_empty_paragraph
}

/// 一条待提交的 Live 范围编辑。
///
/// 同时保留根块范围与编辑子范围，使共享文档能在 revision 前进时做有界、可验证的
/// 重定位；不保存整篇旧正文，避免普通输入复制全文。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LiveEditPlan {
    pub root_block_id: u128,
    pub root_range: Range<u64>,
    pub root_expected_source: String,
    pub edit_range: Range<u64>,
    pub expected_source: String,
    pub replacement: String,
}

/// 结构变更事务规划结果：编辑列表与提交成功后的根块归属。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LiveCommitPlan {
    pub edits: Vec<LiveEditPlan>,
    pub new_bindings: Vec<LiveRootBaseline>,
}

/// 计算 UTF-8 安全的最小连续替换范围。
///
/// 按字符而不是字节收缩前后缀，确保生成的编辑范围始终落在字符边界；
/// 与投影差分语义一致，且不依赖外部 crate 以便纯逻辑独立验证。
pub(crate) fn minimal_utf8_edit(previous: &str, current: &str) -> Option<(Range<usize>, String)> {
    if previous == current {
        return None;
    }
    let prefix = previous
        .chars()
        .zip(current.chars())
        .take_while(|(left, right)| left == right)
        .map(|(ch, _)| ch.len_utf8())
        .sum::<usize>();
    let previous_tail = &previous[prefix..];
    let current_tail = &current[prefix..];
    let suffix = previous_tail
        .chars()
        .rev()
        .zip(current_tail.chars().rev())
        .take_while(|(left, right)| left == right)
        .map(|(ch, _)| ch.len_utf8())
        .sum::<usize>();
    Some((
        prefix..previous.len().saturating_sub(suffix),
        current[prefix..current.len().saturating_sub(suffix)].to_owned(),
    ))
}

/// 为一批对齐的根块基线/更新生成内容编辑；任一根块身份不匹配即返回保守错误。
///
/// 只对内容代次或元数据确实变化的根块按范围读取源码，未变化根块不触发快照读取。
pub(crate) fn plan_root_edits<S: LiveSourceText + ?Sized>(
    source: &S,
    baselines: &[LiveRootBaseline],
    updates: &[LiveRootUpdate],
) -> Result<Vec<LiveEditPlan>, ()> {
    if baselines.len() != updates.len() {
        return Err(());
    }
    let mut edits = Vec::new();
    for (root, update) in baselines.iter().zip(updates.iter()) {
        if root.block_id != update.block_id {
            return Err(());
        }
        if root_update_unchanged(root, update) {
            continue;
        }
        let root_source = source.source_range(root.range.clone()).ok_or(())?;
        if root_source.len() as u64 != root.source_len
            || hash_source_text(&root_source) != root.source_hash
        {
            return Err(());
        }
        let Some((local_range, replacement)) = minimal_utf8_edit(&root_source, &update.serialized)
        else {
            continue;
        };
        if local_range.end > root_source.len() {
            return Err(());
        }
        let expected_source = root_source.get(local_range.clone()).ok_or(())?.to_owned();
        let start = root
            .range
            .start
            .checked_add(local_range.start as u64)
            .ok_or(())?;
        let end = root
            .range
            .start
            .checked_add(local_range.end as u64)
            .ok_or(())?;
        if end > root.range.end {
            return Err(());
        }
        edits.push(LiveEditPlan {
            root_block_id: root.block_id,
            root_range: root.range.clone(),
            root_expected_source: root_source,
            edit_range: start..end,
            expected_source,
            replacement,
        });
    }
    Ok(edits)
}

/// 为选定根块生成内容编辑；只比较内容代次与序列化结果，仅聚焦或规范化无变化时不产生编辑。
#[cfg(test)]
pub(crate) fn plan_selected_root_edits<S: LiveSourceText + ?Sized>(
    source: &S,
    baseline: &[LiveRootBaseline],
    selected: &[(usize, LiveRootUpdate)],
) -> Option<Vec<LiveEditPlan>> {
    let mut edits = Vec::new();
    let mut ordered = selected.to_vec();
    ordered.sort_by_key(|(index, _)| *index);
    let mut previous_index = None;
    for (index, update) in ordered {
        if previous_index == Some(index) {
            return None;
        }
        previous_index = Some(index);
        let root = baseline.get(index)?;
        if root.block_id != update.block_id {
            return None;
        }
        if root_update_unchanged(root, &update) {
            continue;
        }
        let root_source = source.source_range(root.range.clone())?;
        if root_source.len() as u64 != root.source_len
            || hash_source_text(&root_source) != root.source_hash
        {
            return None;
        }
        let Some((local_range, replacement)) = minimal_utf8_edit(&root_source, &update.serialized)
        else {
            continue;
        };
        if local_range.end > root_source.len() {
            return None;
        }
        let expected_source = root_source.get(local_range.clone())?.to_owned();
        let start = root.range.start.checked_add(local_range.start as u64)?;
        let end = root.range.start.checked_add(local_range.end as u64)?;
        if end > root.range.end {
            return None;
        }
        edits.push(LiveEditPlan {
            root_block_id: root.block_id,
            root_range: root.range.clone(),
            root_expected_source: root_source,
            edit_range: start..end,
            expected_source,
            replacement,
        });
    }
    Some(edits)
}

/// 内容编辑提交成功后原地更新根块归属，避免重建整棵树并把未编辑根块重新序列化。
#[cfg(test)]
pub(crate) fn rebind_after_selected_edits(
    old_document: &str,
    baseline: &[LiveRootBaseline],
    selected: &[(usize, LiveRootUpdate)],
    edits: &[LiveEditPlan],
) -> Option<Vec<LiveRootBaseline>> {
    let mut updates_by_index = std::collections::BTreeMap::new();
    for (index, update) in selected {
        if updates_by_index.insert(*index, update.clone()).is_some() {
            return None;
        }
    }
    let mut delta = 0_i128;
    let mut next = Vec::with_capacity(baseline.len());
    for (index, root) in baseline.iter().enumerate() {
        let start = shift_offset(root.range.start, delta)?;
        if let Some(update) = updates_by_index.get(&index) {
            if update.block_id != root.block_id {
                return None;
            }
            let mut source = old_document
                .get(
                    usize::try_from(root.range.start).ok()?
                        ..usize::try_from(root.range.end).ok()?,
                )?
                .to_owned();
            let mut local_delta = 0_i128;
            for edit in edits
                .iter()
                .filter(|edit| edit.root_block_id == root.block_id)
            {
                if edit.edit_range.start < root.range.start || edit.edit_range.end > root.range.end
                {
                    return None;
                }
                let rel_start = usize::try_from(edit.edit_range.start - root.range.start).ok()?;
                let rel_end = usize::try_from(edit.edit_range.end - root.range.start).ok()?;
                if source.get(rel_start..rel_end)? != edit.expected_source {
                    return None;
                }
                source.replace_range(rel_start..rel_end, &edit.replacement);
                local_delta += edit.replacement.len() as i128
                    - (edit.edit_range.end - edit.edit_range.start) as i128;
            }
            if source != update.serialized {
                return None;
            }
            let end = start.checked_add(source.len() as u64)?;
            next.push(LiveRootBaseline {
                block_id: root.block_id,
                range: start..end,
                source_len: source.len() as u64,
                source_hash: hash_source_text(&source),
                baseline_epoch: update.content_epoch,
                is_list_item: update.is_list_item,
                is_empty_paragraph: update.is_empty_paragraph,
                meta_tag: update.meta_tag,
            });
            delta += local_delta;
        } else {
            let end = start.checked_add(root.source_len)?;
            next.push(LiveRootBaseline {
                block_id: root.block_id,
                range: start..end,
                source_len: root.source_len,
                source_hash: root.source_hash,
                baseline_epoch: root.baseline_epoch,
                is_list_item: root.is_list_item,
                is_empty_paragraph: root.is_empty_paragraph,
                meta_tag: root.meta_tag,
            });
        }
    }
    Some(next)
}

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
            let mut replacement = String::new();
            let mut pieces = Vec::new();
            if let Some(left_root) = left_root {
                replacement.push_str(&separator(
                    left_root.is_list_item,
                    left_root.is_empty_paragraph,
                    new_between[0].1.is_list_item,
                    new_between[0].1.is_empty_paragraph,
                ));
            }
            for (offset, (new_index, update)) in new_between.iter().enumerate() {
                if offset > 0 {
                    let previous = new_between[offset - 1].1;
                    replacement.push_str(&separator(
                        previous.is_list_item,
                        previous.is_empty_paragraph,
                        update.is_list_item,
                        update.is_empty_paragraph,
                    ));
                }
                let piece_offset = replacement.len();
                replacement.push_str(&update.serialized);
                pieces.push(NewRootPiece {
                    update_index: *new_index,
                    offset_in_replacement: piece_offset,
                });
            }
            if left_root.is_none()
                && let Some(right_root) = right_root
            {
                let last = new_between.last().map(|(_, update)| *update)?;
                replacement.push_str(&separator(
                    last.is_list_item,
                    last.is_empty_paragraph,
                    right_root.is_list_item,
                    right_root.is_empty_paragraph,
                ));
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
                replacement,
                root_block_id: new_between
                    .first()
                    .map(|(_, update)| update.block_id)
                    .unwrap_or(0),
                root_range: insert_at..insert_at,
                root_expected_source: String::new(),
                kind: RawEditKind::Segment { pieces },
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
            let (range, mut replacement) = match (left_root, right_root) {
                (Some(left_root), Some(right_root)) => (
                    left_root.range.end..right_root.range.start,
                    separator(
                        left_root.is_list_item,
                        left_root.is_empty_paragraph,
                        new_between[0].1.is_list_item,
                        new_between[0].1.is_empty_paragraph,
                    ),
                ),
                (Some(left_root), None) => (
                    left_root.range.end..old_between.last()?.range.end,
                    separator(
                        left_root.is_list_item,
                        left_root.is_empty_paragraph,
                        new_between[0].1.is_list_item,
                        new_between[0].1.is_empty_paragraph,
                    ),
                ),
                (None, Some(_)) => (
                    old_between.first()?.range.start..right_root?.range.start,
                    String::new(),
                ),
                (None, None) => (
                    old_between.first()?.range.start..old_between.last()?.range.end,
                    String::new(),
                ),
            };
            let mut pieces = Vec::new();
            for (offset, (new_index, update)) in new_between.iter().enumerate() {
                if offset > 0 {
                    let previous = new_between[offset - 1].1;
                    replacement.push_str(&separator(
                        previous.is_list_item,
                        previous.is_empty_paragraph,
                        update.is_list_item,
                        update.is_empty_paragraph,
                    ));
                }
                let piece_offset = replacement.len();
                replacement.push_str(&update.serialized);
                pieces.push(NewRootPiece {
                    update_index: *new_index,
                    offset_in_replacement: piece_offset,
                });
            }
            if let Some(right_root) = right_root {
                let last = new_between.last().map(|(_, update)| *update)?;
                replacement.push_str(&separator(
                    last.is_list_item,
                    last.is_empty_paragraph,
                    right_root.is_list_item,
                    right_root.is_empty_paragraph,
                ));
            }
            raw_edits.push(RawEdit {
                range,
                replacement,
                root_block_id: new_between
                    .first()
                    .map(|(_, update)| update.block_id)
                    .unwrap_or(0),
                root_range: old_between
                    .first()
                    .map(|root| root.range.clone())
                    .unwrap_or_default(),
                root_expected_source: String::new(),
                kind: RawEditKind::Segment { pieces },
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
struct NewRootPiece {
    update_index: usize,
    offset_in_replacement: usize,
}

#[derive(Clone, Debug)]
enum NewRootSource {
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
enum RawEditKind {
    MatchedContent { new_index: usize },
    Segment { pieces: Vec<NewRootPiece> },
}

#[derive(Clone, Debug)]
struct RawEdit {
    range: Range<u64>,
    replacement: String,
    root_block_id: u128,
    root_range: Range<u64>,
    root_expected_source: String,
    kind: RawEditKind,
    no_op: bool,
}

fn validate_baseline(old_document: &str, baseline: &[LiveRootBaseline]) -> Option<()> {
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
fn align_roots(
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

fn separator(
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

fn shift_offset(offset: u64, delta: i128) -> Option<u64> {
    let shifted = i128::from(offset) + delta;
    u64::try_from(shifted).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(
        id: u128,
        range: Range<u64>,
        source: &str,
        serialized: &str,
        list: bool,
    ) -> LiveRootBaseline {
        LiveRootBaseline {
            block_id: id,
            source_len: range.end.saturating_sub(range.start),
            source_hash: hash_source_text(source),
            range,
            baseline_epoch: 0,
            is_list_item: list,
            is_empty_paragraph: serialized.is_empty(),
            meta_tag: 0,
        }
    }

    fn update_with_epoch(
        id: u128,
        serialized: &str,
        list: bool,
        content_epoch: u64,
    ) -> LiveRootUpdate {
        LiveRootUpdate {
            block_id: id,
            serialized: serialized.to_owned(),
            content_epoch,
            is_empty_paragraph: serialized.is_empty(),
            is_list_item: list,
            meta_tag: 0,
        }
    }

    fn update(id: u128, serialized: &str, list: bool) -> LiveRootUpdate {
        update_with_epoch(id, serialized, list, 1)
    }

    /// 仅内容代次与基线一致才代表未编辑根块；测试用此 helper 保留“仅聚焦”语义。
    fn update_same(id: u128, serialized: &str, list: bool) -> LiveRootUpdate {
        update_with_epoch(id, serialized, list, 0)
    }

    fn span(doc: &str, needle: &str) -> Range<u64> {
        let start = doc.find(needle).expect("needle") as u64;
        start..start + needle.len() as u64
    }

    fn baseline_from(doc: &str, roots: &[(u128, &str, &str, bool)]) -> Vec<LiveRootBaseline> {
        roots
            .iter()
            .map(|(id, source, serialized, list)| {
                root(*id, span(doc, source), source, serialized, *list)
            })
            .collect()
    }

    #[test]
    fn minimal_edit_is_utf8_safe() {
        let (range, replacement) = minimal_utf8_edit("标题旧文", "标题新文").expect("edit");
        assert_eq!(range, "标题".len().."标题旧".len());
        assert_eq!(replacement, "新");
        assert!(minimal_utf8_edit("相同", "相同").is_none());
    }

    #[test]
    fn selected_content_edit_keeps_other_roots_and_rebinds_offsets() {
        let old = "*  保留原标记\n\nAlpha\n\n尾部保持\n";
        let baseline = baseline_from(
            old,
            &[
                (1, "*  保留原标记", "- 保留原标记", true),
                (2, "Alpha", "Alpha", false),
                (3, "尾部保持", "尾部保持", false),
            ],
        );
        let edits = plan_selected_root_edits(old, &baseline, &[(1, update(2, "Alpha2", false))])
            .expect("plan");
        assert_eq!(edits.len(), 1);
        assert_eq!(
            edits[0].edit_range,
            baseline[1].range.end..baseline[1].range.end
        );
        assert_eq!(edits[0].replacement, "2");
        assert_eq!(edits[0].expected_source, "");
        let rebind =
            rebind_after_selected_edits(old, &baseline, &[(1, update(2, "Alpha2", false))], &edits)
                .expect("rebind");
        assert_eq!(rebind[0].range, baseline[0].range);
        assert_eq!(rebind[0].source_len, baseline[0].source_len);
        assert_eq!(rebind[1].range.start, baseline[1].range.start);
        assert_eq!(rebind[1].source_len, "Alpha2".len() as u64);
        assert_eq!(rebind[1].baseline_epoch, 1);
        assert_eq!(rebind[2].range.start, baseline[2].range.start + 1);
        assert_eq!(rebind[2].source_len, baseline[2].source_len);
    }

    #[test]
    fn aligned_root_edits_validate_identity_and_emit_plan() {
        let baseline = vec![root(1, 0..6, "* item", "- item", true)];
        let edits = plan_root_edits("* item", &baseline, &[update(1, "- item2", true)])
            .expect("aligned plan");
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].root_block_id, 1);
        assert!(plan_root_edits("* item", &baseline, &[update(2, "- item2", true)]).is_err());
    }

    #[test]
    fn selected_edit_ignores_semantically_unchanged_root() {
        let baseline = vec![root(1, 0..6, "* item", "- item", true)];
        let edits =
            plan_selected_root_edits("* item", &baseline, &[(0, update_same(1, "- item", true))])
                .expect("plan");
        assert!(edits.is_empty());
    }

    #[test]
    fn structural_insert_preserves_weird_untouched_bytes_and_ranges() {
        let old = "*  保留原标记\n\nAlpha\n\n尾部保持\n";
        let baseline = baseline_from(
            old,
            &[
                (1, "*  保留原标记", "- 保留原标记", true),
                (2, "Alpha", "Alpha", false),
                (3, "尾部保持", "尾部保持", false),
            ],
        );
        let updates = vec![
            update_same(1, "- 保留原标记", true),
            update_same(2, "Alpha", false),
            update(4, "New", false),
            update_same(3, "尾部保持", false),
        ];
        let plan = plan_structural_edits(old, &baseline, &updates).expect("plan");
        assert_eq!(plan.edits.len(), 1);
        let edit = &plan.edits[0];
        assert!(edit.edit_range.start >= edit.root_range.start);
        assert!(edit.edit_range.end <= edit.root_range.end);
        let mut new_doc = old.to_owned();
        new_doc.replace_range(
            edit.edit_range.start as usize..edit.edit_range.end as usize,
            &edit.replacement,
        );
        assert_eq!(new_doc, "*  保留原标记\n\nAlpha\n\nNew\n\n尾部保持\n");
        assert_eq!(plan.new_bindings[0].range, baseline[0].range);
        assert_eq!(plan.new_bindings[0].source_len, baseline[0].source_len);
        assert_eq!(plan.new_bindings[2].source_len, "New".len() as u64);
        assert_eq!(plan.new_bindings[3].source_len, baseline[2].source_len);
        assert_eq!(
            &new_doc[plan.new_bindings[2].range.start as usize
                ..plan.new_bindings[2].range.end as usize],
            "New"
        );
    }

    #[test]
    fn structural_delete_middle_and_list_insert_keep_original_separators() {
        let old = "Intro\n\nAlpha\n\nBeta\n";
        let baseline = baseline_from(
            old,
            &[
                (1, "Intro", "Intro", false),
                (2, "Alpha", "Alpha", false),
                (3, "Beta", "Beta", false),
            ],
        );
        let updates = vec![
            update_same(1, "Intro", false),
            update_same(3, "Beta", false),
        ];
        let plan = plan_structural_edits(old, &baseline, &updates).expect("plan");
        let mut new_doc = old.to_owned();
        for edit in plan.edits.iter().rev() {
            new_doc.replace_range(
                edit.edit_range.start as usize..edit.edit_range.end as usize,
                &edit.replacement,
            );
        }
        assert_eq!(new_doc, "Intro\n\nBeta\n");
        assert_eq!(
            &new_doc[plan.new_bindings[1].range.start as usize
                ..plan.new_bindings[1].range.end as usize],
            "Beta"
        );

        let list = "- one\n- two\n- three\n";
        let list_baseline = baseline_from(
            list,
            &[
                (1, "- one", "- one", true),
                (2, "- two", "- two", true),
                (3, "- three", "- three", true),
            ],
        );
        let list_updates = vec![
            update_same(1, "- one", true),
            update(4, "- new", true),
            update_same(2, "- two", true),
            update_same(3, "- three", true),
        ];
        let list_plan =
            plan_structural_edits(list, &list_baseline, &list_updates).expect("list plan");
        let mut new_list = list.to_owned();
        for edit in list_plan.edits.iter().rev() {
            new_list.replace_range(
                edit.edit_range.start as usize..edit.edit_range.end as usize,
                &edit.replacement,
            );
        }
        assert_eq!(new_list, "- one\n- new\n- two\n- three\n");
        assert_eq!(
            &new_list[list_plan.new_bindings[1].range.start as usize
                ..list_plan.new_bindings[1].range.end as usize],
            "- new"
        );
    }

    #[test]
    fn structural_append_empty_paragraph_keeps_trailing_newline() {
        let old = "Alpha\n\nBeta\n";
        let baseline = baseline_from(
            old,
            &[(1, "Alpha", "Alpha", false), (2, "Beta", "Beta", false)],
        );
        let updates = vec![
            update_same(1, "Alpha", false),
            update_same(2, "Beta", false),
            update(3, "", false),
        ];
        let plan = plan_structural_edits(old, &baseline, &updates).expect("plan");
        let mut new_doc = old.to_owned();
        for edit in plan.edits.iter().rev() {
            new_doc.replace_range(
                edit.edit_range.start as usize..edit.edit_range.end as usize,
                &edit.replacement,
            );
        }
        assert_eq!(new_doc, "Alpha\n\nBeta\n\n");
        assert_eq!(plan.new_bindings[2].range, 12..12);
        assert_eq!(plan.new_bindings[2].source_len, 0);
    }

    #[test]
    fn structural_move_reorders_without_touching_other_roots() {
        let old = "A\n\nB\n\nC\n";
        let baseline = baseline_from(
            old,
            &[
                (1, "A", "A", false),
                (2, "B", "B", false),
                (3, "C", "C", false),
            ],
        );
        let updates = vec![
            update_same(1, "A", false),
            update_same(3, "C", false),
            update_same(2, "B", false),
        ];
        let plan = plan_structural_edits(old, &baseline, &updates).expect("plan");
        let mut new_doc = old.to_owned();
        for edit in plan.edits.iter().rev() {
            new_doc.replace_range(
                edit.edit_range.start as usize..edit.edit_range.end as usize,
                &edit.replacement,
            );
        }
        assert_eq!(new_doc, "A\n\nC\n\nB\n");
        assert_eq!(
            &new_doc[plan.new_bindings[2].range.start as usize
                ..plan.new_bindings[2].range.end as usize],
            "B"
        );
    }

    #[test]
    fn structural_rejects_document_mismatch() {
        let baseline = vec![root(1, 0..5, "Alpha", "Alpha", false)];
        assert!(plan_structural_edits("Other", &baseline, &[update(1, "Alpha", false)]).is_none());
    }
}
