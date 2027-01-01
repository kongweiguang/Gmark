// @author kongweiguang

//! GPUI-free visual projection for the structural math editor.
//!
//! The projection deliberately keeps render-only placeholders out of
//! [`MathDocument::to_latex`].  It serializes a temporary view of empty slots
//! with `\\square`, asks RaTeX to parse and lay out that view, and then maps the
//! resulting em-sized box back to stable [`MathSlot`] addresses.  The mapping
//! is intentionally source/slot oriented rather than tied to any UI toolkit.
//!
//! Geometry algorithms adapted from `packetThrower/zorite@86a52230cbc6d1cd75f4d0a635643a5c9402b021`,
//! GPL-3.0-or-later.  This module is a clean-room adaptation to Gmark's
//! `MathNode`/`MathSlot` model and does not depend on the referenced source.

#[path = "geometry_layout.rs"]
mod geometry_layout;

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use self::geometry_layout::{
    GeometryCollector, build_rendered_subtree, char_boundaries, layout_metrics,
    nearest_char_boundary,
};
use super::{MathAst, MathCursor2D, MathDocument, MathPath, MathSelection, MathSlot};

const PROJECTION_CACHE_MAX_ENTRIES: usize = 64;

#[derive(Default)]
struct ProjectionCache {
    entries: HashMap<(String, bool), (MathVisualProjection, u64)>,
    clock: u64,
}

impl ProjectionCache {
    fn get(&mut self, source: &str, is_structured: bool) -> Option<MathVisualProjection> {
        let next_clock = self.clock.wrapping_add(1).max(1);
        let key = (source.to_owned(), is_structured);
        let (projection, stamp) = self.entries.get_mut(&key)?;
        self.clock = next_clock;
        *stamp = next_clock;
        Some(projection.clone())
    }

    fn insert(&mut self, source: String, is_structured: bool, projection: MathVisualProjection) {
        let next_clock = self.clock.wrapping_add(1).max(1);
        self.clock = next_clock;
        self.entries
            .insert((source, is_structured), (projection, next_clock));
        if self.entries.len() > PROJECTION_CACHE_MAX_ENTRIES
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, stamp))| *stamp)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest);
        }
    }
}

static PROJECTION_CACHE: LazyLock<Mutex<ProjectionCache>> =
    LazyLock::new(|| Mutex::new(ProjectionCache::default()));

fn lock_projection_cache() -> std::sync::MutexGuard<'static, ProjectionCache> {
    match PROJECTION_CACHE.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// A rectangle in em units.  The origin is the top-left of the laid-out
/// formula and y grows downwards.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MathRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl MathRect {
    #[must_use]
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    #[must_use]
    pub const fn width(self) -> f64 {
        self.w
    }

    #[must_use]
    pub const fn height(self) -> f64 {
        self.h
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    #[must_use]
    pub const fn right(self) -> f64 {
        self.x + self.w
    }

    #[must_use]
    pub const fn bottom(self) -> f64 {
        self.y + self.h
    }

    #[must_use]
    pub fn contains(self, x: f64, y: f64) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
    }

    #[must_use]
    pub fn union(self, other: Self) -> Self {
        let left = self.x.min(other.x);
        let top = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Self::new(left, top, right - left, bottom - top)
    }
}

/// Geometry assigned to one editable slot.
#[derive(Clone, Debug, PartialEq)]
pub struct MathSlotGeometry {
    pub slot: MathSlot,
    pub rect: MathRect,
}

/// A hit-test result carrying the slot, local UTF-8 byte offset and slot rect.
#[derive(Clone, Debug, PartialEq)]
pub struct MathHitTarget {
    pub slot: MathSlot,
    pub offset: usize,
    pub rect: MathRect,
}

impl MathHitTarget {
    #[must_use]
    pub fn cursor(&self) -> MathCursor2D {
        MathCursor2D::new(self.slot.clone(), self.offset)
    }

    #[must_use]
    pub fn path(&self) -> &MathPath {
        self.slot.path()
    }

    #[must_use]
    pub fn slot(&self) -> &MathSlot {
        &self.slot
    }

    #[must_use]
    pub const fn offset(&self) -> usize {
        self.offset
    }

