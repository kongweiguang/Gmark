// @author kongweiguang

//! Lightweight selection drawing and geometric probe elements that can be reused for HTML stream blocks, YAML Frontmatter, inline content, and MathBlocks.
//!
//! Design constraints:
//! - `SelectablePlainTextElement` is used for the display of read-only/blur Frontmatter, providing accurate `WrappedLine` geometry and highlighting the selection;
//! - `compute_flow_selection_quads` generates a multi-line selection background rectangle, which is shared by `SelectablePlainTextElement` and `HtmlTextFlowElement`.
//! - `bounds_probe_canvas` and `segment_bounds_probe_canvas` only record the geometry of the layout, without intercepting any mouse events.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gmark_ui::theme::ThemeManager;
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId, Hitbox,
    HitboxBehavior, Hsla, InspectorElementId, IntoElement, LayoutId, PaintQuad, Pixels,
    SharedString, Size, Style, Styled, TextAlign, TextRun, Window, WrappedLine, canvas, fill,
    point, px, relative,
};

use super::rich_selection::{HtmlFlowHitSegment, clamp_utf8_boundary};
use crate::blocks::element::range_segment_bounds;

/// Calculate the list of highlighter rectangles that need to be drawn for read-only streaming text within a given global selection (consuming `ThemeColors::workbench.selection`).
#[must_use]
pub fn compute_flow_selection_quads(
    text: &str,
    text_offset: usize,
    selection: Option<&Range<usize>>,
    lines: &[WrappedLine],
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    cx: &App,
) -> Vec<PaintQuad> {
    let text_end = text_offset.saturating_add(text.len());
    let Some(sel) = selection.filter(|range| !range.is_empty()) else {
        return Vec::new();
    };
    if sel.end <= text_offset || sel.start >= text_end {
        return Vec::new();
    }
    let local_start = clamp_utf8_boundary(text, sel.start.saturating_sub(text_offset));
    let local_end = clamp_utf8_boundary(text, sel.end.saturating_sub(text_offset)).max(local_start);
    if local_end <= local_start {
        return Vec::new();
    }
    let selection_color = cx
        .global::<ThemeManager>()
        .current_arc()
        .colors
        .workbench
        .selection;
    range_segment_bounds(
        lines,
        bounds,
        line_height,
        text,
        local_start..local_end,
        TextAlign::Left,
    )
    .into_iter()
    .map(|segment| fill(segment, selection_color))
    .collect()
}

