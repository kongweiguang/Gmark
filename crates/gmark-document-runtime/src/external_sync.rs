// @author kongweiguang

//! 外部文件变化的纯数据契约：共同基线、保守三方合并与可撤销编辑规划。
//!
//! 设计约束：
//! - 只处理规范化 LF 文本，输入/输出不持有第二份常驻正文；
//! - 以“唯一行锚点 + 无锚点整段替换”的保守 diff 生成变更块，重复行歧义进入冲突；
//! - 两侧变更块互不重叠且不邻接时才自动合并，否则交由上层保留本地与恢复日志。

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use gmark_document_core::SourceEdit;

/// 自动合并允许的单侧最大字节数；超过后保守进入冲突，避免为大文件物化全文基线。
pub const MAX_AUTO_MERGE_BYTES: usize = 4 * 1024 * 1024;

/// 打开/监听自动计算完整内容摘要的字节预算；超过后不在高频路径做无界全量读。
pub const MAX_BASELINE_DIGEST_BYTES: u64 = MAX_AUTO_MERGE_BYTES as u64;

/// 自动合并允许的单侧最大行数，避免病态行数拖慢唯一行锚点计算。
pub const MAX_AUTO_MERGE_LINES: usize = 120_000;

/// 外部变化未能自动消解时的保守原因；只含分类，不携带路径或磁盘正文。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExternalConflictReason {
    /// 通用磁盘内容变化（旧式显式冲突入口或无法细分）。
    DiskChanged,
    /// 文件被外部删除或当前不可读取。
    DiskDeleted,
    /// 磁盘文件暂时无法读取或解码失败。
    DiskUnavailable,
    /// 后端没有可用的持久化基线内容或基线不可靠。
    BaselineUnavailable,
    /// 两端变更块重叠或邻接。
    OverlappingChanges,
    /// 变更位于存在重复行的无唯一锚点区段，无法证明对齐安全。
    AmbiguousChanges,
    /// 本地存在非正文/格式类未保存修改（如编码转换），保守不全量覆盖。
    LocalMetadataChange,
    /// 文件超过自动合并预算。
    TooLarge,
    /// 当前格式不参与文本自动合并（例如结构化文件）。
    UnsupportedFormat,
    /// 当前存储后端不参与自动合并（例如 Paged 大文件）。
    UnsupportedBackend,
    /// 当前编码不参与自动合并，避免跨编码猜测。
    UnsupportedEncoding,
    /// 读取或提交期间出现异常。
    Error,
}

/// 外部同步自动完成后的事件分类，供视图精确恢复状态与调度恢复日志。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExternalSyncResolution {
    /// 磁盘逻辑内容与基线一致（仅时间戳/格式变化），保留本地 dirty 状态。
    ContentUnchanged,
    /// 本地与磁盘内容一致，已解除冲突并回到 clean。
    IdenticalContent,
    /// 无本地修改，已静默安装磁盘内容。
    Reloaded,
    /// 基于共同基线安全三方合并，写入单个可撤销事务且保留恢复副本。
    AutoMerged,
}

/// 三方合并结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreeWayMergeOutcome {
    Merged(String),
    Conflict(ExternalConflictReason),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Hunk {
    start: usize,
    end: usize,
    replacement: Vec<String>,
    ambiguous_scope: Option<Range<usize>>,
}

/// 规范化外部比较文本：剥离单个 UTF-8 BOM 并把 CRLF/CR 归一为 LF。
pub fn normalize_external_text(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if !text.as_bytes().contains(&b'\r') {
        return text.to_owned();
    }
    let mut output = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut cursor = 0usize;
    let mut segment_start = 0usize;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'\r' => {
                output.push_str(&text[segment_start..cursor]);
                output.push('\n');
                cursor += usize::from(bytes.get(cursor + 1) == Some(&b'\n')) + 1;
                segment_start = cursor;
            }
            b'\n' => {
                output.push_str(&text[segment_start..=cursor]);
                cursor += 1;
                segment_start = cursor;
            }
            _ => cursor += 1,
        }
    }
    output.push_str(&text[segment_start..]);
    output
}

