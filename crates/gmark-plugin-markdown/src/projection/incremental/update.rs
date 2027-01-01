// @author kongweiguang

use super::*;

impl PreparedProjection {
    /// Consume the UTF-8 changes on the same document snapshot, and attempt to re-scan locally while reusing the unchanged prefixes and suffixes.
    ///
    /// Inconsistent mapping of identities/modifications/changes is considered a contract error by
    /// the caller; if the budget runs out, forward dependencies are not closed, or there are
    /// changes in cross-block references/footnote definitions, return `Fallback`. Do not rewrite
    /// the unedited source code under any circumstances.
    pub fn try_update_incremental(
        previous: &Self,
        request: ProjectionUpdateRequest<'_>,
    ) -> Result<ProjectionUpdate, ProjectionUpdateError> {
        if previous.document_id != request.document_id {
            return Err(ProjectionUpdateError::DocumentIdentityMismatch {
                previous: previous.document_id,
                requested: request.document_id,
            });
        }
        if previous.revision != request.base_revision {
            return Err(ProjectionUpdateError::BaseRevisionMismatch {
                previous: previous.revision,
                base_revision: request.base_revision,
            });
        }
        if request.mutation.edits().is_empty() {
            if request.snapshot.revision() == previous.revision
                && request.snapshot.len() == previous.snapshot.len()
            {
                return Ok(ProjectionUpdate::Applied {
                    projection: Box::new(previous.clone()),
                    stats: ProjectionUpdateStats {
                        rescanned_regions: 0,
                        reused_prefix_regions: previous.region_count(),
                        reused_suffix_regions: 0,
                        scanned_bytes: 0,
                        scanned_lines: 0,
                        structural_entries: 0,
                        tree_nodes_allocated: 0,
                    },
                    dependencies: ProjectionDependencyImpact::default(),
                });
            }
            if request.snapshot.revision() == previous.revision {
                return Err(ProjectionUpdateError::InvalidMutation(
                    ProjectionMutationError::LengthMismatch {
                        expected: previous.snapshot.len(),
                        actual: request.snapshot.len(),
                    },
                ));
            }
            return Ok(ProjectionUpdate::Fallback(
                ProjectionFallbackReason::EmptyMutationWithChangedRevision,
            ));
        }
        if request.snapshot.revision() <= previous.revision {
            return Err(ProjectionUpdateError::SnapshotRevisionNotAdvanced {
                previous: previous.revision,
                snapshot: request.snapshot.revision(),
            });
        }

        let mut budget = ScanBudget::new(request.budget);
        match apply_incremental(previous, request, &mut budget) {
            Ok(parts) => Ok(ProjectionUpdate::Applied {
                projection: Box::new(parts.projection),
                stats: parts.stats,
                dependencies: parts.dependencies,
            }),
            Err(IncrementalFailure::Fallback(reason)) => Ok(ProjectionUpdate::Fallback(reason)),
            Err(IncrementalFailure::Error(error)) => Err(error),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct NormalizedEdit {
    pub(super) old_range: Range<usize>,
}

pub(super) enum IncrementalFailure {
    Error(ProjectionUpdateError),
    Fallback(ProjectionFallbackReason),
}

impl From<ProjectionUpdateError> for IncrementalFailure {
    fn from(error: ProjectionUpdateError) -> Self {
        Self::Error(error)
    }
}

impl From<ProjectionFallbackReason> for IncrementalFailure {
    fn from(reason: ProjectionFallbackReason) -> Self {
        Self::Fallback(reason)
    }
}

pub(super) struct ScanBudget {
    pub(super) max_bytes: usize,
    pub(super) max_lines: usize,
    pub(super) bytes_scanned: usize,
    pub(super) lines_scanned: usize,
}

impl ScanBudget {
    /// Initialize the total read budget for this update, and uniformly constrain the local read volume of both old and new snapshots.
    pub(super) fn new(budget: ProjectionBudget) -> Self {
        Self {
            max_bytes: budget.max_scan_bytes,
            max_lines: budget.max_scan_lines,
            bytes_scanned: 0,
            lines_scanned: 0,
        }
    }

    /// Returns the remaining byte budget, allowing the window to read data without allocating more resources than necessary.
    pub(super) fn remaining_bytes(&self) -> usize {
        self.max_bytes.saturating_sub(self.bytes_scanned)
    }

    /// Record the number of bytes actually read from the snapshot; if the limit is exceeded, it will be converted into a recoverable budget fallback.
    pub(super) fn consume_bytes(&mut self, bytes: usize) -> Result<(), IncrementalFailure> {
        let next = self
            .bytes_scanned
            .checked_add(bytes)
            .ok_or(ProjectionFallbackReason::BudgetExceeded)?;
        if next > self.max_bytes {
            return Err(ProjectionFallbackReason::BudgetExceeded.into());
        }
        self.bytes_scanned = next;
        Ok(())
    }

    /// Record the number of rows loaded; a budget for the number of rows prevents excessive short documents from exceeding the byte limit, thus avoiding infinite loops.
    pub(super) fn consume_line(&mut self) -> Result<(), IncrementalFailure> {
        let next = self
            .lines_scanned
            .checked_add(1)
            .ok_or(ProjectionFallbackReason::BudgetExceeded)?;
        if next > self.max_lines {
            return Err(ProjectionFallbackReason::BudgetExceeded.into());
        }
        self.lines_scanned = next;
        Ok(())
    }
}

/// Read the incremental window, only process segments within the snapshot range, without constructing the entire text.
pub(super) struct LineWindow<'a> {
    pub(super) snapshot: &'a ResidentSnapshot,
    pub(super) start_line: usize,
    pub(super) next_byte: usize,
    pub(super) pending_line_start_byte: usize,
    pub(super) pending: String,
    pub(super) lines: Vec<String>,
    pub(super) line_offsets: Vec<usize>,
    pub(super) eof: bool,
}

impl<'a> LineWindow<'a> {
    /// Create a window starting from the first byte of the known row; the caller ensures that this offset represents the boundary of the old area.
    pub(super) fn new(
        snapshot: &'a ResidentSnapshot,
        start_line: usize,
        start_byte: usize,
    ) -> Result<Self, IncrementalFailure> {
        if start_byte > snapshot.len() {
            return Err(ProjectionUpdateError::InconsistentProjection {
                detail: "rescan start exceeds new snapshot length",
            }
            .into());
        }
        Ok(Self {
            snapshot,
            start_line,
            next_byte: start_byte,
            pending_line_start_byte: start_byte,
            pending: String::new(),
            lines: Vec::new(),
            line_offsets: Vec::new(),
            eof: false,
        })
    }

    /// Returns the absolute byte offset of the specified row within the window. If this value is missing, it means that the row has not been loaded yet.
    pub(super) fn line_offset(&self, index: usize) -> Option<usize> {
        self.line_offsets.get(index).copied()
    }

    /// Push an entire row into the system and include it in the row budget; the content of the row only belongs to the re-scroll window lifecycle.
    pub(super) fn push_line(
        &mut self,
        line: String,
        offset: usize,
        budget: &mut ScanBudget,
    ) -> Result<(), IncrementalFailure> {
        budget.consume_line()?;
        self.lines.push(line);
        self.line_offsets.push(offset);
        Ok(())
    }

    /// Read the next batch of text by block and extract complete lines, retaining the unline-wrapped segments for concatenation in the next step.
    pub(super) fn load_more(
        &mut self,
        budget: &mut ScanBudget,
    ) -> Result<bool, IncrementalFailure> {
        if self.eof {
            return Ok(false);
        }
        let snapshot_len = self.snapshot.len();
        if self.next_byte >= snapshot_len {
            let line = std::mem::take(&mut self.pending);
            let offset = self.pending_line_start_byte;
            self.push_line(line, offset, budget)?;
            self.eof = true;
            return Ok(true);
        }

        let remaining = budget.remaining_bytes();
        if remaining == 0 {
            return Err(ProjectionFallbackReason::BudgetExceeded.into());
        }
        let desired_end = self.next_byte.saturating_add(8 * 1024).min(snapshot_len);
        let mut read_end = desired_end.min(self.next_byte.saturating_add(remaining));
        if read_end <= self.next_byte {
            return Err(ProjectionFallbackReason::BudgetExceeded.into());
        }
        let text = loop {
            match self.snapshot.text_for_range(self.next_byte..read_end) {
                Ok(text) => break text,
                Err(DocumentError::InvalidCharacterBoundary { .. })
                    if read_end > self.next_byte.saturating_add(1) =>
                {
                    read_end -= 1;
                }
                Err(DocumentError::InvalidCharacterBoundary { .. }) => {
                    return Err(ProjectionFallbackReason::BudgetExceeded.into());
                }
                Err(error) => {
                    return Err(ProjectionUpdateError::SnapshotRead {
                        range: self.next_byte..read_end,
                        error,
                    }
                    .into());
                }
            }
        };
        let read_len = read_end - self.next_byte;
        budget.consume_bytes(read_len)?;
        self.next_byte = read_end;
        self.pending.push_str(&text);

        let mut consumed = 0usize;
        while let Some(relative) = self.pending[consumed..].find('\n') {
            let newline_index = consumed + relative;
            let line = self.pending[consumed..newline_index].to_owned();
            let line_start = self.pending_line_start_byte;
            self.push_line(line, line_start, budget)?;
            let absolute_newline = line_start.checked_add(newline_index - consumed).ok_or(
                ProjectionUpdateError::InconsistentProjection {
                    detail: "line offset overflow while splitting snapshot chunk",
                },
            )?;
            self.pending_line_start_byte = absolute_newline.checked_add(1).ok_or(
                ProjectionUpdateError::InconsistentProjection {
                    detail: "line offset overflow after newline",
                },
            )?;
            consumed = newline_index + 1;
        }
        if consumed > 0 {
            self.pending.drain(..consumed);
        }
        Ok(true)
    }
}

pub(super) struct AppliedIncrementalParts {
    pub(super) projection: PreparedProjection,
    pub(super) stats: ProjectionUpdateStats,
    pub(super) dependencies: ProjectionDependencyImpact,
}

/// Perform local re-scans, prefix and suffix reuse, and cross-block dependency validation; any failures will be uniformly mapped as internal errors/fallbacks.
///
/// Only the changed neighboring areas and the actual re-scanned regions will be read from the old
/// to the new snapshot by range. The suffix is shifted overall based on the cumulative byte/row
/// offset. The nodes still share the old `Arc` slice.
pub(super) fn apply_incremental(
    previous: &PreparedProjection,
    request: ProjectionUpdateRequest<'_>,
    budget: &mut ScanBudget,
) -> Result<AppliedIncrementalParts, IncrementalFailure> {
    let old_len = previous.snapshot.len();
    let new_len = request.snapshot.len();
    let previous_region_count = previous.region_count();
    if previous.line_count() == 0
        || previous_region_count == 0
        || previous.tree.metrics().byte_advance != old_len.saturating_add(1)
    {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "previous projection tree metrics are not aligned",
        }
        .into());
    }

