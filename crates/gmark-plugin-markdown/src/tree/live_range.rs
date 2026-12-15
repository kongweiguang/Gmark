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

#[cfg(test)]
#[path = "../../tests/unit/tree/live_range.rs"]
mod tests;

mod structural_edits;
pub(crate) use structural_edits::*;
