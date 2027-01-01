// @author kongweiguang

//! Derivation of top-level root block source ranges and baseline assembly, so Live range transactions can validate original revision attribution.
//!
//! Ranges come from the projection region's real UTF-8 byte intervals and are verified byte-for-byte against the projection source at install time;
//! the canonical serialization cache only decides whether root block content changed, and does not authorize rewriting the whole document directly.

use std::ops::Range;

use gpui::App;

use crate::projection::region_rules::parse_list_item_marker;
use crate::projection::scanner::collect_list_item_region;
use crate::projection::{PreparedBlockNode, PreparedProjection, ProjectionRegionKind};

use super::DocumentTree;
use super::live_range::{LiveEditPlan, LiveRootBaseline, LiveRootUpdate, hash_source_text};
use crate::blocks::{Block, BlockKind, BlockRecord, CalloutVariant};

/// The real source range of a single root block in the authoritative snapshot.
///
/// Installation and alignment need only ranges; no per-root copy of source text is made anymore — the real source is read by range from the immutable snapshot.
#[derive(Clone, Debug)]
pub(crate) struct DerivedRootSpan {
    pub range: Range<u64>,
    pub source_hash: u64,
}

/// Computes the root block fingerprint from the snapshot range, for baseline validation without a source copy.
fn derived_span_with_hash(
    projection: &PreparedProjection,
    range: Range<u64>,
) -> Option<DerivedRootSpan> {
    let start = usize::try_from(range.start).ok()?;
    let end = usize::try_from(range.end).ok()?;
    let text = projection.snapshot().text_for_range(start..end).ok()?;
    Some(DerivedRootSpan {
        range,
        source_hash: hash_source_text(&text),
    })
}

/// Derives each top-level root block's source range from the immutable PreparedProjection; returns `None` when the split cannot be made unambiguous.
pub(crate) fn derive_projection_root_spans(
    projection: &PreparedProjection,
) -> Option<Vec<DerivedRootSpan>> {
    let mut spans = Vec::new();
    for entry in projection.entries() {
        let produced = match entry.node {
            Some(nodes) => nodes.len(),
            None => usize::from(entry.region.kind != ProjectionRegionKind::Blank),
        };
        if produced == 0 {
            continue;
        }
        if produced == 1 {
            let start = entry.region.bytes.start;
            let end = entry.region.bytes.end;
            spans.push(derived_span_with_hash(
                projection,
                start as u64..end as u64,
            )?);
            continue;
        }
        let markdown = projection.region_markdown(entry.index).ok()?;
        let lines = markdown
            .split('\n')
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>();
        let mut line_offsets = Vec::with_capacity(lines.len());
        let mut cursor = 0usize;
        for (index, line) in lines.iter().enumerate() {
            line_offsets.push(cursor);
            cursor = cursor.checked_add(line.len())?;
            if index + 1 < lines.len() {
                cursor = cursor.checked_add(1)?;
            }
        }
        if cursor != markdown.len() {
            return None;
        }
        let region_start = entry.region.bytes.start;
        let mut push_local_span = |local: Range<usize>| -> Option<()> {
            let start_line = local.start;
            let last_line = local.end.checked_sub(1)?;
            let start = *line_offsets.get(start_line)?;
            let end = line_offsets
                .get(last_line)?
                .checked_add(lines.get(last_line)?.len())?;
            spans.push(derived_span_with_hash(
                projection,
                (region_start + start) as u64..(region_start + end) as u64,
            )?);
            Some(())
        };
        if entry.region.kind == ProjectionRegionKind::List && produced > 1 {
            let mut rel = 0usize;
            let mut local_spans = Vec::with_capacity(produced);
            while rel < lines.len() {
                let marker = parse_list_item_marker(lines.get(rel)?)?;
                let end = collect_list_item_region(&lines, rel, &marker);
                if end <= rel || end > lines.len() {
                    return None;
                }
                local_spans.push(rel..end);
                rel = end;
            }
            if local_spans.len() != produced {
                return None;
            }
            for local in local_spans {
                push_local_span(local)?;
            }
            continue;
        }
        if entry.region.kind == ProjectionRegionKind::RootTableCandidate && produced == lines.len()
        {
            for line_index in 0..lines.len() {
                push_local_span(line_index..line_index + 1)?;
            }
            continue;
        }
        return None;
    }
    Some(spans)
}