    #[must_use]
    pub const fn rect(&self) -> MathRect {
        self.rect
    }
}

/// The GPUI-free geometry snapshot for a formula.
#[derive(Clone, Debug, PartialEq)]
pub struct MathVisualGeometry {
    bounds: MathRect,
    slots: Vec<MathSlotGeometry>,
    slot_boundaries: Vec<(MathSlot, Vec<usize>)>,
    structural_rects: Vec<(MathPath, MathRect)>,
}

impl MathVisualGeometry {
    #[must_use]
    pub fn from_document(document: &MathDocument) -> Self {
        MathVisualProjection::new(document).geometry
    }

    #[must_use]
    pub fn bounds(&self) -> MathRect {
        self.bounds
    }

    #[must_use]
    pub fn rect(&self) -> MathRect {
        self.bounds
    }

    #[must_use]
    pub fn slots(&self) -> &[MathSlotGeometry] {
        &self.slots
    }

    #[must_use]
    pub fn slot_rects(&self) -> &[MathSlotGeometry] {
        self.slots()
    }

    #[must_use]
    pub fn slot_rect(&self, slot: &MathSlot) -> Option<MathRect> {
        self.slots
            .iter()
            .find(|candidate| &candidate.slot == slot)
            .map(|candidate| candidate.rect)
    }

    #[must_use]
    pub fn caret_rect(&self, cursor: &MathCursor2D) -> Option<MathRect> {
        let rect = self.slot_rect(cursor.slot())?;
        let boundaries = self
            .slot_boundaries
            .iter()
            .find(|(slot, _)| slot == cursor.slot())
            .map_or_else(
                || vec![0, cursor.offset()],
                |(_, boundaries)| boundaries.clone(),
            );
        let len = boundaries.last().copied().unwrap_or(0);
        let offset = nearest_char_boundary(&boundaries, cursor.offset().min(len));
        let x = if len == 0 {
            rect.x + rect.w / 2.0
        } else {
            rect.x + rect.w * (offset as f64 / len as f64)
        };
        Some(MathRect::new(x, rect.y, 0.0, rect.h.max(0.12)))
    }

    /// Return the visual span of a range selection.  Structural selections
    /// resolve to the selected node's full rectangle.
    #[must_use]
    pub fn selection_rect(&self, selection: &MathSelection) -> Option<MathRect> {
        if let Some(path) = selection.structural_path() {
            return self
                .structural_rects
                .iter()
                .find(|(candidate, _)| candidate == path)
                .map(|(_, rect)| *rect);
        }
        let start = selection.anchor();
        let end = selection.focus();
        if start.slot() != end.slot() {
            return None;
        }
        let first = self.caret_rect(start)?;
        let last = self.caret_rect(end)?;
        Some(MathRect::new(
            first.x.min(last.x),
            first.y,
            (first.x - last.x).abs().max(0.02),
            first.h.max(last.h),
        ))
    }

    /// Hit-test in em coordinates, preferring the smallest (deepest) slot
    /// rectangle that contains the point.
    #[must_use]
    pub fn hit_test(&self, x: f64, y: f64) -> Option<MathHitTarget> {
        let candidate = self
            .slots
            .iter()
            .filter(|slot| slot.rect.contains(x, y))
            .min_by(|left, right| {
                let left_area = left.rect.w * left.rect.h;
                let right_area = right.rect.w * right.rect.h;
                left_area
                    .partial_cmp(&right_area)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })?;
        let boundaries = self
            .slot_boundaries
            .iter()
            .find(|(slot, _)| slot == &candidate.slot)
            .map_or_else(|| vec![0], |(_, boundaries)| boundaries.clone());
        let len = boundaries.last().copied().unwrap_or(0);
        let offset = if len == 0 || candidate.rect.w <= f64::EPSILON {
            0
        } else {
            let fraction = ((x - candidate.rect.x) / candidate.rect.w).clamp(0.0, 1.0);
            nearest_char_boundary(&boundaries, (fraction * len as f64).round() as usize)
        };
        Some(MathHitTarget {
            slot: candidate.slot.clone(),
            offset,
            rect: candidate.rect,
        })
    }

