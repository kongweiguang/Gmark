// @author kongweiguang

//! 2.5 Reading-anchor pure logic: source coordinates, context relocation, and viewport scroll conversion.
//!
//! This module depends on neither GPUI nor any document backend, so boundary conditions can be verified standalone with `rustc --test`;
//! host wiring is responsible for reading geometry from the real layout, consuming `DocumentMutationMap`, and writing scroll handles.
//! Context fragments are always bounded and clipped at UTF-8 character boundaries; after external edits, relocation only searches the bounded window provided by the host,
//! and falls back to clamping at a valid position when no match is found — stale coordinates are never written directly into new content.

/// Hard cap for persisted/in-memory context fragments, preventing scroll anchors from holding large spans of body text.
pub(crate) const MAX_CONTEXT_BYTES: usize = 192;
/// Number of context bytes kept before the anchor, used to distinguish adjacent similar paragraphs.
pub(crate) const CONTEXT_BEFORE_BYTES: usize = 64;
/// One-sided window budget (bytes) for bounded context search after external edits.
pub(crate) const RELOCATE_BUDGET_BYTES: u64 = 256 * 1024;
/// Context that is too short matches too often, so it is not used for external relocation.
const MIN_RELOCATE_CONTEXT_BYTES: usize = 4;

/// Virtual-slice identity: a hard code line or a table visual row (0 is the header); used to restore the exact position across slices/reopens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadingSlice {
    CodeLine(u32),
    TableRow(u32),
}

/// Reading anchor for a single view surface; all coordinates are expressed in the current normalized LF source as byte offsets.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ReadingAnchor {
    /// Source UTF-8 byte offset of the start of the hard line containing the reading point.
    pub(crate) source_offset: u64,
    /// Stable block identity (`BlockRecord.id`); usually unmatchable after a reparse, so relocation relies on context plus offset.
    pub(crate) block_id: Option<u128>,
    /// Source byte offset relative to the block.
    pub(crate) block_offset: u64,
    /// Vertical fraction (0..=1) of the reading point within the block geometry, resilient to image/formula/width reflow.
    pub(crate) block_progress: f32,
    /// Pixel displacement of the reading point relative to the viewport top.
    pub(crate) viewport_offset: f32,
    /// Document revision at capture time.
    pub(crate) revision: u64,
    /// Bounded context fragment for external relocation when no mutation chain exists.
    pub(crate) context: String,
    /// Byte offset of the anchor within `context`.
    pub(crate) context_anchor_offset: u16,
    /// Horizontal scroll offset of the source surface (pixels or the start of the paged byte window).
    pub(crate) horizontal_offset: f32,
    /// Anchor inside a giant code/table slice; `block_progress` then means that line / intra-line fraction.
    pub(crate) slice: Option<ReadingSlice>,
}

impl ReadingAnchor {
    /// Normalize external input: drop non-finite floats and clamp in-block progress, preventing bad data from driving erratic scrolling.
    pub(crate) fn sanitize(&mut self) {
        self.block_progress = if self.block_progress.is_finite() {
            self.block_progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.viewport_offset = if self.viewport_offset.is_finite() {
            self.viewport_offset.clamp(-10_000_000.0, 10_000_000.0)
        } else {
            0.0
        };
        self.horizontal_offset = if self.horizontal_offset.is_finite() {
            self.horizontal_offset.max(0.0)
        } else {
            0.0
        };
    }
}

/// Bounded-context relocation result; `matched_context` distinguishes an exact hit from a clamped fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RelocationOutcome {
    pub(crate) offset: u64,
    pub(crate) matched_context: bool,
}

/// Nearest UTF-8 character boundary at or before `offset`.
pub(crate) fn floor_char_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// Nearest UTF-8 character boundary at or after `offset`.
pub(crate) fn ceil_char_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while offset < text.len() && !text.is_char_boundary(offset) {
        offset += 1;
    }
    offset
}

/// Extract a bounded context fragment around the anchor from a body slice, returning the anchor's offset within the fragment.
/// Both directions are extended and truncated at character boundaries, preventing multibyte characters from being split or the context exceeding the cap.
pub(crate) fn capture_context(text: &str, offset: usize) -> (String, u16) {
    let offset = floor_char_boundary(text, offset);
    let mut before_start = offset.saturating_sub(CONTEXT_BEFORE_BYTES);
    before_start = ceil_char_boundary(text, before_start).min(offset);
    let remaining = MAX_CONTEXT_BYTES.saturating_sub(offset - before_start);
    let mut after_end = offset.saturating_add(remaining).min(text.len());
    after_end = floor_char_boundary(text, after_end).max(offset);
    let mut context = String::with_capacity(after_end.saturating_sub(before_start));
    context.push_str(&text[before_start..offset]);
    context.push_str(&text[offset..after_end]);
    let anchor_in_context = offset.saturating_sub(before_start).min(u16::MAX as usize) as u16;
    (context, anchor_in_context)
}

