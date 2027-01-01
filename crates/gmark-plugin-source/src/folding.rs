// @author kongweiguang

//! Source fold projection index backed by `gmark-source-tools`.
//!
//! Keeps fold state in real document line coordinates while projecting visible rows
//! for virtualized rendering without mutating underlying document bytes.

use std::collections::{BTreeSet, HashSet};
use std::ops::Range;

use gmark_source_tools::{FoldRange, SourceLanguage, fold_ranges_in_window};

/// Single foldable source range anchored to real zero-based line coordinates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoldRegion {
    pub id: u64,
    pub kind: &'static str,
    pub byte_range: Range<u64>,
    pub start_line: usize,
    pub end_line: usize,
    pub depth: usize,
    /// Structural path used to restore fold state after formatting.
    pub structure_path: Vec<u32>,
    pub closing: Option<char>,
}

impl FoldRegion {
    /// Returns the number of hidden lines when this region is collapsed.
    #[must_use]
    pub fn hidden_line_count(&self) -> usize {
        self.end_line.saturating_sub(self.start_line)
    }

    /// Formats a compact placeholder badge rendered at the end of a collapsed opening line.
    #[must_use]
    pub fn collapsed_placeholder(&self) -> String {
        let closing = self.closing.map(|ch| format!(" {ch}")).unwrap_or_default();
        format!("…{closing} · {} lines", self.hidden_line_count())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct EffectiveFold {
    start: usize,
    end: usize,
    hidden_before: usize,
    visible_start: usize,
}

/// Tracks discovered fold regions, collapsed IDs, and bidirectional real/visible line mapping.
#[derive(Clone, Debug, Default)]
pub struct FoldProjectionIndex {
    real_line_count: usize,
    regions: Vec<FoldRegion>,
    collapsed: BTreeSet<u64>,
    effective: Vec<EffectiveFold>,
    hidden_total: usize,
    generation: u64,
    topology_generation: u64,
}

impl FoldProjectionIndex {
    /// Updates the total real line count and recomputes effective hidden line ranges.
    pub fn set_real_line_count(&mut self, real_line_count: usize) {
        if self.real_line_count != real_line_count {
            self.real_line_count = real_line_count;
            self.rebuild();
        }
    }

    /// Replaces discovered regions while preserving collapsed state by ID or structural path.
    pub fn set_regions(&mut self, real_line_count: usize, mut regions: Vec<FoldRegion>) {
        let collapsed_structure = self
            .regions
            .iter()
            .filter(|region| self.collapsed.contains(&region.id))
            .map(|region| (region.kind, region.structure_path.clone()))
            .collect::<HashSet<_>>();
        regions.sort_by_key(|region| (region.start_line, std::cmp::Reverse(region.end_line)));
        let current_ids = regions
            .iter()
            .map(|region| region.id)
            .collect::<HashSet<_>>();
        let mut next_collapsed = self
            .collapsed
            .iter()
            .filter(|id| current_ids.contains(id))
            .copied()
            .collect::<BTreeSet<_>>();
        for region in &regions {
            if collapsed_structure.contains(&(region.kind, region.structure_path.clone())) {
                next_collapsed.insert(region.id);
            }
        }
        self.collapsed = next_collapsed;
        self.real_line_count = real_line_count;
        self.regions = regions;
        self.rebuild();
    }

    /// Replaces only regions overlapping `window` (used for bounded Paged fold refreshes).
    pub fn replace_window_regions(
        &mut self,
        real_line_count: usize,
        window: Range<usize>,
        regions: Vec<FoldRegion>,
    ) {
        let mut merged = self
            .regions
            .iter()
            .filter(|region| region.end_line < window.start || region.start_line >= window.end)
            .cloned()
            .collect::<Vec<_>>();
        merged.extend(regions);
        self.set_regions(real_line_count, merged);
    }

    /// Returns a monotonic generation changed by every projection/collapse rebuild.
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns a monotonic generation incremented only when effective collapsed intervals change.
    ///
    /// Soft-wrap layout keys off this instead of [`Self::generation`] so ordinary edits that leave
    /// collapsed fold topology unchanged do not wipe measured continuation-line heights.
    #[must_use]
    pub const fn topology_generation(&self) -> u64 {
        self.topology_generation
    }

    /// Returns all known fold regions in start-line order.
    #[must_use]
    pub fn regions(&self) -> &[FoldRegion] {
        &self.regions
    }

    /// 返回从 `line` 开始的最外层折叠区间（`O(log F)` 二分查找）。
    ///
    /// 依赖 `self.regions` 始终按 `(start_line, Reverse(end_line))` 升序维护的不变量；
    /// `apply_source_edit` 仅移除重叠区间并对后续区间施加统一偏移，不破坏该排序。
    #[must_use]
    pub fn region_starting(&self, line: usize) -> Option<&FoldRegion> {
        let index = self
            .regions
            .partition_point(|region| region.start_line < line);
        self.regions
            .get(index)
            .filter(|region| region.start_line == line)
    }

    /// 返回包含 `line`（或自 `line` 开始）的最内层折叠区间。
    ///
    /// 先以 `O(log F)` 复用 [`Self::region_starting`]，未命中时仅扫描 `start_line <= line`
    /// 的前缀区间，避免遍历光标之后的全部折叠节点。
    #[must_use]
    pub fn region_at_or_enclosing(&self, line: usize) -> Option<&FoldRegion> {
        self.region_starting(line).or_else(|| {
            let prefix_end = self
                .regions
                .partition_point(|region| region.start_line <= line);
            self.regions[..prefix_end]
                .iter()
                .filter(|region| line >= region.start_line && line <= region.end_line)
                .max_by_key(|region| region.depth)
        })
    }

    /// Returns `true` if `id` is currently collapsed.
    #[must_use]
    pub fn is_collapsed(&self, id: u64) -> bool {
        self.collapsed.contains(&id)
    }

    /// Returns all currently collapsed region IDs.
    #[must_use]
    pub fn collapsed_ids(&self) -> BTreeSet<u64> {
        self.collapsed.clone()
    }

    /// Toggles collapsed state for `id`; returns `true` if `id` exists.
    pub fn toggle(&mut self, id: u64) -> bool {
        if !self.regions.iter().any(|region| region.id == id) {
            return false;
        }
        if !self.collapsed.remove(&id) {
            self.collapsed.insert(id);
        }
        self.rebuild();
        true
    }

    /// Sets collapsed state explicitly for `id`; returns `true` when state changed.
    pub fn set_collapsed(&mut self, id: u64, collapsed: bool) -> bool {
        if !self.regions.iter().any(|region| region.id == id) {
            return false;
        }
        let changed = if collapsed {
            self.collapsed.insert(id)
        } else {
            self.collapsed.remove(&id)
        };
        if changed {
            self.rebuild();
        }
        changed
    }

    /// Collapses every discovered region.
    pub fn collapse_all(&mut self) {
        self.collapsed = self.regions.iter().map(|region| region.id).collect();
        self.rebuild();
    }

    /// Expands every collapsed region.
    pub fn expand_all(&mut self) {
        self.collapsed.clear();
        self.rebuild();
    }

    /// Expands all collapsed ancestor regions hiding `line` so navigation always lands visibly.
    pub fn ensure_line_visible(&mut self, line: usize) -> bool {
        let ids = self
            .regions
            .iter()
            .filter(|region| {
                self.collapsed.contains(&region.id)
                    && line > region.start_line
                    && line <= region.end_line
            })
            .map(|region| region.id)
            .collect::<Vec<_>>();
        if ids.is_empty() {
            return false;
        }
        for id in ids {
            self.collapsed.remove(&id);
        }
        self.rebuild();
        true
    }

    /// Adjusts fold coordinates synchronously after a source edit, dropping touched regions.
    pub fn apply_source_edit(
        &mut self,
        range: Range<u64>,
        start_line: usize,
        end_line: usize,
        replacement: &str,
    ) {
        let removed_lines = end_line.saturating_sub(start_line);
        let inserted_lines = replacement.bytes().filter(|byte| *byte == b'\n').count();
        let byte_delta = replacement.len() as i128 - range.end.saturating_sub(range.start) as i128;
        let line_delta = inserted_lines as i128 - removed_lines as i128;
        let insertion = range.is_empty();
        let mut removed = BTreeSet::new();

        self.regions.retain_mut(|region| {
            let touched = if insertion {
                range.start >= region.byte_range.start && range.start <= region.byte_range.end
            } else {
                range.start < region.byte_range.end && range.end > region.byte_range.start
            };
            if touched {
                removed.insert(region.id);
                return false;
            }
            if region.byte_range.start >= range.end {
                region.byte_range.start = shift_u64(region.byte_range.start, byte_delta);
                region.byte_range.end = shift_u64(region.byte_range.end, byte_delta);
                region.start_line = shift_usize(region.start_line, line_delta);
                region.end_line = shift_usize(region.end_line, line_delta);
            }
            true
        });
        self.collapsed.retain(|id| !removed.contains(id));
        self.real_line_count = shift_usize(self.real_line_count, line_delta).max(1);
        self.rebuild();
    }

    /// Returns total visible line count after hiding collapsed interiors.
    #[must_use]
    pub fn visible_line_count(&self) -> usize {
        self.real_line_count.saturating_sub(self.hidden_total)
    }

    /// Maps a visible list row index back to its real zero-based document line index.
    #[must_use]
    pub fn real_line_for_visible(&self, visible: usize) -> usize {
        let visible = visible.min(self.visible_line_count().saturating_sub(1));
        let count = self
            .effective
            .partition_point(|fold| fold.visible_start < visible);
        let hidden = count.checked_sub(1).map_or(0, |index| {
            let fold = &self.effective[index];
            fold.hidden_before + fold.end - fold.start
        });
        visible
            .saturating_add(hidden)
            .min(self.real_line_count.saturating_sub(1))
    }

    /// Maps a real zero-based document line index into its visible list row index in `O(log F)`.
    ///
    /// `self.effective` holds strictly disjoint, start-sorted intervals, so the first interval
    /// with `end >= real` is the only interval that can contain `real`.
    #[must_use]
    pub fn visible_line_for_real(&self, real: usize) -> usize {
        let real = real.min(self.real_line_count.saturating_sub(1));
        let count = self.effective.partition_point(|fold| fold.end < real);
        if let Some(fold) = self.effective.get(count)
            && real > fold.start
            && real <= fold.end
        {
            return fold.visible_start;
        }
        let hidden = count.checked_sub(1).map_or(0, |index| {
            let fold = &self.effective[index];
            fold.hidden_before + fold.end - fold.start
        });
        real.saturating_sub(hidden)
    }

    /// Returns the enclosing collapsed interval `(start_line, end_line)` when `real` lies strictly
    /// inside a collapsed fold body, allowing candidate scans to skip hidden interiors in `O(log F)`.
    #[must_use]
    pub fn enclosing_collapsed_fold(&self, real: usize) -> Option<(usize, usize)> {
        let real = real.min(self.real_line_count.saturating_sub(1));
        let count = self.effective.partition_point(|fold| fold.end < real);
        let fold = self.effective.get(count)?;
        (real > fold.start && real <= fold.end).then_some((fold.start, fold.end))
    }

    /// Recomputes disjoint collapsed intervals, bumping `topology_generation` only when intervals change.
    fn rebuild(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        let mut next_effective = Vec::new();
        let mut outer_end = None;
        let mut hidden_before = 0_usize;
        for region in &self.regions {
            if !self.collapsed.contains(&region.id) || region.hidden_line_count() == 0 {
                continue;
            }
            if outer_end.is_some_and(|end| region.end_line <= end || region.start_line <= end) {
                continue;
            }
            next_effective.push(EffectiveFold {
                start: region.start_line,
                end: region.end_line,
                hidden_before,
                visible_start: region.start_line.saturating_sub(hidden_before),
            });
            hidden_before = hidden_before.saturating_add(region.hidden_line_count());
            outer_end = Some(region.end_line);
        }
        if self.effective != next_effective {
            self.effective = next_effective;
            self.topology_generation = self.topology_generation.wrapping_add(1);
        }
        self.hidden_total = hidden_before.min(self.real_line_count.saturating_sub(1));
    }
}

/// Discovers normalized fold regions inside a bounded source window.
#[must_use]
pub fn discover_fold_regions(
    language: SourceLanguage,
    source: &str,
    byte_base: u64,
    line_base: usize,
) -> Vec<FoldRegion> {
    fold_regions_from_ranges(fold_ranges_in_window(
        language, source, byte_base, line_base,
    ))
}

/// Converts domain `FoldRange` entries into normalized `FoldRegion`s with structural paths.
#[must_use]
pub fn fold_regions_from_ranges(ranges: Vec<FoldRange>) -> Vec<FoldRegion> {
    let mut regions = ranges
        .into_iter()
        .map(|range| FoldRegion {
            id: range.id,
            kind: range.kind.stable_name(),
            byte_range: range.byte_range.start()..range.byte_range.end(),
            start_line: range.start_line,
            end_line: range.end_line,
            depth: range.depth,
            structure_path: Vec::new(),
            closing: range.closing,
        })
        .collect::<Vec<_>>();
    normalize_regions(&mut regions);
    regions
}

fn normalize_regions(regions: &mut Vec<FoldRegion>) {
    regions.retain(|region| region.end_line > region.start_line);
    regions.sort_by_key(|region| {
        (
            region.start_line,
            std::cmp::Reverse(region.end_line),
            region.byte_range.start,
        )
    });
    regions.dedup_by(|right, left| {
        right.start_line == left.start_line
            && right.end_line == left.end_line
            && right.kind == left.kind
    });
    let mut stack = Vec::<(usize, Vec<u32>, u32)>::new();
    let mut root_ordinal = 0_u32;
    for region in regions {
        while stack
            .last()
            .is_some_and(|(end, _, _)| *end < region.end_line)
        {
            stack.pop();
        }
        let path = if let Some((_, parent_path, next_child)) = stack.last_mut() {
            let mut path = parent_path.clone();
            path.push(*next_child);
            *next_child = next_child.saturating_add(1);
            path
        } else {
            let path = vec![root_ordinal];
            root_ordinal = root_ordinal.saturating_add(1);
            path
        };
        region.depth = path.len().saturating_sub(1);
        region.structure_path = path.clone();
        region.id = stable_region_id(region.kind, region.byte_range.start, region.depth);
        stack.push((region.end_line, path, 0));
    }
}

fn stable_region_id(kind: &str, start: u64, depth: usize) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in kind
        .bytes()
        .chain(start.to_le_bytes())
        .chain(u64::try_from(depth).unwrap_or(u64::MAX).to_le_bytes())
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn shift_u64(value: u64, delta: i128) -> u64 {
    u64::try_from(value as i128 + delta).unwrap_or(if delta.is_negative() { 0 } else { u64::MAX })
}

fn shift_usize(value: usize, delta: i128) -> usize {
    usize::try_from(value as i128 + delta).unwrap_or(if delta.is_negative() {
        0
    } else {
        usize::MAX
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_region(id: u64, start: usize, end: usize) -> FoldRegion {
        FoldRegion {
            id,
            kind: "block",
            byte_range: (start as u64 * 10)..(end as u64 * 10 + 1),
            start_line: start,
            end_line: end,
            depth: 0,
            structure_path: vec![id as u32],
            closing: Some('}'),
        }
    }

    #[test]
    fn region_starting_binary_search_returns_outermost_and_respects_edits() {
        let mut index = FoldProjectionIndex::default();
        index.set_regions(
            200,
            vec![
                make_region(1, 10, 20),
                make_region(2, 10, 50),
                make_region(3, 60, 80),
                make_region(4, 120, 140),
            ],
        );
        assert_eq!(index.region_starting(0), None);
        assert_eq!(index.region_starting(10).map(|r| r.id), Some(2));
        assert_eq!(index.region_starting(11), None);
        assert_eq!(index.region_starting(60).map(|r| r.id), Some(3));
        assert_eq!(index.region_starting(120).map(|r| r.id), Some(4));
        assert_eq!(index.region_starting(199), None);

        // 在第 55 行插入 5 行后，第 60/120 行区间整体后移仍保持二分查找正确。
        index.apply_source_edit(550..550, 55, 55, "a\nb\nc\nd\ne\n");
        assert_eq!(index.region_starting(60), None);
        assert_eq!(index.region_starting(65).map(|r| r.id), Some(3));
        assert_eq!(index.region_starting(125).map(|r| r.id), Some(4));
    }
}