    /// Hit-test in em coordinates and resolve directly to a [`MathCursor2D`].
    /// Falls back to the nearest editable slot when clicking near padding/margins.
    #[must_use]
    pub fn hit_test_cursor(&self, x: f64, y: f64) -> Option<MathCursor2D> {
        if let Some(hit) = self.hit_test(x, y) {
            return Some(hit.cursor());
        }
        let candidate = self.slots.iter().min_by(|left, right| {
            let left_dist = rect_distance_sq(left.rect, x, y);
            let right_dist = rect_distance_sq(right.rect, x, y);
            left_dist
                .partial_cmp(&right_dist)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    (left.rect.w * left.rect.h)
                        .partial_cmp(&(right.rect.w * right.rect.h))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        })?;
        let boundaries = self
            .slot_boundaries
            .iter()
            .find(|(slot, _)| slot == &candidate.slot)
            .map_or_else(|| vec![0], |(_, boundaries)| boundaries.clone());
        let len = boundaries.last().copied().unwrap_or(0);
        let offset = if len == 0 || candidate.rect.w <= f64::EPSILON {
            0
        } else {
            let fraction = ((x - candidate.rect.x) / candidate.rect.w).clamp(0.0, 1.0);
            nearest_char_boundary(&boundaries, (fraction * len as f64).round() as usize)
        };
        Some(MathCursor2D::new(candidate.slot.clone(), offset))
    }

    #[must_use]
    pub fn caret(&self, cursor: &MathCursor2D) -> Option<MathRect> {
        self.caret_rect(cursor)
    }

    #[must_use]
    pub fn selection(&self, selection: &MathSelection) -> Option<MathRect> {
        self.selection_rect(selection)
    }

    #[must_use]
    pub fn hit(&self, x: f64, y: f64) -> Option<MathHitTarget> {
        self.hit_test(x, y)
    }
}

/// Render projection and geometry for a [`MathDocument`].
#[derive(Clone, Debug, PartialEq)]
pub struct MathVisualProjection {
    source: String,
    render_source: String,
    geometry: MathVisualGeometry,
    width: f64,
    height: f64,
    depth: f64,
}

impl MathVisualProjection {
    #[must_use]
    pub fn new(document: &MathDocument) -> Self {
        let source = document.to_latex();
        let is_structured = document.ast().is_some();
        if let Some(cached) = lock_projection_cache().get(&source, is_structured) {
            return cached;
        }
        let projection = if let Some(ast) = document.ast() {
            let rendered = build_rendered_subtree(ast.root(), true);
            let (width, height, depth) = rendered
                .metrics
                .unwrap_or_else(|| layout_metrics(&rendered.render_latex));
            let bounds = MathRect::new(0.0, 0.0, width.max(0.25), (height + depth).max(0.25));
            let mut collector = GeometryCollector {
                ast,
                canonical_source: &source,
                slots: Vec::new(),
                slot_boundaries: Vec::new(),
                structural_rects: Vec::new(),
            };
            collector.collect(ast.root(), &rendered, &MathPath::root(), bounds);
            Self {
                source: source.clone(),
                render_source: rendered.render_latex,
                geometry: MathVisualGeometry {
                    bounds,
                    slots: collector.slots,
                    slot_boundaries: collector.slot_boundaries,
                    structural_rects: collector.structural_rects,
                },
                width,
                height,
                depth,
            }
        } else {
            // An opaque document has no structural slots. Keeping the source
            // visible is more useful than replacing it with a placeholder.
            let (width, height, depth) = layout_metrics(&source);
            let bounds = MathRect::new(0.0, 0.0, width.max(0.25), (height + depth).max(0.25));
            let slot = MathSlot::root();
            Self {
                source: source.clone(),
                render_source: source.clone(),
                geometry: MathVisualGeometry {
                    bounds,
                    slots: vec![MathSlotGeometry {
                        slot: slot.clone(),
                        rect: bounds,
                    }],
                    slot_boundaries: vec![(slot, char_boundaries(&source))],
                    structural_rects: vec![(MathPath::root(), bounds)],
                },
                width,
                height,
                depth,
            }
        };
        lock_projection_cache().insert(source, is_structured, projection.clone());
        projection
    }