/// Derives only the root blocks' byte ranges in the projection snapshot without copying text; used by frame-split alignment for startup offset-chain validation.
pub(crate) fn derive_projection_root_range_at(
    projection: &PreparedProjection,
    entry_index: Option<usize>,
    produced: usize,
    root_ordinal: usize,
) -> Option<Range<u64>> {
    let entry_index = entry_index?;
    let entry = projection.entry(entry_index)?;
    if produced <= 1 {
        let start = u64::try_from(entry.region.bytes.start).ok()?;
        let end = u64::try_from(entry.region.bytes.end).ok()?;
        return Some(start..end);
    }
    let markdown = projection.region_markdown(entry_index).ok()?;
    let lines = markdown
        .split('\n')
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let mut line_offsets = Vec::with_capacity(lines.len());
    let mut cursor = 0usize;
    for (index, line) in lines.iter().enumerate() {
        line_offsets.push(cursor);
        cursor = cursor.checked_add(line.len())?;
        if index + 1 < lines.len() {
            cursor = cursor.checked_add(1)?;
        }
    }
    let local = if entry.region.kind == ProjectionRegionKind::List {
        let mut rel = 0usize;
        let mut item_local = None;
        for item_index in 0..produced {
            let marker = parse_list_item_marker(lines.get(rel)?)?;
            let end = collect_list_item_region(&lines, rel, &marker);
            if end <= rel || end > lines.len() {
                return None;
            }
            if item_index == root_ordinal {
                item_local = Some(rel..end);
                break;
            }
            rel = end;
        }
        item_local?
    } else if entry.region.kind == ProjectionRegionKind::RootTableCandidate
        && produced == lines.len()
        && root_ordinal < lines.len()
    {
        root_ordinal..root_ordinal + 1
    } else {
        return None;
    };
    let start = *line_offsets.get(local.start)?;
    let last_line = local.end.checked_sub(1)?;
    let end = line_offsets
        .get(last_line)?
        .checked_add(lines.get(last_line)?.len())?;
    let region_start = entry.region.bytes.start;
    Some((region_start + start) as u64..(region_start + end) as u64)
}

/// Derives a single top-level root block's source range on demand; frame-split installation of large results reads only the current root block or its region at a time.
pub(crate) fn derive_projection_root_span_at(
    projection: &PreparedProjection,
    entry_index: usize,
    produced: usize,
    root_ordinal: usize,
) -> Option<DerivedRootSpan> {
    let entry = projection.entry(entry_index)?;
    if produced <= 1 {
        let start = entry.region.bytes.start;
        let end = entry.region.bytes.end;
        return derived_span_with_hash(projection, start as u64..end as u64);
    }
    let markdown = projection.region_markdown(entry_index).ok()?;
    let lines = markdown
        .split('\n')
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let mut line_offsets = Vec::with_capacity(lines.len());
    let mut cursor = 0usize;
    for (index, line) in lines.iter().enumerate() {
        line_offsets.push(cursor);
        cursor = cursor.checked_add(line.len())?;
        if index + 1 < lines.len() {
            cursor = cursor.checked_add(1)?;
        }
    }
    if cursor != markdown.len() {
        return None;
    }
    let local = if entry.region.kind == ProjectionRegionKind::List && produced > 1 {
        let mut rel = 0usize;
        let mut item_local = None;
        for item_index in 0..produced {
            let marker = parse_list_item_marker(lines.get(rel)?)?;
            let end = collect_list_item_region(&lines, rel, &marker);
            if end <= rel || end > lines.len() {
                return None;
            }
            if item_index == root_ordinal {
                item_local = Some(rel..end);
                break;
            }
            rel = end;
        }
        item_local?
    } else if entry.region.kind == ProjectionRegionKind::RootTableCandidate
        && produced == lines.len()
        && root_ordinal < lines.len()
    {
        root_ordinal..root_ordinal + 1
    } else {
        return None;
    };
    let start_line = local.start;
    let last_line = local.end.checked_sub(1)?;
    let start = *line_offsets.get(start_line)?;
    let end = line_offsets
        .get(last_line)?
        .checked_add(lines.get(last_line)?.len())?;
    let region_start = entry.region.bytes.start;
    derived_span_with_hash(
        projection,
        (region_start + start) as u64..(region_start + end) as u64,
    )
}

