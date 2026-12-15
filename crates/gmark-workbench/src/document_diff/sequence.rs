// @author kongweiguang

use super::*;

/// 构造超预算降级结果：只扫描计数和首个差异位置的截断上下文，内存不随输入增长。
pub(super) fn build_degraded(
    old: &DiffSnapshot,
    new: &DiffSnapshot,
    reason: DiffDegradeReason,
    budget: &DiffBudget,
    cancellation: &dyn CancellationCheck,
) -> Result<DegradedDiff, DiffError> {
    let old_lines = count_lines_cancellable(&old.text, cancellation)?;
    let new_lines = count_lines_cancellable(&new.text, cancellation)?;
    let (equal_prefix_bytes, equal_suffix_bytes) =
        equal_prefix_suffix_bytes(&old.text, &new.text, cancellation)?;
    let summary = DiffSummary {
        old_bytes: to_u64(old.text.len()).map_err(|_| DiffError::InvalidRange)?,
        new_bytes: to_u64(new.text.len()).map_err(|_| DiffError::InvalidRange)?,
        old_lines,
        new_lines,
        equal_prefix_bytes,
        equal_suffix_bytes,
        change_blocks: None,
    };
    let mut excerpts = Vec::new();
    let identical = old.text.len() == new.text.len()
        && equal_prefix_bytes == usize_to_u64_diff(old.text.len())?;
    if budget.max_summary_items > 0 && !identical {
        let prefix = usize::try_from(equal_prefix_bytes).map_err(|_| DiffError::InvalidRange)?;
        let old_offset = prefix.min(old.text.len());
        let new_offset = prefix.min(new.text.len());
        let old_excerpt = bounded_excerpt(&old.text, old_offset, budget.max_summary_excerpt_bytes)?;
        let new_excerpt = bounded_excerpt(&new.text, new_offset, budget.max_summary_excerpt_bytes)?;
        excerpts.push(DiffExcerpt {
            old_line: line_number_at(&old.text, old_offset, cancellation)?,
            new_line: line_number_at(&new.text, new_offset, cancellation)?,
            old_text: old_excerpt.0,
            new_text: new_excerpt.0,
            old_truncated: old_excerpt.1,
            new_truncated: new_excerpt.1,
        });
    }
    Ok(DegradedDiff {
        reason,
        summary,
        excerpts,
        old_snapshot: old.clone(),
        new_snapshot: new.clone(),
    })
}

/// 把字节长度转为 u64；32/64 位平台均无损，异常平台统一报内部范围错误而不截断。
pub(super) fn usize_to_u64_diff(value: usize) -> Result<u64, DiffError> {
    u64::try_from(value).map_err(|_| DiffError::InvalidRange)
}

/// 提取首个差异位置附近的有界 UTF-8 摘录；返回文本与是否截断标志。
pub(super) fn bounded_excerpt(
    text: &str,
    offset: usize,
    max_bytes: usize,
) -> Result<(String, bool), DiffError> {
    if max_bytes == 0 {
        return Ok((String::new(), !text.is_empty()));
    }
    let offset = offset.min(text.len());
    let mut start = offset.saturating_sub(max_bytes / 2);
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = start.saturating_add(max_bytes).min(text.len());
    while end > start && !text.is_char_boundary(end) {
        end -= 1;
    }
    let truncated = start > 0 || end < text.len();
    let excerpt = text
        .get(start..end)
        .ok_or(DiffError::InvalidRange)?
        .to_owned();
    Ok((excerpt, truncated))
}

/// 计算偏移所在的一基行号；在降级摘要里只做线性计数，不分配行数组。
pub(super) fn line_number_at(
    text: &str,
    offset: usize,
    cancellation: &dyn CancellationCheck,
) -> Result<u64, DiffError> {
    let bytes = text.as_bytes();
    let clamped = offset.min(bytes.len());
    let mut line = 1u64;
    let mut index = 0usize;
    while index < clamped {
        if index.is_multiple_of(4096) && cancellation.is_cancelled() {
            return Err(DiffError::Cancelled);
        }
        match bytes[index] {
            b'\r' => {
                index += usize::from(bytes.get(index + 1) == Some(&b'\n'));
                index += 1;
                if index <= clamped {
                    line = line.saturating_add(1);
                }
            }
            b'\n' => {
                index += 1;
                if index <= clamped {
                    line = line.saturating_add(1);
                }
            }
            _ => index += 1,
        }
    }
    Ok(line)
}

