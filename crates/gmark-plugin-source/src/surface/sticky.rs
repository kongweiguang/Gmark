// @author kongweiguang

//! Sticky Scroll scope-chain math, parent links, and fold-aware placement.

use std::cmp::Reverse;

use gmark_source_tools::{ScopeHeader, SourceLanguage};

use crate::folding::FoldProjectionIndex;

use super::SourceSurfaceView;
pub(super) use super::sticky_render::StickyHighlightCache;

pub(super) const STICKY_MAX_ROWS: usize = 5;

/// One pinned scope and its fractional push-out offset in logical pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct StickyScope {
    pub header: ScopeHeader,
    /// Negative values move a closing scope smoothly out of its pinned band.
    pub push_out_px: f32,
}

/// One placed sticky row positioned in viewport-local pixel coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedStickyRow {
    pub header: ScopeHeader,
    pub depth: usize,
    pub y_px: f32,
}

/// Returns whether a language closes scopes with a dedicated trailing delimiter line (e.g. `}`).
#[must_use]
pub fn scope_has_closing_delimiter(language: SourceLanguage) -> bool {
    !matches!(
        language,
        SourceLanguage::Markdown
            | SourceLanguage::Python
            | SourceLanguage::Yaml
            | SourceLanguage::Toml
            | SourceLanguage::Ini
            | SourceLanguage::Containerfile
            | SourceLanguage::PlainText
    )
}

/// Computes the enclosing outer-to-inner scope chain for the top visible logical line.
///
/// At most five rows and `floor(visible_rows * 40%)` rows are pinned. A scope whose end approaches
/// its band receives a bounded negative offset, producing a smooth push-out instead of a sudden pop.
#[must_use]
pub fn compute_sticky_scopes(
    headers: &[ScopeHeader],
    top_line: usize,
    visible_rows: usize,
    row_height: f32,
) -> Vec<StickyScope> {
    let max_rows = visible_rows
        .saturating_mul(2)
        .saturating_div(5)
        .min(STICKY_MAX_ROWS);
    if max_rows == 0 {
        return Vec::new();
    }
    let mut chain: Vec<ScopeHeader> = headers
        .iter()
        .filter(|header| header.start_line < top_line && header.end_line >= top_line)
        .cloned()
        .collect();
    chain.sort_by(|left, right| {
        (left.start_line, left.level, &left.text).cmp(&(right.start_line, right.level, &right.text))
    });
    chain.dedup_by(|right, left| right.start_line == left.start_line);
    if chain.len() > max_rows {
        chain = chain.split_off(chain.len() - max_rows);
    }

    let row_height = if row_height.is_finite() {
        row_height.max(0.0)
    } else {
        0.0
    };
    chain
        .into_iter()
        .enumerate()
        .map(|(index, header)| {
            let pinned_bottom = index.saturating_add(1) as f32 * row_height;
            let scope_bottom =
                header.end_line.saturating_sub(top_line).saturating_add(1) as f32 * row_height;
            let push_out_px = (scope_bottom - pinned_bottom).clamp(-row_height, 0.0);
            StickyScope {
                header,
                push_out_px,
            }
        })
        .collect()
}

/// Sorts `headers` by `(start_line, Reverse(end_line), level)` only if out of order.
///
/// Invoked solely when publishing or re-indexing scope headers after edits/parses, keeping the
/// per-frame Sticky Scroll path free of `windows(2)` sortedness scans.
pub(super) fn sort_scope_headers_if_needed(headers: &mut [ScopeHeader]) {
    if headers.windows(2).any(|pair| {
        pair[0].start_line > pair[1].start_line
            || (pair[0].start_line == pair[1].start_line && pair[0].end_line < pair[1].end_line)
    }) {
        headers.sort_by(|left, right| {
            left.start_line
                .cmp(&right.start_line)
                .then_with(|| Reverse(left.end_line).cmp(&Reverse(right.end_line)))
                .then_with(|| left.level.cmp(&right.level))
        });
    }
}

