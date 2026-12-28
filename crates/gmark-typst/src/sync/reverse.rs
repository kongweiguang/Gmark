// @author kongweiguang

//! Reverse preview-to-source frame hit-testing without `FrameItem::Link` overlays.

use typst::World as _;
use typst::WorldExt as _;
use typst::introspection::{Location, Tag};
use typst::layout::{Frame, FrameItem, Point, Size};
use typst::model::OutlineEntry;
use typst::syntax::{FileId, Span, SyntaxKind};
use typst::visualize::{Curve, CurveItem, FillRule, Geometry};

use crate::world::CompiledWorldSnapshot;

type OutlineEntryFrame = (Option<Location>, Span, Option<Span>);

/// Frame hit-tester skipping `FrameItem::Link` overlays, resolving synthesized glyphs (`@ref`,
/// `#footnote`) through enclosing `Tag::Start` spans, and unifying clicks anywhere inside an
/// `#outline()` entry (title, dot fill, or page number) to its target heading or `#outline()`.
pub(super) fn jump_from_click_ignoring_links(
    snapshot: &CompiledWorldSnapshot,
    main_id: FileId,
    frame: &Frame,
    click: Point,
) -> Option<(FileId, usize)> {
    let mut enclosing_tags = Vec::new();
    let mut outline_entries = Vec::new();
    jump_from_click_ignoring_links_inner(
        snapshot,
        main_id,
        frame,
        click,
        &mut enclosing_tags,
        &mut outline_entries,
    )
}

