// @author kongweiguang

//! 派生信息增量维护：字素字数、大纲、脚注依赖与拼写缓存。
//!
//! 所有派生值都只从共享文档快照与已接入的连续 `DocumentMutationMap` 推导，不复制权威正文；
//! 修订链缺失、字符上下文越界或快照读取失败时保守回退完整重算，并保留计数便于回归。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::Ordering;

use gmark_document::DocumentSnapshot;
use gmark_document_core::{DocumentMutationMap, SourceAffinity};
use gpui::{App, Context, EntityId, SharedString, Task};
use unicode_segmentation::UnicodeSegmentation;

use crate::blocks::BlockKind;
use crate::markdown::footnote::parse_footnote_definition_head;
use crate::markdown::inline::InlineTextTree;
use crate::projection::PreparedBlockNode;

use super::MarkdownView;
use super::status_metrics::count_characters;

const MAX_GRAPHEME_CONTEXT_BYTES: usize = 256 * 1024;
const MAX_IMPACT_CONTEXT_BYTES: usize = 16 * 1024;
const MAX_COUNT_SEGMENT_BYTES: usize = 512 * 1024;

/// 派生信息工作量计数，用于验证普通编辑不再遍历整树或全文。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DerivedInfoMetrics {
    pub mutation_batches: u64,
    pub mutation_fallbacks: u64,
    pub incremental_char_updates: u64,
    pub full_char_recomputes: u64,
    pub background_char_recomputes: u64,
    pub outline_rebuilds: u64,
    pub outline_shift_updates: u64,
    pub footnote_dependency_refreshes: u64,
    pub footnote_skipped_updates: u64,
    pub reference_dependency_changes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DerivedFallback {
    InvalidMutation,
    StaleContext,
    ContextTooLarge,
    SnapshotRead,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EditDelta {
    pub(crate) old_range: Range<usize>,
    pub(crate) byte_delta: i64,
    pub(crate) line_delta: i64,
}

/// 记录经行语义校验的标题纯文字变更；只有单行、同层级且能在缓存中唯一定位时才走原地更新。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HeadingTitleEdit {
    pub(crate) old_range: Range<usize>,
    pub(crate) level: u8,
    pub(crate) title: String,
}

/// 大纲中重复标题编号或标题文字变化引起折叠键迁移的最小描述；
/// 调用方据此同步已物化块与折叠状态，避免重建全部标题。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HeadingKeyUpdate {
    pub(super) record_id: u128,
    pub(super) old_key: String,
    pub(super) new_key: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MutationAnalysis {
    pub(crate) edits: Vec<EditDelta>,
    pub(crate) headings: bool,
    pub(crate) heading_title: Option<HeadingTitleEdit>,
    pub(crate) footnotes: bool,
    pub(crate) references: bool,
}

struct NormalizedEdit {
    old_range: Range<usize>,
    replacement_len: usize,
    new_start: usize,
}

/// 归一化并校验旧坐标系的 mutation map；任何越界、乱序、重叠或长度失配都回退。
fn normalize_mutation(
    old_len: usize,
    new_len: usize,
    mutation: &DocumentMutationMap,
) -> Result<Vec<NormalizedEdit>, DerivedFallback> {
    let mut normalized = Vec::with_capacity(mutation.edits().len());
    let mut previous_start = 0u64;
    let mut previous_end = 0u64;
    let mut delta_before = 0i128;
    for (index, edit) in mutation.edits().iter().enumerate() {
        let start =
            usize::try_from(edit.range.start).map_err(|_| DerivedFallback::InvalidMutation)?;
        let end = usize::try_from(edit.range.end).map_err(|_| DerivedFallback::InvalidMutation)?;
        let replacement_len =
            usize::try_from(edit.replacement_len).map_err(|_| DerivedFallback::InvalidMutation)?;
        if start > end || end > old_len {
            return Err(DerivedFallback::InvalidMutation);
        }
        if index > 0 && (edit.range.start < previous_start || edit.range.start < previous_end) {
            return Err(DerivedFallback::InvalidMutation);
        }
        let new_start_i = (start as i128)
            .checked_add(delta_before)
            .ok_or(DerivedFallback::InvalidMutation)?;
        let new_start =
            usize::try_from(new_start_i).map_err(|_| DerivedFallback::InvalidMutation)?;
        if new_start
            .checked_add(replacement_len)
            .is_none_or(|end| end > new_len)
        {
            return Err(DerivedFallback::InvalidMutation);
        }
        normalized.push(NormalizedEdit {
            old_range: start..end,
            replacement_len,
            new_start,
        });
        delta_before += replacement_len as i128 - (end - start) as i128;
        previous_start = edit.range.start;
        previous_end = edit.range.end;
    }
    let expected_new_len = old_len as i128 + delta_before;
    if expected_new_len != new_len as i128 {
        return Err(DerivedFallback::InvalidMutation);
    }
    Ok(normalized)
}