/// 校验并执行文本三方合并；任何预算、歧义或重叠都返回保守冲突。
pub fn merge_three_way(base: &str, local: &str, disk: &str) -> ThreeWayMergeOutcome {
    if base.len() > MAX_AUTO_MERGE_BYTES
        || local.len() > MAX_AUTO_MERGE_BYTES
        || disk.len() > MAX_AUTO_MERGE_BYTES
    {
        return ThreeWayMergeOutcome::Conflict(ExternalConflictReason::TooLarge);
    }
    if line_bound(base).is_none() || line_bound(local).is_none() || line_bound(disk).is_none() {
        return ThreeWayMergeOutcome::Conflict(ExternalConflictReason::TooLarge);
    }
    let base = normalize_external_text(base);
    let local = normalize_external_text(local);
    let disk = normalize_external_text(disk);
    if local == disk {
        return ThreeWayMergeOutcome::Merged(local);
    }
    if local == base {
        return ThreeWayMergeOutcome::Merged(disk);
    }
    if disk == base {
        return ThreeWayMergeOutcome::Merged(local);
    }
    let base_lines = split_lines(&base);
    let local_lines = split_lines(&local);
    let disk_lines = split_lines(&disk);
    let local_hunks = diff_hunks(&base_lines, &local_lines);
    let disk_hunks = diff_hunks(&base_lines, &disk_lines);
    if let Err(conflict) = verify_hunk_disjointness(&local_hunks, &disk_hunks) {
        return conflict;
    }
    let merged_hunks = merge_hunk_lists(&local_hunks, &disk_hunks);
    let mut merged = String::with_capacity(base.len() + local.len() + disk.len());
    let mut cursor = 0usize;
    for hunk in merged_hunks {
        if hunk.start < cursor || hunk.end < hunk.start || hunk.end > base_lines.len() {
            return ThreeWayMergeOutcome::Conflict(ExternalConflictReason::OverlappingChanges);
        }
        for line in &base_lines[cursor..hunk.start] {
            merged.push_str(line);
        }
        for line in &hunk.replacement {
            merged.push_str(line);
        }
        cursor = hunk.end;
    }
    for line in &base_lines[cursor..] {
        merged.push_str(line);
    }
    ThreeWayMergeOutcome::Merged(merged)
}

/// 将 `old` 到 `new` 的变更转换为 Controller 一次事务可用的非重叠字节编辑。
///
/// 调用方应只在预算内传入规范化文本；无变化返回空编辑，无法证明边界时返回 `None`。
pub fn diff_to_source_edits(old: &str, new: &str) -> Option<Vec<SourceEdit>> {
    if old.len() > MAX_AUTO_MERGE_BYTES || new.len() > MAX_AUTO_MERGE_BYTES {
        return None;
    }
    line_bound(old)?;
    line_bound(new)?;
    let old = normalize_external_text(old);
    let new = normalize_external_text(new);
    if old == new {
        return Some(Vec::new());
    }
    let old_lines = split_lines(&old);
    let new_lines = split_lines(&new);
    let mut offsets = Vec::with_capacity(old_lines.len().saturating_add(1));
    let mut offset = 0u64;
    for line in &old_lines {
        offsets.push(offset);
        offset = offset.saturating_add(line.len() as u64);
    }
    offsets.push(offset);
    let hunks = diff_hunks(&old_lines, &new_lines);
    if hunks.is_empty() {
        return None;
    }
    let mut edits = Vec::with_capacity(hunks.len());
    let mut previous_end = 0u64;
    for hunk in hunks {
        let start = *offsets.get(hunk.start)?;
        let end = *offsets.get(hunk.end)?;
        if start < previous_end || end < start {
            return None;
        }
        let replacement = hunk.replacement.concat();
        if start == end && replacement.is_empty() {
            continue;
        }
        edits.push(SourceEdit::new(start..end, replacement));
        previous_end = end;
    }
    Some(edits)
}