impl DocumentTree {
    /// Installs source baselines and revision number aligned one-to-one with current root blocks; clears them on count or order mismatch to trigger the conservative path.
    pub(crate) fn install_live_root_bindings(
        &mut self,
        revision: u64,
        spans: &[DerivedRootSpan],
        cx: &App,
    ) -> bool {
        if spans.len() != self.roots.len() || self.root_markdown_cache.len() != self.roots.len() {
            self.clear_live_root_bindings();
            return false;
        }
        let mut bindings = Vec::with_capacity(spans.len());
        for (index, span) in spans.iter().enumerate() {
            let root = &self.roots[index];
            let cache = &self.root_markdown_cache[index];
            let block = root.read(cx);
            bindings.push(LiveRootBaseline {
                block_id: block.record.id.as_u128(),
                range: span.range.clone(),
                source_len: span.range.end.saturating_sub(span.range.start),
                source_hash: span.source_hash,
                baseline_epoch: block_subtree_epoch(block, cx),
                is_list_item: cache.is_list_item,
                is_empty_paragraph: cache.is_empty_paragraph,
                meta_tag: block_meta_tag(block, cx),
            });
        }
        let binding_count = bindings.len();
        self.live_root_bindings = bindings;
        self.live_baseline_revision = Some(revision);
        self.live_metadata_rebuilt = false;
        self.live_root_deltas = vec![0; binding_count + 1];
        true
    }

    /// Installs lightweight source baselines for all logical roots in virtual mode: only ranges/lengths/generations and metadata fingerprints are kept,
    /// no entities are created and no root text is copied; empty documents keep one editable empty paragraph root, consistent with the full path.
    ///
    /// Derives ranges in batches per region; multi-root lists/tables copy line text only once per region, avoiding quadratic cost from per-root re-reads.
    pub(crate) fn install_virtual_live_root_bindings(
        &mut self,
        projection: &PreparedProjection,
        revision: u64,
    ) -> bool {
        let total = projection.root_count();
        if total == 0 {
            let record = BlockRecord::source_blank();
            self.live_root_bindings = vec![LiveRootBaseline {
                block_id: record.id.as_u128(),
                range: 0..0,
                source_len: 0,
                source_hash: hash_source_text(""),
                baseline_epoch: 0,
                is_list_item: false,
                is_empty_paragraph: true,
                meta_tag: record_meta_tag(&record, 0),
            }];
            self.live_baseline_revision = Some(revision);
            self.live_metadata_rebuilt = false;
            self.live_root_deltas = vec![0; 2];
            return true;
        }
        let mut bindings = Vec::with_capacity(total);
        for entry in projection.entries() {
            let nodes = entry.node;
            let produced = match nodes {
                Some(nodes) => nodes.len(),
                None => usize::from(entry.region.kind != ProjectionRegionKind::Blank),
            };
            if produced == 0 {
                continue;
            }
            if produced == 1 {
                let range = entry.region.bytes.start as u64..entry.region.bytes.end as u64;
                let node = nodes.and_then(|nodes| nodes.first());
                let Some(source_hash) = source_hash_for_range(projection, &range) else {
                    self.clear_live_root_bindings();
                    return false;
                };
                push_virtual_binding(&mut bindings, entry.index, 0, range, node, source_hash);
                continue;
            }
            let Some(nodes) = nodes else {
                self.clear_live_root_bindings();
                return false;
            };
            let markdown = match projection.region_markdown(entry.index) {
                Ok(markdown) => markdown,
                Err(_) => {
                    self.clear_live_root_bindings();
                    return false;
                }
            };
            let lines = markdown.split('\n').collect::<Vec<_>>();
            let mut line_offsets = Vec::with_capacity(lines.len());
            let mut cursor = 0usize;
            let mut valid = true;
            for (line_index, line) in lines.iter().enumerate() {
                line_offsets.push(cursor);
                let Some(with_line) = cursor.checked_add(line.len()) else {
                    valid = false;
                    break;
                };
                cursor = with_line;
                if line_index + 1 < lines.len() {
                    let Some(with_newline) = cursor.checked_add(1) else {
                        valid = false;
                        break;
                    };
                    cursor = with_newline;
                }
            }
            if !valid || cursor != markdown.len() {
                self.clear_live_root_bindings();
                return false;
            }
            let base = entry.region.bytes.start as u64;
            let mut local_spans: Vec<(usize, usize)> = Vec::with_capacity(produced);
            match entry.region.kind {
                ProjectionRegionKind::List => {
                    let mut rel = 0usize;
                    while rel < lines.len() {
                        let Some(marker) = parse_list_item_marker(lines[rel]) else {
                            valid = false;
                            break;
                        };
                        let end = collect_list_item_region(&lines, rel, &marker);
                        if end <= rel || end > lines.len() {
                            valid = false;
                            break;
                        }
                        local_spans.push((rel, end));
                        rel = end;
                    }
                }
                ProjectionRegionKind::RootTableCandidate if produced == lines.len() => {
                    for index in 0..lines.len() {
                        local_spans.push((index, index + 1));
                    }
                }
                _ => valid = false,
            }
            if !valid || local_spans.len() != produced {
                self.clear_live_root_bindings();
                return false;
            }
            for (local_ordinal, (start_line, end_line)) in local_spans.into_iter().enumerate() {
                let Some(&start) = line_offsets.get(start_line) else {
                    self.clear_live_root_bindings();
                    return false;
                };
                let Some(last_line) = end_line.checked_sub(1) else {
                    self.clear_live_root_bindings();
                    return false;
                };
                let Some(&last_start) = line_offsets.get(last_line) else {
                    self.clear_live_root_bindings();
                    return false;
                };
                let Some(line) = lines.get(last_line) else {
                    self.clear_live_root_bindings();
                    return false;
                };
                let Some(end) = last_start.checked_add(line.len()) else {
                    self.clear_live_root_bindings();
                    return false;
                };
                let range = base.saturating_add(start as u64)..base.saturating_add(end as u64);
                let Some(source) = markdown.get(start..end) else {
                    self.clear_live_root_bindings();
                    return false;
                };
                push_virtual_binding(
                    &mut bindings,
                    entry.index,
                    local_ordinal,
                    range,
                    nodes.get(local_ordinal),
                    hash_source_text(source),
                );
            }
        }
        if bindings.len() != total {
            self.clear_live_root_bindings();
            return false;
        }
        self.live_root_bindings = bindings;
        self.live_baseline_revision = Some(revision);
        self.live_metadata_rebuilt = false;
        self.live_root_deltas = vec![0; total + 1];
        true
    }

