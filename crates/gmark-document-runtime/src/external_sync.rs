// @author kongweiguang

//! Pure-data contract for external file changes: common baseline, conservative three-way merge, and undoable edit planning.
//!
//! Design constraints:
//! - Only canonical LF text is processed; input/output never holds a second resident copy of the body;
//! - A conservative diff of "unique line anchors + whole-segment replacement where no anchor exists" produces change hunks, and repeated-line ambiguity enters conflict;
//! - Auto-merge only when hunks from both sides neither overlap nor adjoin; otherwise the upper layer keeps the local copy and recovery log.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use gmark_document_core::SourceEdit;

/// Maximum bytes per side allowed for auto-merge; beyond that conservatively enter conflict instead of materializing full baselines for large files.
pub const MAX_AUTO_MERGE_BYTES: usize = 4 * 1024 * 1024;

/// Byte budget for open/watch paths to compute full-content digests automatically; beyond it no unbounded full read happens on high-frequency paths.
pub const MAX_BASELINE_DIGEST_BYTES: u64 = MAX_AUTO_MERGE_BYTES as u64;

/// Maximum lines per side allowed for auto-merge, so pathological line counts cannot slow down unique-anchor computation.
pub const MAX_AUTO_MERGE_LINES: usize = 120_000;

/// Conservative reason when an external change cannot be resolved automatically; classification only, carrying no path or disk body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExternalConflictReason {
    /// Generic disk content change (legacy explicit conflict entry or not further classifiable).
    DiskChanged,
    /// The file was externally deleted or is currently unreadable.
    DiskDeleted,
    /// The disk file is temporarily unreadable or failed to decode.
    DiskUnavailable,
    /// The backend has no usable persisted baseline content, or the baseline is untrusted.
    BaselineUnavailable,
    /// Change hunks from both sides overlap or adjoin.
    OverlappingChanges,
    /// Changes fall in a segment without unique anchors that contains repeated lines, so alignment safety cannot be proven.
    AmbiguousChanges,
    /// Local unsaved non-body/format metadata modifications exist (e.g. encoding conversion); conservatively refuse full overwrite.
    LocalMetadataChange,
    /// The file exceeds the auto-merge budget.
    TooLarge,
    /// The current format does not participate in text auto-merge (e.g. structured files).
    UnsupportedFormat,
    /// The current storage backend does not participate in auto-merge (e.g. Paged large files).
    UnsupportedBackend,
    /// The current encoding does not participate in auto-merge, avoiding cross-encoding guesswork.
    UnsupportedEncoding,
    /// An error occurred during reading or committing.
    Error,
}

/// Event classification after external sync completes automatically, so views can restore state precisely and schedule recovery logs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExternalSyncResolution {
    /// The disk logical content matches the baseline (timestamp/format-only change); local dirty state is preserved.
    ContentUnchanged,
    /// Local and disk content are identical; the conflict was resolved and the document is back to clean.
    IdenticalContent,
    /// No local modifications; disk content was installed silently.
    Reloaded,
    /// Safe three-way merge based on the common baseline, written as a single undoable transaction with a recovery copy retained.
    AutoMerged,
}

/// Result of a three-way merge.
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

/// Normalize external comparison text: strip a single UTF-8 BOM and normalize CRLF/CR to LF.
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

/// Validate and perform the text three-way merge; any budget, ambiguity, or overlap returns a conservative conflict.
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

/// Convert changes from `old` to `new` into non-overlapping byte edits usable in a single Controller transaction.
///
/// Callers should only pass normalized text within budget; no change returns empty edits, and `None` is returned when boundaries cannot be proven.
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

/// Validate the line-count budget; returns None instead of truncating when exceeded, so an incomplete merge result is never treated as safe.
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

/// Split by line keeping original newline slices; empty text produces no phantom empty line, so diff can reconstruct the text exactly.
fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    text.split_inclusive('\n').collect()
}

/// Recursively split using unique common line anchors; segments without anchors are replaced wholesale with the repeated-line ambiguity scope recorded,
/// rather treating more area as one hunk than performing unprovable fine-grained alignment on repeated lines.
fn diff_hunks(old: &[&str], new: &[&str]) -> Vec<Hunk> {
    let mut hunks = Vec::new();
    // Bound how often the same line participates in anchor scanning; pathological repeated-line chains fall back to conservative whole-segment replacement.
    let mut work = vec![(0usize, old.len(), 0usize, new.len(), 0usize)];
    while let Some((old_start, old_end, new_start, new_end, depth)) = work.pop() {
        if old_start == old_end && new_start == new_end {
            continue;
        }
        if old[old_start..old_end] == new[new_start..new_end] {
            continue;
        }
        let anchors = if depth < 16 {
            unique_anchors(&old[old_start..old_end], &new[new_start..new_end])
        } else {
            Vec::new()
        };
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
                    depth + 1,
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
                depth + 1,
            ));
        }
        work.extend(gaps.into_iter().rev());
    }
    hunks.sort_by_key(|hunk| (hunk.start, hunk.end));
    hunks
}

/// Select only lines appearing exactly once on both sides and use LIS to keep order; repeated lines never serve as anchors.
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

/// Whether an anchorless segment contains repeated lines, used to escalate cross-side hunk overlap into a repeated-line ambiguity conflict.
fn has_duplicate_lines(lines: &[&str]) -> bool {
    let mut seen = HashSet::with_capacity(lines.len());
    lines.iter().any(|line| !seen.insert(*line))
}

/// When both sides apply the exact same replacement to the same old range, keep only one copy to avoid duplicate insertion.
fn hunks_identical(left: &Hunk, right: &Hunk) -> bool {
    left.start == right.start && left.end == right.end && left.replacement == right.replacement
}

/// Use a two-pointer linear scan to validate overlap/adjacency of both sides' hunks and repeated-line ambiguity scopes, avoiding
/// quadratic degradation from multiplying hunk counts on large files; when disjoint, original order is kept and linear merge applies directly.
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

/// Merge two hunk lists already sorted by old position and mutually non-overlapping; identical changes are kept once, overall O(n+m).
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
#[path = "../tests/unit/external_sync.rs"]
mod tests;
