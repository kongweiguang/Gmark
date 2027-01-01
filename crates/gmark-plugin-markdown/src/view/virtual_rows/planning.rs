// @author kongweiguang

use super::*;

impl GapState {
    pub(super) fn root_gap(
        &mut self,
        current_index: usize,
        metas: &[RowBlockMeta],
        default_gap: f32,
    ) -> Option<f32> {
        let current = &metas[current_index];
        if current.is_empty_paragraph {
            self.pending_blank |= self.previous_content.is_some();
            return None;
        }
        let gap = if self.pending_blank && self.previous_content.is_some() {
            default_gap
        } else {
            rendered_row_top_gap(self.previous_content, metas, current_index, default_gap)
        };
        self.previous_content = Some(current_index);
        self.pending_blank = false;
        Some(gap)
    }

    pub(super) fn callout_gap(
        &mut self,
        current_index: usize,
        metas: &[RowBlockMeta],
        config: RowGapConfig,
    ) -> Option<f32> {
        let current = &metas[current_index];
        if current.is_empty_paragraph {
            self.pending_blank |= self.previous_content.is_some();
            return None;
        }
        let gap = if self.pending_blank {
            self.previous_content.map_or(0.0, |previous| {
                if metas[previous].is_callout_header() {
                    config.callout_header_margin_bottom
                } else {
                    config.callout_body_gap
                }
            })
        } else {
            callout_row_top_gap(self.previous_content, metas, current_index, config)
        };
        self.previous_content = Some(current_index);
        self.pending_blank = false;
        Some(gap)
    }

    pub(super) fn footnote_gap(
        &mut self,
        current_index: usize,
        metas: &[RowBlockMeta],
        default_gap: f32,
    ) -> Option<f32> {
        let current = &metas[current_index];
        if current.is_empty_paragraph {
            self.pending_blank |= self.previous_content.is_some();
            return None;
        }
        let gap = footnote_row_top_gap(self.previous_content, metas, default_gap);
        self.previous_content = Some(current_index);
        self.pending_blank = false;
        Some(gap)
    }

    pub(super) fn finish_group(&mut self, last_content_index: Option<usize>, fallback: usize) {
        self.previous_content = Some(last_content_index.unwrap_or(fallback));
        self.pending_blank = false;
    }

    pub(super) fn last_content(&self) -> Option<usize> {
        self.previous_content
    }
}

pub(super) fn rendered_row_top_gap(
    previous: Option<usize>,
    metas: &[RowBlockMeta],
    current_index: usize,
    default_gap: f32,
) -> f32 {
    let Some(previous) = previous else {
        return 0.0;
    };
    let previous = &metas[previous];
    let current = &metas[current_index];
    if previous.quote_group_anchor.is_some()
        && previous.quote_group_anchor == current.quote_group_anchor
    {
        0.0
    } else {
        default_gap
    }
}

pub(super) fn callout_row_top_gap(
    previous: Option<usize>,
    metas: &[RowBlockMeta],
    current_index: usize,
    config: RowGapConfig,
) -> f32 {
    let Some(previous) = previous else {
        return 0.0;
    };
    let previous = &metas[previous];
    let current = &metas[current_index];
    if previous.visible_quote_group_anchor.is_some()
        && previous.visible_quote_group_anchor == current.visible_quote_group_anchor
    {
        return 0.0;
    }
    if previous.is_callout_header() {
        config.callout_header_margin_bottom
    } else {
        config.callout_body_gap
    }
}

pub(super) fn footnote_row_top_gap(
    previous: Option<usize>,
    metas: &[RowBlockMeta],
    default_gap: f32,
) -> f32 {
    let Some(previous) = previous else {
        return 0.0;
    };
    if metas[previous].kind == RowBlockKind::Footnote {
        default_gap * 0.75
    } else {
        default_gap
    }
}