/// Builds monotonic-stack enclosing-parent links for `(start_line, Reverse(end_line))`-sorted
/// headers in `O(N)`.
///
/// Popping only when `headers[top].end_line < header.end_line` keeps an outer scope on the stack
/// as the parent of inner scopes closing on the same line (e.g. `class A { void f() { } }`),
/// while completed sibling scopes are popped and skipped in one hop during Sticky Scroll queries.
#[must_use]
pub fn build_scope_parent(headers: &[ScopeHeader]) -> Vec<Option<usize>> {
    let mut parent = vec![None; headers.len()];
    let mut stack: Vec<usize> = Vec::with_capacity(16);
    for (idx, header) in headers.iter().enumerate() {
        while let Some(&top) = stack.last() {
            if headers[top].end_line < header.end_line {
                stack.pop();
            } else {
                break;
            }
        }
        parent[idx] = stack.last().copied();
        stack.push(idx);
    }
    parent
}

/// Computes the monotonic running prefix maximum of `end_line` for `start_line`-sorted headers.
///
/// Enables `place_sticky_rows_indexed` to walk backward from the binary-searched upper bound and
/// terminate immediately once no earlier header can reach `min_real_line`.
#[must_use]
pub fn build_scope_prefix_max_end(headers: &[ScopeHeader]) -> Vec<usize> {
    let mut prefix = Vec::with_capacity(headers.len());
    let mut running_max = 0usize;
    for header in headers {
        running_max = running_max.max(header.end_line);
        prefix.push(running_max);
    }
    prefix
}

impl PlacedStickyRow {
    /// Builds monotonic-stack parent links for `(start_line, Reverse(end_line))`-sorted headers.
    #[must_use]
    pub fn build_parent_links(headers: &[ScopeHeader]) -> Vec<Option<usize>> {
        build_scope_parent(headers)
    }

    /// Places sticky rows in `O(log N + depth)` using precomputed `scope_parent` links.
    #[must_use]
    pub fn place_with_parents(
        headers: &[ScopeHeader],
        scope_parent: &[Option<usize>],
        fold_projection: &FoldProjectionIndex,
        language: SourceLanguage,
        scroll_top_vis: f64,
        visible_rows: usize,
        row_height: f32,
    ) -> Vec<Self> {
        place_sticky_rows_with_parents(
            headers,
            scope_parent,
            fold_projection,
            language,
            scroll_top_vis,
            visible_rows,
            row_height,
        )
    }

    /// Places sticky rows via `scope_parent` links and returns the visited header count so tests
    /// can assert `O(depth)` lookup even inside a giant enclosing class with thousands of siblings.
    #[must_use]
    pub fn place_with_parents_with_visits(
        headers: &[ScopeHeader],
        scope_parent: &[Option<usize>],
        fold_projection: &FoldProjectionIndex,
        language: SourceLanguage,
        scroll_top_vis: f64,
        visible_rows: usize,
        row_height: f32,
    ) -> (Vec<Self>, usize) {
        place_sticky_rows_with_parents_with_visits(
            headers,
            scope_parent,
            fold_projection,
            language,
            scroll_top_vis,
            visible_rows,
            row_height,
        )
    }

    /// Builds the monotonic prefix-max end-line index for `start_line`-sorted headers.
    #[must_use]
    pub fn build_prefix_max_end(headers: &[ScopeHeader]) -> Vec<usize> {
        build_scope_prefix_max_end(headers)
    }

    /// Places sticky rows in `O(log N + depth)` using a precomputed `prefix_max_end` index.
    #[must_use]
    pub fn place_indexed(
        headers: &[ScopeHeader],
        prefix_max_end: &[usize],
        fold_projection: &FoldProjectionIndex,
        language: SourceLanguage,
        scroll_top_vis: f64,
        visible_rows: usize,
        row_height: f32,
    ) -> Vec<Self> {
        place_sticky_rows_indexed(
            headers,
            prefix_max_end,
            fold_projection,
            language,
            scroll_top_vis,
            visible_rows,
            row_height,
        )
    }

