// @author kongweiguang

//! Derived information incremental maintenance: character count, outline, footnote dependencies, and spelling cache.
//!
//! All derived values are derived only from the shared document snapshot and the connected
//! continuous `DocumentMutationMap`, without copying the authoritative text. In case of a missing
//! revision chain, character context out of bounds, or failure in snapshot reading, a conservative
//! fallback is performed to recalculate the entire data, while keeping the count for regression
//! purposes.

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

/// The derived information workload count is used to verify that regular editing no longer traverses the entire tree or the entire text.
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

/// Record the changes in the pure text of headings that have undergone semantic validation. Updates are only performed when the changes occur in a single line, at the same level, and can be uniquely identified in the cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HeadingTitleEdit {
    pub(crate) old_range: Range<usize>,
    pub(crate) level: u8,
    pub(crate) title: String,
}

/// The minimum description of the migration of fold keys caused by repeated heading numbers or
/// changes in heading text in the outline; the caller can synchronize the materialized blocks and
/// fold states accordingly, avoiding the need to reconstruct all headings.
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

/// Normalize and validate the mutation map of the old coordinate system; any out-of-bounds, disordered, overlapping, or length mismatches should be returned to the fallback state.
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

/// The original byte reading window is used to find the boundary of the ASCII line wrap context.
/// The budget window may be located within Chinese/emoji code points, and it cannot use the strict
/// character boundary `text_for_range` to read the entire window. Otherwise, the mixed-packed
/// document will incorrectly fall back.
fn read_snapshot_window_bytes(
    snapshot: &DocumentSnapshot,
    range: Range<usize>,
) -> Result<Vec<u8>, DerivedFallback> {
    snapshot
        .bytes_for_range(range)
        .map_err(|_| DerivedFallback::SnapshotRead)
}

/// Return the absolute offset of the last line wrap byte within the window; the window allows starting from within the UTF-8 code points.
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

/// Return the absolute offset of the first line wrap byte within the window; the end of the window is allowed to stop within the UTF-8 code points.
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

/// Align the offset that may fall within the multi-byte code point forward to the next valid
/// character boundary. This ensures that the truncated window can still be safely used to construct
/// strings for dependency analysis without losing context information.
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

/// Align the offset that may fall within the multi-byte code point to the starting boundary of the
/// current code point, thereby avoiding truncation when the window is used as the end point of the
/// text range, and preventing strict character boundary errors.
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

/// Incremental update of the total number of characters at the word boundary: Expand to both sides up to the stable line wrap boundary, only counting the affected segments.
///
/// Use line wrap as the permanent character boundary to prevent combined phonetic symbols, ZWJ
/// emojis, or CRLF from being truncated on either side of the editing point. If a line wrap within
/// the boundary cannot be found or if it exceeds the budget, the fallback will be returned. The
/// caller will need to recalculate the entire process on the same snapshot.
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

/// The snapshot does not expose the Rope row index; instead, it retains the existing 16KB bounded
/// row scanning mechanism. Additionally, the next row of the current row is also retrieved. The old
/// implementation only returned the row being edited. Truncation and conservative fallback only
/// occur when the row exceeds the budget or there is no line wrap.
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

/// Whether the reference/image reference definition is included in one line; only affects the diagnostic count, without triggering a full reconstruction.
fn line_touches_reference_syntax(line: &str) -> bool {
    line.contains("][") || line.contains("]:") || line.contains("![")
}

/// Reuse the existing fence parsing to determine whether editing may change the code block boundary (including 0-3 spaces of indent).
fn is_code_fence_line(line: &str) -> bool {
    let trimmed = line.trim_start_matches(' ');
    line.len() - trimmed.len() <= 3 && BlockKind::parse_code_fence_opening(trimmed).is_some()
}

/// Reuses existing semantic parsing entries; string fields are allocated only when they are actually used in certain syntax contexts.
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
        // Whether the underlined lines/separators form a setext heading with the previous line cannot be determined solely from this line. It is advisable to assume that the heading depends on touchpoints.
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

/// Changes in the indent at the beginning of a line may alter the ownership of code blocks/footnotes, and should be triggered only when necessary to ensure updates.
fn leading_indent_bytes(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

struct ChainDerivedUpdate {
    count: usize,
    analysis: MutationAnalysis,
}

/// Determine whether the changes in the heading are merely variations in visible text at the same
/// level or within the same heading. Changes in hierarchy, format, or Setext underlines should be
/// considered structural changes, to avoid mistaking these changes for local text updates that
/// require renumbering/reflow.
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