/// 对序列执行带上限的 Myers 差异，先裁掉公共前后缀；返回的 ops 使用完整原索引。
pub(super) fn diff_sequences(
    old_len: usize,
    new_len: usize,
    max_edit_distance: usize,
    progress: &mut Progress<'_>,
    mut equals: impl FnMut(usize, usize) -> bool,
) -> Result<SequenceDiff, Abort> {
    let min_len = old_len.min(new_len);
    let mut prefix = 0usize;
    while prefix < min_len {
        progress.tick(1)?;
        if !equals(prefix, prefix) {
            break;
        }
        prefix += 1;
    }
    let max_suffix = min_len - prefix;
    let mut suffix = 0usize;
    while suffix < max_suffix {
        progress.tick(1)?;
        let old_index = old_len - 1 - suffix;
        let new_index = new_len - 1 - suffix;
        if !equals(old_index, new_index) {
            break;
        }
        suffix += 1;
    }
    let old_mid = old_len - prefix - suffix;
    let new_mid = new_len - prefix - suffix;
    if old_mid == 0 && new_mid == 0 {
        return Ok(SequenceDiff {
            prefix,
            suffix,
            ops: Vec::new(),
        });
    }
    if old_mid == 0 {
        progress.tick(1)?;
        return Ok(SequenceDiff {
            prefix,
            suffix,
            ops: vec![EditStep::Insert {
                new: prefix,
                len: new_mid,
            }],
        });
    }
    if new_mid == 0 {
        progress.tick(1)?;
        return Ok(SequenceDiff {
            prefix,
            suffix,
            ops: vec![EditStep::Delete {
                old: prefix,
                len: old_mid,
            }],
        });
    }
    let mid_ops = myers_ops(
        old_mid,
        new_mid,
        max_edit_distance,
        progress,
        |old_index, new_index| equals(prefix + old_index, prefix + new_index),
    )?;
    let mut ops = Vec::new();
    ops.try_reserve(mid_ops.len())
        .map_err(|_| Abort::Degraded(DiffDegradeReason::WorkBudgetExceeded))?;
    for op in mid_ops {
        let shifted = match op {
            EditStep::Equal { old, new, len } => EditStep::Equal {
                old: old.saturating_add(prefix),
                new: new.saturating_add(prefix),
                len,
            },
            EditStep::Delete { old, len } => EditStep::Delete {
                old: old.saturating_add(prefix),
                len,
            },
            EditStep::Insert { new, len } => EditStep::Insert {
                new: new.saturating_add(prefix),
                len,
            },
        };
        if shifted_end_exceeds(&shifted, old_len, new_len) {
            return Err(Abort::InvalidRange);
        }
        ops.push(shifted);
    }
    Ok(SequenceDiff {
        prefix,
        suffix,
        ops,
    })
}

/// 校验压缩编辑步没有因算术错误越出原序列长度。
pub(super) fn shifted_end_exceeds(op: &EditStep, old_len: usize, new_len: usize) -> bool {
    match op {
        EditStep::Equal { old, new, len } => {
            old.checked_add(*len).is_none_or(|end| end > old_len)
                || new.checked_add(*len).is_none_or(|end| end > new_len)
        }
        EditStep::Delete { old, len } => old.checked_add(*len).is_none_or(|end| end > old_len),
        EditStep::Insert { new, len } => new.checked_add(*len).is_none_or(|end| end > new_len),
    }
}