    /// When reusing an old entity, writes its current content generation and fingerprint back into the logical baseline, preserving the projection range and source length.
    pub(crate) fn refresh_virtual_live_binding_from_entity(
        &mut self,
        index: usize,
        entity: &gpui::Entity<Block>,
        cx: &gpui::App,
    ) -> bool {
        let Some(binding) = self.live_root_bindings.get_mut(index) else {
            return false;
        };
        let block = entity.read(cx);
        if binding.block_id != block.record.id.as_u128() {
            return false;
        }
        let cache = Self::build_root_markdown_cache(block, cx);
        binding.baseline_epoch = block_subtree_epoch(block, cx);
        binding.is_list_item = cache.is_list_item;
        binding.is_empty_paragraph = cache.is_empty_paragraph;
        binding.meta_tag = block_meta_tag(block, cx);
        true
    }

    /// When a virtual projection reinstall reuses old entities, they inherit their stable root identities so line plan identities do not drift after partial rescans or restarts.
    pub(crate) fn adopt_virtual_root_identity(&mut self, index: usize, block_id: u128) -> bool {
        let Some(binding) = self.live_root_bindings.get_mut(index) else {
            return false;
        };
        binding.block_id = block_id;
        true
    }
}

impl DocumentTree {
    pub(crate) fn clear_live_root_bindings(&mut self) {
        self.live_root_bindings.clear();
        self.live_baseline_revision = None;
        self.live_metadata_rebuilt = false;
        self.live_root_deltas.clear();
    }

    pub(crate) fn live_root_bindings(&self) -> &[LiveRootBaseline] {
        &self.live_root_bindings
    }

    pub(crate) fn live_baseline_revision(&self) -> Option<u64> {
        self.live_baseline_revision
    }

    // Reason: the block-level editing contract is kept shared across views and tests; remove once all entry points are wired in.
    #[allow(dead_code)]
    pub(crate) fn replace_live_root_bindings(
        &mut self,
        revision: u64,
        bindings: Vec<LiveRootBaseline>,
    ) {
        let binding_count = bindings.len();
        self.live_root_bindings = bindings;
        self.live_baseline_revision = Some(revision);
        self.live_metadata_rebuilt = false;
        self.live_root_deltas = vec![0; binding_count + 1];
    }

    /// Returns the given root block's range in current authoritative coordinates; reads only the Fenwick prefix without cloning root text.
    pub(crate) fn live_root_range_at(&self, index: usize) -> Option<Range<u64>> {
        let binding = self.live_root_bindings.get(index)?;
        let shift = fenwick_prefix(&self.live_root_deltas, index);
        let start = shift_offset_u64(binding.range.start, shift)?;
        let end = start.checked_add(binding.source_len)?;
        Some(start..end)
    }

    /// Batch-reads current root block ranges (u64 arithmetic only, no source text copying) for projection entity alignment.
    pub(crate) fn live_root_ranges_at_current(&self) -> Vec<Range<u64>> {
        (0..self.live_root_bindings.len())
            .filter_map(|index| self.live_root_range_at(index))
            .collect()
    }

