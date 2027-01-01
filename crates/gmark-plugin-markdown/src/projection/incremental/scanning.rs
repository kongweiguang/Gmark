// @author kongweiguang

use super::*;

/// First, verify that the editing range is ordered, without any overlaps or out-of-bounds situations, based on the coordinates of the old snapshot. This helps prevent overflow during subsequent offset calculations.
///
/// Here, only the validation of coordinates that do not read the main text is performed. The differences in character boundaries, byte lengths, and line wraps are checked when they are within the budget.
pub(super) fn normalize_raw_edits(
    request: ProjectionUpdateRequest<'_>,
    old_len: usize,
) -> Result<Vec<RawEdit>, IncrementalFailure> {
    let mut edits = Vec::with_capacity(request.mutation.edits().len());
    let mut previous_start: Option<u64> = None;
    let mut previous_end: Option<u64> = None;
    for edit in request.mutation.edits() {
        let start = edit.range.start;
        let end = edit.range.end;
        let range = start..end;
        if start > end || end > old_len as u64 {
            return Err(ProjectionUpdateError::InvalidMutation(
                ProjectionMutationError::RangeOutOfBounds {
                    range,
                    len: old_len,
                },
            )
            .into());
        }
        if let Some(previous_start) = previous_start
            && start < previous_start
        {
            return Err(ProjectionUpdateError::InvalidMutation(
                ProjectionMutationError::UnorderedEdits {
                    previous_start,
                    current_start: start,
                },
            )
            .into());
        }
        if let Some(previous_end) = previous_end
            && start < previous_end
        {
            return Err(ProjectionUpdateError::InvalidMutation(
                ProjectionMutationError::OverlappingEdits {
                    previous_end,
                    current_start: start,
                },
            )
            .into());
        }
        previous_start = Some(start);
        previous_end = Some(end);
        edits.push(RawEdit {
            range,
            replacement_len: edit.replacement_len,
        });
    }
    Ok(edits)
}

/// Read the snapshot within the budget limit; the semantics of calling the boundary change error and internal calculation error are different.
///
/// When `boundary_is_mutation` is true, non-UTF-8 boundaries are considered to be changes in the
/// mapping by the caller, resulting in a mapping error. Otherwise, it is regarded as a failure in
/// the calculation of the projection's internal range or the reading of the snapshot, and no
/// silence will be applied.
pub(super) fn read_snapshot_range(
    snapshot: &DocumentSnapshot,
    range: Range<usize>,
    budget: &mut ScanBudget,
    boundary_is_mutation: bool,
) -> Result<String, IncrementalFailure> {
    if range.start > range.end || range.end > snapshot.len() {
        return Err(ProjectionUpdateError::InvalidMutation(
            ProjectionMutationError::RangeOutOfBounds {
                range: range.start as u64..range.end as u64,
                len: snapshot.len(),
            },
        )
        .into());
    }
    let len = range.end - range.start;
    if len > budget.remaining_bytes() {
        return Err(ProjectionFallbackReason::BudgetExceeded.into());
    }
    match snapshot.text_for_range(range.clone()) {
        Ok(text) => {
            budget.consume_bytes(len)?;
            Ok(text)
        }
        Err(DocumentError::InvalidCharacterBoundary { offset }) if boundary_is_mutation => Err(
            ProjectionUpdateError::InvalidMutation(ProjectionMutationError::NonUtf8Boundary {
                offset,
            })
            .into(),
        ),
        Err(error) => Err(ProjectionUpdateError::SnapshotRead { range, error }.into()),
    }
}

/// Move the UTF-8 offset of the old snapshot to the top-level area that it belongs to (or immediately before the line wrap).
///
/// Both the insertion point and the line wrap boundary are rounded to the position that contains
/// the byte. It is better to apply the changes to the previous area, rather than skipping the
/// potentially affected boundary resolution.
pub(super) fn region_index_for_probe(previous: &PreparedProjection, probe: usize) -> usize {
    let region_count = previous.region_count();
    if region_count == 0 {
        return 0;
    }
    if probe >= previous.snapshot.len() {
        return region_count - 1;
    }
    previous
        .entry_for_byte(probe)
        .map_or(region_count - 1, |entry| entry.index)
}

