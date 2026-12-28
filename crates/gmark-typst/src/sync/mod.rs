// @author kongweiguang

//! Bidirectional Typst source/preview synchronization engine.
//!
//! Encapsulates forward (`jump_from_cursor`) and reverse (`jump_from_click`) sync over a
//! retained [`CompiledTypstDoc`] snapshot so preview interactions stay decoupled from upstream
//! `typst-ide` heuristics while preserving exact coordinate transforms, outline filtering, and
//! cached O(1) span lookup.

mod forward;
mod reverse;

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use typst::World as _;
use typst::WorldExt as _;
use typst::foundations::NativeElement;
use typst::introspection::Introspector as _;
use typst::layout::{Abs, Point, Transform};
use typst::model::{HeadingElem, OutlineElem};
use typst::syntax::{FileId, LinkedNode, Span};

use self::forward::{
    AnchorCollector, build_span_ranges, collect_candidate_spans, pick_best_line_anchor,
    pick_best_span_anchor, pick_nearest_anchor,
};
use self::reverse::jump_from_click_ignoring_links;
use crate::compiler::{CompiledTypstDoc, TypstPreviewLocation, TypstSourceLocation};
use crate::world::CompiledWorldSnapshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum AnchorKind {
    Text = 0,
    Visual = 1,
    Tag = 2,
}

#[derive(Clone, Debug)]
pub(super) struct RenderedAnchor {
    pub(super) page_index: usize,
    pub(super) x_pt: f32,
    pub(super) y_pt: f32,
    pub(super) end_x_pt: f32,
    pub(super) end_y_pt: f32,
    pub(super) span: Span,
    pub(super) span_range: Range<usize>,
    pub(super) anchor_byte: usize,
    pub(super) end_byte: usize,
    pub(super) kind: AnchorKind,
    pub(super) in_outline: bool,
}

impl RenderedAnchor {
    /// Projects `clamped` onto this anchor, linearly interpolating across collapsed text runs.
    fn to_location(&self, clamped: usize) -> TypstPreviewLocation {
        if self.kind == AnchorKind::Text && self.end_byte > self.anchor_byte {
            let offset = clamped.clamp(self.anchor_byte, self.end_byte) - self.anchor_byte;
            let t = offset as f32 / (self.end_byte - self.anchor_byte) as f32;
            let x_pt = self.x_pt + (self.end_x_pt - self.x_pt) * t;
            let y_pt = self.y_pt + (self.end_y_pt - self.y_pt) * t;
            to_preview_location(self.page_index, x_pt, y_pt)
        } else {
            to_preview_location(self.page_index, self.x_pt, self.y_pt)
        }
    }

    /// Distance from `clamped` to this anchor's covered byte interval `[anchor_byte, end_byte]`.
    pub(super) fn byte_distance(&self, clamped: usize) -> usize {
        if clamped < self.anchor_byte {
            self.anchor_byte - clamped
        } else {
            clamped.saturating_sub(self.end_byte)
        }
    }
}

#[derive(Clone, Debug)]
struct HeadingEntry {
    range: Range<usize>,
    end_line_byte: usize,
    page_index: usize,
    x_pt: f32,
    y_pt: f32,
}

/// Immutable per-compile index powering repeated `jump_from_cursor` queries without re-scanning
/// rendered frames or allocating `LinkedNode` wrappers per glyph.
pub(crate) struct SyncIndex {
    anchors: Vec<RenderedAnchor>,
    pub(super) by_span: HashMap<Span, Vec<usize>>,
    outline_spans: Vec<Range<usize>>,
    headings: Vec<HeadingEntry>,
    has_non_outline_anchor: bool,
}