pub(super) fn resolve_row_gap(
    gap: Option<f32>,
    meta: &RowBlockMeta,
    options: RowPlanOptions,
) -> Option<f32> {
    if meta.is_empty_paragraph
        && (options.is_preview || (meta.is_source_blank && options.focused_block != Some(meta.id)))
    {
        return None;
    }
    let editable_blank = !options.is_preview
        && meta.is_empty_paragraph
        && (!meta.is_source_blank || options.focused_block == Some(meta.id));
    gap.or(editable_blank.then_some(0.0))
}

/// Construct a lightweight row plan based on the metadata of visible blocks; the input order corresponds to the DFS order defined in `DocumentTree::visible_blocks`.
pub(crate) fn build_row_plan(
    metas: &[RowBlockMeta],
    options: RowPlanOptions,
    gap: RowGapConfig,
) -> VirtualRowPlan {
    let mut rows = Vec::new();
    let mut root_gaps = GapState::default();
    let mut index = 0usize;
    let mut visible_roots = Vec::new();
    let mut seen_roots = HashSet::new();
    for meta in metas {
        if meta.is_root && seen_roots.insert(meta.id.record_id) {
            visible_roots.push(meta.id.record_id);
        }
    }

    while index < metas.len() {
        let current = &metas[index];
        if let (Some(anchor), Some(variant)) = (current.callout_anchor, current.callout_variant) {
            let group_start = index;
            while index < metas.len() && metas[index].callout_anchor == Some(anchor) {
                index += 1;
            }
            let group_end = index;
            let top_gap = root_gaps
                .root_gap(group_start, metas, gap.block_gap)
                .unwrap_or(0.0);
            let rows_before = rows.len();
            build_callout_rows(
                metas,
                group_start,
                group_end,
                anchor,
                variant,
                top_gap,
                options,
                gap,
                &mut rows,
            );
            let last_content = if rows.len() > rows_before {
                callout_last_content_index(metas, group_start, group_end)
            } else {
                None
            };
            root_gaps.finish_group(last_content, group_start);
            continue;
        }
        if let Some(anchor) = current.footnote_anchor {
            let group_start = index;
            while index < metas.len() && metas[index].footnote_anchor == Some(anchor) {
                index += 1;
            }
            let group_end = index;
            let top_gap = root_gaps
                .root_gap(group_start, metas, gap.block_gap)
                .unwrap_or(0.0);
            build_top_level_footnote_rows(
                metas,
                group_start,
                group_end,
                anchor,
                top_gap,
                options,
                gap,
                &mut rows,
            );
            let last_content = footnote_last_content_index(metas, group_start, group_end);
            root_gaps.finish_group(last_content, group_start);
            continue;
        }

        let gap_value = root_gaps.root_gap(index, metas, gap.block_gap);
        let resolved = resolve_row_gap(gap_value, current, options);
        if let Some(row_gap) = resolved {
            match current.kind {
                RowBlockKind::Table if current.table_body_rows > MAX_TABLE_BODY_ROWS_PER_ROW => {
                    let chunks =
                        slice_ranges(current.table_body_rows, MAX_TABLE_BODY_ROWS_PER_ROW, true);
                    let total = chunks.len();
                    for (chunk_index, range) in chunks.into_iter().enumerate() {
                        let part = GroupPart::from_index(chunk_index, total);
                        let row_top_gap = if chunk_index == 0 { row_gap } else { 0.0 };
                        let identity = RowIdentity {
                            kind: RowIdentity::TABLE,
                            primary_record_id: current.id.record_id,
                            secondary: range.start,
                        };
                        rows.push(VirtualRow {
                            identity,
                            top_gap: row_top_gap,
                            source_line: current.source_line.saturating_add(2 + range.start as u64),
                            body: RowBody::TableSlice {
                                id: current.id,
                                body_rows: range,
                                body_row_count: current.table_body_rows,
                                part,
                            },
                        });
                    }
                }
                RowBlockKind::Code if current.code_line_count > MAX_CODE_LINES_PER_ROW => {
                    let chunks =
                        slice_ranges(current.code_line_count, MAX_CODE_LINES_PER_ROW, true);
                    let total = chunks.len();
                    for (chunk_index, range) in chunks.into_iter().enumerate() {
                        let part = GroupPart::from_index(chunk_index, total);
                        let row_top_gap = if chunk_index == 0 { row_gap } else { 0.0 };
                        let identity = RowIdentity {
                            kind: RowIdentity::CODE,
                            primary_record_id: current.id.record_id,
                            secondary: range.start,
                        };
                        rows.push(VirtualRow {
                            identity,
                            top_gap: row_top_gap,
                            source_line: current.source_line.saturating_add(1 + range.start as u64),
                            body: RowBody::CodeSlice {
                                id: current.id,
                                lines: range,
                                line_count: current.code_line_count,
                                part,
                            },
                        });
                    }
                }
                _ => {
                    let identity = RowIdentity {
                        kind: RowIdentity::BLOCK,
                        primary_record_id: current.id.record_id,
                        secondary: 0,
                    };
                    rows.push(VirtualRow {
                        identity,
                        top_gap: row_gap,
                        source_line: current.source_line,
                        body: RowBody::Block {
                            id: current.id,
                            is_heading: current.kind == RowBlockKind::Heading,
                        },
                    });
                }
            }
        }
        index += 1;
    }

    let mut plan = VirtualRowPlan {
        rows,
        row_indices_by_block: HashMap::new(),
        row_indices_by_entity: HashMap::new(),
        block_ids_by_record_id: HashMap::new(),
        visible_root_ids: visible_roots,
        visible_block_count: metas.len(),
        quote_edges: compute_quote_edges(metas),
        expanded_code: options.expanded_code,
        focused_block: options.focused_block,
        is_preview: options.is_preview,
        table_row_counts: metas
            .iter()
            .filter(|meta| meta.kind == RowBlockKind::Table)
            .map(|meta| (meta.id, meta.table_body_rows))
            .collect(),
        code_line_counts: metas
            .iter()
            .filter(|meta| meta.kind == RowBlockKind::Code)
            .map(|meta| (meta.id, meta.code_line_count))
            .collect(),
    };
    for (row_index, row) in plan.rows.iter().enumerate() {
        for id in row.body.block_ids() {
            plan.row_indices_by_block
                .entry(id)
                .or_default()
                .push(row_index);
            plan.row_indices_by_entity
                .entry(id.entity_id)
                .or_default()
                .push(row_index);
            let ids = plan.block_ids_by_record_id.entry(id.record_id).or_default();
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    plan
}

pub(super) fn slice_ranges(
    total: usize,
    max_per_row: usize,
    include_empty_first: bool,
) -> Vec<Range<usize>> {
    let step = max_per_row.max(1);
    if total == 0 {
        let mut ranges = Vec::new();
        if include_empty_first {
            ranges.push(0..0);
        }
        return ranges;
    }
    (0..total)
        .step_by(step)
        .map(|start| start..(start + step).min(total))
        .collect()
}

/// The start and end of the reference group are based on the order of the currently visible blocks: consecutive blocks with the same `visible_quote_group_anchor` have rounded corners at their beginning and end.
pub(super) fn compute_quote_edges(metas: &[RowBlockMeta]) -> HashMap<u128, (bool, bool)> {
    let mut edges = HashMap::new();
    for (index, meta) in metas.iter().enumerate() {
        let Some(anchor) = meta.visible_quote_group_anchor else {
            continue;
        };
        let is_first = index == 0 || metas[index - 1].visible_quote_group_anchor != Some(anchor);
        let is_last =
            index + 1 == metas.len() || metas[index + 1].visible_quote_group_anchor != Some(anchor);
        edges.insert(meta.id.record_id, (is_first, is_last));
    }
    edges
}

/// Expand the internal rows of Callout according to the fold/group rules. The parameters include
/// group members, layout options, and output buffering. It shares the same spacing state machine
/// with row planning construction. Explicit parameters are retained to avoid duplicate context
/// construction.
// Reason: The render or edit callback borrows inputs and context respectively. After the parameters are categorized as shared request types, they are removed.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_callout_rows(
    metas: &[RowBlockMeta],
    group_start: usize,
    group_end: usize,
    anchor: u128,
    variant: u8,
    top_gap: f32,
    options: RowPlanOptions,
    config: RowGapConfig,
    rows: &mut Vec<VirtualRow>,
) {
    let group_len = group_end - group_start;
    if group_len == 0 {
        return;
    }
    let mut callout_gaps = GapState::default();
    let mut entries: Vec<Vec<RowBlockEntry>> = vec![Vec::new(); group_len];
    let mut footnote_wrapper_gaps: Vec<Option<f32>> = vec![None; group_len];

    let mut cursor = group_start;
    while cursor < group_end {
        if let Some(footnote_anchor) = metas[cursor].footnote_anchor {
            let run_start = cursor;
            let mut footnote_gaps = GapState::default();
            let wrapper_gap = callout_gaps
                .callout_gap(run_start, metas, config)
                .unwrap_or(0.0);
            footnote_wrapper_gaps[run_start - group_start] = Some(wrapper_gap);
            while cursor < group_end && metas[cursor].footnote_anchor == Some(footnote_anchor) {
                let value = footnote_gaps.footnote_gap(cursor, metas, config.block_gap);
                if let Some(value) = resolve_row_gap(value, &metas[cursor], options) {
                    entries[cursor - group_start] =
                        expand_group_entry(&metas[cursor], value, options);
                }
                cursor += 1;
            }
            callout_gaps.finish_group(footnote_gaps.last_content(), run_start);
            continue;
        }
        let value = callout_gaps.callout_gap(cursor, metas, config);
        if let Some(value) = resolve_row_gap(value, &metas[cursor], options) {
            entries[cursor - group_start] = expand_group_entry(&metas[cursor], value, options);
        }
        cursor += 1;
    }

    // Arrange the items within each group that have been omitted as empty paragraphs into atomic units. Keep the first and last elements of each footnote group distinct from the container spacing.
    let mut atoms: Vec<CalloutAtom> = Vec::new();
    let mut index = 0usize;
    while index < group_len {
        if let Some(footnote_anchor) = metas[group_start + index].footnote_anchor {
            let run_start = index;
            while index < group_len
                && metas[group_start + index].footnote_anchor == Some(footnote_anchor)
            {
                index += 1;
            }
            let run_entries: Vec<&RowBlockEntry> = (run_start..index)
                .flat_map(|offset| entries[offset].iter())
                .collect();
            let total = run_entries.len();
            for (ordinal, entry) in run_entries.into_iter().enumerate() {
                atoms.push(CalloutAtom {
                    entry: entry.clone(),
                    footnote_anchor: Some(footnote_anchor),
                    footnote_first: ordinal == 0,
                    footnote_last: ordinal + 1 == total,
                    wrapper_gap: if ordinal == 0 {
                        footnote_wrapper_gaps[run_start].unwrap_or(0.0)
                    } else {
                        0.0
                    },
                });
            }
            continue;
        }
        for entry in &entries[index] {
            atoms.push(CalloutAtom {
                entry: entry.clone(),
                footnote_anchor: None,
                footnote_first: false,
                footnote_last: false,
                wrapper_gap: 0.0,
            });
        }
        index += 1;
    }

    let mut bodies: Vec<Vec<RowCalloutItem>> = Vec::new();
    for chunk in chunk_callout_atoms(atoms) {
        let mut items = Vec::new();
        let mut local = 0usize;
        while local < chunk.len() {
            let atom = &chunk[local];
            if let Some(footnote_anchor) = atom.footnote_anchor {
                let start = local;
                while local < chunk.len() && chunk[local].footnote_anchor == Some(footnote_anchor) {
                    local += 1;
                }
                let blocks: Vec<RowBlockEntry> = chunk[start..local]
                    .iter()
                    .map(|atom| atom.entry.clone())
                    .collect();
                let global_first = chunk[start].footnote_first;
                let global_last = chunk[local - 1].footnote_last;
                let part = match (global_first, global_last) {
                    (true, true) => GroupPart::Only,
                    (true, false) => GroupPart::First,
                    (false, true) => GroupPart::Last,
                    (false, false) => GroupPart::Middle,
                };
                let wrapper_gap = if global_first {
                    chunk[start].wrapper_gap
                } else {
                    0.0
                };
                items.push(RowCalloutItem::Footnote {
                    anchor: footnote_anchor,
                    part,
                    top_gap: wrapper_gap,
                    blocks,
                });
            } else {
                items.push(RowCalloutItem::Block(atom.entry.clone()));
                local += 1;
            }
        }
        if !items.is_empty() {
            bodies.push(items);
        }
    }
    let total = bodies.len();
    for (ordinal, items) in bodies.into_iter().enumerate() {
        let part = GroupPart::from_index(ordinal, total);
        let row_top_gap = if ordinal == 0 { top_gap } else { 0.0 };
        rows.push(VirtualRow {
            identity: RowIdentity {
                kind: RowIdentity::CALLOUT,
                primary_record_id: anchor,
                secondary: ordinal,
            },
            top_gap: row_top_gap,
            source_line: metas[group_start].source_line,
            body: RowBody::Callout {
                anchor,
                variant,
                part,
                items,
            },
        });
    }
}

#[derive(Clone)]
pub(super) struct CalloutAtom {
    pub(super) entry: RowBlockEntry,
    pub(super) footnote_anchor: Option<u128>,
    pub(super) footnote_first: bool,
    pub(super) footnote_last: bool,
    pub(super) wrapper_gap: f32,
}

/// The entries within each group are segmented according to the maximum number of regular blocks.
/// Each table/code slice occupies a separate line, ensuring that giant nested blocks are still
/// rendered segment by segment by the ListState, without all slices being displayed at once in a
/// single group row.
pub(super) fn chunk_callout_atoms(atoms: Vec<CalloutAtom>) -> Vec<Vec<CalloutAtom>> {
    let mut chunks: Vec<Vec<CalloutAtom>> = Vec::new();
    let mut current: Vec<CalloutAtom> = Vec::new();
    for atom in atoms {
        if atom.entry.slice.is_some() {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
            }
            chunks.push(vec![atom]);
            continue;
        }
        if current.len() >= MAX_GROUP_BLOCKS_PER_ROW {
            chunks.push(std::mem::take(&mut current));
        }
        current.push(atom);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// The block can be expanded into a regular entry, or into a sequence of bounded slices with stable identity sharing. The beginning of each slice continues from the original spacing.
pub(super) fn expand_group_entry(
    meta: &RowBlockMeta,
    top_gap: f32,
    _options: RowPlanOptions,
) -> Vec<RowBlockEntry> {
    match meta.kind {
        RowBlockKind::Table if meta.table_body_rows > MAX_TABLE_BODY_ROWS_PER_ROW => {
            let chunks = slice_ranges(meta.table_body_rows, MAX_TABLE_BODY_ROWS_PER_ROW, true);
            let total = chunks.len();
            chunks
                .into_iter()
                .enumerate()
                .map(|(index, body_rows)| RowBlockEntry {
                    id: meta.id,
                    top_gap: if index == 0 { top_gap } else { 0.0 },
                    slice: Some(RowBlockSlice::Table {
                        body_rows,
                        body_row_count: meta.table_body_rows,
                        part: GroupPart::from_index(index, total),
                    }),
                })
                .collect()
        }
        RowBlockKind::Code if meta.code_line_count > MAX_CODE_LINES_PER_ROW => {
            let chunks = slice_ranges(meta.code_line_count, MAX_CODE_LINES_PER_ROW, true);
            let total = chunks.len();
            chunks
                .into_iter()
                .enumerate()
                .map(|(index, lines)| RowBlockEntry {
                    id: meta.id,
                    top_gap: if index == 0 { top_gap } else { 0.0 },
                    slice: Some(RowBlockSlice::Code {
                        lines,
                        line_count: meta.code_line_count,
                        part: GroupPart::from_index(index, total),
                    }),
                })
                .collect()
        }
        _ => vec![RowBlockEntry {
            id: meta.id,
            top_gap,
            slice: None,
        }],
    }
}

/// Expand the top-level footnote lines according to the grouping rules; the parameters are shared with Callout in terms of control over grouping/spacing/slicing semantics.
// Reason: The render or edit callback borrows inputs and context respectively. After the parameters are categorized as shared request types, they are removed.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_top_level_footnote_rows(
    metas: &[RowBlockMeta],
    group_start: usize,
    group_end: usize,
    anchor: u128,
    top_gap: f32,
    options: RowPlanOptions,
    config: RowGapConfig,
    rows: &mut Vec<VirtualRow>,
) {
    let group_len = group_end - group_start;
    if group_len == 0 {
        return;
    }
    let mut footnote_gaps = GapState::default();
    let mut entries: Vec<RowBlockEntry> = Vec::new();
    for absolute in group_start..group_end {
        let value = footnote_gaps.footnote_gap(absolute, metas, config.block_gap);
        if let Some(value) = resolve_row_gap(value, &metas[absolute], options) {
            entries.extend(expand_group_entry(&metas[absolute], value, options));
        }
    }
    let mut chunks: Vec<Vec<RowBlockEntry>> = Vec::new();
    let mut current: Vec<RowBlockEntry> = Vec::new();
    for entry in entries {
        if entry.slice.is_some() {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
            }
            chunks.push(vec![entry]);
            continue;
        }
        if current.len() >= MAX_GROUP_BLOCKS_PER_ROW {
            chunks.push(std::mem::take(&mut current));
        }
        current.push(entry);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    let total = chunks.len();
    for (ordinal, items) in chunks.into_iter().enumerate() {
        let part = GroupPart::from_index(ordinal, total);
        let row_top_gap = if ordinal == 0 { top_gap } else { 0.0 };
        rows.push(VirtualRow {
            identity: RowIdentity {
                kind: RowIdentity::FOOTNOTE_GROUP,
                primary_record_id: anchor,
                secondary: ordinal,
            },
            top_gap: row_top_gap,
            source_line: metas[group_start].source_line,
            body: RowBody::Footnote {
                anchor,
                part,
                items,
            },
        });
    }
}

pub(super) fn callout_last_content_index(
    metas: &[RowBlockMeta],
    group_start: usize,
    group_end: usize,
) -> Option<usize> {
    let mut previous = None;
    let mut pending = false;
    let mut last_content = None;
    for (index, meta) in metas.iter().enumerate().take(group_end).skip(group_start) {
        if meta.is_empty_paragraph {
            pending |= previous.is_some();
            continue;
        }
        let _ = pending;
        previous = Some(index);
        pending = false;
        last_content = Some(index);
    }
    last_content
}

pub(super) fn footnote_last_content_index(
    metas: &[RowBlockMeta],
    group_start: usize,
    group_end: usize,
) -> Option<usize> {
    let mut last_content = None;
    for (index, meta) in metas.iter().enumerate().take(group_end).skip(group_start) {
        if meta.is_empty_paragraph {
            continue;
        }
        last_content = Some(index);
    }
    last_content
}