/// Search the context within the bounded host-read window and relocate; on multiple hits, pick the one nearest the old offset.
/// When the context is missing, too short, or unmatched, clamp to a valid character boundary within the window — never go out of range or guess.
pub(crate) fn relocate_reading_offset(
    reference_offset: u64,
    context: &str,
    context_anchor_offset: u16,
    window_text: &str,
    window_base: u64,
    document_len: u64,
) -> RelocationOutcome {
    let clamped_reference = reference_offset.min(document_len);
    let local_reference = clamped_reference
        .saturating_sub(window_base)
        .min(window_text.len() as u64) as usize;
    let local_boundary = floor_char_boundary(window_text, local_reference);
    let fallback_offset = window_base
        .saturating_add(local_boundary as u64)
        .min(document_len);

    if context.len() < MIN_RELOCATE_CONTEXT_BYTES {
        return RelocationOutcome {
            offset: fallback_offset,
            matched_context: false,
        };
    }
    let anchor_in_context = (context_anchor_offset as usize).min(context.len());
    let mut best: Option<u64> = None;
    let mut best_distance = u64::MAX;
    for (match_start, _) in window_text.match_indices(context) {
        let candidate_local = match_start.saturating_add(anchor_in_context);
        let candidate_local = floor_char_boundary(window_text, candidate_local);
        let candidate = window_base.saturating_add(candidate_local as u64);
        if candidate > document_len {
            continue;
        }
        let distance = candidate.abs_diff(clamped_reference);
        if distance < best_distance {
            best_distance = distance;
            best = Some(candidate);
        }
    }
    match best {
        Some(offset) => RelocationOutcome {
            offset,
            matched_context: true,
        },
        None => RelocationOutcome {
            offset: fallback_offset,
            matched_context: false,
        },
    }
}

/// Map the anchor's vertical coordinate to an intra-block fraction; fall back to 0 on invalid block height to keep NaN out of the session.
pub(crate) fn capture_block_progress(anchor_y: f32, block_top: f32, block_height: f32) -> f32 {
    if !anchor_y.is_finite() || !block_top.is_finite() || !block_height.is_finite() {
        return 0.0;
    }
    if block_height <= 0.0 {
        return 0.0;
    }
    ((anchor_y - block_top) / block_height).clamp(0.0, 1.0)
}

/// Compute the reading point's displacement relative to the viewport top, preserving whitespace above the viewport or a gap at the block top.
pub(crate) fn capture_viewport_offset(anchor_y: f32, viewport_top: f32) -> f32 {
    if anchor_y.is_finite() && viewport_top.is_finite() {
        anchor_y - viewport_top
    } else {
        0.0
    }
}

/// Adjust the scroll offset from the anchor's current and desired positions, clamped to the scrollable range.
/// Keep the current offset instead of replacing it outright with the target, so frames without content changes only correct the delta.
pub(crate) fn adjusted_scroll_offset(
    current_offset_y: f32,
    max_scroll_y: f32,
    current_anchor_y: f32,
    desired_anchor_y: f32,
) -> f32 {
    if !current_offset_y.is_finite()
        || !max_scroll_y.is_finite()
        || !current_anchor_y.is_finite()
        || !desired_anchor_y.is_finite()
    {
        return 0.0;
    }
    let max_scroll = max_scroll_y.max(0.0);
    (current_offset_y + desired_anchor_y - current_anchor_y).clamp(-max_scroll, 0.0)
}

/// Compute the reading point's vertical coordinate from block top, block height, and intra-block fraction; used to restore a block layout altered by width or resource loading.
pub(crate) fn anchor_y_in_block(block_top: f32, block_height: f32, progress: f32) -> f32 {
    if !block_top.is_finite() || !block_height.is_finite() {
        return 0.0;
    }
    let progress = if progress.is_finite() {
        progress.clamp(0.0, 1.0)
    } else {
        0.0
    };
    block_top + block_height.max(0.0) * progress
}

#[cfg(test)]
#[path = "../../tests/unit/view/reading_anchor.rs"]
mod tests;