impl SyncIndex {
    /// Builds the sync index in a single DFS over `source.root()` plus one pass over page frames.
    fn build(doc: &CompiledTypstDoc) -> Self {
        let snapshot = doc.snapshot();
        let source = snapshot.main_source();
        let main_id = source.id();
        let paged_doc = doc.paged_document();
        let page_count = paged_doc.pages().len();

        let span_ranges = build_span_ranges(source.root(), main_id);
        let fallback_ranges: RefCell<HashMap<Span, Option<Range<usize>>>> =
            RefCell::new(HashMap::new());
        let resolve_span_range = |span: Span| -> Option<Range<usize>> {
            if span.id() != Some(main_id) {
                return None;
            }
            if let Some(range) = span_ranges.get(&span) {
                return Some(range.clone());
            }
            if let Some(cached) = fallback_ranges.borrow().get(&span) {
                return cached.clone();
            }
            let resolved = snapshot.range(span);
            fallback_ranges.borrow_mut().insert(span, resolved.clone());
            resolved
        };

        let mut collector = AnchorCollector {
            main_id,
            resolve_span_range: &resolve_span_range,
            outline_stack: Vec::new(),
            anchors: Vec::new(),
            by_span: HashMap::new(),
            has_non_outline_anchor: false,
        };
        for (page_index, page) in paged_doc.pages().iter().enumerate() {
            collector.visit_frame(page_index, &page.frame, Transform::identity());
        }

        let anchors = collector.anchors;
        let by_span = collector.by_span;
        let has_non_outline_anchor = collector.has_non_outline_anchor;

        let introspector = paged_doc.introspector();
        let outline_spans: Vec<Range<usize>> = introspector
            .query(&OutlineElem::ELEM.select())
            .iter()
            .filter_map(|elem| resolve_span_range(elem.span()))
            .collect();

        // Bucket non-outline text anchors by page so heading centering stays linear even on large docs.
        let mut text_anchors_by_page: Vec<Vec<usize>> = vec![Vec::new(); page_count];
        for (idx, anchor) in anchors.iter().enumerate() {
            if anchor.kind == AnchorKind::Text
                && !anchor.in_outline
                && anchor.page_index < page_count
            {
                text_anchors_by_page[anchor.page_index].push(idx);
            }
        }

        let text = source.text();
        let mut headings = Vec::new();
        for elem in introspector.query(&HeadingElem::ELEM.select()).iter() {
            let Some(range) = resolve_span_range(elem.span()) else {
                continue;
            };
            // Exclude synthesized headings inside `#outline()` (e.g., auto-generated "Contents" title).
            if outline_spans
                .iter()
                .any(|out| range.start >= out.start && range.end <= out.end)
            {
                continue;
            }
            let Some(loc) = elem.location() else {
                continue;
            };
            let Some(pos) = introspector.position(loc) else {
                continue;
            };
            let page_index = pos.page.get().saturating_sub(1);
            if page_index >= page_count {
                continue;
            }
            let visual_y_pt = text_anchors_by_page[page_index]
                .iter()
                .map(|&idx| &anchors[idx])
                .find(|a| {
                    (a.span_range.start >= range.start && a.span_range.end <= range.end)
                        || (a.anchor_byte >= range.start && a.anchor_byte < range.end)
                })
                .map(|a| a.y_pt)
                .unwrap_or_else(|| sanitize_coord(pos.point.y.to_pt() + 7.0));
            let end_line_byte = trim_trailing_newline_byte(text, &range);
            headings.push(HeadingEntry {
                range,
                end_line_byte,
                page_index,
                x_pt: sanitize_coord(pos.point.x.to_pt()),
                y_pt: visual_y_pt,
            });
        }

        Self {
            anchors,
            by_span,
            outline_spans,
            headings,
            has_non_outline_anchor,
        }
    }
}

/// Resolves a UTF-8 byte offset in the active main Typst source to a rendered preview location.
///
/// Clamps out-of-range or mid-codepoint offsets backward onto a valid UTF-8 boundary, builds and
/// caches a [`SyncIndex`] lazily on `doc`, then resolves through four ordered tiers:
/// 1. Authoritative body heading position (exact span containment across all headings before
///    same-line fallback, excluding synthesized `#outline()` titles).
/// 2. O(1) AST leaf and line-bounded ancestor span match against collapsed rendered anchors.
/// 3. Same-line rendered anchor match (requiring anchor origin inside the line for `Tag` items
///    so multi-page containers never hijack interior blank lines or comments).
/// 4. Nearest preceding/following rendered anchor fallback favoring earliest page on ties.
#[must_use]
pub fn jump_from_cursor(
    doc: &CompiledTypstDoc,
    byte_offset: usize,
) -> Option<TypstPreviewLocation> {
    let paged_doc = doc.paged_document();
    if paged_doc.pages().is_empty() {
        return None;
    }

    let snapshot = doc.snapshot();
    let source = snapshot.main_source();
    let text = source.text();
    let clamped = clamp_to_char_boundary(text, byte_offset);
    let lines = source.lines();
    let cursor_line = lines.byte_to_line(clamped);
    let cursor_line_range = cursor_line.and_then(|cl| lines.line_to_range(cl));

    let index = doc
        .sync_index
        .get_or_init(|| Arc::new(SyncIndex::build(doc)));

    let cursor_in_outline = index
        .outline_spans
        .iter()
        .any(|range| clamped >= range.start && clamped <= range.end);

    // Tier 1: check exact span containment across all headings first so same-line headings
    // (`#heading[A]; #heading[B]`) never get hijacked by the first heading on the line.
    if let Some(heading) = index
        .headings
        .iter()
        .filter(|h| clamped >= h.range.start && clamped <= h.range.end)
        .min_by_key(|h| h.range.len())
    {
        return Some(to_preview_location(
            heading.page_index,
            heading.x_pt,
            heading.y_pt,
        ));
    }
    if !cursor_in_outline
        && let Some(cl) = cursor_line
        && let Some(heading) = index.headings.iter().find(|h| {
            match (
                lines.byte_to_line(h.range.start),
                lines.byte_to_line(h.end_line_byte),
            ) {
                (Some(sl), Some(el)) => cl >= sl && cl <= el,
                _ => false,
            }
        })
    {
        return Some(to_preview_location(
            heading.page_index,
            heading.x_pt,
            heading.y_pt,
        ));
    }

    if index.anchors.is_empty() {
        return None;
    }

    // Tier 2: O(1) span lookup over non-trivia leaves and line-bounded ancestors.
    let root = LinkedNode::new(source.root());
    for candidate_span in collect_candidate_spans(&root, clamped, cursor_line_range.as_ref()) {
        if let Some(anchor) =
            pick_best_span_anchor(index, candidate_span, clamped, cursor_in_outline)
        {
            return Some(anchor.to_location(clamped));
        }
    }

    // Tier 3: same-line rendered anchor match.
    if let Some(line_range) = cursor_line_range.as_ref()
        && let Some(anchor) = pick_best_line_anchor(
            &index.anchors,
            line_range,
            text.len(),
            clamped,
            cursor_in_outline,
        )
    {
        return Some(anchor.to_location(clamped));
    }

    // Tier 4: nearest preceding/following rendered anchor fallback.
    pick_nearest_anchor(
        &index.anchors,
        index.has_non_outline_anchor,
        text,
        clamped,
        cursor_line,
        lines,
        cursor_in_outline,
    )
    .map(|anchor| anchor.to_location(clamped))
}

