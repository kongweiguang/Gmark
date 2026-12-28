// @author kongweiguang

//! Forward source-to-preview anchor collection and candidate selection helpers.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::ops::Range;

use typst::introspection::{Location, Tag};
use typst::layout::{Abs, Frame, FrameItem, Point, Transform};
use typst::model::{OutlineElem, OutlineEntry};
use typst::syntax::{FileId, LinkedNode, Side, Span, SyntaxNode};

use super::{AnchorKind, RenderedAnchor, SyncIndex, sanitize_coord, trim_trailing_newline_byte};

/// Builds a main-file `Span -> Range<usize>` lookup table via a single linear DFS over
/// `SyntaxNode`, avoiding `Rc<LinkedNode>` allocations during anchor collection.
pub(super) fn build_span_ranges(root: &SyntaxNode, main_id: FileId) -> HashMap<Span, Range<usize>> {
    let mut map = HashMap::new();
    let mut stack = vec![(root, 0_usize)];
    while let Some((node, start)) = stack.pop() {
        let end = start + node.len();
        let span = node.span();
        if span.id() == Some(main_id) {
            map.entry(span).or_insert(start..end);
        }
        let mut offset = start;
        for child in node.children() {
            let child_len = child.len();
            stack.push((child, offset));
            offset += child_len;
        }
    }
    map
}

struct ActiveTextRun {
    span: Span,
    span_range: Range<usize>,
    start_byte: usize,
    end_byte: usize,
    start_x: Abs,
    end_x: Abs,
    in_outline: bool,
}

pub(super) struct AnchorCollector<'a, F> {
    pub(super) main_id: FileId,
    pub(super) resolve_span_range: &'a F,
    pub(super) outline_stack: Vec<Location>,
    pub(super) anchors: Vec<RenderedAnchor>,
    pub(super) by_span: HashMap<Span, Vec<usize>>,
    pub(super) has_non_outline_anchor: bool,
}

impl<F> AnchorCollector<'_, F>
where
    F: Fn(Span) -> Option<Range<usize>>,
{
    pub(super) fn visit_frame(&mut self, page_index: usize, frame: &Frame, ts: Transform) {
        for (pos, item) in frame.items() {
            match item {
                FrameItem::Group(group) => {
                    let child_ts = ts
                        .pre_concat(Transform::translate(pos.x, pos.y))
                        .pre_concat(group.transform);
                    self.visit_frame(page_index, &group.frame, child_ts);
                }
                FrameItem::Text(text) => {
                    let in_outline = !self.outline_stack.is_empty();
                    let mut pen_x = Abs::zero();
                    let mut active_run: Option<ActiveTextRun> = None;
                    for glyph in &text.glyphs {
                        let advance = glyph.x_advance.at(text.size);
                        let (span, span_offset) = glyph.span;
                        if span.id() == Some(self.main_id) {
                            if let Some(run) = active_run.as_mut()
                                && run.span == span
                            {
                                let g_start = (run.span_range.start + usize::from(span_offset))
                                    .min(run.span_range.end);
                                let g_end = (g_start + glyph.range().len()).min(run.span_range.end);
                                run.start_byte = run.start_byte.min(g_start);
                                run.end_byte = run.end_byte.max(g_end);
                                pen_x += advance;
                                run.end_x = pen_x;
                                continue;
                            }
                            if let Some(finished) = active_run.take() {
                                self.push_text_run(page_index, *pos, text.size, ts, finished);
                            }
                            if let Some(span_range) = (self.resolve_span_range)(span) {
                                let g_start = (span_range.start + usize::from(span_offset))
                                    .min(span_range.end);
                                let g_end = (g_start + glyph.range().len()).min(span_range.end);
                                let start_x = pen_x;
                                pen_x += advance;
                                active_run = Some(ActiveTextRun {
                                    span,
                                    span_range,
                                    start_byte: g_start,
                                    end_byte: g_end,
                                    start_x,
                                    end_x: pen_x,
                                    in_outline,
                                });
                                continue;
                            }
                        } else if let Some(finished) = active_run.take() {
                            self.push_text_run(page_index, *pos, text.size, ts, finished);
                        }
                        pen_x += advance;
                    }
                    if let Some(finished) = active_run.take() {
                        self.push_text_run(page_index, *pos, text.size, ts, finished);
                    }
                }
                FrameItem::Image(_, size, span) => {
                    let visual_pos = Point::new(
                        pos.x + size.x * 0.5,
                        pos.y + (size.y * 0.5).min(Abs::pt(12.0)),
                    );
                    self.push_point_anchor(page_index, visual_pos, ts, *span, AnchorKind::Visual);
                }
                FrameItem::Shape(shape, span) => {
                    let bbox = shape.bbox(false);
                    let size = bbox.size();
                    let visual_pos = Point::new(
                        pos.x + bbox.min.x + size.x * 0.5,
                        pos.y + bbox.min.y + (size.y * 0.5).min(Abs::pt(12.0)),
                    );
                    self.push_point_anchor(page_index, visual_pos, ts, *span, AnchorKind::Visual);
                }
                FrameItem::Tag(tag) => match tag {
                    Tag::Start(content, _) => {
                        if let Some(loc) = content.location()
                            && (content.is::<OutlineElem>() || content.is::<OutlineEntry>())
                        {
                            self.outline_stack.push(loc);
                        }
                        self.push_point_anchor(
                            page_index,
                            *pos,
                            ts,
                            content.span(),
                            AnchorKind::Tag,
                        );
                    }
                    Tag::End(loc, ..) => {
                        // Truncate back to the matching start tag so split/nested tags never leak.
                        if let Some(idx) = self.outline_stack.iter().rposition(|l| l == loc) {
                            self.outline_stack.truncate(idx);
                        }
                    }
                },
                FrameItem::Link(..) => {}
            }
        }
    }

    fn push_text_run(
        &mut self,
        page_index: usize,
        pos: Point,
        text_size: Abs,
        ts: Transform,
        run: ActiveTextRun,
    ) {
        let y_local = pos.y - text_size * 0.35;
        let start_pt = Point::new(pos.x + run.start_x, y_local).transform(ts);
        let end_pt = Point::new(pos.x + run.end_x, y_local).transform(ts);
        self.push_anchor(RenderedAnchor {
            page_index,
            x_pt: sanitize_coord(start_pt.x.to_pt()),
            y_pt: sanitize_coord(start_pt.y.to_pt()),
            end_x_pt: sanitize_coord(end_pt.x.to_pt()),
            end_y_pt: sanitize_coord(end_pt.y.to_pt()),
            span: run.span,
            span_range: run.span_range,
            anchor_byte: run.start_byte,
            end_byte: run.end_byte,
            kind: AnchorKind::Text,
            in_outline: run.in_outline,
        });
    }

    fn push_point_anchor(
        &mut self,
        page_index: usize,
        pos: Point,
        ts: Transform,
        span: Span,
        kind: AnchorKind,
    ) {
        let Some(span_range) = (self.resolve_span_range)(span) else {
            return;
        };
        let pt = pos.transform(ts);
        let x_pt = sanitize_coord(pt.x.to_pt());
        let y_pt = sanitize_coord(pt.y.to_pt());
        let anchor_byte = span_range.start;
        self.push_anchor(RenderedAnchor {
            page_index,
            x_pt,
            y_pt,
            end_x_pt: x_pt,
            end_y_pt: y_pt,
            span,
            span_range,
            anchor_byte,
            end_byte: anchor_byte,
            kind,
            in_outline: !self.outline_stack.is_empty(),
        });
    }

    fn push_anchor(&mut self, anchor: RenderedAnchor) {
        if !anchor.in_outline {
            self.has_non_outline_anchor = true;
        }
        let idx = self.anchors.len();
        self.by_span.entry(anchor.span).or_default().push(idx);
        self.anchors.push(anchor);
    }
}