    /// Returns the given root block's baseline and current range in current authoritative coordinates (clones only that root block's text).
    pub(crate) fn live_root_baseline_at_current(&self, index: usize) -> Option<LiveRootBaseline> {
        let range = self.live_root_range_at(index)?;
        let mut current = self.live_root_bindings.get(index)?.clone();
        current.range = range;
        Some(current)
    }

    /// Generates an update description from a single root entity without modifying existing tree caches; lets local structural transactions serialize only affected root blocks.
    pub(crate) fn live_root_update_for_entity(
        entity: &gpui::Entity<Block>,
        cx: &App,
    ) -> LiveRootUpdate {
        let block = entity.read(cx);
        let mut lines = Vec::new();
        if !Self::is_empty_root_paragraph(block) {
            Self::collect_single_block_markdown_lines(
                block,
                crate::blocks::ListLayout::root(),
                cx,
                &mut lines,
            );
        }
        LiveRootUpdate {
            block_id: block.record.id.as_u128(),
            serialized: lines.join("\n"),
            content_epoch: block_subtree_epoch(block, cx),
            is_empty_paragraph: Self::is_empty_root_paragraph(block),
            is_list_item: block.kind().is_list_item(),
            meta_tag: block_meta_tag(block, cx),
        }
    }

    pub(crate) fn live_root_meta_tag_at(&self, index: usize) -> Option<u64> {
        self.live_root_bindings
            .get(index)
            .map(|binding| binding.meta_tag)
    }

    /// Only structural/recovery paths materialize all root blocks' current ranges; ordinary input does not call this, avoiding copying all root text.
    // Reason: the block-level editing contract is kept shared across views and tests; remove once all entry points are wired in.
    #[allow(dead_code)]
    pub(crate) fn materialize_live_root_bindings(&self) -> Option<Vec<LiveRootBaseline>> {
        let mut bindings = Vec::with_capacity(self.live_root_bindings.len());
        for index in 0..self.live_root_bindings.len() {
            bindings.push(self.live_root_baseline_at_current(index)?);
        }
        Some(bindings)
    }

    /// Merges a committed single-batch content edit in place into root block baselines and Fenwick offsets, without cloning unedited root text.
    pub(crate) fn apply_live_root_edits_incremental(
        &mut self,
        indices: &[usize],
        updates: &[LiveRootUpdate],
        edits: &[LiveEditPlan],
        revision: u64,
    ) -> bool {
        if indices.len() != updates.len() {
            return false;
        }
        let current_starts: Vec<Option<u64>> = indices
            .iter()
            .map(|index| {
                let binding = self.live_root_bindings.get(*index)?;
                let shift = fenwick_prefix(&self.live_root_deltas, *index);
                shift_offset_u64(binding.range.start, shift)
            })
            .collect();
        for ((index, update), current_start) in indices
            .iter()
            .copied()
            .zip(updates.iter())
            .zip(current_starts)
        {
            let delta = {
                let Some(binding) = self.live_root_bindings.get_mut(index) else {
                    return false;
                };
                if binding.block_id != update.block_id {
                    return false;
                }
                let old_len = binding.source_len;
                let Some(old_start) = current_start else {
                    return false;
                };
                let mut new_len = old_len;
                let mut applied = false;
                for edit in edits
                    .iter()
                    .filter(|edit| edit.root_block_id == update.block_id)
                {
                    let Some(rel_start) = edit.edit_range.start.checked_sub(old_start) else {
                        return false;
                    };
                    let Some(rel_end) = edit.edit_range.end.checked_sub(old_start) else {
                        return false;
                    };
                    if rel_start > rel_end || rel_end > new_len {
                        return false;
                    }
                    if edit.expected_source.len() as u64 != rel_end - rel_start {
                        return false;
                    }
                    let replacement_len = edit.replacement.len() as u64;
                    let Some(next_len) = new_len
                        .checked_sub(rel_end - rel_start)
                        .and_then(|value| value.checked_add(replacement_len))
                    else {
                        return false;
                    };
                    new_len = next_len;
                    applied = true;
                }
                if applied && new_len != update.serialized.len() as u64 {
                    return false;
                }
                binding.source_len = new_len;
                if applied {
                    binding.source_hash =
                        crate::tree::live_range::hash_source_text(&update.serialized);
                }
                binding.baseline_epoch = update.content_epoch;
                binding.is_list_item = update.is_list_item;
                binding.is_empty_paragraph = update.is_empty_paragraph;
                binding.meta_tag = update.meta_tag;
                new_len as i64 - old_len as i64
            };
            if delta != 0 {
                fenwick_add(&mut self.live_root_deltas, index, delta);
            }
        }
        self.live_baseline_revision = Some(revision);
        self.live_metadata_rebuilt = false;
        true
    }

