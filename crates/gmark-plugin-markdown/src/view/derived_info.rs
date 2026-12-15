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
    if let Some((level, title)) = BlockKind::parse_atx_heading_line(line) {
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

/// 为一条旧/新快照范围生成门控结果；跨行改动与围栏代码边界保守刷新依赖。
fn analyze_edit_pair(
    old_snapshot: &DocumentSnapshot,
    new_snapshot: &DocumentSnapshot,
    old_range: Range<usize>,
    new_range: Range<usize>,
) -> Result<(EditDelta, bool, Option<HeadingTitleEdit>, bool, bool), DerivedFallback> {
    let old_text = read_snapshot_range(old_snapshot, old_range.clone())?;
    let new_text = read_snapshot_range(new_snapshot, new_range.clone())?;
    let old_newlines = old_text.bytes().filter(|byte| *byte == b'\n').count();
    let new_newlines = new_text.bytes().filter(|byte| *byte == b'\n').count();
    let line_delta = i64::try_from(new_newlines as i128 - old_newlines as i128)
        .map_err(|_| DerivedFallback::InvalidMutation)?;
    let byte_delta = i64::try_from(new_range.len() as i128 - old_range.len() as i128)
        .map_err(|_| DerivedFallback::InvalidMutation)?;
    let old_context = read_line_context(old_snapshot, old_range.clone())?;
    let new_context = read_line_context(new_snapshot, new_range.clone())?;
    let truncated = old_context.truncated || new_context.truncated;
    let references = truncated
        || line_touches_reference_syntax(&old_context.text)
        || line_touches_reference_syntax(&new_context.text);
    let old_line_count = old_context.text.split('\n').count();
    let new_line_count = new_context.text.split('\n').count();
    let line_shape_changed = line_delta != 0 || old_line_count != new_line_count;
    let fence_changed = old_context.text.split('\n').any(is_code_fence_line)
        || new_context.text.split('\n').any(is_code_fence_line);
    let indentation_changed = old_context
        .text
        .split('\n')
        .zip(new_context.text.split('\n'))
        .any(|(old, new)| leading_indent_bytes(old) != leading_indent_bytes(new));
    let (headings, heading_title, footnotes) =
        if truncated || line_shape_changed || fence_changed || indentation_changed {
            (true, None, true)
        } else {
            let mut headings = false;
            let mut heading_structural = false;
            let mut heading_title: Option<HeadingTitleEdit> = None;
            let mut footnotes = false;
            let mut old_lines = old_context.text.split('\n').peekable();
            let mut new_lines = new_context.text.split('\n').peekable();
            while let (Some(old_line), Some(new_line)) = (old_lines.next(), new_lines.next()) {
                let old_next = old_lines
                    .peek()
                    .copied()
                    .or(old_context.next_line.as_deref());
                let new_next = new_lines
                    .peek()
                    .copied()
                    .or(new_context.next_line.as_deref());
                let old_facts = line_dependency_facts(old_line, old_next);
                let new_facts = line_dependency_facts(new_line, new_next);
                if old_facts.headings != new_facts.headings {
                    headings = true;
                    if heading_structural || heading_title.is_some() {
                        heading_structural = true;
                        heading_title = None;
                    } else if let Some((level, title)) =
                        heading_title_change(&old_facts.headings, &new_facts.headings)
                    {
                        heading_title = Some(HeadingTitleEdit {
                            old_range: old_range.clone(),
                            level,
                            title,
                        });
                    } else {
                        heading_structural = true;
                        heading_title = None;
                    }
                }
                footnotes |= old_facts.footnote_definition != new_facts.footnote_definition
                    || old_facts.footnote_references != new_facts.footnote_references;
            }
            (
                headings,
                if heading_structural {
                    None
                } else {
                    heading_title
                },
                footnotes,
            )
        };
    Ok((
        EditDelta {
            old_range,
            byte_delta,
            line_delta,
        },
        headings,
        heading_title,
        footnotes,
        references,
    ))
}

/// 为一段旧/新快照范围生成保守 MutationAnalysis，供链式跨修订改动复用同一依赖门控。
fn analyze_span(
    old_snapshot: &DocumentSnapshot,
    new_snapshot: &DocumentSnapshot,
    old_range: Range<usize>,
    new_range: Range<usize>,
) -> Result<MutationAnalysis, DerivedFallback> {
    let (edit, headings, heading_title, footnotes, references) =
        analyze_edit_pair(old_snapshot, new_snapshot, old_range, new_range)?;
    Ok(MutationAnalysis {
        edits: vec![edit],
        headings,
        heading_title,
        footnotes,
        references,
    })
}

/// 仅用正向 mutation 元数据的范围与替换长度，把新坐标锚点逆向映射回旧坐标；
/// 不依赖可选 inverse 字段，因此本地提交记录的轻量 mutation map 也可折叠。
fn map_offset_through_mutation_inverse(
    mutation: &DocumentMutationMap,
    offset: u64,
    affinity: SourceAffinity,
) -> Result<u64, DerivedFallback> {
    let original = offset as i128;
    let mut delta: i128 = 0;
    for edit in mutation.edits() {
        let old_start = edit.range.start as i128;
        let old_end = edit.range.end as i128;
        let new_start = old_start + delta;
        let new_end = new_start + edit.replacement_len as i128;
        if original < new_start || (original == new_start && affinity == SourceAffinity::Before) {
            return u64::try_from(original - delta).map_err(|_| DerivedFallback::InvalidMutation);
        }
        if original > new_end || (original == new_end && affinity == SourceAffinity::After) {
            delta += edit.replacement_len as i128 - (old_end - old_start);
            continue;
        }
        let mapped = if affinity == SourceAffinity::Before {
            old_start
        } else {
            old_end
        };
        return u64::try_from(mapped).map_err(|_| DerivedFallback::InvalidMutation);
    }
    u64::try_from(original - delta).map_err(|_| DerivedFallback::InvalidMutation)
}

/// 将连续跨修订 mutation 链折叠为一次局部字符计数：所有编辑先经逆映射回到旧快照
/// 基线范围，再只读取扩展后的行段；缺逆映射、越界或预算不足时返回回退供后台校验。
fn incremental_chain_update(
    old_snapshot: &DocumentSnapshot,
    new_snapshot: &DocumentSnapshot,
    old_count: usize,
    chain: &[DocumentMutationMap],
) -> Result<ChainDerivedUpdate, DerivedFallback> {
    if chain.is_empty() {
        return Err(DerivedFallback::InvalidMutation);
    }
    let old_len = old_snapshot.len();
    let new_len = new_snapshot.len();
    let mut current_len = old_len;
    let mut base_start = usize::MAX;
    let mut base_end = 0usize;
    let mut saw_edit = false;
    for (mutation_index, mutation) in chain.iter().enumerate() {
        let mut delta: i128 = 0;
        for edit in mutation.edits() {
            let start =
                usize::try_from(edit.range.start).map_err(|_| DerivedFallback::InvalidMutation)?;
            let end =
                usize::try_from(edit.range.end).map_err(|_| DerivedFallback::InvalidMutation)?;
            let replacement_len = usize::try_from(edit.replacement_len)
                .map_err(|_| DerivedFallback::InvalidMutation)?;
            if start > end || end > current_len {
                return Err(DerivedFallback::InvalidMutation);
            }
            delta += replacement_len as i128 - (end - start) as i128;
        }
        let next_len_i = current_len as i128 + delta;
        let next_len = usize::try_from(next_len_i).map_err(|_| DerivedFallback::InvalidMutation)?;
        let normalized = normalize_mutation(current_len, next_len, mutation)?;
        for edit in &normalized {
            let mut start = edit.old_range.start as u64;
            let mut end = edit.old_range.end as u64;
            for prior in (0..mutation_index).rev() {
                start = map_offset_through_mutation_inverse(
                    &chain[prior],
                    start,
                    SourceAffinity::Before,
                )?;
                end =
                    map_offset_through_mutation_inverse(&chain[prior], end, SourceAffinity::After)?;
            }
            let start = usize::try_from(start).map_err(|_| DerivedFallback::InvalidMutation)?;
            let end = usize::try_from(end).map_err(|_| DerivedFallback::InvalidMutation)?;
            if start > end || end > old_len {
                return Err(DerivedFallback::InvalidMutation);
            }
            base_start = base_start.min(start);
            base_end = base_end.max(end);
            saw_edit = true;
        }
        current_len = next_len;
    }
    if current_len != new_len {
        return Err(DerivedFallback::InvalidMutation);
    }
    if !saw_edit {
        return Ok(ChainDerivedUpdate {
            count: old_count,
            analysis: MutationAnalysis::default(),
        });
    }
    let left = if base_start == 0 {
        0
    } else {
        let window_start = base_start.saturating_sub(MAX_GRAPHEME_CONTEXT_BYTES);
        match window_last_newline(old_snapshot, window_start..base_start)? {
            Some(position) => position
                .checked_add(1)
                .ok_or(DerivedFallback::ContextTooLarge)?,
            None if window_start == 0 => 0,
            None => return Err(DerivedFallback::ContextTooLarge),
        }
    };
    let right = {
        let window_end = base_end
            .saturating_add(MAX_GRAPHEME_CONTEXT_BYTES)
            .min(old_len);
        match window_first_newline(old_snapshot, base_end..window_end)? {
            Some(position) => position
                .checked_add(1)
                .ok_or(DerivedFallback::ContextTooLarge)?,
            None if window_end == old_len => old_len,
            None => return Err(DerivedFallback::ContextTooLarge),
        }
    };
    let total_delta = new_len as i128 - old_len as i128;
    let new_right_i = (right as i128)
        .checked_add(total_delta)
        .ok_or(DerivedFallback::InvalidMutation)?;
    let new_right = usize::try_from(new_right_i).map_err(|_| DerivedFallback::InvalidMutation)?;
    if right.saturating_sub(left) > MAX_COUNT_SEGMENT_BYTES
        || new_right.saturating_sub(left) > MAX_COUNT_SEGMENT_BYTES
        || new_right < left
        || new_right > new_len
    {
        return Err(DerivedFallback::ContextTooLarge);
    }
    let old_segment = read_snapshot_range(old_snapshot, left..right)?;
    let new_segment = read_snapshot_range(new_snapshot, left..new_right)?;
    let old_segment_count = old_segment.graphemes(true).count();
    let new_segment_count = new_segment.graphemes(true).count();
    let count = old_count
        .checked_sub(old_segment_count)
        .and_then(|count| count.checked_add(new_segment_count))
        .ok_or(DerivedFallback::StaleContext)?;
    let analysis = analyze_span(old_snapshot, new_snapshot, left..right, left..new_right)?;
    Ok(ChainDerivedUpdate { count, analysis })
}

/// 根据 mutation 与新旧快照分析依赖触达，供大纲、脚注与引用缓存门控。
pub(crate) fn analyze_mutation(
    old_snapshot: &DocumentSnapshot,
    new_snapshot: &DocumentSnapshot,
    mutation: &DocumentMutationMap,
) -> Result<MutationAnalysis, DerivedFallback> {
    let old_len = old_snapshot.len();
    let new_len = new_snapshot.len();
    let normalized = normalize_mutation(old_len, new_len, mutation)?;
    let mut analysis = MutationAnalysis::default();
    let mut heading_title: Option<HeadingTitleEdit> = None;
    let mut heading_structural = false;
    for edit in &normalized {
        if edit.old_range.len() > MAX_COUNT_SEGMENT_BYTES
            || edit.replacement_len > MAX_COUNT_SEGMENT_BYTES
        {
            return Err(DerivedFallback::ContextTooLarge);
        }
        let new_range = edit.new_start..edit.new_start + edit.replacement_len;
        let (delta, headings, pair_heading_title, footnotes, references) = analyze_edit_pair(
            old_snapshot,
            new_snapshot,
            edit.old_range.clone(),
            new_range,
        )?;
        analysis.edits.push(delta);
        if headings {
            analysis.headings = true;
            if heading_structural || heading_title.is_some() || pair_heading_title.is_none() {
                heading_structural = true;
                heading_title = None;
            } else {
                heading_title = pair_heading_title;
            }
        }
        analysis.footnotes |= footnotes;
        analysis.references |= references;
    }
    // 多编辑批次需同时调整多个标题编号与范围时交回完整重建，避免引入二阶索引同步。
    if analysis.edits.len() != 1 {
        heading_title = None;
    }
    analysis.heading_title = if analysis.headings && !heading_structural {
        heading_title
    } else {
        None
    };
    Ok(analysis)
}

#[derive(Clone)]
struct CachedOutlineEntry {
    entity_id: EntityId,
    record_id: u128,
    id: String,
    title: String,
    /// 与标题键相同的归一化分组文本；标题编辑时仅比较此字段，避免每键重新归一化。
    normalized_title: String,
    level: u8,
    source_byte_start: usize,
    source_byte_end: usize,
    source_line: usize,
}

/// 大纲缓存用内部可变性支持 `outline_contribution(&self)` 真正按需构建；
/// 未请求时不扫描，首次读取后按修订缓存并在普通编辑时只做既有条目位移。
#[derive(Default)]
struct OutlineCache {
    entries: Vec<CachedOutlineEntry>,
    revision: u64,
    initialized: bool,
}

pub(crate) struct DerivedViewState {
    revision: u64,
    char_count: usize,
    last_snapshot: Option<DocumentSnapshot>,
    outline: RefCell<OutlineCache>,
    footnote_due: bool,
    spellcheck_checked: HashMap<EntityId, String>,
    _char_count_task: Option<Task<()>>,
    char_count_generation: u64,
    /// 按需构建大纲发生在 `&self` 的贡献读取中，单独累计后再并入公开指标。
    lazy_outline_rebuilds: Cell<u64>,
    pub(super) metrics: DerivedInfoMetrics,
}

impl DerivedViewState {
    /// 初始化派生缓存只捕获一次不可变快照；后续修订走共享 mutation 链，不建立第二份事件订阅。
    pub(super) fn new(document: &super::SharedMarkdownDocument) -> Self {
        let snapshot = document.resident_snapshot();
        let (revision, char_count) = match snapshot.as_ref() {
            Some(snapshot) => (
                snapshot.revision().get(),
                count_characters(&snapshot.text()),
            ),
            None => (document.revision(), count_characters(&document.text())),
        };
        Self {
            revision,
            char_count,
            last_snapshot: snapshot,
            outline: RefCell::new(OutlineCache {
                entries: Vec::new(),
                revision: u64::MAX,
                initialized: false,
            }),
            footnote_due: false,
            spellcheck_checked: HashMap::new(),
            _char_count_task: None,
            char_count_generation: 0,
            lazy_outline_rebuilds: Cell::new(0),
            metrics: DerivedInfoMetrics::default(),
        }
    }

    /// 大纲仅在实际读取或标题语义变化时初始化；普通输入不再触发全量扫描。
    fn outline_is_initialized(&self) -> bool {
        self.outline.borrow().initialized
    }

    /// 读取已缓存大纲修订时先确认缓存已构建，避免把默认 u64::MAX 当成有效修订。
    fn outline_revision(&self) -> Option<u64> {
        let cache = self.outline.borrow();
        cache.initialized.then_some(cache.revision)
    }

    /// 已初始化大纲随同修订推进时只更新标记，不重新扫描。
    fn set_outline_revision(&self, revision: u64) {
        let mut cache = self.outline.borrow_mut();
        if cache.initialized {
            cache.revision = revision;
        }
    }

    /// 写入完整重建/按需构建结果；初始化状态由缓存自身持有，供后续位移复用。
    fn store_outline(&self, entries: Vec<CachedOutlineEntry>, revision: u64) {
        let mut cache = self.outline.borrow_mut();
        cache.entries = entries;
        cache.revision = revision;
        cache.initialized = true;
    }

    /// 结构变化重建大纲时按稳定块身份对照旧键，产出需要迁移折叠状态的标题键更新；
    /// 已移除标题的旧状态不主动迁移，避免新复用同键的标题继承到旧折叠选择。
    fn replace_outline_with_key_migration(
        &self,
        entries: Vec<CachedOutlineEntry>,
        revision: u64,
    ) -> Vec<HeadingKeyUpdate> {
        let old_keys: HashMap<u128, String> = {
            let cache = self.outline.borrow();
            if cache.initialized {
                cache
                    .entries
                    .iter()
                    .map(|entry| (entry.record_id, entry.id.clone()))
                    .collect()
            } else {
                HashMap::new()
            }
        };
        let updates = entries
            .iter()
            .filter_map(|entry| {
                let old_key = old_keys.get(&entry.record_id)?;
                (old_key != &entry.id).then(|| HeadingKeyUpdate {
                    record_id: entry.record_id,
                    old_key: old_key.clone(),
                    new_key: entry.id.clone(),
                })
            })
            .collect();
        self.store_outline(entries, revision);
        updates
    }

    pub(super) fn initial_character_count(&self) -> (u64, usize) {
        (self.revision, self.char_count)
    }

    pub(super) fn request_footnote_refresh(&mut self) {
        self.footnote_due = true;
    }

    pub(super) fn spellcheck_checked_text(&self, entity_id: EntityId) -> Option<&str> {
        self.spellcheck_checked.get(&entity_id).map(String::as_str)
    }

    pub(super) fn record_spellcheck_text(&mut self, entity_id: EntityId, text: String) {
        self.spellcheck_checked.insert(entity_id, text);
    }

    pub(super) fn forget_spellcheck_text(&mut self, entity_id: EntityId) {
        self.spellcheck_checked.remove(&entity_id);
    }

    pub(super) fn clear_spellcheck_cache(&mut self) {
        self.spellcheck_checked.clear();
    }

    /// 移除已离开可见树的块缓存，避免反复编辑/删除造成无界增长。
    pub(super) fn retain_spellcheck_entities(&mut self, visible: &[EntityId]) {
        self.spellcheck_checked
            .retain(|entity_id, _| visible.contains(entity_id));
    }

    /// 只在编辑完全位于标题行之前时平移缓存；标题行触达由分析结果直接触发重建。
    fn apply_outline_shift(&mut self, analysis: &MutationAnalysis) -> bool {
        let mut shifted = 0usize;
        {
            let mut cache = self.outline.borrow_mut();
            if !cache.initialized {
                return false;
            }
            for entry in &mut cache.entries {
                let mut byte_delta = 0i128;
                let mut line_delta = 0i128;
                for edit in &analysis.edits {
                    if edit.old_range.end <= entry.source_byte_start {
                        byte_delta += edit.byte_delta as i128;
                        line_delta += edit.line_delta as i128;
                    } else if edit.old_range.start < entry.source_byte_end
                        && edit.old_range.end > entry.source_byte_start
                    {
                        return false;
                    }
                }
                let shift = |value: usize, delta: i128| -> Option<usize> {
                    usize::try_from(value as i128 + delta).ok()
                };
                let Some(start) = shift(entry.source_byte_start, byte_delta) else {
                    return false;
                };
                let Some(end) = shift(entry.source_byte_end, byte_delta) else {
                    return false;
                };
                let Some(line) = shift(entry.source_line, line_delta) else {
                    return false;
                };
                if start != entry.source_byte_start
                    || end != entry.source_byte_end
                    || line != entry.source_line
                {
                    shifted = shifted.saturating_add(1);
                }
                entry.source_byte_start = start;
                entry.source_byte_end = end;
                entry.source_line = line;
            }
        }
        self.metrics.outline_shift_updates += u64::from(shifted > 0);
        true
    }

    /// 标题纯文字变化时在原缓存项上更新标题/键并重算受影响重复标题编号；
    /// 只有单编辑、唯一命中且层级未变才原地成功，否则由调用方完整重建保证正确。
    fn apply_outline_title_edit(
        &self,
        analysis: &MutationAnalysis,
        revision: u64,
        new_document_len: usize,
    ) -> Option<(Vec<HeadingKeyUpdate>, bool)> {
        use crate::view_state::{heading_key_from_normalized, normalized_heading_title};
        let edit = analysis.heading_title.as_ref()?;
        let delta = analysis.edits.first()?;
        if analysis.edits.len() != 1 || delta.line_delta != 0 {
            return None;
        }
        // 缓存条目范围属于旧快照；文末无换行插入点的 EOF 判定必须使用旧文档长度。
        let old_document_len =
            usize::try_from(new_document_len as i128 - delta.byte_delta as i128).ok()?;
        let mut cache = self.outline.borrow_mut();
        if !cache.initialized {
            return None;
        }
        let range = &delta.old_range;
        let mut matched = None;
        for (index, entry) in cache.entries.iter().enumerate() {
            if edit_range_overlaps_outline_entry(
                range,
                entry.source_byte_start,
                entry.source_byte_end,
                old_document_len,
            ) {
                if matched.is_some() {
                    return None;
                }
                matched = Some(index);
            }
        }
        let index = matched?;
        let old_level = cache.entries[index].level;
        let new_level = edit.level;
        if old_level != new_level {
            return None;
        }
        let old_normalized = cache.entries[index].normalized_title.clone();
        let new_title = edit.title.trim().to_owned();
        let new_normalized = normalized_heading_title(&new_title);
        let shift = |value: usize, delta: i64| -> Option<usize> {
            usize::try_from(value as i128 + delta as i128).ok()
        };
        for (entry_index, entry) in cache.entries.iter_mut().enumerate() {
            if entry_index == index {
                entry.source_byte_end = shift(entry.source_byte_end, delta.byte_delta)?;
            } else if entry_index > index {
                entry.source_byte_start = shift(entry.source_byte_start, delta.byte_delta)?;
                entry.source_byte_end = shift(entry.source_byte_end, delta.byte_delta)?;
                entry.source_line =
                    usize::try_from(entry.source_line as i128 + delta.line_delta as i128).ok()?;
            }
        }
        let shifted = delta.byte_delta != 0;
        let mut changed = Vec::new();
        if old_normalized != new_normalized {
            let mut old_count = 0usize;
            let mut new_count = 0usize;
            for entry in &cache.entries[..index] {
                if entry.level == old_level && entry.normalized_title == old_normalized {
                    old_count += 1;
                }
                if entry.level == new_level && entry.normalized_title == new_normalized {
                    new_count += 1;
                }
            }
            let new_id = heading_key_from_normalized(new_level, &new_normalized, new_count);
            let edited = &mut cache.entries[index];
            edited.title = new_title;
            edited.normalized_title = new_normalized.clone();
            let old_id = std::mem::replace(&mut edited.id, new_id.clone());
            if old_id != new_id {
                changed.push(HeadingKeyUpdate {
                    record_id: edited.record_id,
                    old_key: old_id,
                    new_key: new_id,
                });
            }
            new_count += 1;
            for entry in &mut cache.entries[index + 1..] {
                if entry.level == old_level && entry.normalized_title == old_normalized {
                    let id = heading_key_from_normalized(old_level, &old_normalized, old_count);
                    old_count += 1;
                    if entry.id != id {
                        let old_id = std::mem::replace(&mut entry.id, id.clone());
                        changed.push(HeadingKeyUpdate {
                            record_id: entry.record_id,
                            old_key: old_id,
                            new_key: id,
                        });
                    }
                } else if entry.level == new_level && entry.normalized_title == new_normalized {
                    let id = heading_key_from_normalized(new_level, &new_normalized, new_count);
                    new_count += 1;
                    if entry.id != id {
                        let old_id = std::mem::replace(&mut entry.id, id.clone());
                        changed.push(HeadingKeyUpdate {
                            record_id: entry.record_id,
                            old_key: old_id,
                            new_key: id,
                        });
                    }
                }
            }
        } else {
            // 仅大小写或空白变化时归一化键不变，只更新展示标题原文即可。
            cache.entries[index].title = new_title;
        }
        cache.revision = revision;
        Some((changed, shifted))
    }
}

/// 判断一次编辑范围是否命中缓存的标题源码行；空范围插入在行尾也命中该标题，
/// 覆盖文末无换行标题（插入点等于旧文档长度）而不误配上一行。
fn edit_range_overlaps_outline_entry(
    edit_range: &Range<usize>,
    entry_start: usize,
    entry_end: usize,
    document_len: usize,
) -> bool {
    if edit_range.is_empty() {
        edit_range.start >= entry_start
            && (edit_range.start < entry_end
                || (edit_range.start == entry_end && edit_range.start == document_len))
    } else {
        edit_range.start < entry_end && edit_range.end > entry_start
    }
}

/// 用 C4 根块源码行接口收集标题，不物化全文行数组；虚拟文档只访问持久区域树中
/// 可能产出标题的子树与节点，纯段落/空白文档可在根汇总处直接判定为空，不遍历十万根。
fn collect_outline_entries(view: &MarkdownView, cx: &App) -> Vec<CachedOutlineEntry> {
    use crate::view_state::{heading_key_from_normalized, normalized_heading_title};
    if view.tree.is_virtual() {
        let Some(projection) = view.tree.virtual_projection_arc() else {
            return Vec::new();
        };
        let mut heading_counts: HashMap<(u8, String), usize> = HashMap::new();
        let mut entries = Vec::new();
        projection.visit_outline_candidates(&mut |candidate, first_root_ordinal| {
            let Some(nodes) = candidate.node else {
                return;
            };
            for (local_index, root_node) in nodes.iter().enumerate() {
                let ordinal = first_root_ordinal.saturating_add(local_index);
                let root_line = candidate.region.lines.start;
                let root_id = view
                    .tree
                    .live_root_bindings()
                    .get(ordinal)
                    .map(|binding| uuid::Uuid::from_u128(binding.block_id))
                    .unwrap_or(root_node.record.id);
                let mut root_byte_start: Option<usize> = None;
                let mut stack: Vec<(&PreparedBlockNode, uuid::Uuid)> = vec![(root_node, root_id)];
                while let Some((node, node_id)) = stack.pop() {
                    if let BlockKind::Heading { level } = node.record.kind {
                        let root_byte_start = *root_byte_start.get_or_insert_with(|| {
                            if nodes.len() <= 1 {
                                candidate.region.bytes.start
                            } else {
                                projection
                                    .root_range(ordinal)
                                    .map(|range| range.start as usize)
                                    .unwrap_or(candidate.region.bytes.start)
                            }
                        });
                        let title = node.record.title.visible_text();
                        let normalized_title = normalized_heading_title(&title);
                        let count = heading_counts
                            .entry((level, normalized_title.clone()))
                            .or_insert(0);
                        let occurrence = *count;
                        *count += 1;
                        let entry_id =
                            heading_key_from_normalized(level, &normalized_title, occurrence);
                        let zero_based_line = view
                            .document
                            .line_for_offset(root_byte_start as u64)
                            .map(|line| line as usize)
                            .unwrap_or(root_line);
                        let (source_byte_start, source_byte_end) = view
                            .document
                            .line_range(zero_based_line as u64)
                            .map(|range| (range.start as usize, range.end as usize))
                            .unwrap_or((root_byte_start, root_byte_start));
                        let entity_id = view
                            .tree
                            .block_entity_by_record_id(node_id)
                            .map(|entity| entity.entity_id())
                            .unwrap_or_else(|| EntityId::from(0));
                        entries.push(CachedOutlineEntry {
                            entity_id,
                            record_id: node_id.as_u128(),
                            id: entry_id,
                            title: title.trim().to_owned(),
                            normalized_title,
                            level,
                            source_byte_start,
                            source_byte_end,
                            source_line: zero_based_line.saturating_add(1),
                        });
                    }
                    for (child_index, child) in node.children.iter().enumerate().rev() {
                        let child_id = crate::tree::derived_child_block_id(node_id, child_index);
                        stack.push((child, child_id));
                    }
                }
            }
        });
        return entries;
    }
    let mut entries = Vec::new();
    let mut heading_counts: HashMap<(u8, String), usize> = HashMap::new();
    for visible in view.tree.visible_blocks() {
        let block = visible.entity.read(cx);
        let BlockKind::Heading { level } = block.kind() else {
            continue;
        };
        let text = block.display_text().to_owned();
        let normalized_title = normalized_heading_title(&text);
        let count = heading_counts
            .entry((level, normalized_title.clone()))
            .or_insert(0);
        let occurrence = *count;
        *count += 1;
        let entry_id = heading_key_from_normalized(level, &normalized_title, occurrence);
        let title = text.trim().to_owned();
        let zero_based_line = view.block_start_line_zero_based(visible.entity.entity_id(), cx);
        let (source_byte_start, source_byte_end) = view
            .document
            .line_range(zero_based_line as u64)
            .map(|range| (range.start as usize, range.end as usize))
            .unwrap_or((0, 0));
        entries.push(CachedOutlineEntry {
            entity_id: visible.entity.entity_id(),
            record_id: block.record.id.as_u128(),
            id: entry_id,
            title,
            normalized_title,
            level,
            source_byte_start,
            source_byte_end,
            source_line: zero_based_line.saturating_add(1),
        });
    }
    entries
}

impl MarkdownView {
    /// 返回派生缓存工作量计数（供回归验证增量路径确实跳过全文/整树处理）；
    /// 其中大纲构建次数合并按需贡献读取中发生的延迟构建，避免隐藏实际工作量。
    #[must_use]
    pub fn derived_info_metrics(&self) -> DerivedInfoMetrics {
        let mut metrics = self.derived.metrics;
        metrics.outline_rebuilds = metrics
            .outline_rebuilds
            .saturating_add(self.derived.lazy_outline_rebuilds.get());
        metrics
    }

    /// 读状态栏字数：命中缓存时直接返回；跨修订时若当前快照与连续 mutation 链可证明，
    /// 只按受影响行段增量折叠并发布计数（不物化全文），让状态栏及时反映修订；
    /// 缺链/上下文超限仍保留缓存并等待后台校验，避免在 UI 线程回退全文。
    #[must_use]
    pub(super) fn derived_character_count(&self) -> usize {
        let revision = self.document.revision();
        let cached_revision = self.cached_char_count_revision.load(Ordering::Acquire);
        if cached_revision == revision {
            return self.cached_char_count_value.load(Ordering::Relaxed);
        }
        if revision > cached_revision
            && let Some(count) =
                self.try_incremental_cached_character_count(cached_revision, revision)
        {
            self.cached_char_count_value.store(count, Ordering::Relaxed);
            self.cached_char_count_revision
                .store(revision, Ordering::Release);
            self.cached_char_count_recomputes
                .fetch_add(1, Ordering::Relaxed);
            return count;
        }
        self.cached_char_count_value.load(Ordering::Relaxed)
    }

    /// 用已缓存的旧快照与连续变更链做有界增量字数折叠；只读取受影响段，
    /// 旧快照与缓存修订对不上、链缺失或预算失败时返回 None 交由后台校验。
    fn try_incremental_cached_character_count(
        &self,
        cached_revision: u64,
        current_revision: u64,
    ) -> Option<usize> {
        let old_snapshot = self
            .derived
            .last_snapshot
            .as_ref()
            .filter(|snapshot| snapshot.revision().get() == cached_revision)?;
        let current_snapshot = self.document.resident_snapshot()?;
        if current_snapshot.revision().get() != current_revision {
            return None;
        }
        let old_count = self.cached_char_count_value.load(Ordering::Relaxed);
        if cached_revision.checked_add(1) == Some(current_revision) {
            let mutation = self.document.mutation_for_revision(current_revision)?;
            return incremental_grapheme_count(
                old_snapshot,
                &current_snapshot,
                old_count,
                &mutation,
            )
            .ok();
        }
        let chain = self
            .document
            .mutation_chain_for_revisions(cached_revision, current_revision)?;
        incremental_chain_update(old_snapshot, &current_snapshot, old_count, &chain)
            .ok()
            .map(|update| update.count)
    }

    /// 增量推进派生状态：单步/跨修订均优先折叠连续 mutation 链；链缺失或预算回退时
    /// 转后台完整计数并校验修订，避免在 UI 线程调用 snapshot.text() 全文读取。
    pub(super) fn sync_derived_state(&mut self, cx: &mut Context<Self>) {
        let Some(current_snapshot) = self.document.resident_snapshot() else {
            let revision = self.document.revision();
            return self.full_sync_derived(cx, revision, None);
        };
        let current_revision = current_snapshot.revision().get();
        if current_revision < self.derived.revision {
            return self.schedule_derived_background_refresh(current_snapshot, cx);
        }
        if current_revision == self.derived.revision {
            // 大纲缓存保持按需：打开/同步/拼写首帧不得为了清零计数提前全量构建。
            return;
        }

        let base_revision = self.derived.revision;
        let Some(old_snapshot) = self
            .derived
            .last_snapshot
            .as_ref()
            .filter(|snapshot| snapshot.revision().get() == base_revision)
            .cloned()
        else {
            return self.schedule_derived_background_refresh(current_snapshot, cx);
        };
        let single_mutation = if base_revision.checked_add(1) == Some(current_revision) {
            self.document.mutation_for_revision(current_revision)
        } else {
            None
        };
        if let Some(mutation) = single_mutation {
            if mutation.edits().is_empty() {
                return self.schedule_derived_background_refresh(current_snapshot, cx);
            }
            let Ok(analysis) = analyze_mutation(&old_snapshot, &current_snapshot, &mutation) else {
                return self.schedule_derived_background_refresh(current_snapshot, cx);
            };
            let Ok(count) = incremental_grapheme_count(
                &old_snapshot,
                &current_snapshot,
                self.derived.char_count,
                &mutation,
            ) else {
                return self.schedule_derived_background_refresh(current_snapshot, cx);
            };
            self.derived.metrics.mutation_batches += 1;
            if analysis.references {
                self.derived.metrics.reference_dependency_changes += 1;
            }
            self.apply_incremental_derived_update(
                current_revision,
                current_snapshot,
                count,
                analysis,
                cx,
            );
            return;
        }

        // 双窗格交错提交使 revision 跳 >=2：按共享连续 mutation 链折叠增量；缺链时后台校验。
        if let Some(chain) = self
            .document
            .mutation_chain_for_revisions(base_revision, current_revision)
            && let Ok(update) = incremental_chain_update(
                &old_snapshot,
                &current_snapshot,
                self.derived.char_count,
                &chain,
            )
        {
            self.derived.metrics.mutation_batches += 1;
            if update.analysis.references {
                self.derived.metrics.reference_dependency_changes += 1;
            }
            self.apply_incremental_derived_update(
                current_revision,
                current_snapshot,
                update.count,
                update.analysis,
                cx,
            );
            return;
        }
        self.schedule_derived_background_refresh(current_snapshot, cx);
    }

    /// 同步安装已校验的增量派生结果，统一推进字数、大纲位移/重建与脚注依赖。
    fn apply_incremental_derived_update(
        &mut self,
        current_revision: u64,
        current_snapshot: DocumentSnapshot,
        count: usize,
        analysis: MutationAnalysis,
        cx: &mut Context<Self>,
    ) {
        self.cancel_background_char_count();
        self.derived.char_count = count;
        self.cached_char_count_value.store(count, Ordering::Relaxed);
        self.cached_char_count_revision
            .store(current_revision, Ordering::Release);
        self.derived.metrics.incremental_char_updates += 1;
        let outline_initialized = self.derived.outline_is_initialized();
        if analysis.headings {
            let title_edit_handled = if outline_initialized
                && analysis.heading_title.is_some()
                && let Some((changed_keys, shifted)) = self.derived.apply_outline_title_edit(
                    &analysis,
                    current_revision,
                    current_snapshot.len(),
                ) {
                if shifted {
                    self.derived.metrics.outline_shift_updates += 1;
                }
                let visibility_changed = self.apply_heading_key_updates(&changed_keys, cx);
                if visibility_changed {
                    self.rendered_plan_dirty = true;
                    self.visible_render_cache_dirty = true;
                }
                true
            } else {
                false
            };
            if !title_edit_handled {
                let mut key_updates = Vec::new();
                if outline_initialized {
                    let entries = collect_outline_entries(self, cx);
                    key_updates = self
                        .derived
                        .replace_outline_with_key_migration(entries, current_revision);
                    self.derived.metrics.outline_rebuilds += 1;
                }
                if analysis.heading_title.is_some() {
                    let visibility_changed = self.refresh_visible_heading_presentation(cx);
                    if visibility_changed {
                        self.rendered_plan_dirty = true;
                        self.visible_render_cache_dirty = true;
                    }
                } else {
                    if !key_updates.is_empty() {
                        let _ = self.apply_heading_key_updates(&key_updates, cx);
                    } else if !outline_initialized {
                        // 未初始化大纲时也按旧折叠键迁移层级/标题结构变化前的折叠选择。
                        let _ = self.refresh_visible_heading_presentation(cx);
                    }
                    self.apply_presentation_state_to_blocks(cx);
                }
            }
        } else if outline_initialized {
            let shift_failed =
                !analysis.edits.is_empty() && !self.derived.apply_outline_shift(&analysis);
            if shift_failed {
                let outline = collect_outline_entries(self, cx);
                self.derived.store_outline(outline, current_revision);
                self.derived.metrics.outline_rebuilds += 1;
            } else if self.derived.outline_revision() != Some(current_revision) {
                self.derived.set_outline_revision(current_revision);
            }
        }
        if analysis.footnotes {
            self.rebuild_footnote_registry_now(cx);
            self.derived.metrics.footnote_dependency_refreshes += 1;
        } else {
            self.derived.metrics.footnote_skipped_updates += 1;
        }
        self.derived.footnote_due = false;
        self.derived.last_snapshot = Some(current_snapshot);
        self.derived.revision = current_revision;
        if self.find_state.visible {
            self.schedule_pending_find_background(cx);
        }
    }

    /// 取消在途后台字数校验代次，防止迟到结果覆盖新的同步/后台派生状态。
    fn cancel_background_char_count(&mut self) {
        self.derived.char_count_generation = self.derived.char_count_generation.wrapping_add(1);
        self.derived._char_count_task = None;
    }

    /// 缺链/预算回退时把全文计数放到后台并按文档修订校验安装；完成前保持旧派生缓存，
    /// 避免 UI 线程全文读取、过期结果覆盖新编辑或重复触发全文计数。
    fn schedule_derived_background_refresh(
        &mut self,
        snapshot: DocumentSnapshot,
        cx: &mut Context<Self>,
    ) {
        let revision = snapshot.revision().get();
        self.derived.char_count_generation = self.derived.char_count_generation.wrapping_add(1);
        let generation = self.derived.char_count_generation;
        let count_snapshot = snapshot.clone();
        let task = cx.spawn(async move |weak, cx| {
            let count = cx
                .background_executor()
                .spawn(async move { count_characters(&count_snapshot.text()) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.derived.char_count_generation != generation
                    || this.document.revision() != revision
                {
                    return;
                }
                this.derived._char_count_task = None;
                this.derived.char_count = count;
                this.cached_char_count_value.store(count, Ordering::Relaxed);
                this.cached_char_count_revision
                    .store(revision, Ordering::Release);
                this.cached_char_count_recomputes
                    .fetch_add(1, Ordering::Relaxed);
                this.derived.metrics.background_char_recomputes += 1;
                this.derived.metrics.mutation_fallbacks += 1;
                if this.derived.outline_is_initialized() {
                    let outline = collect_outline_entries(this, cx);
                    this.derived.store_outline(outline, revision);
                    this.derived.metrics.outline_rebuilds += 1;
                }
                this.rebuild_footnote_registry_now(cx);
                this.derived.footnote_due = false;
                this.derived.revision = revision;
                this.derived.last_snapshot = Some(snapshot);
                if this.find_state.visible {
                    this.schedule_pending_find_background(cx);
                }
                cx.notify();
            });
        });
        self.derived._char_count_task = Some(task);
    }

    /// 修订链缺失或跨多修订时的一次性完整派生刷新；不修改权威正文。
    fn full_sync_derived(
        &mut self,
        cx: &mut Context<Self>,
        revision: u64,
        snapshot: Option<&DocumentSnapshot>,
    ) {
        let text = snapshot
            .map(DocumentSnapshot::text)
            .unwrap_or_else(|| self.document.text());
        let count = count_characters(&text);
        self.derived.char_count = count;
        self.cached_char_count_value.store(count, Ordering::Relaxed);
        self.cached_char_count_revision
            .store(revision, Ordering::Release);
        self.cached_char_count_recomputes
            .fetch_add(1, Ordering::Relaxed);
        self.derived.metrics.full_char_recomputes += 1;
        self.derived.metrics.mutation_fallbacks += 1;
        if self.derived.outline_is_initialized() {
            let outline = collect_outline_entries(self, cx);
            self.derived.store_outline(outline, revision);
            self.derived.metrics.outline_rebuilds += 1;
        }
        if self.derived.footnote_due {
            self.rebuild_footnote_registry_now(cx);
            self.derived.metrics.footnote_dependency_refreshes += 1;
        }
        self.derived.footnote_due = false;
        self.derived.revision = revision;
        self.derived.last_snapshot = snapshot.cloned();
        if self.find_state.visible {
            self.schedule_pending_find_background(cx);
        }
    }

    /// 树与当前修订一致时才推进派生缓存；分帧安装尚未完成时等待完成 hook，避免用旧树大纲覆盖新修订。
    pub(super) fn sync_derived_after_tree_ready(&mut self, cx: &mut Context<Self>) {
        if self.prepared_projection_revision() == Some(self.document.revision()) {
            self.sync_derived_state(cx);
            self.refresh_find_after_document_change(cx);
        }
    }

    /// 按需生成当前大纲：仅在真正读取贡献时扫描一次并按当前修订缓存；
    /// 未变化或已加载后的后续读取直接复用缓存，不再重复扫描整树/逻辑根。
    pub(super) fn derived_outline_contribution(
        &self,
        cx: &App,
    ) -> gmark_plugin_sdk::OutlineContribution {
        let revision = self.document.revision();
        let needs_build = {
            let cache = self.derived.outline.borrow();
            !cache.initialized || cache.revision != revision
        };
        if needs_build {
            let entries = collect_outline_entries(self, cx);
            self.derived.store_outline(entries, revision);
            self.derived
                .lazy_outline_rebuilds
                .set(self.derived.lazy_outline_rebuilds.get().saturating_add(1));
        }
        let cache = self.derived.outline.borrow();
        contribution_from_entries(&cache.entries, self.active_block_id)
    }

    pub(super) fn clear_spellcheck_derived_cache(&mut self) {
        self.derived.clear_spellcheck_cache();
    }

    pub(super) fn spellcheck_text_already_checked(&self, entity_id: EntityId) -> Option<&str> {
        self.derived.spellcheck_checked_text(entity_id)
    }

    pub(super) fn record_spellcheck_checked_text(&mut self, entity_id: EntityId, text: String) {
        self.derived.record_spellcheck_text(entity_id, text);
    }

    pub(super) fn forget_spellcheck_checked_text(&mut self, entity_id: EntityId) {
        self.derived.forget_spellcheck_text(entity_id);
    }

    pub(super) fn retain_spellcheck_entities(&mut self, visible: &[EntityId]) {
        self.derived.retain_spellcheck_entities(visible);
    }
}

fn contribution_from_entries(
    entries: &[CachedOutlineEntry],
    active_block_id: Option<EntityId>,
) -> gmark_plugin_sdk::OutlineContribution {
    let mut contribution_entries = Vec::with_capacity(entries.len());
    let mut active_entry_id = None;
    for entry in entries {
        if active_block_id == Some(entry.entity_id) {
            active_entry_id = Some(SharedString::from(entry.id.clone()));
        }
        contribution_entries.push(gmark_plugin_sdk::OutlineEntryContribution {
            id: SharedString::from(entry.id.clone()),
            title: SharedString::from(entry.title.clone()),
            level: entry.level,
            source_line: entry.source_line,
        });
    }
    gmark_plugin_sdk::OutlineContribution {
        entries: contribution_entries,
        active_entry_id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use gmark_document::{SourceDocument, TextEdit, Transaction as DocumentTransaction};
    use gmark_document_core::{
        DocumentMutationMap, DocumentRevision, SourceEdit, Transaction as CoreTransaction,
    };

    fn apply_single_edit(
        old_text: &str,
        range: Range<usize>,
        replacement: &str,
    ) -> (DocumentSnapshot, DocumentSnapshot, DocumentMutationMap) {
        let mut document = SourceDocument::new(old_text);
        let old_snapshot = document.snapshot();
        let revision = document.revision();
        let mutation = DocumentMutationMap::from_transaction(&CoreTransaction::new(
            DocumentRevision(revision.get()),
            vec![SourceEdit::new(
                range.start as u64..range.end as u64,
                Arc::<str>::from(replacement),
            )],
        ));
        let new_snapshot = document
            .apply_transaction(DocumentTransaction::new(
                revision,
                vec![TextEdit::new(range, replacement.to_owned())],
            ))
            .expect("test transaction must apply");
        (old_snapshot, new_snapshot, mutation)
    }

    #[test]
    fn incremental_character_count_tracks_grapheme_boundaries_and_multi_edits() {
        let cases = [
            ("e\u{301}x\nhello\n", 3, "\u{301}"),
            ("a👨‍👩‍👧‍👦b\n", "a👨‍👩‍👧‍👦b\n".find('👨').unwrap(), ""),
            ("你好世界\n", 6, "🚀"),
            ("a\nb\n", 1, "\n\n"),
            ("line\n", 5, "\n"),
        ];
        for (old_text, start, replacement) in cases {
            let end = if replacement.is_empty() {
                start + 4
            } else {
                start
            };
            let (old_snapshot, new_snapshot, mutation) =
                apply_single_edit(old_text, start..end.min(old_text.len()), replacement);
            let old_count = count_characters(old_text);
            let expected = count_characters(&new_snapshot.text());
            let actual =
                incremental_grapheme_count(&old_snapshot, &new_snapshot, old_count, &mutation)
                    .expect("incremental grapheme count must converge");
            assert_eq!(
                actual, expected,
                "case old={old_text:?} repl={replacement:?}"
            );
        }

        let old_text = "one\n二\nthree\n";
        let first = old_text.find("one").unwrap();
        let second = old_text.find("three").unwrap();
        let edits_old = [(first..first + 3, "一"), (second..second + 5, "三\n四")];
        let mutation = DocumentMutationMap::from_transaction(&CoreTransaction::new(
            DocumentRevision(0),
            edits_old
                .iter()
                .map(|(range, replacement)| {
                    SourceEdit::new(
                        range.start as u64..range.end as u64,
                        Arc::<str>::from(*replacement),
                    )
                })
                .collect(),
        ));
        let mut document = SourceDocument::new(old_text);
        let old_snapshot = document.snapshot();
        let revision = document.revision();
        let new_snapshot = document
            .apply_transaction(DocumentTransaction::new(
                revision,
                edits_old
                    .iter()
                    .map(|(range, replacement)| {
                        TextEdit::new(range.clone(), (*replacement).to_owned())
                    })
                    .collect(),
            ))
            .expect("multi edit must apply");
        let actual = incremental_grapheme_count(
            &old_snapshot,
            &new_snapshot,
            count_characters(old_text),
            &mutation,
        )
        .expect("multi-edit count must converge");
        assert_eq!(actual, count_characters(&new_snapshot.text()));

        let bad_mutation = DocumentMutationMap::from_transaction(&CoreTransaction::new(
            DocumentRevision(0),
            vec![SourceEdit::new(0..99, "x")],
        ));
        assert!(
            incremental_grapheme_count(
                &old_snapshot,
                &new_snapshot,
                count_characters(old_text),
                &bad_mutation,
            )
            .is_err()
        );
    }

    #[test]
    fn mutation_analysis_gates_heading_footnote_and_reference_dependencies() {
        let source = "# Title\n\nparagraph\n\n[^n]: body\n\n[ref]: https://a\n";
        let paragraph = source.find("paragraph").unwrap();
        let (old_snapshot, new_snapshot, mutation) =
            apply_single_edit(source, paragraph..paragraph + "paragraph".len(), "changed");
        let analysis = analyze_mutation(&old_snapshot, &new_snapshot, &mutation).unwrap();
        assert!(!analysis.headings);
        assert!(!analysis.footnotes);
        assert!(!analysis.references);
        assert_eq!(analysis.edits.len(), 1);
        assert_eq!(analysis.edits[0].line_delta, 0);

        let title = source.find("Title").unwrap();
        let (old_snapshot, new_snapshot, mutation) =
            apply_single_edit(source, title..title + 5, "Renamed");
        assert!(
            analyze_mutation(&old_snapshot, &new_snapshot, &mutation)
                .unwrap()
                .headings
        );

        let body = source.find("body").unwrap();
        let (old_snapshot, new_snapshot, mutation) =
            apply_single_edit(source, body..body + 4, "changed");
        assert!(
            analyze_mutation(&old_snapshot, &new_snapshot, &mutation)
                .unwrap()
                .footnotes
        );

        let target = source.find("https://a").unwrap();
        let (old_snapshot, new_snapshot, mutation) =
            apply_single_edit(source, target..target + 9, "https://b");
        let analysis = analyze_mutation(&old_snapshot, &new_snapshot, &mutation).unwrap();
        assert!(analysis.references);
    }

    /// 实际混排文档的 16 KiB/256 KiB 上下文窗口可能在中文/emoji 码点内部截断；
    /// 派生分析与增量字素计数必须按原始字节寻找换行边界，不能把合法 UTF-8 编辑误回退到后台。
    #[test]
    fn unicode_context_windows_do_not_fall_back_inside_multibyte_characters() {
        let mut source = String::new();
        for _ in 0..3000 {
            source.push_str(&"中".repeat(30));
            source.push('\n');
        }
        let start = source.len() - 1;
        let (old_snapshot, new_snapshot, mutation) = apply_single_edit(&source, start..start, "x");
        let count = incremental_grapheme_count(
            &old_snapshot,
            &new_snapshot,
            count_characters(&source),
            &mutation,
        )
        .expect("multibyte context window must not fail strict text range checks");
        assert_eq!(count, count_characters(&new_snapshot.text()));
        let analysis = analyze_mutation(&old_snapshot, &new_snapshot, &mutation)
            .expect("line context window must not fail inside a multibyte character");
        assert_eq!(analysis.edits.len(), 1);
        assert!(!analysis.headings);
        assert!(!analysis.footnotes);
    }

    /// 普通同行输入不应因既有脚注引用/邻近标题与分隔线重建；真实标题、Setext、
    /// 脚注定义/引用变化与代码围栏/跨行不确定边界必须触发保守刷新。
    #[test]
    fn local_line_edits_only_refresh_changed_semantics() {
        let cases = [
            (
                "Text [^note] here\n\n[^note]: body\n",
                "Text",
                "Words",
                false,
                false,
            ),
            (
                "# Heading\n\nordinary paragraph\n\n---\n\n[^note]: body\n",
                "ordinary",
                "changed",
                false,
                false,
            ),
            (
                "Title\n===\n\nordinary paragraph\n",
                "ordinary",
                "changed",
                false,
                false,
            ),
            (
                "Use `[^note]` literal text\n\n[^note]: body\n",
                "literal",
                "changed",
                false,
                false,
            ),
            ("Plain paragraph\n", "Plain", "# Plain", true, false),
            ("# Plain paragraph\n", "# ", "", true, false),
            ("Title\n===\n", "Title", "Renamed", true, false),
            ("Title\n===\n", "===", "---", true, false),
            ("Title\nplain\n", "plain", "===", true, false),
            (
                "Paragraph text\n",
                "Paragraph",
                "Paragraph [^n]",
                false,
                true,
            ),
            ("Paragraph [^a] text\n", "[^a]", "[^b]", false, true),
            ("plain\n", "plain", "```", true, true),
            ("alpha\nbeta\n", "\n", "", true, true),
            (
                "alpha\nbeta\ngamma\n",
                "alpha\nbeta",
                "changed\nlines",
                false,
                false,
            ),
        ];
        for (index, (source, needle, replacement, expect_headings, expect_footnotes)) in
            cases.into_iter().enumerate()
        {
            let start = source.find(needle).expect("case needle must exist");
            let (old_snapshot, new_snapshot, mutation) =
                apply_single_edit(source, start..start + needle.len(), replacement);
            let analysis = analyze_mutation(&old_snapshot, &new_snapshot, &mutation)
                .expect("dependency analysis case must stay within budget");
            assert_eq!(
                analysis.headings, expect_headings,
                "case {index} heading dependency mismatch"
            );
            assert_eq!(
                analysis.footnotes, expect_footnotes,
                "case {index} footnote dependency mismatch"
            );
            assert_eq!(analysis.edits.len(), 1);
        }
    }

    #[test]
    fn outline_shift_moves_only_suffix_and_rejects_overlapping_heading() {
        let entry = |id: u64, start: usize, line: usize| CachedOutlineEntry {
            entity_id: EntityId::from(id),
            record_id: id as u128,
            id: format!("h{id}"),
            title: format!("title{id}"),
            normalized_title: format!("title{id}"),
            level: 1,
            source_byte_start: start,
            source_byte_end: start + 8,
            source_line: line,
        };
        let mut state = DerivedViewState {
            revision: 0,
            char_count: 0,
            last_snapshot: None,
            outline: RefCell::new(OutlineCache {
                entries: vec![entry(1, 0, 1), entry(2, 20, 3)],
                revision: 0,
                initialized: true,
            }),
            footnote_due: false,
            spellcheck_checked: HashMap::new(),
            _char_count_task: None,
            char_count_generation: 0,
            lazy_outline_rebuilds: Cell::new(0),
            metrics: DerivedInfoMetrics::default(),
        };
        let shift = MutationAnalysis {
            edits: vec![EditDelta {
                old_range: 10..12,
                byte_delta: 3,
                line_delta: 1,
            }],
            ..MutationAnalysis::default()
        };
        assert!(state.apply_outline_shift(&shift));
        assert_eq!(state.outline.borrow().entries[0].source_line, 1);
        assert_eq!(state.outline.borrow().entries[1].source_line, 4);
        assert_eq!(state.outline.borrow().entries[1].source_byte_start, 23);
        assert_eq!(state.metrics.outline_shift_updates, 1);

        let overlap = MutationAnalysis {
            edits: vec![EditDelta {
                old_range: 4..6,
                byte_delta: 2,
                line_delta: 0,
            }],
            ..MutationAnalysis::default()
        };
        assert!(!state.apply_outline_shift(&overlap));
    }

    /// 跨两个连续修订的 mutation 链必须逆向映射到旧基线折叠为一次局部计数，
    /// 覆盖前序长度变化导致后续编辑坐标漂移的情况，并与完整字素计数一致。
    #[test]
    fn incremental_chain_folds_multi_revision_edits_without_full_text() {
        let old_text = "alpha\nbeta\ngamma\n";
        let first = DocumentMutationMap::with_inverse(
            &[SourceEdit::new(0..5, "一")],
            &[SourceEdit::new(0..3, "alpha")],
        );
        let second = DocumentMutationMap::with_inverse(
            &[SourceEdit::new(4..8, "二\nx")],
            &[SourceEdit::new(4..9, "beta")],
        );
        let mut document = SourceDocument::new(old_text);
        let old_snapshot = document.snapshot();
        let revision = document.revision();
        document
            .apply_transaction(DocumentTransaction::new(
                revision,
                vec![TextEdit::new(0..5, "一".to_owned())],
            ))
            .expect("first edit");
        let revision = document.revision();
        let new_snapshot = document
            .apply_transaction(DocumentTransaction::new(
                revision,
                vec![TextEdit::new(4..8, "二\nx".to_owned())],
            ))
            .expect("second edit");
        let chain = vec![first, second];
        let update = incremental_chain_update(
            &old_snapshot,
            &new_snapshot,
            count_characters(old_text),
            &chain,
        )
        .expect("chain must fold incrementally");
        assert_eq!(update.count, count_characters(&new_snapshot.text()));
        assert_eq!(new_snapshot.text(), "一\n二\nx\ngamma\n");
        assert_eq!(update.analysis.edits.len(), 1);
        assert_eq!(update.analysis.edits[0].old_range, 0..11);
        assert_eq!(update.analysis.edits[0].line_delta, 1);
    }
}