/// 校验行数预算；超限返回 None 而不截断，避免把不完整合并结果当作安全结果。
fn line_bound(text: &str) -> Option<usize> {
    let mut lines = 0usize;
    for _line in split_lines(text) {
        lines = lines.saturating_add(1);
        if lines > MAX_AUTO_MERGE_LINES {
            return None;
        }
    }
    Some(lines)
}

/// 按行保留原始换行符切片，空文本不制造伪空行，保证 diff 能精确重建文本。
fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    text.split_inclusive('\n').collect()
}

/// 以唯一公共行锚点递归切分；无锚点区段整段替换并记录重复行歧义范围，
/// 宁把更多区域当作同一变更块，也不在重复行上做不可证明的细粒度对齐。
fn diff_hunks(old: &[&str], new: &[&str]) -> Vec<Hunk> {
    let mut hunks = Vec::new();
    let mut work = vec![(0usize, old.len(), 0usize, new.len())];
    while let Some((old_start, old_end, new_start, new_end)) = work.pop() {
        if old_start == old_end && new_start == new_end {
            continue;
        }
        if old[old_start..old_end] == new[new_start..new_end] {
            continue;
        }
        let anchors = unique_anchors(&old[old_start..old_end], &new[new_start..new_end]);
        if anchors.is_empty() {
            let old_slice = &old[old_start..old_end];
            let new_slice = &new[new_start..new_end];
            let mut prefix = 0usize;
            while prefix < old_slice.len()
                && prefix < new_slice.len()
                && old_slice[prefix] == new_slice[prefix]
            {
                prefix += 1;
            }
            let max_suffix = old_slice
                .len()
                .saturating_sub(prefix)
                .min(new_slice.len().saturating_sub(prefix));
            let mut suffix = 0usize;
            while suffix < max_suffix
                && old_slice[old_slice.len() - 1 - suffix]
                    == new_slice[new_slice.len() - 1 - suffix]
            {
                suffix += 1;
            }
            let hunk_old_start = old_start + prefix;
            let hunk_old_end = old_end - suffix;
            let hunk_new_start = new_start + prefix;
            let hunk_new_end = new_end - suffix;
            if hunk_old_start == hunk_old_end && hunk_new_start == hunk_new_end {
                continue;
            }
            hunks.push(Hunk {
                start: hunk_old_start,
                end: hunk_old_end,
                replacement: new[hunk_new_start..hunk_new_end]
                    .iter()
                    .map(|line| (*line).to_owned())
                    .collect(),
                ambiguous_scope: has_duplicate_lines(old_slice).then_some(old_start..old_end),
            });
            continue;
        }
        let mut previous_old = 0usize;
        let mut previous_new = 0usize;
        let mut gaps = Vec::new();
        for (anchor_old, anchor_new) in anchors {
            if previous_old < anchor_old || previous_new < anchor_new {
                gaps.push((
                    old_start + previous_old,
                    old_start + anchor_old,
                    new_start + previous_new,
                    new_start + anchor_new,
                ));
            }
            previous_old = anchor_old.saturating_add(1);
            previous_new = anchor_new.saturating_add(1);
        }
        if previous_old < old_end - old_start || previous_new < new_end - new_start {
            gaps.push((
                old_start + previous_old,
                old_end,
                new_start + previous_new,
                new_end,
            ));
        }
        work.extend(gaps.into_iter().rev());
    }
    hunks.sort_by_key(|hunk| (hunk.start, hunk.end));
    hunks
}