fn jump_from_click_ignoring_links_inner(
    snapshot: &CompiledWorldSnapshot,
    main_id: FileId,
    frame: &Frame,
    click: Point,
    enclosing_tags: &mut Vec<(Option<Location>, Span)>,
    outline_entries: &mut Vec<OutlineEntryFrame>,
) -> Option<(FileId, usize)> {
    let mut best = None;
    for &(pos, ref item) in frame.items() {
        match item {
            FrameItem::Tag(Tag::Start(content, _)) => {
                let loc = content.location();
                let span = content.span();
                enclosing_tags.push((loc, span));
                if let Some(entry) = content.to_packed::<OutlineEntry>() {
                    outline_entries.push((loc, span, Some(entry.element.span())));
                }
            }
            FrameItem::Tag(Tag::End(loc, ..)) => {
                if let Some(idx) = enclosing_tags.iter().rposition(|(l, _)| *l == Some(*loc)) {
                    enclosing_tags.truncate(idx);
                }
                if let Some(idx) = outline_entries
                    .iter()
                    .rposition(|(l, _, _)| *l == Some(*loc))
                {
                    outline_entries.truncate(idx);
                }
            }
            FrameItem::Group(group) => {
                let local = click - pos;
                if let Some(clip) = &group.clip
                    && !clip.contains(FillRule::NonZero, local)
                {
                    continue;
                }
                let Some(inv_transform) = group.transform.invert() else {
                    continue;
                };
                let local = local.transform_inf(inv_transform);
                if let Some(hit) = jump_from_click_ignoring_links_inner(
                    snapshot,
                    main_id,
                    &group.frame,
                    local,
                    enclosing_tags,
                    outline_entries,
                ) {
                    best = Some(hit);
                }
            }
            FrameItem::Text(text) => {
                let mut pen = pos;
                for glyph in &text.glyphs {
                    let width = glyph.x_advance.at(text.size);
                    if is_in_rect(
                        Point::new(pen.x, pen.y - text.size),
                        Size::new(width, text.size),
                        click,
                    ) {
                        if let Some(hit) = outline_entry_hit(snapshot, main_id, outline_entries) {
                            best = Some(hit);
                        } else {
                            let (span, span_offset) = glyph.span;
                            if let Some(id) = span.id()
                                && let Ok(source) = snapshot.source(id)
                                && let Some(node) = source.find(span)
                            {
                                let offset = if matches!(
                                    node.kind(),
                                    SyntaxKind::Text | SyntaxKind::MathText
                                ) {
                                    let range = node.range();
                                    let mut byte = range.start + usize::from(span_offset);
                                    if (click.x - pen.x) > width / 2.0 {
                                        byte += glyph.range().len();
                                    }
                                    byte.min(range.end)
                                } else {
                                    node.offset()
                                };
                                best = Some((source.id(), offset));
                            } else if let Some(hit) = enclosing_tag_hit(snapshot, enclosing_tags) {
                                best = Some(hit);
                            }
                        }
                    }
                    pen.x += width;
                }
            }
            FrameItem::Shape(shape, span) => {
                let mut fill_matched = false;
                if shape.fill.is_some() {
                    let within = match &shape.geometry {
                        Geometry::Line(..) => false,
                        Geometry::Rect(size) => is_in_rect(pos, *size, click),
                        Geometry::Curve(curve) => curve.contains(shape.fill_rule, click - pos),
                    };
                    if within {
                        fill_matched = true;
                        if let Some(hit) = outline_entry_hit(snapshot, main_id, outline_entries)
                            .or_else(|| span_to_file_offset(snapshot, *span))
                            .or_else(|| enclosing_tag_hit(snapshot, enclosing_tags))
                        {
                            best = Some(hit);
                        }
                    }
                }
                if !fill_matched && let Some(stroke) = &shape.stroke {
                    let within = !stroke.thickness.approx_empty() && {
                        let base_curve = match &shape.geometry {
                            Geometry::Line(to) => &Curve(vec![CurveItem::Line(*to)]),
                            Geometry::Rect(size) => &Curve::rect(*size),
                            Geometry::Curve(curve) => curve,
                        };
                        base_curve.stroke_contains(stroke, click - pos)
                    };
                    if within
                        && let Some(hit) = outline_entry_hit(snapshot, main_id, outline_entries)
                            .or_else(|| span_to_file_offset(snapshot, *span))
                            .or_else(|| enclosing_tag_hit(snapshot, enclosing_tags))
                    {
                        best = Some(hit);
                    }
                }
            }
            FrameItem::Image(_, size, span) if is_in_rect(pos, *size, click) => {
                if let Some(hit) = outline_entry_hit(snapshot, main_id, outline_entries)
                    .or_else(|| span_to_file_offset(snapshot, *span))
                    .or_else(|| enclosing_tag_hit(snapshot, enclosing_tags))
                {
                    best = Some(hit);
                }
            }
            FrameItem::Link(..) | FrameItem::Image(..) => {}
        }
    }
    best
}

fn outline_entry_hit(
    snapshot: &CompiledWorldSnapshot,
    main_id: FileId,
    outline_entries: &[OutlineEntryFrame],
) -> Option<(FileId, usize)> {
    let &(_, entry_span, target_span) = outline_entries.last()?;
    if let Some(target) = target_span
        && target.id() == Some(main_id)
        && let Some(hit) = span_to_file_offset(snapshot, target)
    {
        return Some(hit);
    }
    span_to_file_offset(snapshot, entry_span)
}

fn enclosing_tag_hit(
    snapshot: &CompiledWorldSnapshot,
    enclosing_tags: &[(Option<Location>, Span)],
) -> Option<(FileId, usize)> {
    enclosing_tags
        .iter()
        .rev()
        .find_map(|(_, tag_span)| span_to_file_offset(snapshot, *tag_span))
}

fn span_to_file_offset(snapshot: &CompiledWorldSnapshot, span: Span) -> Option<(FileId, usize)> {
    let id = span.id()?;
    let offset = snapshot.range(span)?.start;
    Some((id, offset))
}

fn is_in_rect(pos: Point, size: Size, click: Point) -> bool {
    pos.x <= click.x && pos.x + size.x >= click.x && pos.y <= click.y && pos.y + size.y >= click.y
}