    /// Converts old root block baselines wholesale into current coordinates and hands them to the local structural transaction; after the call the old Fenwick offsets are zeroed.
    // Reason: the block-level editing contract is kept shared across views and tests; remove once all entry points are wired in.
    #[allow(dead_code)]
    pub(crate) fn take_live_root_bindings_at_current(&mut self) -> Vec<LiveRootBaseline> {
        let mut bindings = std::mem::take(&mut self.live_root_bindings);
        for (index, binding) in bindings.iter_mut().enumerate() {
            let Some(range) = (|| {
                let shift = fenwick_prefix(&self.live_root_deltas, index);
                let start = shift_offset_u64(binding.range.start, shift)?;
                let end = start.checked_add(binding.source_len)?;
                Some(start..end)
            })() else {
                self.live_root_bindings = bindings;
                return Vec::new();
            };
            binding.range = range;
        }
        self.live_root_deltas.clear();
        bindings
    }

    /// After a local structural edit commits, replaces affected root blocks in place and shifts subsequent ranges; unchanged root text keeps its Arc/String ownership.
    pub(crate) fn apply_local_structural_root_plan(
        &mut self,
        old_start: usize,
        old_end: usize,
        replacement: Vec<LiveRootBaseline>,
        suffix_delta: i64,
        revision: u64,
    ) -> bool {
        if old_start > old_end || old_end > self.live_root_bindings.len() {
            return false;
        }
        let mut old = std::mem::take(&mut self.live_root_bindings);
        if let Err(()) = (|| {
            for (index, binding) in old.iter_mut().enumerate() {
                let shift = fenwick_prefix(&self.live_root_deltas, index);
                let start = shift_offset_u64(binding.range.start, shift).ok_or(())?;
                let end = start.checked_add(binding.source_len).ok_or(())?;
                binding.range = start..end;
            }
            Ok::<(), ()>(())
        })() {
            self.live_root_bindings = old;
            return false;
        }
        let mut suffix = old.split_off(old_end);
        old.truncate(old_start);
        let mut next = old;
        next.extend(replacement);
        for binding in &mut suffix {
            let start = shift_offset_i128(binding.range.start, i128::from(suffix_delta));
            let end = shift_offset_i128(binding.range.end, i128::from(suffix_delta));
            let (Some(start), Some(end)) = (start, end) else {
                self.live_root_bindings.clear();
                return false;
            };
            binding.range = start..end;
        }
        next.extend(suffix);
        let count = next.len();
        self.live_root_bindings = next;
        self.live_root_deltas = vec![0; count + 1];
        self.live_baseline_revision = Some(revision);
        self.live_metadata_rebuilt = false;
        true
    }

    pub(crate) fn metadata_rebuilt_since_binding(&self) -> bool {
        self.live_metadata_rebuilt
    }

    pub(crate) fn clear_live_metadata_rebuilt(&mut self) {
        self.live_metadata_rebuilt = false;
    }

    pub(crate) fn root_meta_tag_at(&self, index: usize, cx: &App) -> Option<u64> {
        if let Some(state) = self.virtual_state.as_ref() {
            // Unmaterialized off-screen roots have no local edits and keep the baseline fingerprint; materialized roots read the current block entity.
            return match state.materialized.get(&index) {
                Some(root) => Some(block_meta_tag(root.read(cx), cx)),
                None => self
                    .live_root_bindings
                    .get(index)
                    .map(|binding| binding.meta_tag),
            };
        }
        let root = self.roots.get(index)?;
        Some(block_meta_tag(root.read(cx), cx))
    }

