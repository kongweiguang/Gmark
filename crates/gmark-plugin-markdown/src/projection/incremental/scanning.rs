// @author kongweiguang

use super::*;

/// 先按旧快照坐标验证编辑范围有序、无重叠且不越界，避免后续偏移计算溢出。
///
/// 这里只做不读取正文的坐标校验；字符边界、字节长度与换行差值在预算内读取时核对。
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

/// 在预算内读取快照范围；调用方变更边界错误与内部计算错误的语义不同。
///
/// `boundary_is_mutation` 为真时把非 UTF-8 边界归为调用方变更映射错误；
/// 否则视为投影内部范围计算/快照读取失败，不静默吞掉。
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

/// 将旧快照 UTF-8 偏移定位到所属（或紧邻换行前）顶层区域。
///
/// 插入点与换行边界都向包含该字节的位置取整，宁可把变更归到前一个区域，
/// 也不跳过可能受影响的边界解析。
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

/// 判断当前新游标是否正好落在编辑之后的旧区域边界映射位置。
///
/// 只有旧区域起点字节与行号都能通过总偏移一一对应，且不位于任何编辑范围
/// 之前时才允许复用后缀；否则继续局部重扫直到真正收敛或到达 EOF。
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

/// 按需加载窗口直到目标本地行可用或确认到达真实 EOF，不预读整篇文档。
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

/// 扫描窗口中的下一个区域；若结果可能因窗口截断改变，则继续读取直到稳定、
/// 到达真实 EOF 或预算耗尽，避免把截断结果误当成完整解析状态。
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

/// 判断区域结果是否依赖其后的文本（未闭合围栏/HTML/注释、未闭合行内代码或
/// 文档首行潜在 frontmatter）；这类区域不能作为增量复用的安全前缀屏障。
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

/// 对已扫描出的 HTML 区域独立重算标签闭合状态，区分真正闭合与扫描回退片段，
/// 避免把仍等待后续关闭标签的片段当成可复用前缀。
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

/// 提取脚注定义头的 id 与首行正文，供增量前后对比跨块脚注依赖。
///
/// 允许引用容器前缀是因为投影把引用内嵌脚注定义视为文档级脚注来源；
/// 保守多报会触发完整回退，漏报才会导致跨块绑定错误。
pub(super) fn collect_footnote_definition_heads(markdown: &str) -> Vec<(String, String)> {
    markdown
        .split('\n')
        .filter_map(|line| {
            let stripped = strip_quote_prefixes(line);
            parse_footnote_definition_head(stripped)
        })
        .collect()
}

/// 剥掉最多三层缩进内的多层引用前缀，同时保留普通正文与超过三格的代码缩进。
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
