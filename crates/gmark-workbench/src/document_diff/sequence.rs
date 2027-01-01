// @author kongweiguang

use super::*;

/// Builds the over-budget degraded outcome: only scans counts and a truncated context around the first difference, so memory does not grow with input size.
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

/// Converts a byte length to u64; lossless on 32/64-bit platforms, while unusual platforms uniformly report an internal range error instead of truncating.
pub(super) fn usize_to_u64_diff(value: usize) -> Result<u64, DiffError> {
    u64::try_from(value).map_err(|_| DiffError::InvalidRange)
}

/// Extracts a bounded UTF-8 excerpt around the first difference position; returns the text plus a truncation flag.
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

/// Computes the one-based line number of an offset; in degraded summaries this is a linear count with no line array allocated.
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

/// Runs a bounded Myers diff over the sequences after trimming common prefix/suffix; returned ops use the full original indexes.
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

/// Validates that a shifted edit step does not exceed the original sequence lengths due to arithmetic errors.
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

/// Bounded Myers forward search with compact backtracking. The trace keeps only valid values per diagonal,
/// and the stop distance is constrained by both the budget and a hard cap; if no path is found, a degradation reason is returned instead of exhausting memory.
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

/// Backtracks through the compact Myers trace and compresses equal diagonal runs; uses checked index conversions throughout, never unprotected indexing.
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

/// Reads the diagonal `k` value at distance `distance` from the compact trace; parity/range validation failure means internal range corruption.
pub(super) fn trace_value(row: &[isize], distance: usize, k: isize) -> Result<isize, Abort> {
    let distance_i = isize::try_from(distance).map_err(|_| Abort::InvalidRange)?;
    let shifted = k.checked_add(distance_i).ok_or(Abort::InvalidRange)?;
    if shifted < 0 || shifted % 2 != 0 {
        return Err(Abort::InvalidRange);
    }
    let index = usize::try_from(shifted / 2).map_err(|_| Abort::InvalidRange)?;
    row.get(index).copied().ok_or(Abort::InvalidRange)
}

/// Generates diff blocks from line edit steps, computing contiguous ranges and inline highlights per block; block count is capped by the budget.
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

/// Builds a public diff block from one contiguous line change, keeping original bytes and line endings in the block range and attaching inline fragments.
// Reason: the call boundary needs state and context passed separately; remove once the parameters converge into a stable context object.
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

/// Maps a line-index range to a byte range; empty ranges land on the adjacent line boundary or end of text, locating pure insertions/deletions.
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

/// Converts a validated usize range into the public u64 UTF-8 byte range.
pub(super) fn byte_range_to_u64(range: &Range<usize>) -> Result<Range<u64>, Abort> {
    Ok(to_u64(range.start)?..to_u64(range.end)?)
}

/// Checked usize-to-u64 conversion wrapper, avoiding truncation that would corrupt source coordinates on rare platforms.
pub(super) fn to_u64(value: usize) -> Result<u64, Abort> {
    u64::try_from(value).map_err(|_| Abort::InvalidRange)
}

/// Computes intra-block word/CJK-character differences; pure insertions/deletions yield a single span directly, while modified blocks run a bounded diff over the token sequence.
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