/// Collects deduplicated candidate spans from non-trivia leaves immediately before/after `clamped`,
/// climbing ancestors only while they stay within `cursor_line_range` so multi-page containers
/// cannot hijack cursors on interior blank lines, comments, or punctuation.
pub(super) fn collect_candidate_spans(
    root: &LinkedNode<'_>,
    clamped: usize,
    cursor_line_range: Option<&Range<usize>>,
) -> Vec<Span> {
    let before = root.leaf_at(clamped, Side::Before);
    let after = root.leaf_at(clamped, Side::After);

    let before_leaf = before.as_ref().filter(|leaf| !leaf.kind().is_trivia());
    let after_leaf = after.as_ref().filter(|leaf| !leaf.kind().is_trivia());
    if before_leaf.is_none() && after_leaf.is_none() {
        return Vec::new();
    }

    let mut spans = Vec::new();
    let mut push_unique = |span: Span| {
        if !span.is_detached() && !spans.contains(&span) {
            spans.push(span);
        }
    };

    for leaf in [before_leaf, after_leaf].into_iter().flatten() {
        push_unique(leaf.span());
    }

    let Some(line_range) = cursor_line_range else {
        return spans;
    };

    let mut before_anc = before_leaf.and_then(LinkedNode::parent);
    let mut after_anc = after_leaf.and_then(LinkedNode::parent);
    while before_anc.is_some() || after_anc.is_some() {
        for slot in [&mut before_anc, &mut after_anc] {
            if let Some(node) = *slot {
                let anc_range = node.range();
                let is_root = node.parent().is_none();
                let escapes_line =
                    anc_range.start < line_range.start || anc_range.end > line_range.end;
                if is_root || escapes_line {
                    *slot = None;
                } else {
                    push_unique(node.span());
                    *slot = node.parent();
                }
            }
        }
    }

    spans
}

