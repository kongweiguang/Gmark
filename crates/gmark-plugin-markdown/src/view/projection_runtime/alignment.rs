// @author kongweiguang

use super::*;

pub(super) fn compute_projection_job(request: ProjectionJobRequest) -> CachedProjectionOutcome {
    let document_id = request.document_id;
    if !request.force_full
        && let (Some(previous), Some(mutation)) =
            (request.previous.as_ref(), request.mutation.as_ref())
    {
        let update = PreparedProjection::try_update_incremental(
            previous,
            ProjectionUpdateRequest {
                document_id,
                base_revision: Revision::from_u64(request.base_revision),
                snapshot: &request.snapshot,
                mutation,
                budget: ProjectionBudget::default(),
            },
        );
        if let Ok(ProjectionUpdate::Applied {
            projection,
            stats,
            dependencies,
        }) = update
        {
            return CachedProjectionOutcome {
                document_id,
                projection: Arc::new(*projection),
                stats: Some(stats),
                dependencies: Some(dependencies),
                full_parse: false,
            };
        }
    }
    let projection = PreparedProjection::from_snapshot(document_id, request.snapshot);
    CachedProjectionOutcome {
        document_id,
        projection: Arc::new(projection),
        stats: None,
        dependencies: None,
        full_parse: true,
    }
}

/// Write projection root block ranges into references; single-root regions directly reuse the entire projection span, avoiding scanning the body root by root.
/// Synchronous small-result installation derives root block ranges in advance; the large-result frame-batch path does not call this function, avoiding full-document copies on the main thread.
pub(super) fn apply_projection_root_spans(
    projection: &PreparedProjection,
    refs: &mut [PreparedRootRef],
    synthetic_empty: bool,
) {
    let spans = derive_projection_root_spans(projection);
    if let Some(spans) = spans.as_ref() {
        if synthetic_empty && spans.is_empty() && !refs.is_empty() {
            refs[0].span = Some(DerivedRootSpan {
                range: 0..0,
                source_hash: crate::tree::live_range::hash_source_text(""),
            });
        } else if spans.len() == refs.len() {
            for (root, span) in refs.iter_mut().zip(spans.iter()) {
                root.span = Some(span.clone());
            }
        }
    }
}

pub(super) fn collect_projection_root_refs(
    projection: &PreparedProjection,
) -> (Vec<PreparedRootRef>, Vec<usize>) {
    let region_count = projection.region_count();
    let mut entry_root_starts = vec![0usize; region_count.saturating_add(1)];
    let mut refs = Vec::new();
    for entry in projection.entries() {
        if entry.index < region_count {
            entry_root_starts[entry.index] = refs.len();
        }
        let produced = match entry.node {
            Some(nodes) => nodes.len(),
            None => usize::from(entry.region.kind != ProjectionRegionKind::Blank),
        };
        if produced == 0 {
            entry_root_starts[entry.index.saturating_add(1).min(region_count)] = refs.len();
            continue;
        }
        if let Some(nodes) = entry.node {
            let produced = nodes.len();
            for index in 0..produced {
                refs.push(PreparedRootRef {
                    nodes: Arc::clone(nodes),
                    index,
                    span: None,
                    entry_index: Some(entry.index),
                    produced,
                    root_ordinal: index,
                });
            }
        } else if entry.region.kind != ProjectionRegionKind::Blank {
            let markdown = projection.region_markdown(entry.index).unwrap_or_default();
            let fallback = PreparedBlockNode::leaf(BlockRecord::raw_markdown(markdown));
            refs.push(PreparedRootRef {
                nodes: Arc::from(vec![fallback].into_boxed_slice()),
                index: 0,
                span: None,
                entry_index: Some(entry.index),
                produced: 1,
                root_ordinal: 0,
            });
        }
        if entry.index < region_count {
            entry_root_starts[entry.index.saturating_add(1)] = refs.len();
        }
    }
    entry_root_starts[region_count] = refs.len();
    (refs, entry_root_starts)
}

pub(super) fn align_entity_roots(
    old_entities: &[Entity<Block>],
    new_roots: &[PreparedRootRef],
    old_ranges: &[Range<u64>],
    cx: &App,
    mutations: Option<&[DocumentMutationMap]>,
) -> Vec<Option<usize>> {
    align_indices(
        old_entities.len(),
        new_roots.len(),
        |old_index, new_index| {
            let new_range = new_roots[new_index].span.as_ref().map(|span| &span.range);
            let old_block = old_entities[old_index].read(cx);
            entity_equivalent_to_node(&old_entities[old_index], new_roots[new_index].node(), cx)
                && (root_ranges_aligned(old_ranges.get(old_index), new_range, mutations)
                    || (mutations.is_none()
                        && old_block.record.id == new_roots[new_index].node().record.id))
        },
        |old_index, new_index| {
            let old_block = old_entities[old_index].read(cx);
            let node = new_roots[new_index].node();
            let id_match = old_block.record.id == node.record.id;
            record_update_compatible(&old_block.record, &node.record)
                && (id_match
                    || root_reuse_compatible(
                        old_ranges.get(old_index),
                        new_roots[new_index].span.as_ref(),
                        &old_block.record,
                        &node.record,
                        mutations,
                    ))
        },
    )
}