    /// Places sticky rows and returns the exact number of header entries visited during the
    /// backward walk so tests can assert structural `O(depth)` termination near EOF.
    #[must_use]
    pub fn place_indexed_with_visits(
        headers: &[ScopeHeader],
        prefix_max_end: &[usize],
        fold_projection: &FoldProjectionIndex,
        language: SourceLanguage,
        scroll_top_vis: f64,
        visible_rows: usize,
        row_height: f32,
    ) -> (Vec<Self>, usize) {
        place_sticky_rows_indexed_with_visits(
            headers,
            prefix_max_end,
            fold_projection,
            language,
            scroll_top_vis,
            visible_rows,
            row_height,
        )
    }
}

/// Projects semantic scopes into fold-aware, pixel-accurate Sticky Scroll rows.
///
/// Thin wrapper for callers that do not cache `scope_parent`; hot rendering calls
/// [`place_sticky_rows_with_parents`] directly with the revision-keyed parent links stored on
/// `StickyHighlightCache`.
#[must_use]
pub fn place_sticky_rows(
    headers: &[ScopeHeader],
    fold_projection: &FoldProjectionIndex,
    language: SourceLanguage,
    scroll_top_vis: f64,
    visible_rows: usize,
    row_height: f32,
) -> Vec<PlacedStickyRow> {
    if headers.is_empty() {
        return Vec::new();
    }
    if headers.windows(2).any(|pair| {
        pair[0].start_line > pair[1].start_line
            || (pair[0].start_line == pair[1].start_line && pair[0].end_line < pair[1].end_line)
    }) {
        let mut sorted = headers.to_vec();
        sort_scope_headers_if_needed(&mut sorted);
        let parents = build_scope_parent(&sorted);
        return place_sticky_rows_with_parents(
            &sorted,
            &parents,
            fold_projection,
            language,
            scroll_top_vis,
            visible_rows,
            row_height,
        );
    }
    let parents = build_scope_parent(headers);
    place_sticky_rows_with_parents(
        headers,
        &parents,
        fold_projection,
        language,
        scroll_top_vis,
        visible_rows,
        row_height,
    )
}

/// Projects pre-sorted semantic scopes into Sticky Scroll rows in `O(log N + depth)` using
/// monotonic-stack parent links.
#[must_use]
pub fn place_sticky_rows_with_parents(
    headers: &[ScopeHeader],
    scope_parent: &[Option<usize>],
    fold_projection: &FoldProjectionIndex,
    language: SourceLanguage,
    scroll_top_vis: f64,
    visible_rows: usize,
    row_height: f32,
) -> Vec<PlacedStickyRow> {
    place_sticky_rows_with_parents_with_visits(
        headers,
        scope_parent,
        fold_projection,
        language,
        scroll_top_vis,
        visible_rows,
        row_height,
    )
    .0
}

struct ProjectedSticky<'a> {
    header: &'a ScopeHeader,
    start_vis: usize,
    end_vis: usize,
    last_sticky_vis: usize,
}

/// Converts collected candidate scopes into pinned viewport rows with smooth push-out clamping.
fn finalize_sticky_rows(
    mut projected: Vec<ProjectedSticky<'_>>,
    scroll_top_vis: f64,
    max_rows: usize,
    row_height: f32,
) -> Vec<PlacedStickyRow> {
    projected.sort_by(|left, right| {
        left.start_vis
            .cmp(&right.start_vis)
            .then_with(|| Reverse(left.end_vis).cmp(&Reverse(right.end_vis)))
            .then_with(|| left.header.level.cmp(&right.header.level))
    });
    projected.dedup_by(|right, left| right.start_vis == left.start_vis);

    let mut chain: Vec<ProjectedSticky<'_>> = Vec::new();
    let max_probe_depth = max_rows.saturating_sub(1);
    for candidate in projected {
        if candidate.start_vis as f64 >= scroll_top_vis + max_rows as f64 {
            break;
        }
        // Once the band is full, new candidates replace the outermost row and sit at `max_rows - 1`,
        // so probing at `max_rows - 1` keeps both entry and push-out synchronized with final `y_px`.
        let probe = scroll_top_vis + chain.len().min(max_probe_depth) as f64;
        if (candidate.start_vis as f64) >= probe
            || (candidate.last_sticky_vis as f64 + 1.0) <= probe
        {
            continue;
        }
        if let Some(parent) = chain.last()
            && candidate.end_vis > parent.end_vis
        {
            continue;
        }
        chain.push(candidate);
    }

    if chain.len() > max_rows {
        chain = chain.split_off(chain.len() - max_rows);
    }

    chain
        .into_iter()
        .enumerate()
        .filter_map(|(depth, item)| {
            let y_rows = (depth as f64).min(item.last_sticky_vis as f64 - scroll_top_vis);
            let y_px = (y_rows * row_height as f64) as f32;
            (y_px + row_height > 0.0).then(|| PlacedStickyRow {
                header: item.header.clone(),
                depth,
                y_px,
            })
        })
        .collect()
}

