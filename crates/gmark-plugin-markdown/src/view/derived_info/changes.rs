// @author kongweiguang

use super::*;

/// Generate gating results for an old/new snapshot range; cross-row changes and fence code boundaries are refreshed conservatively.
pub(super) fn analyze_edit_pair(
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

/// Generate a conservative MutationAnalysis for a certain old/new snapshot range, so that the same dependency gating can be reused across chained revisions.
pub(super) fn analyze_span(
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

/// Only using the range of forward mutation metadata and the replacement length to reverse map the
/// new coordinate anchor back to the old coordinate; it does not rely on the optional inverse
/// field, so the lightweight mutation map for local submission records can also be folded.
pub(super) fn map_offset_through_mutation_inverse(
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

/// Fold the continuous revision mutation chain into a single local character count: All edits are
/// first mapped back to the old snapshot baseline range, and then only the extended line segments
/// are read. In cases where there is no reverse mapping, out-of-bounds conditions, or insufficient
/// budget, the fallback is returned for backend validation.
pub(super) fn incremental_chain_update(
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

/// Analyze dependencies based on mutations and between old and new snapshots, to manage the cache control for the outline, footnote, and reference.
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
    // When multiple editing batches require simultaneous adjustment of multiple heading numbers and ranges, it is necessary to submit a complete reconstruction to avoid introducing secondary index synchronization.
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
pub(super) struct CachedOutlineEntry {
    pub(super) entity_id: EntityId,
    pub(super) record_id: u128,
    pub(super) id: String,
    pub(super) title: String,
    /// The normalized group text is the same as the heading. Only this field is compared during heading editing to avoid re-normalizing each key individually.
    pub(super) normalized_title: String,
    pub(super) level: u8,
    pub(super) source_byte_start: usize,
    pub(super) source_byte_end: usize,
    pub(super) source_line: usize,
}

/// The outline cache uses internal variability to support `outline_contribution(&self)` for truly
/// on-demand construction. It does not scan when no requests are made, but updates the cache upon
/// first reading. During regular editing, only the displacement of existing entries is required.
#[derive(Default)]
pub(super) struct OutlineCache {
    pub(super) entries: Vec<CachedOutlineEntry>,
    pub(super) revision: u64,
    pub(super) initialized: bool,
}

pub(crate) struct DerivedViewState {
    pub(super) revision: u64,
    pub(super) char_count: usize,
    pub(super) last_snapshot: Option<DocumentSnapshot>,
    pub(super) outline: RefCell<OutlineCache>,
    pub(super) footnote_due: bool,
    pub(super) spellcheck_checked: HashMap<EntityId, String>,
    pub(super) _char_count_task: Option<Task<()>>,
    pub(super) char_count_generation: u64,
    /// The construction of the outline based on requirements occurs during the contribution reading phase for `&self`. The individual contributions will be accumulated separately before being incorporated into the public metrics.
    pub(super) lazy_outline_rebuilds: Cell<u64>,
    pub(in super::super) metrics: DerivedInfoMetrics,
}

impl DerivedViewState {
    /// The initialization of the derived cache only captures one immutable snapshot once; subsequent revisions follow the shared mutation chain, without creating a second event subscription.
    pub(in super::super) fn new(document: &super::super::SharedMarkdownDocument) -> Self {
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

    /// The outline is only initialized when actual reading occurs or the semantic meaning of the heading changes. Normal inputs no longer trigger a full scan.
    pub(super) fn outline_is_initialized(&self) -> bool {
        self.outline.borrow().initialized
    }

    /// When reading an already cached outline for revision, make sure the cache has been established first to avoid treating the default value of u64::MAX as a valid revision.
    pub(super) fn outline_revision(&self) -> Option<u64> {
        let cache = self.outline.borrow();
        cache.initialized.then_some(cache.revision)
    }

    /// The initialized outline is updated only when it is revised, without re-scanning.
    pub(super) fn set_outline_revision(&self, revision: u64) {
        let mut cache = self.outline.borrow_mut();
        if cache.initialized {
            cache.revision = revision;
        }
    }

    /// Write the fully reconstructed/constructed results; the initial state is held by the cache itself, for reuse in subsequent operations.
    pub(super) fn store_outline(&self, entries: Vec<CachedOutlineEntry>, revision: u64) {
        let mut cache = self.outline.borrow_mut();
        cache.entries = entries;
        cache.revision = revision;
        cache.initialized = true;
    }

    /// When reconstructing the outline due to structural changes, the old keys are matched with the
    /// stable blocks. As a result, the headings that need to be migrated and folded must be updated
    /// accordingly. The old states of the removed headings are not actively migrated to prevent new
    /// headings from inheriting the old folding choices.
    pub(super) fn replace_outline_with_key_migration(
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

    pub(in super::super) fn initial_character_count(&self) -> (u64, usize) {
        (self.revision, self.char_count)
    }

    pub(in super::super) fn request_footnote_refresh(&mut self) {
        self.footnote_due = true;
    }

    pub(in super::super) fn spellcheck_checked_text(&self, entity_id: EntityId) -> Option<&str> {
        self.spellcheck_checked.get(&entity_id).map(String::as_str)
    }

    pub(in super::super) fn record_spellcheck_text(&mut self, entity_id: EntityId, text: String) {
        self.spellcheck_checked.insert(entity_id, text);
    }

    pub(in super::super) fn forget_spellcheck_text(&mut self, entity_id: EntityId) {
        self.spellcheck_checked.remove(&entity_id);
    }

    pub(in super::super) fn clear_spellcheck_cache(&mut self) {
        self.spellcheck_checked.clear();
    }

    /// Remove the block cache that has left the visible tree to avoid unbounded growth caused by repeated editing/deletion operations.
    pub(in super::super) fn retain_spellcheck_entities(&mut self, visible: &[EntityId]) {
        self.spellcheck_checked
            .retain(|entity_id, _| visible.contains(entity_id));
    }

    /// The cache is only translated before the entire heading is edited; the heading line is directly triggered for reconstruction based on the analysis results.
    pub(super) fn apply_outline_shift(&mut self, analysis: &MutationAnalysis) -> bool {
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

    /// When the heading text changes, the heading/key in the original cache is updated, and the
    /// affected duplicate heading numbers are recalculated. This method works only when there is a
    /// single edit, a unique hit, and no changes in the hierarchy. Otherwise, the caller must
    /// rebuild the data completely to ensure correctness.
    pub(super) fn apply_outline_title_edit(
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
        // The range of cache entries belongs to the old snapshot; the determination of EOF without a line wrap insertion point at the end of the text must use the length of the old document.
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
            // The normalization key remains unchanged when only the case or spacing changes. Only the displayed heading text needs to be updated.
            cache.entries[index].title = new_title;
        }
        cache.revision = revision;
        Some((changed, shifted))
    }
}

/// Determine whether the edited range hits the cached heading source code line. An empty range
/// inserted at the end of a line also hits the heading. Overwriting the heading at the end without
/// a line wrap will not cause misalignment with the next line.
pub(super) fn edit_range_overlaps_outline_entry(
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