/// 有界 Myers 前向搜索与紧凑回溯。轨迹只保存每条对角线的有效值，停止距离受预算
/// 与硬上限双重约束；找不到路径返回降级原因而不是耗尽内存。
pub(super) fn myers_ops(
    old_len: usize,
    new_len: usize,
    max_edit_distance: usize,
    progress: &mut Progress<'_>,
    mut equals: impl FnMut(usize, usize) -> bool,
) -> Result<Vec<EditStep>, Abort> {
    let max_possible = old_len.saturating_add(new_len);
    let configured_limit = max_edit_distance.min(max_possible);
    let limit = configured_limit.min(MAX_TRACE_EDIT_DISTANCE);
    let old_len_i = isize::try_from(old_len).map_err(|_| Abort::InvalidRange)?;
    let new_len_i = isize::try_from(new_len).map_err(|_| Abort::InvalidRange)?;
    let limit_i = isize::try_from(limit).map_err(|_| Abort::InvalidRange)?;
    let offset = limit_i + 1;
    let v_len = limit
        .checked_mul(2)
        .and_then(|value| value.checked_add(3))
        .ok_or(Abort::InvalidRange)?;
    let mut v = vec![0isize; v_len];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    for distance in 0..=limit {
        progress.tick(1)?;
        let distance_i = isize::try_from(distance).map_err(|_| Abort::InvalidRange)?;
        let mut k = -distance_i;
        while k <= distance_i {
            progress.tick(1)?;
            let index = usize::try_from(offset + k).map_err(|_| Abort::InvalidRange)?;
            let left_index = index.checked_sub(1).ok_or(Abort::InvalidRange)?;
            let right_index = index.checked_add(1).ok_or(Abort::InvalidRange)?;
            let left = *v.get(left_index).ok_or(Abort::InvalidRange)?;
            let right = *v.get(right_index).ok_or(Abort::InvalidRange)?;
            let x_start = if k == -distance_i || (k != distance_i && left < right) {
                right
            } else {
                left + 1
            };
            let mut x = x_start;
            let mut y = x - k;
            while x < old_len_i && y < new_len_i && y >= 0 {
                progress.tick(1)?;
                let old_index = usize::try_from(x).map_err(|_| Abort::InvalidRange)?;
                let new_index = usize::try_from(y).map_err(|_| Abort::InvalidRange)?;
                if equals(old_index, new_index) {
                    x += 1;
                    y += 1;
                } else {
                    break;
                }
            }
            if let Some(slot) = v.get_mut(index) {
                *slot = x;
            } else {
                return Err(Abort::InvalidRange);
            }
            if x >= old_len_i && y >= new_len_i {
                return backtrack(&trace, distance, old_len, new_len, progress);
            }
            k += 2;
        }
        let mut row = Vec::new();
        row.try_reserve(distance + 1)
            .map_err(|_| Abort::Degraded(DiffDegradeReason::WorkBudgetExceeded))?;
        let mut kk = -distance_i;
        while kk <= distance_i {
            let index = usize::try_from(offset + kk).map_err(|_| Abort::InvalidRange)?;
            row.push(*v.get(index).ok_or(Abort::InvalidRange)?);
            kk += 2;
        }
        trace.push(row);
    }
    Err(Abort::Degraded(DiffDegradeReason::EditDistanceExceeded))
}

/// 从紧凑 Myers 轨迹回溯并压缩相等对角线；全程使用 checked 索引转换，不使用无保护索引。
pub(super) fn backtrack(
    trace: &[Vec<isize>],
    found_distance: usize,
    old_len: usize,
    new_len: usize,
    progress: &mut Progress<'_>,
) -> Result<Vec<EditStep>, Abort> {
    let mut x = isize::try_from(old_len).map_err(|_| Abort::InvalidRange)?;
    let mut y = isize::try_from(new_len).map_err(|_| Abort::InvalidRange)?;
    let mut ops = Vec::new();
    for distance in (1..=found_distance).rev() {
        progress.tick(1)?;
        let previous_distance = distance - 1;
        let row = trace.get(previous_distance).ok_or(Abort::InvalidRange)?;
        let distance_i = isize::try_from(distance).map_err(|_| Abort::InvalidRange)?;
        let k = x - y;
        let previous_k = if k == -distance_i
            || (k != distance_i
                && trace_value(row, previous_distance, k - 1)?
                    < trace_value(row, previous_distance, k + 1)?)
        {
            k + 1
        } else {
            k - 1
        };
        let previous_x = trace_value(row, previous_distance, previous_k)?;
        let previous_y = previous_x - previous_k;
        let equal_steps = (x - previous_x).min(y - previous_y);
        if equal_steps > 0 {
            x -= equal_steps;
            y -= equal_steps;
            let old_start = usize::try_from(x).map_err(|_| Abort::InvalidRange)?;
            let new_start = usize::try_from(y).map_err(|_| Abort::InvalidRange)?;
            let len = usize::try_from(equal_steps).map_err(|_| Abort::InvalidRange)?;
            ops.push(EditStep::Equal {
                old: old_start,
                new: new_start,
                len,
            });
        }
        if x == previous_x {
            y -= 1;
            let new_index = usize::try_from(y).map_err(|_| Abort::InvalidRange)?;
            ops.push(EditStep::Insert {
                new: new_index,
                len: 1,
            });
        } else {
            x -= 1;
            let old_index = usize::try_from(x).map_err(|_| Abort::InvalidRange)?;
            ops.push(EditStep::Delete {
                old: old_index,
                len: 1,
            });
        }
        if x != previous_x || y != previous_y {
            return Err(Abort::InvalidRange);
        }
    }
    if x != 0 || y != 0 {
        if x != y || x < 0 {
            return Err(Abort::InvalidRange);
        }
        let len = usize::try_from(x).map_err(|_| Abort::InvalidRange)?;
        ops.push(EditStep::Equal {
            old: 0,
            new: 0,
            len,
        });
    }
    ops.reverse();
    Ok(ops)
}