/// Core parent-linked Sticky Scroll placement returning `(rows, visited_header_count)`.
///
/// Step 1 walks backward only across headers starting inside `[min_real_line, max_real_line]`.
/// Step 2 starts at the immediately preceding header (`lower - 1`) and follows `scope_parent`
/// links upward, jumping straight past all completed sibling scopes to enclosing ancestors even
/// inside a giant root class spanning the whole file.
#[must_use]
pub fn place_sticky_rows_with_parents_with_visits(
    headers: &[ScopeHeader],
    scope_parent: &[Option<usize>],
    fold_projection: &FoldProjectionIndex,
    language: SourceLanguage,
    scroll_top_vis: f64,
    visible_rows: usize,
    row_height: f32,
) -> (Vec<PlacedStickyRow>, usize) {
    let max_rows = visible_rows
        .saturating_mul(2)
        .saturating_div(5)
        .min(STICKY_MAX_ROWS);
    if max_rows == 0
        || headers.is_empty()
        || scope_parent.len() != headers.len()
        || !scroll_top_vis.is_finite()
        || scroll_top_vis <= 0.0
        || !row_height.is_finite()
        || row_height <= 0.0
    {
        return (Vec::new(), 0);
    }

    let max_vis_line = (scroll_top_vis + max_rows as f64).ceil().max(0.0) as usize;
    let max_real_line = fold_projection.real_line_for_visible(max_vis_line);
    let min_vis_line = (scroll_top_vis.floor().max(0.0) as usize).saturating_sub(1);
    let min_real_line = fold_projection.real_line_for_visible(min_vis_line);

    let upper = headers.partition_point(|header| header.start_line <= max_real_line);
    let has_closing = scope_has_closing_delimiter(language);

    let mut visited = 0usize;
    let mut projected = Vec::new();

    // Disjoint partition: step 1 visits `[lower, upper)` where `start_line >= min_real_line`.
    let mut lower = upper;
    while lower > 0 {
        let prev = lower - 1;
        if headers[prev].start_line < min_real_line {
            break;
        }
        // Jump straight across collapsed fold interiors in O(log H) instead of scanning hidden
        // child headers one by one; `fold_start < headers[prev].start_line` ensures strict progress.
        if let Some((fold_start, _)) =
            fold_projection.enclosing_collapsed_fold(headers[prev].start_line)
        {
            visited += 1;
            lower = headers.partition_point(|header| header.start_line <= fold_start);
            continue;
        }
        lower = prev;
        visited += 1;
        if let Some(item) =
            project_sticky_header(&headers[lower], fold_projection, min_real_line, has_closing)
        {
            projected.push(item);
        }
    }

    // Step 2 begins strictly before `min_real_line`, eliminating duplicate candidate visits while
    // skipping completed siblings via monotonic-stack parent links.
    let mut cur = lower.checked_sub(1);
    while let Some(ancestor_idx) = cur {
        visited += 1;
        if let Some(item) = project_sticky_header(
            &headers[ancestor_idx],
            fold_projection,
            min_real_line,
            has_closing,
        ) {
            projected.push(item);
        }
        cur = scope_parent.get(ancestor_idx).copied().flatten();
    }

    let placed = finalize_sticky_rows(projected, scroll_top_vis, max_rows, row_height);
    (placed, visited)
}