/// The frame-batch path only holds lightweight ranges and does not pre-read text; equivalent reuse must satisfy both source range and offset chain.
pub(super) fn align_entity_roots_without_spans(
    old_entities: &[Entity<Block>],
    new_roots: &[PreparedRootRef],
    old_ranges: &[Range<u64>],
    new_ranges: &[Option<Range<u64>>],
    cx: &App,
    mutations: Option<&[DocumentMutationMap]>,
) -> Vec<Option<usize>> {
    align_indices(
        old_entities.len(),
        new_roots.len(),
        |old_index, new_index| {
            let old_block = old_entities[old_index].read(cx);
            let node = new_roots[new_index].node();
            entity_equivalent_to_node(&old_entities[old_index], node, cx)
                && (root_ranges_aligned(
                    old_ranges.get(old_index),
                    new_ranges.get(new_index).and_then(Option::as_ref),
                    mutations,
                ) || (mutations.is_none() && old_block.record.id == node.record.id))
        },
        |old_index, new_index| {
            let old_block = old_entities[old_index].read(cx);
            let node = new_roots[new_index].node();
            let id_match = old_block.record.id == node.record.id;
            record_update_compatible(&old_block.record, &node.record)
                && (id_match
                    || root_ranges_compatible(
                        old_ranges.get(old_index),
                        new_ranges.get(new_index).and_then(Option::as_ref),
                        mutations,
                    ))
        },
    )
}

pub(super) fn align_entity_children(
    old_entities: &[Entity<Block>],
    new_nodes: &[PreparedBlockNode],
    cx: &App,
) -> Vec<Option<usize>> {
    align_indices(
        old_entities.len(),
        new_nodes.len(),
        |old_index, new_index| {
            entity_equivalent_to_node(&old_entities[old_index], &new_nodes[new_index], cx)
        },
        |old_index, new_index| {
            let old_block = old_entities[old_index].read(cx);
            record_update_compatible(&old_block.record, &new_nodes[new_index].record)
        },
    )
}