/// Determine whether the current new cursor exactly falls on the boundary mapping of the old area after editing.
///
/// Only when the starting byte of the old region and the line number can be uniquely identified
/// through the total offset, and they do not lie before any editing range, is it allowed to reuse
/// the suffix. Otherwise, the process will continue with a local re-scroll until convergence is
/// achieved or EOF is reached.
pub(super) fn find_suffix_candidate(
    previous: &PreparedProjection,
    new_line: usize,
    new_byte: usize,
    total_line_delta: i128,
    total_byte_delta: i128,
    min_old_byte: usize,
) -> Result<Option<usize>, IncrementalFailure> {
    let old_line_i = (new_line as i128).checked_sub(total_line_delta);
    let old_byte_i = (new_byte as i128).checked_sub(total_byte_delta);
    let (Some(old_line_i), Some(old_byte_i)) = (old_line_i, old_byte_i) else {
        return Ok(None);
    };
    if old_line_i < 0 || old_byte_i < 0 {
        return Ok(None);
    }
    let old_line =
        usize::try_from(old_line_i).map_err(|_| ProjectionUpdateError::InconsistentProjection {
            detail: "mapped old suffix line does not fit platform",
        })?;
    let old_byte =
        usize::try_from(old_byte_i).map_err(|_| ProjectionUpdateError::InconsistentProjection {
            detail: "mapped old suffix byte does not fit platform",
        })?;
    if old_byte < min_old_byte {
        return Ok(None);
    }
    let Some(entry) = previous.entry_for_byte(old_byte) else {
        return Ok(None);
    };
    if entry.region.bytes.start == old_byte && entry.region.lines.start == old_line {
        Ok(Some(entry.index))
    } else {
        Ok(None)
    }
}

/// The window will be loaded only when it is necessary, until the desired line becomes available or it is confirmed that the actual EOF has been reached. The entire document will not be read in advance.
pub(super) fn ensure_loaded(
    window: &mut LineWindow<'_>,
    target_local_line: usize,
    budget: &mut ScanBudget,
) -> Result<bool, IncrementalFailure> {
    while window.lines.len() <= target_local_line && !window.eof {
        window.load_more(budget)?;
    }
    Ok(window.lines.len() > target_local_line)
}

/// Scan the next area within the window. If the results may change due to window limitations,
/// continue scanning until a stable result is obtained, or until all resources are exhausted. Avoid
/// interpreting truncated results as complete parsing outcomes.
pub(super) fn scan_next_bounded_region(
    window: &mut LineWindow<'_>,
    local_start: usize,
    allow_frontmatter: bool,
    budget: &mut ScanBudget,
) -> Result<ProjectionRegion, IncrementalFailure> {
    loop {
        if window.lines.len() <= local_start {
            if window.eof {
                return Err(ProjectionUpdateError::InconsistentProjection {
                    detail: "bounded scan requested line beyond EOF",
                }
                .into());
            }
            window.load_more(budget)?;
            continue;
        }
        let (kind, end) = {
            let lines = window.lines.as_slice();
            scan_projection_region_at(lines, local_start, allow_frontmatter)
        };
        let loaded_lines = window.lines.len();
        if end <= local_start || end > loaded_lines {
            return Err(ProjectionUpdateError::InconsistentProjection {
                detail: "scanner returned invalid region bounds",
            }
            .into());
        }
        let abs_start_line = window.start_line.checked_add(local_start).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "scanned region line overflow",
            },
        )?;
        let needs_more = {
            let slice = window.lines.get(local_start..end).ok_or(
                ProjectionUpdateError::InconsistentProjection {
                    detail: "scanned region slice missing",
                },
            )?;
            !window.eof
                && (end == loaded_lines
                    || region_has_forward_dependency(kind, slice, abs_start_line == 0))
        };
        if needs_more {
            let progressed = window.load_more(budget)?;
            if !progressed && !window.eof {
                return Err(ProjectionUpdateError::InconsistentProjection {
                    detail: "window load made no progress before EOF",
                }
                .into());
            }
            continue;
        }
        let bytes_start = window.line_offset(local_start).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "region start byte offset missing",
            },
        )?;
        let last_local = end - 1;
        let last_start = window.line_offset(last_local).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "region end line offset missing",
            },
        )?;
        let last_len = window.lines.get(last_local).map(String::len).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "region end line missing",
            },
        )?;
        let bytes_end = last_start.checked_add(last_len).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "region end byte overflow",
            },
        )?;
        let abs_end_line = window.start_line.checked_add(end).ok_or(
            ProjectionUpdateError::InconsistentProjection {
                detail: "scanned region end line overflow",
            },
        )?;
        return Ok(ProjectionRegion {
            kind,
            lines: abs_start_line..abs_end_line,
            bytes: bytes_start..bytes_end,
        });
    }
}