    let raw_edits = normalize_raw_edits(request, old_len)?;
    if raw_edits.is_empty() {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "non-empty mutation normalized to zero edits",
        }
        .into());
    }
    let first_old_start = raw_edits.first().map(|edit| edit.range.start).ok_or(
        ProjectionUpdateError::InconsistentProjection {
            detail: "missing first mutation edit",
        },
    )?;
    let last_old_end = raw_edits.last().map(|edit| edit.range.end).ok_or(
        ProjectionUpdateError::InconsistentProjection {
            detail: "missing last mutation edit",
        },
    )?;
    let first_old_start_usize = usize::try_from(first_old_start).map_err(|_| {
        ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow)
    })?;
    let last_old_end_usize = usize::try_from(last_old_end).map_err(|_| {
        ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow)
    })?;
    let old_span_len = last_old_end_usize.saturating_sub(first_old_start_usize);
    let mut total_replacement_len = 0usize;
    for edit in &raw_edits {
        let replacement_len = usize::try_from(edit.replacement_len).map_err(|_| {
            ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow)
        })?;
        total_replacement_len = total_replacement_len.checked_add(replacement_len).ok_or(
            ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow),
        )?;
    }
    if old_span_len > request.budget.max_scan_bytes
        || total_replacement_len > request.budget.max_scan_bytes
    {
        return Err(ProjectionFallbackReason::MutationSpanExceedsBudget.into());
    }

    let mut byte_delta_before: i128 = 0;
    let mut total_byte_delta: i128 = 0;
    let mut total_line_delta: i128 = 0;
    let mut normalized_edits = Vec::with_capacity(raw_edits.len());
    for edit in &raw_edits {
        let start = usize::try_from(edit.range.start).map_err(|_| {
            ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow)
        })?;
        let end = usize::try_from(edit.range.end).map_err(|_| {
            ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow)
        })?;
        let replacement_len = usize::try_from(edit.replacement_len).map_err(|_| {
            ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow)
        })?;
        let old_range = start..end;
        let old_text = read_snapshot_range(&previous.snapshot, old_range.clone(), budget, true)?;
        let new_start_i = (start as i128).checked_add(byte_delta_before).ok_or(
            ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow),
        )?;
        let new_start = usize::try_from(new_start_i).map_err(|_| {
            ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow)
        })?;
        let new_end = new_start.checked_add(replacement_len).ok_or(
            ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow),
        )?;
        let new_range = new_start..new_end;
        if new_end > new_len {
            return Err(ProjectionUpdateError::InvalidMutation(
                ProjectionMutationError::ReplacementOutOfBounds {
                    range: new_range,
                    len: new_len,
                },
            )
            .into());
        }
        let new_text = read_snapshot_range(request.snapshot, new_range.clone(), budget, true)?;
        let old_newlines = old_text.bytes().filter(|byte| *byte == b'\n').count();
        let new_newlines = new_text.bytes().filter(|byte| *byte == b'\n').count();
        total_line_delta += new_newlines as i128 - old_newlines as i128;
        let edit_byte_delta = replacement_len as i128 - (end - start) as i128;
        byte_delta_before += edit_byte_delta;
        total_byte_delta += edit_byte_delta;
        normalized_edits.push(NormalizedEdit { old_range });
    }
    let expected_new_len_i = old_len as i128 + total_byte_delta;
    let expected_new_len = usize::try_from(expected_new_len_i).map_err(|_| {
        ProjectionUpdateError::InvalidMutation(ProjectionMutationError::OffsetOverflow)
    })?;
    if expected_new_len != new_len {
        return Err(ProjectionUpdateError::InvalidMutation(
            ProjectionMutationError::LengthMismatch {
                expected: expected_new_len,
                actual: new_len,
            },
        )
        .into());
    }
    let new_line_count_i = previous.line_count() as i128 + total_line_delta;
    let new_line_count = usize::try_from(new_line_count_i).map_err(|_| {
        ProjectionUpdateError::InconsistentProjection {
            detail: "new line count is not representable",
        }
    })?;
    if new_line_count == 0 {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "new line count must be at least one",
        }
        .into());
    }

    let mut min_affected_region = previous_region_count;
    for edit in &normalized_edits {
        let start_probe = edit.old_range.start;
        let end_probe = if edit.old_range.end > edit.old_range.start {
            edit.old_range.end - 1
        } else {
            edit.old_range.end
        };
        min_affected_region = min_affected_region
            .min(region_index_for_probe(previous, start_probe))
            .min(region_index_for_probe(previous, end_probe));
    }
    if min_affected_region >= previous_region_count {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "mutation did not resolve to any previous region",
        }
        .into());
    }
    let mut start_region = min_affected_region.saturating_sub(1);
    // The check at the end of list items will bypass the Blank areas that are separated from other
    // areas. If only one Blank area is retreated, it may result in missing the boundary changes
    // that the previous list absorbed or made room for in the subsequent text.
    while start_region > 0 {
        let Some(current) = previous.region(start_region) else {
            break;
        };
        if current.kind != ProjectionRegionKind::Blank {
            break;
        }
        let Some(previous_region) = previous.region(start_region - 1) else {
            break;
        };
        if previous_region.kind != ProjectionRegionKind::List {
            break;
        }
        start_region -= 1;
    }
    if region_tree::first_forward_dependency(previous.tree.as_ref())
        .is_some_and(|first| first < start_region)
    {
        return Err(ProjectionFallbackReason::ForwardDependencyUnresolved.into());
    }

    let start_region_data =
        previous
            .region(start_region)
            .ok_or(ProjectionUpdateError::InconsistentProjection {
                detail: "rescan region start missing",
            })?;
    let start_line = start_region_data.lines.start;
    let start_byte = start_region_data.bytes.start;
    if start_line >= previous.line_count() {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "rescan start line out of range",
        }
        .into());
    }

    let mut window = LineWindow::new(request.snapshot, start_line, start_byte)?;
    let mut new_entries = Vec::new();
    let mut cursor_local_line = 0usize;
    let mut converged_old_idx = None;
    let mut converged_new_line = None;
    let mut converged_new_byte = None;

    loop {
        let has_line = ensure_loaded(&mut window, cursor_local_line, budget)?;
        if !has_line {
            break;
        }
        let cursor_abs_line = window.start_line.checked_add(cursor_local_line).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "rescan cursor line overflow",
            },
        )?;
        let cursor_abs_byte = window.line_offset(cursor_local_line).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "rescan cursor line has no loaded byte offset",
            },
        )?;
        if let Some(old_idx) = find_suffix_candidate(
            previous,
            cursor_abs_line,
            cursor_abs_byte,
            total_line_delta,
            total_byte_delta,
            last_old_end_usize,
        )? && old_idx >= start_region
        {
            converged_old_idx = Some(old_idx);
            converged_new_line = Some(cursor_abs_line);
            converged_new_byte = Some(cursor_abs_byte);
            break;
        }
        if new_entries.len() >= request.budget.max_rescanned_regions {
            return Err(ProjectionFallbackReason::BudgetExceeded.into());
        }
        let region =
            scan_next_bounded_region(&mut window, cursor_local_line, start_line == 0, budget)?;
        let local_end = region.lines.end.checked_sub(window.start_line).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "scanned region starts before rescan window",
            },
        )?;
        let slice = window.lines.get(cursor_local_line..local_end).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "scanned region lines missing from window",
            },
        )?;
        let node = if region.kind == ProjectionRegionKind::Blank {
            None
        } else {
            let local_region = ProjectionRegion {
                kind: region.kind,
                lines: 0..slice.len(),
                bytes: 0..0,
            };
            let prepared = prepare_projection_region(slice, &local_region, true).ok_or(
                ProjectionUpdateError::InconsistentProjection {
                    detail: "node preparation returned no node for non-blank region",
                },
            )?;
            Some(prepared)
        };
        let flag = region_has_forward_dependency(region.kind, slice, region.lines.start == 0);
        new_entries.push(RegionEntry::from_region(&region, node, flag));
        cursor_local_line = local_end;
    }

    let new_span_text = {
        let consumed = cursor_local_line.min(window.lines.len());
        let mut text = window.lines[..consumed].join("\n");
        if converged_old_idx.is_some() && consumed > 0 {
            text.push('\n');
        }
        text
    };
    let old_span_end_byte = if let Some(old_idx) = converged_old_idx {
        previous
            .region(old_idx)
            .map(|region| region.bytes.start)
            .ok_or(ProjectionUpdateError::InconsistentProjection {
                detail: "converged suffix region missing",
            })?
    } else {
        previous.snapshot.len()
    };
    if old_span_end_byte < start_byte {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "old rescan span end precedes start",
        }
        .into());
    }
    let old_span_text = read_snapshot_range(
        &previous.snapshot,
        start_byte..old_span_end_byte,
        budget,
        false,
    )?;

    let old_footnotes = collect_footnote_definition_heads(&old_span_text);
    let new_footnotes = collect_footnote_definition_heads(&new_span_text);
    if old_footnotes != new_footnotes {
        return Err(ProjectionFallbackReason::FootnoteDefinitionChanged.into());
    }
    let old_link_defs = parse_link_reference_definitions(&old_span_text);
    let new_link_defs = parse_link_reference_definitions(&new_span_text);
    let old_image_defs = parse_image_reference_definitions(&old_span_text);
    let new_image_defs = parse_image_reference_definitions(&new_span_text);
    if old_link_defs != new_link_defs || old_image_defs != new_image_defs {
        return Err(ProjectionFallbackReason::ReferenceDefinitionChanged.into());
    }
    let dependencies = ProjectionDependencyImpact {
        footnote_markers_touched: old_span_text.contains("[^") || new_span_text.contains("[^"),
        reference_syntax_touched: old_span_text.contains("][")
            || new_span_text.contains("][")
            || old_span_text.contains("![")
            || new_span_text.contains("![")
            || old_span_text.contains("]:")
            || new_span_text.contains("]:"),
    };

    let old_suffix_index = converged_old_idx.unwrap_or(previous_region_count);
    if let Some(old_idx) = converged_old_idx
        && old_idx < start_region
    {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "converged suffix overlaps prefix",
        }
        .into());
    }
    let rescanned_regions = new_entries.len();
    let reused_suffix_regions = previous_region_count.saturating_sub(old_suffix_index);
    let mut tree_work = TreeWork::default();
    let Some(new_tree) = region_tree::replace_range(
        Some(&previous.tree),
        start_region,
        old_suffix_index,
        new_entries,
        &mut tree_work,
    ) else {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "persistent region tree update produced an empty tree",
        }
        .into());
    };
    let metrics = new_tree.metrics();
    let expected_regions = start_region
        .checked_add(rescanned_regions)
        .and_then(|count| count.checked_add(reused_suffix_regions))
        .ok_or(ProjectionUpdateError::InconsistentProjection {
            detail: "combined projection region count overflow",
        })?;
    if metrics.regions != expected_regions {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "combined projection region count diverged",
        }
        .into());
    }
    if metrics.lines != new_line_count {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "combined projection line count does not match mutation result",
        }
        .into());
    }
    let expected_byte_advance =
        new_len
            .checked_add(1)
            .ok_or(ProjectionUpdateError::InconsistentProjection {
                detail: "snapshot byte advance overflow",
            })?;
    if metrics.byte_advance != expected_byte_advance {
        return Err(ProjectionUpdateError::InconsistentProjection {
            detail: "combined projection final byte range does not match snapshot length",
        }
        .into());
    }
    if let Some(old_idx) = converged_old_idx {
        let new_suffix_index = start_region.saturating_add(rescanned_regions);
        let suffix_lookup = region_tree::lookup_index(new_tree.as_ref(), 0, 0, 0, new_suffix_index)
            .ok_or(ProjectionUpdateError::InconsistentProjection {
                detail: "converged suffix region missing after tree update",
            })?;
        if converged_new_line != Some(suffix_lookup.region.lines.start)
            || converged_new_byte != Some(suffix_lookup.region.bytes.start)
        {
            return Err(ProjectionUpdateError::InconsistentProjection {
                detail: "converged suffix boundary did not match cumulative tree offsets",
            }
            .into());
        }
        let previous_suffix =
            previous
                .region(old_idx)
                .ok_or(ProjectionUpdateError::InconsistentProjection {
                    detail: "previous suffix anchor region missing",
                })?;
        if previous_suffix.kind != suffix_lookup.region.kind {
            return Err(ProjectionUpdateError::InconsistentProjection {
                detail: "converged suffix kind changed during tree update",
            }
            .into());
        }
    }

    let projection = PreparedProjection {
        document_id: request.document_id,
        revision: request.snapshot.revision(),
        snapshot: request.snapshot.clone(),
        tree: new_tree,
        link_reference_definitions: Arc::clone(&previous.link_reference_definitions),
        image_reference_definitions: Arc::clone(&previous.image_reference_definitions),
    };
    let stats = ProjectionUpdateStats {
        rescanned_regions,
        reused_prefix_regions: start_region,
        reused_suffix_regions,
        scanned_bytes: budget.bytes_scanned,
        scanned_lines: budget.lines_scanned,
        structural_entries: tree_work.entries_processed,
        tree_nodes_allocated: tree_work.nodes_allocated,
    };
    Ok(AppliedIncrementalParts {
        projection,
        stats,
        dependencies,
    })
}

pub(super) struct RawEdit {
    pub(super) range: Range<u64>,
    pub(super) replacement_len: u64,
}