fn read_snapshot_range(
    snapshot: &DocumentSnapshot,
    range: Range<usize>,
) -> Result<String, DerivedFallback> {
    snapshot
        .text_for_range(range)
        .map_err(|_| DerivedFallback::SnapshotRead)
}

/// 以原始字节读取窗口，用于寻找 ASCII 换行定位上下文边界；预算窗口可能切在中文/emoji
/// 码点内部，不能用严格字符边界的 `text_for_range` 读整窗，否则实际混排文档会误回退。
fn read_snapshot_window_bytes(
    snapshot: &DocumentSnapshot,
    range: Range<usize>,
) -> Result<Vec<u8>, DerivedFallback> {
    snapshot
        .bytes_for_range(range)
        .map_err(|_| DerivedFallback::SnapshotRead)
}

/// 返回窗口内最后一个换行字节的绝对偏移；窗口允许从 UTF-8 码点内部开始。
fn window_last_newline(
    snapshot: &DocumentSnapshot,
    range: Range<usize>,
) -> Result<Option<usize>, DerivedFallback> {
    let start = range.start;
    let bytes = read_snapshot_window_bytes(snapshot, range)?;
    Ok(bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map(|position| start + position))
}

/// 返回窗口内第一个换行字节的绝对偏移；窗口末端允许停在 UTF-8 码点内部。
fn window_first_newline(
    snapshot: &DocumentSnapshot,
    range: Range<usize>,
) -> Result<Option<usize>, DerivedFallback> {
    let start = range.start;
    let bytes = read_snapshot_window_bytes(snapshot, range)?;
    Ok(bytes
        .iter()
        .position(|byte| *byte == b'\n')
        .map(|position| start + position))
}

/// 将可能落在多字节码点内部的偏移向前对齐到下一个合法字符边界，保证截断窗口
/// 仍可安全构造用于依赖分析的字符串而不丢上下文判定。
fn char_boundary_at_or_after(snapshot: &DocumentSnapshot, offset: usize) -> usize {
    let len = snapshot.len();
    if offset >= len {
        return len;
    }
    let end = offset.saturating_add(4).min(len);
    let Ok(bytes) = snapshot.bytes_for_range(offset..end) else {
        return offset;
    };
    let advance = bytes
        .iter()
        .take_while(|byte| (**byte & 0xC0) == 0x80)
        .count();
    offset.saturating_add(advance).min(len)
}

/// 将可能落在多字节码点内部的偏移向后对齐到当前码点起始边界，避免截断窗口
/// 作为文本范围端点时触发严格字符边界错误。
fn char_boundary_at_or_before(snapshot: &DocumentSnapshot, offset: usize) -> usize {
    let len = snapshot.len();
    if offset >= len {
        return len;
    }
    let probe_end = offset.saturating_add(1);
    let Ok(probe) = snapshot.bytes_for_range(offset..probe_end) else {
        return offset;
    };
    if probe.first().is_some_and(|byte| (*byte & 0xC0) != 0x80) {
        return offset;
    }
    let start = offset.saturating_sub(3);
    let Ok(bytes) = snapshot.bytes_for_range(start..offset) else {
        return offset;
    };
    for (index, byte) in bytes.iter().enumerate().rev() {
        if (byte & 0xC0) != 0x80 {
            return start + index;
        }
    }
    offset
}