/// 读取紧凑轨迹中距离 `distance` 的对角线 `k` 值；Parity/范围校验失败说明内部范围损坏。
pub(super) fn trace_value(row: &[isize], distance: usize, k: isize) -> Result<isize, Abort> {
    let distance_i = isize::try_from(distance).map_err(|_| Abort::InvalidRange)?;
    let shifted = k.checked_add(distance_i).ok_or(Abort::InvalidRange)?;
    if shifted < 0 || shifted % 2 != 0 {
        return Err(Abort::InvalidRange);
    }
    let index = usize::try_from(shifted / 2).map_err(|_| Abort::InvalidRange)?;
    row.get(index).copied().ok_or(Abort::InvalidRange)
}

/// 按行编辑步生成差异块，并为每个块计算连续范围与行内高亮；块数受预算上限约束。
pub(super) fn build_blocks(
    old: &DiffSnapshot,
    new: &DiffSnapshot,
    old_lines: &[LineEntry<'_>],
    new_lines: &[LineEntry<'_>],
    line_diff: &SequenceDiff,
    budget: &DiffBudget,
    progress: &mut Progress<'_>,
) -> Result<Vec<DiffBlock>, Abort> {
    let mut blocks = Vec::new();
    let mut old_cursor = line_diff.prefix;
    let mut new_cursor = line_diff.prefix;
    let mut pending: Option<(usize, usize)> = None;
    for op in &line_diff.ops {
        match *op {
            EditStep::Equal {
                old: old_index,
                new: new_index,
                len,
            } => {
                if old_index != old_cursor || new_index != new_cursor {
                    return Err(Abort::InvalidRange);
                }
                if let Some((old_start, new_start)) = pending.take() {
                    blocks.push(build_block(
                        old,
                        new,
                        old_lines,
                        new_lines,
                        old_start,
                        old_cursor,
                        new_start,
                        new_cursor,
                        blocks.len(),
                        budget,
                        progress,
                    )?);
                }
                old_cursor = old_cursor.checked_add(len).ok_or(Abort::InvalidRange)?;
                new_cursor = new_cursor.checked_add(len).ok_or(Abort::InvalidRange)?;
            }
            EditStep::Delete {
                old: old_index,
                len,
            } => {
                if old_index != old_cursor {
                    return Err(Abort::InvalidRange);
                }
                if pending.is_none() {
                    pending = Some((old_cursor, new_cursor));
                }
                old_cursor = old_cursor.checked_add(len).ok_or(Abort::InvalidRange)?;
            }
            EditStep::Insert {
                new: new_index,
                len,
            } => {
                if new_index != new_cursor {
                    return Err(Abort::InvalidRange);
                }
                if pending.is_none() {
                    pending = Some((old_cursor, new_cursor));
                }
                new_cursor = new_cursor.checked_add(len).ok_or(Abort::InvalidRange)?;
            }
        }
    }
    if let Some((old_start, new_start)) = pending.take() {
        blocks.push(build_block(
            old,
            new,
            old_lines,
            new_lines,
            old_start,
            old_cursor,
            new_start,
            new_cursor,
            blocks.len(),
            budget,
            progress,
        )?);
    }
    if old_cursor != old_lines.len().saturating_sub(line_diff.suffix)
        || new_cursor != new_lines.len().saturating_sub(line_diff.suffix)
    {
        return Err(Abort::InvalidRange);
    }
    Ok(blocks)
}

/// 由一段连续行变更构造公开差异块，块范围保留原始字节与行尾并附带行内片段。
// 原因：调用边界需分别传递状态与上下文；参数收敛为稳定上下文对象后移除。
#[allow(clippy::too_many_arguments)]
pub(super) fn build_block(
    old: &DiffSnapshot,
    new: &DiffSnapshot,
    old_lines: &[LineEntry<'_>],
    new_lines: &[LineEntry<'_>],
    old_start: usize,
    old_end: usize,
    new_start: usize,
    new_end: usize,
    index: usize,
    budget: &DiffBudget,
    progress: &mut Progress<'_>,
) -> Result<DiffBlock, Abort> {
    if index >= budget.max_blocks {
        return Err(Abort::Degraded(DiffDegradeReason::TooManyBlocks));
    }
    let old_range = line_byte_range(old_lines, old_start, old_end, old.text.len())?;
    let new_range = line_byte_range(new_lines, new_start, new_end, new.text.len())?;
    let kind = if old_start == old_end {
        DiffBlockKind::Inserted
    } else if new_start == new_end {
        DiffBlockKind::Deleted
    } else {
        DiffBlockKind::Modified
    };
    let old_range = byte_range_to_u64(&old_range)?;
    let new_range = byte_range_to_u64(&new_range)?;
    let inline = build_inline_spans(
        &old.text, &new.text, &old_range, &new_range, kind, budget, progress,
    )?;
    Ok(DiffBlock {
        index,
        kind,
        old_range,
        new_range,
        old_lines: old_start..old_end,
        new_lines: new_start..new_end,
        inline,
    })
}

/// 将行索引范围映射为字节范围；空范围落在相邻行边界或文本末尾，供纯插入/删除定位。
pub(super) fn line_byte_range(
    lines: &[LineEntry<'_>],
    start: usize,
    end: usize,
    text_len: usize,
) -> Result<Range<usize>, Abort> {
    if start > end {
        return Err(Abort::InvalidRange);
    }
    if start == end {
        let offset = match lines.get(start) {
            Some(line) => line.range.start,
            None if start == lines.len() => text_len,
            None => return Err(Abort::InvalidRange),
        };
        return Ok(offset..offset);
    }
    let first = lines.get(start).ok_or(Abort::InvalidRange)?;
    let last = lines.get(end - 1).ok_or(Abort::InvalidRange)?;
    Ok(first.range.start..last.range.end)
}

/// 将已验证的 usize 范围转换为公开 u64 UTF-8 字节范围。
pub(super) fn byte_range_to_u64(range: &Range<usize>) -> Result<Range<u64>, Abort> {
    Ok(to_u64(range.start)?..to_u64(range.end)?)
}

/// usize 转 u64 的 checked 包装，避免极少数平台上的截断改变源码坐标。
pub(super) fn to_u64(value: usize) -> Result<u64, Abort> {
    u64::try_from(value).map_err(|_| Abort::InvalidRange)
}

/// 计算块内词/中文字符差异；纯插入删除直接单片段，修改块按 token 序列做有界差异。
pub(super) fn build_inline_spans(
    old_text: &str,
    new_text: &str,
    old_range: &Range<u64>,
    new_range: &Range<u64>,
    kind: DiffBlockKind,
    budget: &DiffBudget,
    progress: &mut Progress<'_>,
) -> Result<Vec<InlineSpan>, Abort> {
    match kind {
        DiffBlockKind::Deleted => Ok(vec![InlineSpan {
            kind: InlineSpanKind::Delete,
            old_range: old_range.clone(),
            new_range: new_range.start..new_range.start,
        }]),
        DiffBlockKind::Inserted => Ok(vec![InlineSpan {
            kind: InlineSpanKind::Insert,
            old_range: old_range.start..old_range.start,
            new_range: new_range.clone(),
        }]),
        DiffBlockKind::Modified => {
            let old_start = usize::try_from(old_range.start).map_err(|_| Abort::InvalidRange)?;
            let old_end = usize::try_from(old_range.end).map_err(|_| Abort::InvalidRange)?;
            let new_start = usize::try_from(new_range.start).map_err(|_| Abort::InvalidRange)?;
            let new_end = usize::try_from(new_range.end).map_err(|_| Abort::InvalidRange)?;
            let old_tokens = tokenize(
                old_text,
                old_start,
                old_end,
                budget.max_inline_tokens_per_block,
                progress,
            )?;
            let remaining_tokens = budget
                .max_inline_tokens_per_block
                .saturating_sub(old_tokens.len());
            let new_tokens = tokenize(new_text, new_start, new_end, remaining_tokens, progress)?;
            let token_diff = diff_sequences(
                old_tokens.len(),
                new_tokens.len(),
                budget.max_edit_distance,
                progress,
                |old_index, new_index| {
                    old_tokens
                        .get(old_index)
                        .zip(new_tokens.get(new_index))
                        .is_some_and(|(old_token, new_token)| old_token.text == new_token.text)
                },
            )?;
            assemble_inline_spans(
                old_tokens.as_slice(),
                new_tokens.as_slice(),
                &token_diff,
                old_start,
                old_end,
                new_start,
                new_end,
            )
        }
    }
}