/// 仅选择两侧均只出现一次的行并用 LIS 保持顺序，重复行永不充当锚点。
fn unique_anchors(old: &[&str], new: &[&str]) -> Vec<(usize, usize)> {
    let mut old_counts: HashMap<&str, usize> = HashMap::new();
    for line in old {
        *old_counts.entry(*line).or_insert(0) += 1;
    }
    let mut new_counts: HashMap<&str, usize> = HashMap::new();
    let mut new_positions: HashMap<&str, usize> = HashMap::new();
    for (index, line) in new.iter().enumerate() {
        *new_counts.entry(*line).or_insert(0) += 1;
        new_positions.insert(*line, index);
    }
    let candidates: Vec<(usize, usize)> = old
        .iter()
        .enumerate()
        .filter_map(|(index, line)| {
            (old_counts.get(line) == Some(&1) && new_counts.get(line) == Some(&1))
                .then(|| new_positions.get(line).map(|new_index| (index, *new_index)))
                .flatten()
        })
        .collect();
    if candidates.is_empty() {
        return Vec::new();
    }
    let mut tails: Vec<usize> = Vec::new();
    let mut previous: Vec<Option<usize>> = vec![None; candidates.len()];
    for index in 0..candidates.len() {
        let new_index = candidates[index].1;
        let position = tails.partition_point(|&tail| candidates[tail].1 < new_index);
        previous[index] = position
            .checked_sub(1)
            .map(|previous_position| tails[previous_position]);
        if position == tails.len() {
            tails.push(index);
        } else {
            tails[position] = index;
        }
    }
    let mut anchors = Vec::with_capacity(tails.len());
    let mut cursor = tails.last().copied();
    while let Some(index) = cursor {
        anchors.push(candidates[index]);
        cursor = previous[index];
    }
    anchors.reverse();
    anchors
}

/// 判断无锚点区段是否含重复行，供跨侧变更块重叠时升级为重复行歧义冲突。
fn has_duplicate_lines(lines: &[&str]) -> bool {
    let mut seen = HashSet::with_capacity(lines.len());
    lines.iter().any(|line| !seen.insert(*line))
}

/// 两侧对同一旧范围做完全相同的替换时只保留一份，避免重复插入。
fn hunks_identical(left: &Hunk, right: &Hunk) -> bool {
    left.start == right.start && left.end == right.end && left.replacement == right.replacement
}

/// 用双指针线性校验两侧 hunk 与重复行歧义范围的重叠/邻接，避免大文件上
/// 两侧 hunk 数量相乘导致平方退化；不重叠时保持原顺序并可直接线性归并。
fn verify_hunk_disjointness(local: &[Hunk], disk: &[Hunk]) -> Result<(), ThreeWayMergeOutcome> {
    let mut left = 0usize;
    let mut right = 0usize;
    while left < local.len() && right < disk.len() {
        if local[left].end < disk[right].start {
            left += 1;
            continue;
        }
        if disk[right].end < local[left].start {
            right += 1;
            continue;
        }
        if hunks_identical(&local[left], &disk[right]) {
            left += 1;
            right += 1;
            continue;
        }
        return Err(ThreeWayMergeOutcome::Conflict(
            ExternalConflictReason::OverlappingChanges,
        ));
    }
    let local_scopes: Vec<Range<usize>> = local
        .iter()
        .filter_map(|hunk| hunk.ambiguous_scope.clone())
        .collect();
    let disk_scopes: Vec<Range<usize>> = disk
        .iter()
        .filter_map(|hunk| hunk.ambiguous_scope.clone())
        .collect();
    let mut left = 0usize;
    let mut right = 0usize;
    while left < local_scopes.len() && right < disk_scopes.len() {
        let left_scope = &local_scopes[left];
        let right_scope = &disk_scopes[right];
        if left_scope.end < right_scope.start {
            left += 1;
            continue;
        }
        if right_scope.end < left_scope.start {
            right += 1;
            continue;
        }
        return Err(ThreeWayMergeOutcome::Conflict(
            ExternalConflictReason::AmbiguousChanges,
        ));
    }
    Ok(())
}