/// 在字素边界上增量更新字符总数：向两侧扩展到稳定换行边界，仅统计受影响段。
///
/// 使用换行作为永久字素边界，避免组合音标、ZWJ emoji 或 CRLF 在编辑点两侧被截断；
/// 找不到界内换行或跨越预算时返回回退，由调用方在同一快照上完整重算。
pub(crate) fn incremental_grapheme_count(
    old_snapshot: &DocumentSnapshot,
    new_snapshot: &DocumentSnapshot,
    old_count: usize,
    mutation: &DocumentMutationMap,
) -> Result<usize, DerivedFallback> {
    let old_len = old_snapshot.len();
    let new_len = new_snapshot.len();
    if mutation.edits().is_empty() {
        return (old_len == new_len)
            .then_some(old_count)
            .ok_or(DerivedFallback::InvalidMutation);
    }
    let normalized = normalize_mutation(old_len, new_len, mutation)?;
    let first = normalized.first().ok_or(DerivedFallback::InvalidMutation)?;
    let last = normalized.last().ok_or(DerivedFallback::InvalidMutation)?;
    let old_start = first.old_range.start;
    let old_end = last.old_range.end;
    let left = if old_start == 0 {
        0
    } else {
        let window_start = old_start.saturating_sub(MAX_GRAPHEME_CONTEXT_BYTES);
        match window_last_newline(old_snapshot, window_start..old_start)? {
            Some(position) => position
                .checked_add(1)
                .ok_or(DerivedFallback::ContextTooLarge)?,
            None if window_start == 0 => 0,
            None => return Err(DerivedFallback::ContextTooLarge),
        }
    };
    let right = {
        let window_end = old_end
            .saturating_add(MAX_GRAPHEME_CONTEXT_BYTES)
            .min(old_len);
        match window_first_newline(old_snapshot, old_end..window_end)? {
            Some(position) => position
                .checked_add(1)
                .ok_or(DerivedFallback::ContextTooLarge)?,
            None if window_end == old_len => old_len,
            None => return Err(DerivedFallback::ContextTooLarge),
        }
    };
    if right.saturating_sub(left) > MAX_COUNT_SEGMENT_BYTES {
        return Err(DerivedFallback::ContextTooLarge);
    }
    let total_delta = normalized.iter().fold(0i128, |delta, edit| {
        delta + edit.replacement_len as i128 - edit.old_range.len() as i128
    });
    let new_right_i = (right as i128)
        .checked_add(total_delta)
        .ok_or(DerivedFallback::InvalidMutation)?;
    let new_right = usize::try_from(new_right_i).map_err(|_| DerivedFallback::InvalidMutation)?;
    if new_right < left || new_right > new_len {
        return Err(DerivedFallback::InvalidMutation);
    }
    let old_segment = read_snapshot_range(old_snapshot, left..right)?;
    let new_segment = read_snapshot_range(new_snapshot, left..new_right)?;
    let old_segment_count = old_segment.graphemes(true).count();
    let new_segment_count = new_segment.graphemes(true).count();
    old_count
        .checked_sub(old_segment_count)
        .and_then(|count| count.checked_add(new_segment_count))
        .ok_or(DerivedFallback::StaleContext)
}

/// 快照未暴露 Rope 行索引；保留既有 16KB 有界行扫描，并顺带取出所在行下一行。
/// 旧实现返回的已是编辑所在行本身；只有行超过预算或无换行时才会截断并触发保守回退。
struct LineContext {
    text: String,
    next_line: Option<String>,
    truncated: bool,
}

fn read_line_context(
    snapshot: &DocumentSnapshot,
    range: Range<usize>,
) -> Result<LineContext, DerivedFallback> {
    let len = snapshot.len();
    let start = range.start.min(len);
    let end = range.end.min(len).max(start);
    let left_window = start.saturating_sub(MAX_IMPACT_CONTEXT_BYTES);
    let left_boundary = match window_last_newline(snapshot, left_window..start)? {
        Some(position) => position
            .checked_add(1)
            .ok_or(DerivedFallback::ContextTooLarge)?,
        None if left_window == 0 => 0,
        None => left_window,
    };
    let left_truncated = left_boundary == left_window && left_window > 0;
    let left_boundary = if left_truncated {
        char_boundary_at_or_after(snapshot, left_boundary)
    } else {
        left_boundary
    };
    let right_window = end.saturating_add(MAX_IMPACT_CONTEXT_BYTES).min(len);
    let right_bytes = read_snapshot_window_bytes(snapshot, end..right_window)?;
    let newline_position = right_bytes.iter().position(|byte| *byte == b'\n');
    let right_boundary = match newline_position {
        Some(position) => end
            .checked_add(position)
            .ok_or(DerivedFallback::ContextTooLarge)?,
        None if right_window == len => len,
        None => char_boundary_at_or_before(snapshot, right_window),
    };
    let mut truncated = left_truncated || (newline_position.is_none() && right_window < len);
    let next_line = if let Some(position) = newline_position {
        let following = &right_bytes[position + 1..];
        match following.iter().position(|byte| *byte == b'\n') {
            Some(next_end) => Some(
                std::str::from_utf8(&following[..next_end])
                    .map_err(|_| DerivedFallback::SnapshotRead)?
                    .to_owned(),
            ),
            None if right_window == len => Some(
                std::str::from_utf8(following)
                    .map_err(|_| DerivedFallback::SnapshotRead)?
                    .to_owned(),
            ),
            None => {
                truncated = true;
                None
            }
        }
    } else {
        None
    };
    let text = read_snapshot_range(snapshot, left_boundary..right_boundary)?;
    Ok(LineContext {
        text,
        next_line,
        truncated,
    })
}