    /// Refreshes only a single root block's canonical cache and returns the current update description, avoiding whole-tree serialization for ordinary input.
    pub(crate) fn refresh_root_update_at(
        &mut self,
        index: usize,
        cx: &App,
    ) -> Option<LiveRootUpdate> {
        let root = if let Some(state) = self.virtual_state.as_ref() {
            state.materialized.get(&index)?.clone()
        } else {
            self.roots.get(index)?.clone()
        };
        let block = root.read(cx);
        let cache = Self::build_root_markdown_cache(block, cx);
        let meta_tag = block_meta_tag(block, cx);
        let subtree_epoch = block_subtree_epoch(block, cx);
        // Focus-only or unedited root blocks: only when the content fingerprint (including all descendants) and the metadata fingerprint are both unchanged
        // can serialization be skipped, returning a lightweight update consistent with the baseline.
        let unchanged = self.live_root_bindings.get(index).is_some_and(|binding| {
            binding.block_id == block.record.id.as_u128()
                && binding.baseline_epoch == subtree_epoch
                && binding.meta_tag == meta_tag
                && binding.is_list_item == cache.is_list_item
                && binding.is_empty_paragraph == cache.is_empty_paragraph
        });
        let serialized = if unchanged {
            String::new()
        } else {
            let mut lines = Vec::new();
            if !cache.is_empty_paragraph {
                Self::collect_single_block_markdown_lines(
                    block,
                    crate::blocks::ListLayout::root(),
                    cx,
                    &mut lines,
                );
            }
            lines.join("\n")
        };
        let update = LiveRootUpdate {
            block_id: block.record.id.as_u128(),
            serialized,
            content_epoch: subtree_epoch,
            is_empty_paragraph: cache.is_empty_paragraph,
            is_list_item: cache.is_list_item,
            meta_tag,
        };
        if let Some(slot) = self.root_markdown_cache.get_mut(index) {
            *slot = cache;
        }
        Some(update)
    }

    /// The structural transaction path needs update descriptions for all root blocks; called only when the root identity sequence changes.
    // Reason: the block-level editing contract is kept shared across views and tests; remove once all entry points are wired in.
    #[allow(dead_code)]
    pub(crate) fn refresh_all_root_updates(&mut self, cx: &App) -> Option<Vec<LiveRootUpdate>> {
        let mut updates = Vec::with_capacity(self.roots.len());
        for index in 0..self.roots.len() {
            updates.push(self.refresh_root_update_at(index, cx)?);
        }
        Some(updates)
    }
}

fn fenwick_prefix(tree: &[i64], mut index: usize) -> i64 {
    let mut sum = 0i64;
    while index > 0 {
        sum += tree.get(index).copied().unwrap_or(0);
        index -= index.isolate_lowest_one();
    }
    sum
}

fn fenwick_add(tree: &mut [i64], index: usize, delta: i64) {
    let mut cursor = index.saturating_add(1);
    while cursor < tree.len() {
        tree[cursor] = tree[cursor].saturating_add(delta);
        cursor += cursor.isolate_lowest_one();
    }
}

fn shift_offset_u64(offset: u64, delta: i64) -> Option<u64> {
    shift_offset_i128(offset, i128::from(delta))
}

fn shift_offset_i128(offset: u64, delta: i128) -> Option<u64> {
    let shifted = i128::from(offset) + delta;
    u64::try_from(shifted).ok()
}

/// Reads a single root's original text from the projection snapshot and computes its fingerprint; read per root only during projection installation, no resident source copy.
fn source_hash_for_range(projection: &PreparedProjection, range: &Range<u64>) -> Option<u64> {
    let start = usize::try_from(range.start).ok()?;
    let end = usize::try_from(range.end).ok()?;
    let text = projection.snapshot().text_for_range(start..end).ok()?;
    Some(hash_source_text(&text))
}

/// Appends one lightweight root source baseline; reads record metadata when the node exists, uses a stable fallback ID for unparsed regions.
fn push_virtual_binding(
    bindings: &mut Vec<LiveRootBaseline>,
    entry_index: usize,
    local_ordinal: usize,
    range: Range<u64>,
    node: Option<&PreparedBlockNode>,
    source_hash: u64,
) {
    let source_len = range.end.saturating_sub(range.start);
    if let Some(node) = node {
        let record = &node.record;
        let is_empty = record.kind == BlockKind::Paragraph
            && node.children.is_empty()
            && record
                .title
                .fragments
                .iter()
                .all(|fragment| fragment.text.is_empty());
        bindings.push(LiveRootBaseline {
            block_id: record.id.as_u128(),
            range,
            source_len,
            source_hash,
            baseline_epoch: 0,
            is_list_item: record.kind.is_list_item(),
            is_empty_paragraph: is_empty,
            meta_tag: prepared_node_meta_tag(node),
        });
    } else {
        let fallback_id = fallback_root_block_id(entry_index, local_ordinal);
        bindings.push(LiveRootBaseline {
            block_id: fallback_id.as_u128(),
            range,
            source_len,
            source_hash,
            baseline_epoch: 0,
            is_list_item: false,
            is_empty_paragraph: false,
            meta_tag: 0,
        });
    }
}

/// Generates a reinstall-stable fallback root ID for unparsed regions, so logical root identity does not jitter with the loading window.
fn fallback_root_block_id(entry_index: usize, local_ordinal: usize) -> uuid::Uuid {
    let mut value = (entry_index as u128) << 64 | local_ordinal as u128;
    value ^= 0x9e3779b97f4a7c15u128;
    uuid::Uuid::from_u128(value.max(1))
}

