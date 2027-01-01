// @author kongweiguang

use super::UndoSelectionSnapshot;
use gmark_markdown::{VisibleTextProjection, VisibleTextSegment};

/// Caches only the navigation mapping between source text and spelling text; edit replacement ranges are still decided by the existing block/source transactions.
pub struct SourceSpellingMap {
    source: String,
    canonical: String,
    source_projection: VisibleTextProjection,
    canonical_projection: VisibleTextProjection,
    common_prefix: usize,
    common_suffix: usize,
}

impl SourceSpellingMap {
    /// Semantic text must match exactly; unpublished edits or differing parse results must not be treated as spelling differences.
    pub fn new(source: String, canonical: String) -> Self {
        let source_projection = gmark_markdown::parse_markdown(&source).visible_text_projection();
        let canonical_projection =
            gmark_markdown::parse_markdown(&canonical).visible_text_projection();
        let common_prefix = source
            .chars()
            .zip(canonical.chars())
            .take_while(|(left, right)| left == right)
            .map(|(ch, _)| ch.len_utf8())
            .sum();
        let common_suffix = source[common_prefix..]
            .chars()
            .rev()
            .zip(canonical[common_prefix..].chars().rev())
            .take_while(|(left, right)| left == right)
            .map(|(ch, _)| ch.len_utf8())
            .sum();
        Self {
            source,
            canonical,
            source_projection,
            canonical_projection,
            common_prefix,
            common_suffix,
        }
    }

    /// Identical syntax gaps also preserve offsets; for example, jumping to just before the `#` of a heading line must not land at the end of the previous paragraph.
    fn unchanged_gap_offset(
        from: &str,
        from_projection: &VisibleTextProjection,
        to: &str,
        to_projection: &VisibleTextProjection,
        offset: usize,
    ) -> Option<usize> {
        let before = from_projection
            .segments
            .iter()
            .filter_map(|segment| {
                let source = Self::segment_source_range(from, from_projection, segment)?;
                (source.end <= offset).then_some((source.end, segment.visible.end))
            })
            .max_by_key(|(source, _)| *source)?;
        let after = from_projection
            .segments
            .iter()
            .filter_map(|segment| {
                let source = Self::segment_source_range(from, from_projection, segment)?;
                (offset <= source.start).then_some((source.start, segment.visible.start))
            })
            .min_by_key(|(source, _)| *source)?;
        let target_start = Self::source_offset(to, to_projection, before.1);
        let target_end = Self::source_offset(to, to_projection, after.1);
        (from.get(before.0..after.0)? == to.get(target_start..target_end)?)
            .then_some(target_start + offset.saturating_sub(before.0))
    }

    /// Exact fragments map byte-for-byte; code wrappers may be stripped, while derived fragments such as entities keep only their full boundaries.
    fn segment_source_range(
        spelling: &str,
        projection: &VisibleTextProjection,
        segment: &VisibleTextSegment,
    ) -> Option<std::ops::Range<usize>> {
        let source = segment.source?;
        let raw = spelling.get(source.start..source.end)?;
        let visible = projection.text.get(segment.visible.clone())?;
        if raw == visible {
            return Some(source.start..source.end);
        }
        let relative = raw.find(visible)?;
        if raw[relative + visible.len()..].contains(visible) {
            return None;
        }
        Some(source.start + relative..source.start + relative + visible.len())
    }

    /// Selection endpoints align to their owning text fragment; syntax gaps use the nearest boundary so adjacent visible characters are not swallowed.
    fn visible_offset(spelling: &str, projection: &VisibleTextProjection, offset: usize) -> usize {
        projection
            .segments
            .iter()
            .filter_map(|segment| {
                let source = Self::segment_source_range(spelling, projection, segment)
                    .or_else(|| segment.source.map(|source| source.start..source.end))?;
                let distance = source
                    .start
                    .saturating_sub(offset)
                    .max(offset.saturating_sub(source.end));
                let visible = if source.len() == segment.visible.len() {
                    segment.visible.start + offset.saturating_sub(source.start).min(source.len())
                } else if offset <= source.start {
                    segment.visible.start
                } else {
                    segment.visible.end
                };
                Some((distance, visible))
            })
            .min_by_key(|(distance, _)| *distance)
            .map_or(0, |(_, visible)| visible)
    }

    /// The same text boundary may belong to two formats; prefer the exact boundary of the visible fragment instead of splitting Unicode proportionally.
    fn source_offset(spelling: &str, projection: &VisibleTextProjection, offset: usize) -> usize {
        projection
            .segments
            .iter()
            .filter_map(|segment| {
                let source = Self::segment_source_range(spelling, projection, segment)
                    .or_else(|| segment.source.map(|source| source.start..source.end))?;
                let distance = segment
                    .visible
                    .start
                    .saturating_sub(offset)
                    .max(offset.saturating_sub(segment.visible.end));
                let mapped = if source.len() == segment.visible.len() {
                    source.start
                        + offset
                            .saturating_sub(segment.visible.start)
                            .min(source.len())
                } else if offset <= segment.visible.start {
                    source.start
                } else {
                    source.end
                };
                Some((distance, mapped))
            })
            .min_by_key(|(distance, _)| *distance)
            .map_or(0, |(_, mapped)| mapped)
    }

    /// Both endpoints map independently and direction is preserved; this snapshot only restores navigation/history and does not authorize direct replacement of derived text.
    pub fn map(&self, snapshot: UndoSelectionSnapshot, to_source: bool) -> UndoSelectionSnapshot {
        if self.source_projection.text != self.canonical_projection.text {
            return snapshot;
        }
        let (from, from_projection, to, to_projection) = if to_source {
            (
                &self.canonical,
                &self.canonical_projection,
                &self.source,
                &self.source_projection,
            )
        } else {
            (
                &self.source,
                &self.source_projection,
                &self.canonical,
                &self.canonical_projection,
            )
        };
        let map_offset = |offset| {
            if offset <= self.common_prefix {
                return offset;
            }
            if offset >= from.len() {
                return to.len();
            }
            if offset >= from.len().saturating_sub(self.common_suffix) {
                return to.len() - (from.len() - offset);
            }
            if let Some(mapped) =
                Self::unchanged_gap_offset(from, from_projection, to, to_projection, offset)
            {
                return mapped;
            }
            let visible = Self::visible_offset(from, from_projection, offset);
            let mut mapped = Self::source_offset(to, to_projection, visible).min(to.len());
            while mapped > 0 && !to.is_char_boundary(mapped) {
                mapped -= 1;
            }
            mapped
        };
        let range = snapshot.range();
        let start = map_offset(range.start);
        let end = map_offset(range.end);
        UndoSelectionSnapshot::from_range(start.min(end)..start.max(end), snapshot.reversed())
    }
}