    #[must_use]
    pub fn from_document(document: &MathDocument) -> Self {
        Self::new(document)
    }

    #[must_use]
    pub fn from_ast(ast: &MathAst) -> Self {
        Self::new(&MathDocument::Structured(ast.clone()))
    }

    #[must_use]
    pub fn project(document: &MathDocument) -> Self {
        Self::new(document)
    }

    #[must_use]
    pub fn from_latex(latex: impl Into<String>) -> Self {
        Self::new(&MathDocument::parse(latex))
    }

    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Temporary source passed to RaTeX.  It may contain render-only
    /// `\\square` placeholders for empty editable slots.
    #[must_use]
    pub fn render_latex(&self) -> &str {
        &self.render_source
    }

    #[must_use]
    pub fn render_source(&self) -> &str {
        self.render_latex()
    }

    #[must_use]
    pub fn to_latex(&self) -> &str {
        self.source()
    }

    #[must_use]
    pub fn geometry(&self) -> &MathVisualGeometry {
        &self.geometry
    }

    #[must_use]
    pub fn visual_geometry(&self) -> &MathVisualGeometry {
        self.geometry()
    }

    #[must_use]
    pub fn width(&self) -> f64 {
        self.width
    }

    #[must_use]
    pub fn height(&self) -> f64 {
        self.height
    }

    #[must_use]
    pub fn depth(&self) -> f64 {
        self.depth
    }

    #[must_use]
    pub fn caret_rect(&self, cursor: &MathCursor2D) -> Option<MathRect> {
        self.geometry.caret_rect(cursor)
    }

    #[must_use]
    pub fn selection_rect(&self, selection: &MathSelection) -> Option<MathRect> {
        self.geometry.selection_rect(selection)
    }

    #[must_use]
    pub fn hit_test(&self, x: f64, y: f64) -> Option<MathHitTarget> {
        self.geometry.hit_test(x, y)
    }

    /// Hit-test in em coordinates and return the resolved 2D cursor.
    #[must_use]
    pub fn hit_test_cursor(&self, x: f64, y: f64) -> Option<MathCursor2D> {
        self.geometry.hit_test_cursor(x, y)
    }

    #[must_use]
    pub fn caret(&self, cursor: &MathCursor2D) -> Option<MathRect> {
        self.caret_rect(cursor)
    }

    #[must_use]
    pub fn selection(&self, selection: &MathSelection) -> Option<MathRect> {
        self.selection_rect(selection)
    }

    #[must_use]
    pub fn hit(&self, x: f64, y: f64) -> Option<MathHitTarget> {
        self.hit_test(x, y)
    }
}

fn rect_distance_sq(rect: MathRect, x: f64, y: f64) -> f64 {
    let dx = if x < rect.x {
        rect.x - x
    } else if x > rect.right() {
        x - rect.right()
    } else {
        0.0
    };
    let dy = if y < rect.y {
        rect.y - y
    } else if y > rect.bottom() {
        y - rect.bottom()
    } else {
        0.0
    };
    dx * dx + dy * dy
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_projection_reuses_memoized_layout_and_matches_geometry() {
        let doc = MathDocument::parse(r"\frac{a+b}{c+d}+\sqrt[3]{x^2+y_1}");
        let first = MathVisualProjection::from_document(&doc);
        let calls_after_first = geometry_layout::rate_layout_call_count();
        let second = MathVisualProjection::from_document(&doc);
        let calls_after_second = geometry_layout::rate_layout_call_count();
        assert_eq!(first, second);
        assert_eq!(
            calls_after_first, calls_after_second,
            "second projection should hit memo cache without calling RaTeX"
        );
    }

    #[test]
    fn structured_and_opaque_projections_do_not_collide_in_cache() {
        let latex = r"a+\frac{b}{c}";
        let structured = MathVisualProjection::from_document(&MathDocument::parse(latex));
        let opaque = MathVisualProjection::from_document(&MathDocument::opaque(latex));
        assert!(structured.geometry().slots().len() > opaque.geometry().slots().len());
    }
}