/// Generate a transparent geometric probe that overwrites the parent container, and write the actual rendered `Bounds<Pixels>` into the target slot.
pub fn bounds_probe_canvas(slot: Arc<Mutex<Option<Bounds<Pixels>>>>) -> AnyElement {
    canvas(
        move |bounds, _, _| {
            if let Ok(mut guard) = slot.lock() {
                *guard = Some(bounds);
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
    .into_any_element()
}

/// Generate a probe with dual slots, and update the inline content of the hybrid container as well as the block-level fallback boundary.
pub fn dual_bounds_probe_canvas(
    primary: Arc<Mutex<Option<Bounds<Pixels>>>>,
    fallback: Arc<Mutex<Option<Bounds<Pixels>>>>,
) -> AnyElement {
    canvas(
        move |bounds, _, _| {
            if let Ok(mut guard) = primary.lock() {
                *guard = Some(bounds);
            }
            if let Ok(mut guard) = fallback.lock() {
                *guard = Some(bounds);
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
    .into_any_element()
}

/// A list type that combines shared geometric hits from various text/formula segments within an inline.
pub type MixedInlineSegmentBounds = Arc<Mutex<Vec<(Range<usize>, Bounds<Pixels>)>>>;

/// Generate probe for segment-level transparent geometry, and append `(clean_byte_range, bounds)` to the inline hit table.
pub fn segment_bounds_probe_canvas(
    range: Range<usize>,
    sink: MixedInlineSegmentBounds,
) -> AnyElement {
    canvas(
        move |bounds, _, _| {
            if let Ok(mut guard) = sink.lock() {
                guard.push((range.clone(), bounds));
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
    .into_any_element()
}

/// Provides YAML Frontmatter for read-only/blur display of reusable lightweight elements in plain text format.
///
/// Keep the blur Frontmatter, displaying only the pure metadata text (hiding the `---` separator
/// lines). At the same time, report the actual `WrappedLine` geometry to the host block, and draw
/// highlights for the selection as needed. Ensure that clicking, double-clicking on words, dragging
/// across blocks, and all other functions related to `Ctrl+C` are available.
pub struct SelectablePlainTextElement {
    text: SharedString,
    text_offset: usize,
    color: Hsla,
    font_size: f32,
    line_height_multiplier: f32,
    selection: Option<Range<usize>>,
    segments_sink: Arc<Mutex<Vec<HtmlFlowHitSegment>>>,
    bounds_sink: Arc<Mutex<Option<Bounds<Pixels>>>>,
}

/// Construct the style and selection tracking parameters for [`SelectablePlainTextElement`].
pub struct SelectablePlainTextSpec {
    pub text: SharedString,
    pub text_offset: usize,
    pub color: Hsla,
    pub font_size: f32,
    pub line_height_multiplier: f32,
    pub selection: Option<Range<usize>>,
    pub segments_sink: Arc<Mutex<Vec<HtmlFlowHitSegment>>>,
    pub bounds_sink: Arc<Mutex<Option<Bounds<Pixels>>>>,
}

impl SelectablePlainTextElement {
    pub fn new(spec: SelectablePlainTextSpec) -> Self {
        Self {
            text: spec.text,
            text_offset: spec.text_offset,
            color: spec.color,
            font_size: spec.font_size.clamp(8.0, 48.0),
            line_height_multiplier: spec.line_height_multiplier.clamp(1.0, 2.5),
            selection: spec.selection,
            segments_sink: spec.segments_sink,
            bounds_sink: spec.bounds_sink,
        }
    }
}

pub struct SelectablePlainLayoutState {
    lines: Rc<RefCell<Option<Arc<Vec<WrappedLine>>>>>,
}

pub struct SelectablePlainPrepaintState {
    lines: Vec<WrappedLine>,
    line_height: Pixels,
    selection_quads: Vec<PaintQuad>,
    _hitbox: Hitbox,
}

impl Element for SelectablePlainTextElement {
    type RequestLayoutState = SelectablePlainLayoutState;
    type PrepaintState = SelectablePlainPrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        _cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let text = self.text.clone();
        let color = self.color;
        let font_size = px(self.font_size);
        let line_height = px(self.font_size * self.line_height_multiplier);
        let base_font = window.text_style().font();
        let lines = Rc::new(RefCell::new(None));
        let lines_slot = lines.clone();

        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.min_size.width = px(0.0).into();
        style.max_size.width = relative(1.0).into();

        let layout_id = window.request_measured_layout(
            style,
            move |known_dimensions, available_space, window, _cx| {
                let wrap_width = known_dimensions.width.or(match available_space.width {
                    AvailableSpace::Definite(w) => Some(w),
                    AvailableSpace::MinContent => Some(px(1.0)),
                    AvailableSpace::MaxContent => Some(window.viewport_size().width.max(px(1.0))),
                });
                let shaped = if text.is_empty() {
                    Arc::new(Vec::new())
                } else {
                    let run = TextRun {
                        len: text.len(),
                        font: base_font.clone(),
                        color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    crate::blocks::element::shape_shared_text_cached(
                        &text,
                        &[run],
                        &base_font,
                        font_size,
                        line_height,
                        wrap_width,
                        window,
                    )
                };
                let mut measured: Size<Pixels> = Size::default();
                for line in shaped.iter() {
                    let sz = line.size(line_height);
                    measured.width = measured.width.max(sz.width);
                    measured.height += sz.height;
                }
                if measured.height <= px(0.0) {
                    measured.height = line_height;
                }
                *lines_slot.borrow_mut() = Some(shaped);
                measured
            },
        );
        (layout_id, SelectablePlainLayoutState { lines })
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let line_height = px(self.font_size * self.line_height_multiplier);
        let lines = request_layout
            .lines
            .borrow_mut()
            .take()
            .map(|arc| (*arc).clone())
            .unwrap_or_default();
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);

        let text_end = self.text_offset.saturating_add(self.text.len());
        if let Ok(mut guard) = self.bounds_sink.lock() {
            *guard = Some(bounds);
        }
        if let Ok(mut guard) = self.segments_sink.lock() {
            guard.clear();
            guard.push(HtmlFlowHitSegment {
                text_range: self.text_offset..text_end,
                bounds,
                lines: lines.clone(),
                line_height,
            });
        }

        let selection_quads = compute_flow_selection_quads(
            self.text.as_ref(),
            self.text_offset,
            self.selection.as_ref(),
            &lines,
            bounds,
            line_height,
            cx,
        );

        SelectablePlainPrepaintState {
            lines,
            line_height,
            selection_quads,
            _hitbox: hitbox,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        for quad in prepaint.selection_quads.drain(..) {
            window.paint_quad(quad);
        }
        let mut y_offset = Pixels::default();
        for line in &prepaint.lines {
            line.paint(
                point(bounds.origin.x, bounds.origin.y + y_offset),
                prepaint.line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            )
            .ok();
            y_offset += line.size(prepaint.line_height).height;
        }
    }
}