pub(super) fn pick_best_span_anchor<'a>(
    index: &'a SyncIndex,
    candidate_span: Span,
    clamped: usize,
    cursor_in_outline: bool,
) -> Option<&'a RenderedAnchor> {
    let indices = index.by_span.get(&candidate_span)?;
    let mut best_preferred: Option<((usize, AnchorKind, usize), &'a RenderedAnchor)> = None;
    let mut best_any: Option<((usize, AnchorKind, usize), &'a RenderedAnchor)> = None;

    for &idx in indices {
        let anchor = &index.anchors[idx];
        let key = (
            anchor.byte_distance(clamped),
            anchor.kind,
            anchor.page_index,
        );
        if best_any.is_none_or(|(best_key, _)| key < best_key) {
            best_any = Some((key, anchor));
        }
        if (cursor_in_outline || !anchor.in_outline)
            && best_preferred.is_none_or(|(best_key, _)| key < best_key)
        {
            best_preferred = Some((key, anchor));
        }
    }

    best_preferred.or(best_any).map(|(_, anchor)| anchor)
}

type LineAnchorScore = ((usize, usize), AnchorKind, usize);

pub(super) fn pick_best_line_anchor<'a>(
    anchors: &'a [RenderedAnchor],
    line_range: &Range<usize>,
    text_len: usize,
    clamped: usize,
    cursor_in_outline: bool,
) -> Option<&'a RenderedAnchor> {
    let mut best_preferred: Option<(LineAnchorScore, &'a RenderedAnchor)> = None;
    let mut best_any: Option<(LineAnchorScore, &'a RenderedAnchor)> = None;

    for anchor in anchors {
        if !intersects_line(anchor, line_range, text_len) {
            continue;
        }
        let key = (
            distance_to_range(clamped, &anchor.span_range, anchor.byte_distance(clamped)),
            anchor.kind,
            anchor.page_index,
        );
        if best_any.is_none_or(|(best_key, _)| key < best_key) {
            best_any = Some((key, anchor));
        }
        if (cursor_in_outline || !anchor.in_outline)
            && best_preferred.is_none_or(|(best_key, _)| key < best_key)
        {
            best_preferred = Some((key, anchor));
        }
    }

    best_preferred.or(best_any).map(|(_, anchor)| anchor)
}

pub(super) fn pick_nearest_anchor<'a>(
    anchors: &'a [RenderedAnchor],
    has_non_outline_anchor: bool,
    text: &str,
    clamped: usize,
    cursor_line: Option<usize>,
    lines: &typst::syntax::Lines<String>,
    cursor_in_outline: bool,
) -> Option<&'a RenderedAnchor> {
    let use_all = cursor_in_outline || !has_non_outline_anchor;

    // Prefer the earliest page on ties so repeated headers/footers never jump to the last page.
    let prev = anchors
        .iter()
        .filter(|anchor| (use_all || !anchor.in_outline) && anchor.span_range.end <= clamped)
        .max_by_key(|anchor| {
            (
                anchor.span_range.end,
                anchor.end_byte,
                Reverse(anchor.kind),
                Reverse(anchor.page_index),
            )
        });
    let next = anchors
        .iter()
        .filter(|anchor| (use_all || !anchor.in_outline) && anchor.span_range.start >= clamped)
        .min_by_key(|anchor| {
            (
                anchor.span_range.start,
                anchor.anchor_byte,
                anchor.kind,
                anchor.page_index,
            )
        });

    match (prev, next, cursor_line) {
        (Some(p), Some(n), Some(cl)) => {
            let prev_byte = trim_trailing_newline_byte(text, &(p.anchor_byte..p.end_byte));
            let prev_dist = lines
                .byte_to_line(prev_byte)
                .map_or(usize::MAX, |pl| cl.abs_diff(pl));
            let next_dist = lines
                .byte_to_line(n.anchor_byte)
                .map_or(usize::MAX, |nl| cl.abs_diff(nl));
            if next_dist < prev_dist {
                Some(n)
            } else {
                Some(p)
            }
        }
        (Some(p), _, _) => Some(p),
        (None, Some(n), _) => Some(n),
        (None, None, _) => None,
    }
}

fn intersects_line(anchor: &RenderedAnchor, line_range: &Range<usize>, text_len: usize) -> bool {
    let anchor_in_line = anchor.anchor_byte >= line_range.start
        && (anchor.anchor_byte < line_range.end
            || (line_range.end == text_len && anchor.anchor_byte == line_range.end));
    // Container tags and multi-line shapes (e.g. `#table`/`#block` borders) anchor only at their
    // opening line; letting their full `span_range` match interior lines would hijack Page 3/4
    // cursors back to the container's opening page.
    if anchor.kind != AnchorKind::Text {
        return anchor_in_line;
    }
    let span_intersects =
        anchor.span_range.start < line_range.end && anchor.span_range.end > line_range.start;
    anchor_in_line || span_intersects
}

fn distance_to_range(byte: usize, range: &Range<usize>, anchor_dist: usize) -> (usize, usize) {
    let range_dist = if byte < range.start {
        range.start - byte
    } else {
        byte.saturating_sub(range.end)
    };
    (range_dist, anchor_dist)
}