/// Generates from lightweight node records a metadata fingerprint isomorphic to the entity path (including recursive child blocks, so nested edits are not missed).
fn prepared_node_meta_tag(node: &PreparedBlockNode) -> u64 {
    let mut hash = record_meta_tag(&node.record, node.children.len());
    for child in &node.children {
        mix_meta(&mut hash, prepared_node_meta_tag(child));
    }
    hash
}

/// Digests the root block and its subtree metadata; nested format/type changes also change the root fingerprint, triggering a local root commit.
fn block_meta_tag(block: &Block, cx: &App) -> u64 {
    let mut hash = record_meta_tag(&block.record, block.children.len());
    for child in &block.children {
        mix_meta(&mut hash, block_meta_tag(child.read(cx), cx));
    }
    hash
}

/// Recursive subtree content epoch: mixes this block's own epoch with every
/// descendant so editing nested list/heading/quote/callout children invalidates
/// root dirty detection even though the root entity itself is untouched.
fn block_subtree_epoch(block: &Block, cx: &App) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    mix_meta(&mut hash, block.content_epoch);
    for child in &block.children {
        mix_meta(&mut hash, block_subtree_epoch(child.read(cx), cx));
    }
    hash
}

fn mix_meta(hash: &mut u64, value: u64) {
    *hash ^= value;
    *hash = hash.wrapping_mul(0x100000001b3);
}

/// Computes the content fingerprint from persistent records; table cell content is included so table rewrites bypassing `sync_render_cache` are not missed.
fn record_meta_tag(record: &BlockRecord, child_count: usize) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    let kind_tag = match &record.kind {
        BlockKind::Paragraph => 1,
        BlockKind::Separator => 2,
        BlockKind::Heading { level } => 0x10 + u64::from(*level),
        BlockKind::HeadingListItem { level, marker } => {
            let marker_tag = match marker {
                crate::blocks::HeadingListMarker::Bulleted => 0,
                crate::blocks::HeadingListMarker::Numbered => 1,
            };
            0x40 + u64::from(*level) * 2 + marker_tag
        }
        BlockKind::BulletedListItem => 3,
        BlockKind::TaskListItem { checked } => 4 + u64::from(*checked),
        BlockKind::NumberedListItem => 6,
        BlockKind::Quote => 7,
        BlockKind::Callout(variant) => {
            let variant = match variant {
                CalloutVariant::Note => 1,
                CalloutVariant::Tip => 2,
                CalloutVariant::Important => 3,
                CalloutVariant::Warning => 4,
                CalloutVariant::Caution => 5,
            };
            0x20 + variant
        }
        BlockKind::FootnoteDefinition => 8,
        BlockKind::Table => 9,
        BlockKind::CodeBlock { language } => {
            mix_meta(
                &mut hash,
                language
                    .as_ref()
                    .map_or(0, |value| value.as_ref().len() as u64),
            );
            10
        }
        BlockKind::Comment => 11,
        BlockKind::HtmlBlock => 12,
        BlockKind::MathBlock => 13,
        BlockKind::MermaidBlock => 14,
        BlockKind::RawMarkdown => 15,
    };
    mix_meta(&mut hash, kind_tag);
    mix_meta(&mut hash, child_count as u64);
    mix_meta(
        &mut hash,
        record
            .raw_fallback
            .as_ref()
            .map_or(0, |raw| raw.len() as u64),
    );
    if let Some(table) = record.table.as_ref() {
        mix_meta(&mut hash, table.header.len() as u64);
        mix_meta(&mut hash, table.rows.len() as u64);
        mix_meta(&mut hash, table.alignments.len() as u64);
        for alignment in &table.alignments {
            mix_meta(&mut hash, *alignment as u64);
        }
        // Table cells rewritten directly through `record.table` do not necessarily go through `sync_render_cache`,
        // so cell visible content is included in the lightweight fingerprint to avoid missing table edits that would skip serialization.
        for cell in &table.header {
            mix_cell(&mut hash, cell);
        }
        for row in &table.rows {
            mix_meta(&mut hash, row.len() as u64);
            for cell in row {
                mix_cell(&mut hash, cell);
            }
        }
    }
    hash
}

fn mix_cell(hash: &mut u64, cell: &crate::markdown::inline::InlineTextTree) {
    mix_meta(hash, cell.fragments.len() as u64);
    for fragment in &cell.fragments {
        mix_meta(hash, fragment.text.len() as u64);
        for byte in fragment.text.as_bytes() {
            mix_meta(hash, *byte as u64);
        }
    }
}