/// Projects one candidate header into visible coordinates when it remains visible and spans past
/// `min_real_line`, keeping lifetime inference explicit without closure capture conflicts.
fn project_sticky_header<'a>(
    header: &'a ScopeHeader,
    fold_projection: &FoldProjectionIndex,
    min_real_line: usize,
    has_closing: bool,
) -> Option<ProjectedSticky<'a>> {
    if header.end_line < min_real_line {
        return None;
    }
    let start_vis = fold_projection.visible_line_for_real(header.start_line);
    if fold_projection.real_line_for_visible(start_vis) != header.start_line {
        return None;
    }
    let end_vis = fold_projection.visible_line_for_real(header.end_line);
    let last_sticky_vis = if has_closing {
        end_vis.saturating_sub(1)
    } else {
        end_vis
    };
    (last_sticky_vis > start_vis).then_some(ProjectedSticky {
        header,
        start_vis,
        end_vis,
        last_sticky_vis,
    })
}

/// Projects pre-sorted semantic scopes into Sticky Scroll rows in `O(log N + depth)`.
#[must_use]
pub fn place_sticky_rows_indexed(
    headers: &[ScopeHeader],
    prefix_max_end: &[usize],
    fold_projection: &FoldProjectionIndex,
    language: SourceLanguage,
    scroll_top_vis: f64,
    visible_rows: usize,
    row_height: f32,
) -> Vec<PlacedStickyRow> {
    place_sticky_rows_indexed_with_visits(
        headers,
        prefix_max_end,
        fold_projection,
        language,
        scroll_top_vis,
        visible_rows,
        row_height,
    )
    .0
}

/// Core indexed Sticky Scroll placement returning `(rows, visited_header_count)`.
///
/// Binary-searches `upper = partition_point(|h| h.start_line <= max_real_line)` and walks backward,
/// breaking immediately as soon as `prefix_max_end[idx] < min_real_line` so scrolling near EOF
/// never scans earlier non-overlapping scopes.
#[must_use]
pub fn place_sticky_rows_indexed_with_visits(
    headers: &[ScopeHeader],
    prefix_max_end: &[usize],
    fold_projection: &FoldProjectionIndex,
    language: SourceLanguage,
    scroll_top_vis: f64,
    visible_rows: usize,
    row_height: f32,
) -> (Vec<PlacedStickyRow>, usize) {
    let max_rows = visible_rows
        .saturating_mul(2)
        .saturating_div(5)
        .min(STICKY_MAX_ROWS);
    if max_rows == 0
        || headers.is_empty()
        || prefix_max_end.len() != headers.len()
        || !scroll_top_vis.is_finite()
        || scroll_top_vis <= 0.0
        || !row_height.is_finite()
        || row_height <= 0.0
    {
        return (Vec::new(), 0);
    }

    let max_vis_line = (scroll_top_vis + max_rows as f64).ceil().max(0.0) as usize;
    let max_real_line = fold_projection.real_line_for_visible(max_vis_line);
    let min_vis_line = (scroll_top_vis.floor().max(0.0) as usize).saturating_sub(1);
    let min_real_line = fold_projection.real_line_for_visible(min_vis_line);

    let upper = headers.partition_point(|header| header.start_line <= max_real_line);

    let has_closing = scope_has_closing_delimiter(language);

    let mut visited = 0usize;
    let mut projected = Vec::new();
    let mut idx = upper;
    while idx > 0 {
        idx -= 1;
        let Some(&max_end) = prefix_max_end.get(idx) else {
            break;
        };
        if max_end < min_real_line {
            break;
        }
        visited += 1;
        let header = &headers[idx];
        if header.end_line < min_real_line {
            continue;
        }
        let start_vis = fold_projection.visible_line_for_real(header.start_line);
        if fold_projection.real_line_for_visible(start_vis) != header.start_line {
            continue;
        }
        let end_vis = fold_projection.visible_line_for_real(header.end_line);
        let last_sticky_vis = if has_closing {
            end_vis.saturating_sub(1)
        } else {
            end_vis
        };
        if last_sticky_vis <= start_vis {
            continue;
        }
        projected.push(ProjectedSticky {
            header,
            start_vis,
            end_vis,
            last_sticky_vis,
        });
    }

    let placed = finalize_sticky_rows(projected, scroll_top_vis, max_rows, row_height);
    (placed, visited)
}

