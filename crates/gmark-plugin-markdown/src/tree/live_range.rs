// @author kongweiguang

//! Pure-data planning for Live range transactions: top-level root block source attribution, minimal UTF-8 diffs, and structural-change fallbacks.
//!
//! This module depends on neither GPUI nor the document controller, so high-risk rules such as "unedited source keeps its original bytes"
//! and "structural changes replace only affected groups" are pinned down as independently executable pure-logic tests; the view layer only
//! serializes the block tree into update descriptions and hands them to the shared document, which validates the commit against the original revision and source ranges.

use std::ops::Range;

use gmark_document::DocumentSnapshot;
use gmark_document_core::{DocumentMutationMap, SourceAffinity, SourceAnchor};

/// Computes a lightweight fingerprint of a root block's original text, replacing resident source copies for validating old revisions and wrong documents.
pub(crate) fn hash_source_text(text: &str) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Shifts root block ranges along a contiguous mutation chain; if any edit in the chain touches a range, reject and stay conservative on relocation.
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

/// Read-only abstraction for reading authoritative source by root block range.
///
/// Live planning no longer stores each root block's `source_text` and canonical serialization separately: unchanged root blocks keep only
/// ranges and content generations; the target root block is read by range from the shared immutable snapshot only when truly edited, avoiding resident whole-document copies.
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
    /// Materializes the immutable snapshot text of this range only when the root block truly changed, without copying the whole document.
    fn source_range(&self, range: Range<u64>) -> Option<String> {
        let start = usize::try_from(range.start).ok()?;
        let end = usize::try_from(range.end).ok()?;
        if start > end || end > self.len() {
            return None;
        }
        self.text_for_range(start..end).ok()
    }
}

/// Baseline attribution of a top-level root block in the authoritative snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LiveRootBaseline {
    /// Stable identity of the root block, used to recognize moved, deleted, and newly added root blocks.
    pub block_id: u128,
    /// UTF-8 byte range of this root block in the baseline snapshot (excluding inter-root blank separators and the trailing newline).
    pub range: Range<u64>,
    /// Current source length of the root block; local edits update only length and offsets without cloning source text.
    pub source_len: u64,
    /// Fingerprint of the root block's original text; structural planning and wrong-document validation need no resident source copy.
    pub source_hash: u64,
    /// The entity's content generation at baseline installation time; unchanged generation plus metadata fingerprint means "focus-only/content unchanged".
    pub baseline_epoch: u64,
    /// Whether the root block is a list item, deciding whether adjacent root blocks are separated by a single newline or a blank line.
    pub is_list_item: bool,
    /// Whether the root block is an empty paragraph proxy, used to preserve empty paragraph semantics on structural insertion.
    pub is_empty_paragraph: bool,
    /// Lightweight metadata fingerprint (kind/table shape/table content/child block count, etc.), used to locate affected root blocks.
    pub meta_tag: u64,
}

/// Serialization update description of a single root block in the current block tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LiveRootUpdate {
    pub block_id: u128,
    pub serialized: String,
    /// The block entity's current content generation; unchanged root blocks can skip canonical serialization comparison.
    pub content_epoch: u64,
    pub is_empty_paragraph: bool,
    pub is_list_item: bool,
    pub meta_tag: u64,
}

/// Decides whether a root block is exactly identical to its baseline, avoiding snapshot reads and serialization diffs for focus-only or unchanged root blocks.
pub(crate) fn root_update_unchanged(baseline: &LiveRootBaseline, update: &LiveRootUpdate) -> bool {
    baseline.block_id == update.block_id
        && baseline.baseline_epoch == update.content_epoch
        && baseline.meta_tag == update.meta_tag
        && baseline.is_list_item == update.is_list_item
        && baseline.is_empty_paragraph == update.is_empty_paragraph
}

/// One pending Live range edit.
///
/// Keeps both the root block range and the edit sub-range, so the shared document can perform bounded, verifiable
/// relocation as revisions advance; the whole old document is not stored, so ordinary input never copies the full text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LiveEditPlan {
    pub root_block_id: u128,
    pub root_range: Range<u64>,
    pub root_expected_source: String,
    pub edit_range: Range<u64>,
    pub expected_source: String,
    pub replacement: String,
}

/// Structural-change transaction planning result: the edit list and the root block attribution after a successful commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LiveCommitPlan {
    pub edits: Vec<LiveEditPlan>,
    pub new_bindings: Vec<LiveRootBaseline>,
}

/// Computes the UTF-8-safe minimal contiguous replacement range.
///
/// Prefix/suffix shrinking is done by characters rather than bytes, so the generated edit range always lands on character boundaries;
/// consistent with projection diff semantics, and independent of external crates so the pure logic can be verified standalone.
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

/// Generates content edits for a batch of aligned root baselines/updates; any root identity mismatch returns a conservative error.
///
/// Reads source by range only for root blocks whose content generation or metadata truly changed; unchanged root blocks trigger no snapshot reads.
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

/// Generates content edits for selected root blocks; compares only content generation and serialization output, producing no edit when focus-only or canonical output is unchanged.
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

/// Updates root block attribution in place after a content edit commits, avoiding rebuilding the whole tree and re-serializing unedited root blocks.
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

/// Plans a structural-change transaction: preserves original bytes of unchanged root blocks and performs deletion/insertion/replacement only inside the affected anchor interval.
///
/// When structure is uncertain (overlapping root blocks, non-UTF-8 boundaries, or LCS budget exceeded), returns `None` and lets the caller decide
/// between a conservative fallback or entering pending-recovery — unedited regions must never be silently rewritten.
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
            // Pure insertion: insert at the end of the left anchor (leaving the original anchor spacing for the new block tail) or just before the start of the right anchor.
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
            // Pure deletion: absorb one side's anchor spacing so no duplicate blank lines remain.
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
            // Middle replacement caused by adjacent deletion and insertion or by moves.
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

    // Replays the new document text from the plan and validates every new root block's source attribution; any deviation falls back to the conservative path.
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

/// Aligns root block identities with prefix/suffix trimming plus bounded LCS; returns `None` when over budget so the upper layer can handle it conservatively.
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

/// Concatenates replacement fragments per actual root block layout, preserving the rule that an explicit empty root contributes only one blank line between list items.
///
/// When `separator` is called pair by pair, the context of "whether the previous non-empty root is a list item" is missing after an empty root,
/// which would join `list item -> empty root -> list item` with two blank lines. Here the context is carried across empty roots.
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