/// Resolves a click at `(x_pt, y_pt)` on `page_index` back to a source location.
///
/// Traverses the page frame directly without `FrameItem::Link` overlays (avoiding redundant
/// double traversal through `typst_ide::jump_from_click`), probes the exact click point plus a
/// deduplicated small neighborhood for glyph edges and tall heading descenders, and resolves
/// `#outline()` entry components consistently to the target heading (or `#outline()` itself).
#[must_use]
pub fn jump_from_click(
    doc: &CompiledTypstDoc,
    page_index: usize,
    x_pt: f32,
    y_pt: f32,
) -> Option<TypstSourceLocation> {
    let page_item = doc.paged_document().pages().get(page_index)?;
    if !x_pt.is_finite() || !y_pt.is_finite() || x_pt < 0.0 || y_pt < 0.0 {
        return None;
    }
    let snapshot = doc.snapshot();
    let main_id = snapshot.main_source().id();
    let primary_x = f64::from(x_pt);
    let primary_y = f64::from(y_pt);

    // Exact click first, then ±3pt neighborhood plus upward shift for tall heading descenders.
    let offsets = [
        (0.0_f64, 0.0_f64),
        (0.0, -3.0),
        (0.0, 3.0),
        (-3.0, 0.0),
        (3.0, 0.0),
        (0.0, -6.0),
    ];
    let mut seen = [(f64::NAN, f64::NAN); 6];
    let mut seen_len = 0_usize;
    for (dx, dy) in offsets {
        let px = (primary_x + dx).max(0.0);
        let py = (primary_y + dy).max(0.0);
        if seen[..seen_len]
            .iter()
            .any(|&(sx, sy)| sx == px && sy == py)
        {
            continue;
        }
        seen[seen_len] = (px, py);
        seen_len += 1;

        let point = Point::new(Abs::pt(px), Abs::pt(py));
        if let Some((file_id, offset)) =
            jump_from_click_ignoring_links(snapshot, main_id, &page_item.frame, point)
            && let Some(location) = resolve_source_location(snapshot, file_id, offset)
        {
            return Some(location);
        }
    }
    None
}

/// Converts a `(file_id, byte_offset)` pair into a UI-neutral [`TypstSourceLocation`].
///
/// Snaps `byte_offset` backward onto a valid UTF-8 character boundary before line/column lookup
/// so text transforms that alter byte length (such as `#upper[ß]`) never yield invalid offsets.
fn resolve_source_location(
    snapshot: &CompiledWorldSnapshot,
    file_id: FileId,
    byte_offset: usize,
) -> Option<TypstSourceLocation> {
    let source = snapshot.source(file_id).ok()?;
    let clamped = clamp_to_char_boundary(source.text(), byte_offset);
    let (line_idx, col_idx) = source.lines().byte_to_line_column(clamped)?;
    Some(TypstSourceLocation {
        path: snapshot.display_path(file_id),
        is_main_file: snapshot.is_main_file(file_id),
        byte_offset: clamped,
        line: line_idx + 1,
        col: col_idx + 1,
    })
}

pub(super) fn clamp_to_char_boundary(text: &str, byte_offset: usize) -> usize {
    let mut clamped = byte_offset.min(text.len());
    while clamped > 0 && !text.is_char_boundary(clamped) {
        clamped -= 1;
    }
    clamped
}

pub(super) fn trim_trailing_newline_byte(text: &str, range: &Range<usize>) -> usize {
    let bytes = text.as_bytes();
    let mut end = range.end;
    while end > range.start && matches!(bytes.get(end - 1), Some(b'\n' | b'\r')) {
        end -= 1;
    }
    clamp_to_char_boundary(text, end)
}

pub(super) fn sanitize_coord(pt: f64) -> f32 {
    let v = pt as f32;
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

fn to_preview_location(page_index: usize, x_pt: f32, y_pt: f32) -> TypstPreviewLocation {
    TypstPreviewLocation {
        page_index,
        x_pt: if x_pt.is_finite() { x_pt.max(0.0) } else { 0.0 },
        y_pt: if y_pt.is_finite() { y_pt.max(0.0) } else { 0.0 },
    }
}