/// Synchronously shifts or prunes cached `scope_headers` after a local edit before the
/// background incremental parser returns fresh semantic scopes.
///
/// Explicit col-0 boundary flags distinguish prefix insertions (`\n` at start of a header line
/// pushes it down) and full-line deletions (`[line5_start..line6_start)` prunes line 5 while
/// shifting surviving line 6 up to line 5) from mid-line edits.
pub fn shift_scope_headers_for_edit(
    headers: &mut Vec<ScopeHeader>,
    edit_start_line: usize,
    edit_end_line: usize,
    edit_starts_at_col0: bool,
    edit_ends_at_col0: bool,
    replacement: &str,
) {
    if headers.is_empty() {
        return;
    }
    let old_end = edit_end_line.max(edit_start_line);
    let old_newlines = old_end - edit_start_line;
    let new_newlines = replacement.bytes().filter(|b| *b == b'\n').count();
    let delta = new_newlines as isize - old_newlines as isize;
    if delta == 0 && old_end == edit_start_line {
        return;
    }

    headers.retain_mut(|header| {
        if header.start_line == edit_start_line {
            if old_end > edit_start_line && edit_starts_at_col0 {
                // Full-prefix deletion/replacement starting at col 0 destroys the header line itself.
                return false;
            }
            if old_end == edit_start_line && edit_starts_at_col0 && new_newlines > 0 {
                header.start_line = shift_line_index(header.start_line, new_newlines as isize);
                header.end_line = shift_line_index(header.end_line, delta);
                header.end_line = header.end_line.max(header.start_line);
                return true;
            }
        }
        if header.start_line > edit_start_line && header.start_line < old_end {
            return false;
        }
        if header.start_line == old_end && old_end > edit_start_line {
            if edit_ends_at_col0 {
                header.start_line = shift_line_index(header.start_line, delta);
                if header.end_line >= old_end {
                    header.end_line = shift_line_index(header.end_line, delta);
                }
                header.end_line = header.end_line.max(header.start_line);
                return true;
            }
            return false;
        }
        if header.start_line > old_end {
            header.start_line = shift_line_index(header.start_line, delta);
        }
        if header.end_line >= old_end {
            header.end_line = shift_line_index(header.end_line, delta);
        } else if header.end_line > edit_start_line {
            header.end_line = edit_start_line.saturating_add(new_newlines);
        }
        header.end_line = header.end_line.max(header.start_line);
        true
    });
}

/// Applies a signed line-count delta with saturation so deletions near line 0 never wrap around.
fn shift_line_index(line: usize, delta: isize) -> usize {
    if delta >= 0 {
        line.saturating_add(delta as usize)
    } else {
        line.saturating_sub(delta.unsigned_abs())
    }
}

impl SourceSurfaceView {
    /// Returns the active top viewport inset occupied by Sticky Scroll, or `0.0` in soft-wrap mode.
    #[must_use]
    pub(super) fn effective_sticky_inset_px(&self) -> f32 {
        if self.soft_wrap_enabled() {
            0.0
        } else {
            self.sticky_overlay_height_px.max(0.0)
        }
    }

    /// Computes the cache key scoping sticky windows and highlights to the current document view.
    pub(super) fn sticky_cache_key(&self) -> (u64, u64, SourceLanguage, u64) {
        (
            self.document_epoch,
            self.document.revision(),
            self.source_language,
            self.source_window_start,
        )
    }

    /// Enforces `start_line` ordering once on publish/edit and refreshes `scope_parent` links.
    pub(super) fn rebuild_scope_index(&mut self) {
        sort_scope_headers_if_needed(&mut self.scope_headers);
        self.sticky_highlights
            .rebuild_scope_index(self.document.revision(), &self.scope_headers);
    }
}