/// Use prefix/suffix plus bounded LCS to align completely equivalent blocks, then pair changed blocks by compatibility only at the same gap positions.
pub(super) fn align_indices(
    old_len: usize,
    new_len: usize,
    mut equivalent: impl FnMut(usize, usize) -> bool,
    mut compatible: impl FnMut(usize, usize) -> bool,
) -> Vec<Option<usize>> {
    let mut prefix = 0usize;
    while prefix < old_len && prefix < new_len && equivalent(prefix, prefix) {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < old_len.saturating_sub(prefix)
        && suffix < new_len.saturating_sub(prefix)
        && equivalent(old_len - 1 - suffix, new_len - 1 - suffix)
    {
        suffix += 1;
    }
    let mut pairs = Vec::new();
    for index in 0..prefix {
        pairs.push((index, index));
    }
    let old_mid_len = old_len - prefix - suffix;
    let new_mid_len = new_len - prefix - suffix;
    if old_mid_len > 0 && new_mid_len > 0 && old_mid_len.saturating_mul(new_mid_len) <= 250_000 {
        let mut lcs = vec![vec![0u32; new_mid_len + 1]; old_mid_len + 1];
        for i in (0..old_mid_len).rev() {
            for j in (0..new_mid_len).rev() {
                lcs[i][j] = if equivalent(prefix + i, prefix + j) {
                    lcs[i + 1][j + 1].saturating_add(1)
                } else {
                    lcs[i + 1][j].max(lcs[i][j + 1])
                };
            }
        }
        let mut i = 0usize;
        let mut j = 0usize;
        while i < old_mid_len && j < new_mid_len {
            if equivalent(prefix + i, prefix + j) {
                pairs.push((prefix + i, prefix + j));
                i += 1;
                j += 1;
            } else if lcs[i + 1][j] >= lcs[i][j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    for offset in 0..suffix {
        pairs.push((old_len - suffix + offset, new_len - suffix + offset));
    }

    let mut mapping = vec![None; new_len];
    let mut old_cursor = 0usize;
    let mut new_cursor = 0usize;
    for pair_index in 0..=pairs.len() {
        let (old_end, new_end) = if let Some((old_index, new_index)) = pairs.get(pair_index) {
            (*old_index, *new_index)
        } else {
            (old_len, new_len)
        };
        let old_gap = old_end.saturating_sub(old_cursor);
        let new_gap = new_end.saturating_sub(new_cursor);
        for offset in 0..old_gap.min(new_gap) {
            let old_index = old_cursor + offset;
            let new_index = new_cursor + offset;
            if compatible(old_index, new_index) {
                mapping[new_index] = Some(old_index);
            }
        }
        if let Some((old_index, new_index)) = pairs.get(pair_index) {
            mapping[*new_index] = Some(*old_index);
            old_cursor = *old_index + 1;
            new_cursor = *new_index + 1;
        }
    }
    mapping
}

pub(super) fn entity_equivalent_to_node(
    entity: &Entity<Block>,
    node: &PreparedBlockNode,
    cx: &App,
) -> bool {
    let block = entity.read(cx);
    block_record_equiv(&block.record, &node.record)
        && block.children.len() == node.children.len()
        && block
            .children
            .iter()
            .zip(node.children.iter())
            .all(|(child, child_node)| entity_equivalent_to_node(child, child_node, cx))
}

pub(super) fn block_record_equiv(left: &BlockRecord, right: &BlockRecord) -> bool {
    left.kind == right.kind
        && left.title == right.title
        && left.table == right.table
        && left.html == right.html
        && left.raw_fallback == right.raw_fallback
        && left.ordered_list_start == right.ordered_list_start
        && left.resource == right.resource
        && left.is_source_blank() == right.is_source_blank()
        && left.source_continuation_prefixes() == right.source_continuation_prefixes()
        && left.source_first_line_prefix() == right.source_first_line_prefix()
        && left.source_first_line_suffix() == right.source_first_line_suffix()
}

pub(super) fn map_old_root_range(
    old_range: &Range<u64>,
    mutations: Option<&[DocumentMutationMap]>,
) -> Option<Range<u64>> {
    let Some(mutations) = mutations else {
        return Some(old_range.clone());
    };
    let mut mapped = old_range.clone();
    for mutation in mutations {
        let start = mutation
            .map_anchor(SourceAnchor::new(mapped.start, SourceAffinity::After))
            .byte_offset;
        let end = if mapped.is_empty() {
            start
        } else {
            mutation
                .map_anchor(SourceAnchor::new(mapped.end, SourceAffinity::Before))
                .byte_offset
        };
        if start > end {
            return None;
        }
        mapped = start..end;
    }
    Some(mapped)
}

/// When a change exactly covers the start and end of an old root block, normal anchor mapping yields start > end;
/// compatible pairing instead expands outward via Before/After to the post-replacement source range, still requiring true overlap with the target root block.
pub(super) fn map_old_root_range_expanded(
    old_range: &Range<u64>,
    mutations: &[DocumentMutationMap],
) -> Option<Range<u64>> {
    let mut mapped = old_range.clone();
    for mutation in mutations {
        let start = mutation
            .map_anchor(SourceAnchor::new(mapped.start, SourceAffinity::Before))
            .byte_offset;
        let end = if mapped.is_empty() {
            start
        } else {
            mutation
                .map_anchor(SourceAnchor::new(mapped.end, SourceAffinity::After))
                .byte_offset
        };
        if start > end {
            return None;
        }
        mapped = start..end;
    }
    Some(mapped)
}

pub(super) fn root_ranges_aligned(
    old_range: Option<&Range<u64>>,
    new_range: Option<&Range<u64>>,
    mutations: Option<&[DocumentMutationMap]>,
) -> bool {
    let (Some(old_range), Some(new_range)) = (old_range, new_range) else {
        return false;
    };
    mutations.is_some_and(|mutations| {
        map_old_root_range(old_range, Some(mutations)).is_some_and(|mapped| mapped == *new_range)
    })
}

pub(super) fn root_ranges_compatible(
    old_range: Option<&Range<u64>>,
    new_range: Option<&Range<u64>>,
    mutations: Option<&[DocumentMutationMap]>,
) -> bool {
    let (Some(old_range), Some(new_range)) = (old_range, new_range) else {
        return false;
    };
    // Without an offset chain it cannot be proven that identical byte ranges are not new blocks after insertion/movement, so reuse by range alone is forbidden;
    // the caller may still explicitly match by stable record id.
    let Some(mutations) = mutations else {
        return false;
    };
    let Some(mapped) = map_old_root_range(old_range, Some(mutations))
        .or_else(|| map_old_root_range_expanded(old_range, mutations))
    else {
        return false;
    };
    if mapped.is_empty() && new_range.is_empty() {
        mapped.start == new_range.start
    } else if mapped.is_empty() {
        mapped.start >= new_range.start && mapped.start <= new_range.end
    } else if new_range.is_empty() {
        new_range.start >= mapped.start && new_range.start <= mapped.end
    } else {
        mapped.start <= new_range.end && new_range.start <= mapped.end
    }
}

pub(super) fn root_reuse_compatible(
    old_range: Option<&Range<u64>>,
    new_span: Option<&DerivedRootSpan>,
    old_record: &BlockRecord,
    new_record: &BlockRecord,
    mutations: Option<&[DocumentMutationMap]>,
) -> bool {
    let Some(new_range) = new_span.map(|span| &span.range) else {
        return false;
    };
    root_ranges_compatible(old_range, Some(new_range), mutations)
        && record_update_compatible(old_record, new_record)
}

pub(super) fn record_update_compatible(old: &BlockRecord, new: &BlockRecord) -> bool {
    if old.kind != new.kind {
        return old.title == new.title
            && old.table == new.table
            && old.raw_fallback == new.raw_fallback;
    }
    // Replaced heading text at the same level keeps reusing the stable block entity for fold-key/fold-state migration; the caller is still constrained by stable IDs
    // or mappable source ranges, so unrelated structural positions are never mispaired as the same heading.
    if old.kind.heading_level().is_some() && old.kind.heading_level() == new.kind.heading_level() {
        return true;
    }
    if old.title == new.title
        && old.table == new.table
        && old.raw_fallback == new.raw_fallback
        && old.ordered_list_start == new.ordered_list_start
        && old.resource == new.resource
    {
        return true;
    }
    let old_text = old.title.visible_text();
    let new_text = new.title.visible_text();
    if old_text.is_empty() || new_text.is_empty() {
        return true;
    }
    let prefix = old_text
        .chars()
        .zip(new_text.chars())
        .take_while(|(left, right)| left == right)
        .count();
    let suffix = old_text
        .chars()
        .rev()
        .zip(new_text.chars().rev())
        .take_while(|(left, right)| left == right)
        .count();
    let min_len = old_text.chars().count().min(new_text.chars().count());
    prefix.saturating_add(suffix) >= min_len.div_ceil(2)
}

/// Determine whether a single block contains footnote definitions/references; lets incremental installation rebuild the footnote registry only when dependencies are touched.
pub(super) fn block_touches_footnote(block: &Block) -> bool {
    block.kind() == BlockKind::FootnoteDefinition
        || block.record.title.visible_text().contains("[^")
        || block
            .record
            .title
            .fragments
            .iter()
            .any(|fragment| fragment.footnote.is_some())
        || block
            .record
            .raw_fallback
            .as_ref()
            .is_some_and(|raw| raw.contains("[^"))
}

/// Determine whether a projection node subtree touches footnote semantics, avoiding full-tree registry rebuilds for footnote-free edits.
pub(super) fn node_touches_footnote(node: &PreparedBlockNode) -> bool {
    node.record.kind == BlockKind::FootnoteDefinition
        || node.record.title.visible_text().contains("[^")
        || node
            .record
            .title
            .fragments
            .iter()
            .any(|fragment| fragment.footnote.is_some())
        || node
            .record
            .raw_fallback
            .as_ref()
            .is_some_and(|raw| raw.contains("[^"))
        || node.children.iter().any(node_touches_footnote)
}

/// Determine whether a block type requires display-state initialization such as fold keys / table column widths.
pub(super) fn kind_has_presentation_state(kind: &BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::Heading { .. }
            | BlockKind::HeadingListItem { .. }
            | BlockKind::Callout(_)
            | BlockKind::Table
    )
}

/// Determine whether a projection node subtree has descendants needing display-state initialization; prevents nested
/// headings / Callouts / tables inside plain list item root blocks from missing fold keys and column width state on first installation.
pub(super) fn node_touches_presentation_descendants(node: &PreparedBlockNode) -> bool {
    node.children.iter().any(|child| {
        kind_has_presentation_state(&child.record.kind)
            || node_touches_presentation_descendants(child)
    })
}

/// Determine whether a materialized block subtree has descendants needing display-state initialization.
pub(super) fn block_touches_presentation_descendants(block: &Block, cx: &App) -> bool {
    block.children.iter().any(|child| {
        let child = child.read(cx);
        kind_has_presentation_state(&child.record.kind)
            || block_touches_presentation_descendants(child, cx)
    })
}

pub(super) fn clamp_utf8_offset(text: &str, offset: usize) -> usize {
    let mut clamped = offset.min(text.len());
    while clamped > 0 && !text.is_char_boundary(clamped) {
        clamped -= 1;
    }
    clamped
}