/// 一行内是否触及引用/图片引用定义语法；只影响诊断计数，不触发全量重建。
fn line_touches_reference_syntax(line: &str) -> bool {
    line.contains("][") || line.contains("]:") || line.contains("![")
}

/// 复用既有围栏解析判断编辑是否可能改变代码块边界（含 0-3 空格缩进）。
fn is_code_fence_line(line: &str) -> bool {
    let trimmed = line.trim_start_matches(' ');
    line.len() - trimmed.len() <= 3 && BlockKind::parse_code_fence_opening(trimmed).is_some()
}

/// 复用既有行语义解析入口；字符串字段仅在真正触达对应语法时才分配。
#[derive(PartialEq, Eq)]
enum HeadingFact {
    Atx(u8, String),
    SetextUnderline(u8, String),
    SetextTitle(u8, String),
}

#[derive(PartialEq, Eq)]
struct LineDependencyFacts {
    headings: Vec<HeadingFact>,
    footnote_definition: Option<String>,
    footnote_references: Vec<String>,
}

fn line_dependency_facts(line: &str, next_line: Option<&str>) -> LineDependencyFacts {
    let mut headings = Vec::new();
    if let Some((level, title)) = crate::projection::region_rules::parse_markdown_heading_line(line)
    {
        headings.push(HeadingFact::Atx(level, title));
    }
    if let Some(level) = BlockKind::parse_setext_underline(line) {
        // 下划线/分隔线是否与上一行组成 Setext 标题无法仅凭本行确定，保守视为标题依赖触达。
        headings.push(HeadingFact::SetextUnderline(
            level,
            line.trim_end().to_owned(),
        ));
    } else if let Some(level) = next_line.and_then(BlockKind::parse_setext_underline)
        && !line.trim().is_empty()
    {
        headings.push(HeadingFact::SetextTitle(level, line.trim_end().to_owned()));
    }
    let footnote_definition =
        parse_footnote_definition_head(line).map(|_| line.trim_end().to_owned());
    let footnote_references = if line.contains("[^") {
        InlineTextTree::from_markdown(line)
            .fragments
            .into_iter()
            .filter_map(|fragment| fragment.footnote.map(|footnote| footnote.id))
            .collect()
    } else {
        Vec::new()
    };
    LineDependencyFacts {
        headings,
        footnote_definition,
        footnote_references,
    }
}

/// 行首缩进变化可能改变代码块/脚注定义等块归属，保守触发依赖刷新。
fn leading_indent_bytes(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

struct ChainDerivedUpdate {
    count: usize,
    analysis: MutationAnalysis,
}

/// 判断标题事实是否只是同一标题、同一层级的可见文字变化；层级、形态或 Setext 下划线变化
/// 都保留为结构变化，避免把需要重新编号/重排的改动误当成局部文字更新。
fn heading_title_change(old: &[HeadingFact], new: &[HeadingFact]) -> Option<(u8, String)> {
    let (level, new_title) = match (old, new) {
        ([HeadingFact::Atx(old_level, old_title)], [HeadingFact::Atx(new_level, new_title)])
            if old_level == new_level && old_title != new_title =>
        {
            (*new_level, new_title.as_str())
        }
        (
            [HeadingFact::SetextTitle(old_level, old_title)],
            [HeadingFact::SetextTitle(new_level, new_title)],
        ) if old_level == new_level && old_title != new_title => (*new_level, new_title.as_str()),
        _ => return None,
    };
    let title = InlineTextTree::from_markdown(new_title)
        .visible_text()
        .trim()
        .to_owned();
    Some((level, title))
}

mod changes;
pub(crate) use changes::*;
#[cfg(test)]
#[path = "../../tests/unit/view/derived_info.rs"]
mod tests;

mod outline;