/// Determine whether the region result depends on subsequent text (unclosed fences/HTML/comments,
/// unclosed inline code, or potential frontmatter at the first line of the document); such regions
/// cannot serve as safe prefixes for incremental reuse.
pub(super) fn region_has_forward_dependency(
    kind: ProjectionRegionKind,
    region_lines: &[String],
    starts_document: bool,
) -> bool {
    if starts_document
        && kind != ProjectionRegionKind::Frontmatter
        && let Some(first) = region_lines.first()
    {
        let opening = first.strip_prefix('\u{feff}').unwrap_or(first);
        if opening.trim_end() == "---" {
            return true;
        }
    }
    match kind {
        ProjectionRegionKind::Paragraph => {
            let Some(first) = region_lines.first() else {
                return false;
            };
            if parse_opening_fence(first).is_some() {
                return true;
            }
            let markdown = region_lines.join("\n");
            pending_inline_code_run_len(&markdown).is_some()
        }
        ProjectionRegionKind::Html => html_region_is_unclosed(region_lines),
        _ => false,
    }
}

/// Independently recalculate the tag closure status for the scanned HTML regions. Distinguish
/// between truly closed tags and scanned fallback segments, to avoid treating segments that still
/// require subsequent closing tags as reusable prefixes.
pub(super) fn html_region_is_unclosed(region_lines: &[String]) -> bool {
    let Some(first) = region_lines.first() else {
        return false;
    };
    let Some(start) = parse_html_block_start(first) else {
        return false;
    };
    match start {
        HtmlBlockStart::Comment => !region_lines.iter().any(|line| line.contains("-->")),
        HtmlBlockStart::Tag {
            name,
            self_closing,
            closes_same_line,
        } => {
            if self_closing || closes_same_line {
                return false;
            }
            let mut depth = 1usize;
            for line in region_lines.iter().skip(1) {
                if let Some(HtmlBlockStart::Tag {
                    name: nested_name,
                    self_closing: false,
                    closes_same_line: false,
                }) = parse_html_block_start(line)
                    && nested_name == name
                {
                    depth += 1;
                }
                if let Some(close_name) = parse_html_close_tag_name(line)
                    && close_name == name
                {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return false;
                    }
                }
            }
            true
        }
    }
}

/// Extract the ID of the footnote definition header and the first line of text, for comparison with the incremental changes before and after to determine the dependency of cross-block footnotes.
///
/// The allowance of container prefixes in references is because the projection considers the
/// embedded footnote definitions within references as a source of document-level footnotes.
/// Overreporting will trigger a complete fallback, while underreporting may lead to cross-block
/// binding errors.
pub(super) fn collect_footnote_definition_heads(markdown: &str) -> Vec<(String, String)> {
    markdown
        .split('\n')
        .filter_map(|line| {
            let stripped = strip_quote_prefixes(line);
            parse_footnote_definition_head(stripped)
        })
        .collect()
}

/// Remove the reference prefixes that are indented within three layers at most, while retaining the normal text and code indentation that exceeds three spaces.
pub(super) fn strip_quote_prefixes(mut line: &str) -> &str {
    loop {
        let trimmed = line.trim_start_matches(' ');
        let leading = line.len() - trimmed.len();
        if leading > 3 {
            return line;
        }
        let Some(rest) = trimmed.strip_prefix('>') else {
            return line;
        };
        line = rest.strip_prefix(' ').unwrap_or(rest);
    }
}