/// 合并两份已按旧位置排序且互不重叠的 hunk；相同变更只保留一份，整体 O(n+m)。
fn merge_hunk_lists(local: &[Hunk], disk: &[Hunk]) -> Vec<Hunk> {
    let mut merged = Vec::with_capacity(local.len().saturating_add(disk.len()));
    let mut left = 0usize;
    let mut right = 0usize;
    while left < local.len() || right < disk.len() {
        let order = match (local.get(left), disk.get(right)) {
            (Some(left_hunk), Some(right_hunk)) => {
                if hunks_identical(left_hunk, right_hunk) {
                    merged.push(left_hunk.clone());
                    left += 1;
                    right += 1;
                    continue;
                }
                (left_hunk.start, left_hunk.end).cmp(&(right_hunk.start, right_hunk.end))
            }
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => break,
        };
        if order != std::cmp::Ordering::Greater {
            if let Some(hunk) = local.get(left) {
                merged.push(hunk.clone());
            }
            left += 1;
        } else {
            if let Some(hunk) = disk.get(right) {
                merged.push(hunk.clone());
            }
            right += 1;
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_disjoint_changes() {
        let base = "a\n\nb\n\nc\n";
        assert_eq!(
            merge_three_way(base, "A\n\nb\n\nc\n", "a\n\nb\n\nC\n"),
            ThreeWayMergeOutcome::Merged("A\n\nb\n\nC\n".to_owned())
        );
    }

    #[test]
    fn rejects_overlapping_and_adjacent_changes() {
        assert_eq!(
            merge_three_way("a\nb\nc\n", "X\nb\nc\n", "Y\nb\nc\n"),
            ThreeWayMergeOutcome::Conflict(ExternalConflictReason::OverlappingChanges)
        );
        assert_eq!(
            merge_three_way("a\nb\n", "X\nb\n", "a\nY\n"),
            ThreeWayMergeOutcome::Conflict(ExternalConflictReason::OverlappingChanges)
        );
    }

    #[test]
    fn rejects_duplicate_line_ambiguity() {
        assert_eq!(
            merge_three_way("a\na\na\nb\n", "X\na\na\nb\n", "a\na\nY\nb\n"),
            ThreeWayMergeOutcome::Conflict(ExternalConflictReason::AmbiguousChanges)
        );
    }

    #[test]
    fn rejects_oversized_input() {
        let large = "x\n".repeat(MAX_AUTO_MERGE_BYTES / 2 + 1);
        assert_eq!(
            merge_three_way("a\n", &large, "b\n"),
            ThreeWayMergeOutcome::Conflict(ExternalConflictReason::TooLarge)
        );
    }

    #[test]
    fn diff_edits_round_trip() {
        let edits = diff_to_source_edits("a\nb\nc\n", "A\nb\nc\n").expect("edits");
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].range, 0..2);
        assert_eq!(edits[0].replacement.as_ref(), "A\n");
    }

    #[test]
    fn merge_many_disjoint_hunks_stays_linear() {
        let mut base = String::new();
        let mut local = String::new();
        let mut disk = String::new();
        for index in 0..20_000 {
            base.push_str(&format!(
                "a{index}a\nc{index}c\nd{index}d\ne{index}e\ns{index}s\n"
            ));
            local.push_str(&format!(
                "L{index}L\nc{index}c\nd{index}d\ne{index}e\ns{index}s\n"
            ));
            disk.push_str(&format!(
                "a{index}a\nc{index}c\nd{index}d\nE{index}E\ns{index}s\n"
            ));
        }
        let started = std::time::Instant::now();
        let ThreeWayMergeOutcome::Merged(merged) = merge_three_way(&base, &local, &disk) else {
            panic!("expected disjoint hunks to merge");
        };
        assert!(
            started.elapsed() < std::time::Duration::from_secs(3),
            "hunk merge must not be quadratic: {:?}",
            started.elapsed()
        );
        assert!(merged.contains("L0L\nc0c\nd0d\nE0E\ns0s\n"));
        assert!(merged.contains("L19999L\nc19999c\nd19999d\nE19999E\ns19999s\n"));
    }
}
