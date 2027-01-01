// @author kongweiguang

//! Low-level GPUI [`Element`] for [`SourceLine`] with layout-cache reuse, zero-reshape `with_decoration_runs`
//! syntax coloring, search-hit vs selection de-overlap, and long-line horizontal panning.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, AvailableSpace, Bounds, CursorStyle, Element, ElementId, ElementInputHandler, Entity,
    GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, LayoutId, Pixels, Size,
    Style, TextAlign, TextRun, Window, WrappedLine, point, px, relative, size,
};

use super::source_geometry::{
    HorizontalPanContext, aligned_line_left, horizontal_pan_bounds, measured_text_size,
    reshape_plain_source, wrapped_line_height,
};
use super::source_layout::{
    SourceDecorationCacheKey, SourceLayoutCacheKey, SourceLayoutMeasurement, compute_scale_bits,
    source_line_number_gap, source_line_number_gutter_width,
};
use super::source_line::SourceLine;
use super::source_line_quads::{
    LineQuadContext, PreparedLineQuads, build_base_runs, build_line_quads,
    paint_code_reading_quads, paint_symbol_hover_quads,
};
use crate::theme::ThemeManager;

/// GPUI element rendering one [`SourceLine`] entity.
pub(super) struct SourceLineElement {
    input: Entity<SourceLine>,
}

impl SourceLineElement {
    /// Creates a new element bound to `input`.
    pub(super) fn new(input: Entity<SourceLine>) -> Self {
        Self { input }
    }
}

/// Layout-phase outputs carried into `prepaint` and `paint`.
pub(super) struct SourceLineRequestLayoutState {
    lines: Rc<RefCell<Option<Arc<Vec<WrappedLine>>>>>,
    cache_key: Rc<RefCell<Option<SourceLayoutCacheKey>>>,
    cache_size: Rc<RefCell<Option<Size<Pixels>>>>,
    shaped_in_pass: Rc<Cell<bool>>,
}

/// Prepared quads, shaped lines, and horizontal pan state for one frame.
pub(super) struct SourceLinePrepaintState {
    lines: Arc<Vec<WrappedLine>>,
    text_bounds: Bounds<Pixels>,
    horizontal_offset: Pixels,
    cache_key: Option<SourceLayoutCacheKey>,
    cache_size: Option<Size<Pixels>>,
    cache_hit: bool,
    base_text_color: Hsla,
    quads: PreparedLineQuads,
    line_height: Pixels,
    hitbox: Hitbox,
    symbol_hover_active: bool,
}

impl Element for SourceLineElement {
    type RequestLayoutState = SourceLineRequestLayoutState;
    type PrepaintState = SourceLinePrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    /// Shapes plain text once per `(text, font, wrap_width, marked_range)` so syntax recoloring never re-shapes.
    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let theme = cx.global::<ThemeManager>().current_arc();
        let input = self.input.read(cx);
        let display_text = input.visible_shared_text();
        let soft_wrap = input.soft_wrap;
        let show_line_numbers = input.show_line_numbers;
        let layout_identity = input.layout_identity.clone();
        let cached_key = input.layout_cache_key.clone();
        let cached_lines = input.last_layout.clone();
        let cached_size = input.layout_cache_size;
        // By sharing the Rc<RefCell<...>> handle, we can eliminate the need for duplicating the
        // Vec<SourceLayoutMeasurement> heap each frame. This ensures that even if the GPUI skips
        // the paint operation during extreme clip paths, the updated cache entries will not be
        // lost.
        let measurements_ref = Rc::clone(&input.layout_measurements);
        let style = window.text_style();
        let font = style.font();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height().max(px(18.0));
        let theme_identity = Arc::as_ptr(&theme) as usize;
        let text_color = style.color;
        let scale_bits = compute_scale_bits(window.scale_factor(), window.rem_size());
        let marked_range = input.ime.marked_range();
        let preedit_accent = theme.colors.workbench.accent;
        let hard_line_count = display_text.split('\n').count().max(1);
        let gutter_width = if show_line_numbers {
            source_line_number_gutter_width(hard_line_count, font_size)
        } else {
            px(0.0)
        };

        let shared_lines = Rc::new(RefCell::new(None));
        let shared_lines_ref = Rc::clone(&shared_lines);
        let shared_key = Rc::new(RefCell::new(None));
        let shared_key_ref = Rc::clone(&shared_key);
        let shared_size = Rc::new(RefCell::new(None));
        let shared_size_ref = Rc::clone(&shared_size);
        let shaped_in_pass = Rc::new(Cell::new(false));
        let shaped_in_pass_ref = Rc::clone(&shaped_in_pass);

        let mut layout_style = Style::default();
        layout_style.size.width = relative(1.0).into();
        layout_style.min_size.width = px(0.0).into();
        layout_style.flex_grow = 1.0;
        layout_style.flex_shrink = 1.0;

        let layout_id = window.request_measured_layout(
            layout_style,
            move |known_dimensions, available_space, window, _cx| {
                let wrap_width = known_dimensions.width.or(match available_space.width {
                    AvailableSpace::Definite(width) => Some(width),
                    AvailableSpace::MinContent => Some(px(1.0)),
                    AvailableSpace::MaxContent => Some(window.viewport_size().width.max(px(1.0))),
                });
                let text_wrap_width = soft_wrap.then(|| {
                    wrap_width
                        .map(|width| (width - gutter_width).max(px(1.0)))
                        .unwrap_or(px(1.0))
                });

                // Pin syntax_generation to 0 in the layout key: syntax coloring is applied
                // at paint time via `WrappedLine::with_decoration_runs` without re-shaping glyphs.
                let cache_key = SourceLayoutCacheKey {
                    identity: layout_identity.clone(),
                    text: display_text.clone(),
                    syntax_generation: 0,
                    marked_range: marked_range.clone(),
                    theme_identity,
                    text_color,
                    font: font.clone(),
                    font_size_bits: f32::from(font_size).to_bits(),
                    line_height_bits: f32::from(line_height).to_bits(),
                    scale_bits,
                    wrap_width_bits: text_wrap_width.map(|width| f32::from(width).to_bits()),
                    soft_wrap,
                };

                let cached = {
                    let mut entries = measurements_ref.borrow_mut();
                    entries.retain(|entry| entry.key.same_text_style(&cache_key));
                    if let Some(found) = entries.iter().position(|entry| entry.key == cache_key) {
                        let entry = entries.remove(found);
                        let result = (Arc::clone(&entry.lines), entry.size);
                        entries.push(entry);
                        Some(result)
                    } else if cached_key.as_ref() == Some(&cache_key) {
                        cached_lines
                            .as_ref()
                            .zip(cached_size)
                            .map(|(lines, sz)| (Arc::clone(lines), sz))
                    } else {
                        None
                    }
                };
                if let Some((lines, total_size)) = cached {
                    *shared_lines_ref.borrow_mut() = Some(lines);
                    *shared_key_ref.borrow_mut() = Some(cache_key);
                    *shared_size_ref.borrow_mut() = Some(total_size);
                    return total_size;
                }

                shaped_in_pass_ref.set(true);

                let base_run = TextRun {
                    len: display_text.len(),
                    font: font.clone(),
                    color: text_color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let runs = build_base_runs(
                    display_text.as_ref(),
                    &base_run,
                    marked_range.as_ref(),
                    preedit_accent,
                );
                let shaped = {
                    let entries = measurements_ref.borrow();
                    let previous = marked_range.is_none().then(|| {
                        entries.iter().find(|entry| {
                            entry.key.wrap_width_bits == cache_key.wrap_width_bits
                                && entry.key.same_style(&cache_key)
                        })
                    });
                    if let Some(Some(previous)) = previous {
                        reshape_plain_source(
                            window.text_system(),
                            &previous.lines,
                            display_text.as_ref(),
                            hard_line_count,
                            &base_run,
                            font_size,
                            text_wrap_width,
                        )
                    } else {
                        drop(entries);
                        window
                            .text_system()
                            .shape_text(
                                display_text.clone(),
                                font_size,
                                &runs,
                                text_wrap_width,
                                None,
                            )
                            .map(|lines| lines.into_vec())
                    }
                };

                match shaped {
                    Ok(lines) => {
                        let total_size = measured_text_size(&lines, line_height, gutter_width);
                        let lines = Arc::new(lines);
                        let mut entries = measurements_ref.borrow_mut();
                        if entries.len() >= 4 {
                            entries.remove(0);
                        }
                        entries.push(SourceLayoutMeasurement {
                            key: cache_key.clone(),
                            size: total_size,
                            lines: Arc::clone(&lines),
                        });
                        *shared_lines_ref.borrow_mut() = Some(lines);
                        *shared_key_ref.borrow_mut() = Some(cache_key);
                        *shared_size_ref.borrow_mut() = Some(total_size);
                        total_size
                    }
                    Err(_) => Size::default(),
                }
            },
        );

        (
            layout_id,
            SourceLineRequestLayoutState {
                lines: shared_lines,
                cache_key: shared_key,
                cache_size: shared_size,
                shaped_in_pass,
            },
        )
    }

    /// Computes horizontal pan and paint-only overlays below selection, find matches, and caret.
    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let theme = cx.global::<ThemeManager>().current_arc();
        let input = self.input.read(cx);
        let display_text = input.visible_shared_text();
        let lines = request_layout.lines.borrow_mut().take().unwrap_or_default();
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height().max(px(18.0));
        let focused = input.is_input_focused(window);
        let symbol_hover_active = input.symbol_hover_range.is_some();
        let (selected_range, reversed) = input.active_visible_selection();
        let cursor = if reversed {
            selected_range.start
        } else {
            selected_range.end
        };

        let gutter_width = if input.show_line_numbers {
            source_line_number_gutter_width(lines.len().max(1), font_size)
        } else {
            px(0.0)
        };
        let gutter_adjusted = if gutter_width > px(0.0) {
            let clamped =
                px(f32::from(gutter_width).min((f32::from(bounds.size.width) - 1.0).max(0.0)));
            Bounds::new(
                point(bounds.origin.x + clamped, bounds.origin.y),
                size(
                    (bounds.size.width - clamped).max(px(1.0)),
                    bounds.size.height,
                ),
            )
        } else {
            bounds
        };

        let (text_bounds, horizontal_offset) = horizontal_pan_bounds(
            HorizontalPanContext {
                soft_wrap: input.soft_wrap,
                focused,
                is_selecting: input.is_selecting,
                previous_offset: input.horizontal_offset,
                cursor,
                line_height,
            },
            &lines,
            gutter_adjusted,
            window,
        );

        let quads = build_line_quads(
            input,
            LineQuadContext {
                theme: &theme,
                lines: &lines,
                display_text: display_text.as_ref(),
                bounds,
                gutter_adjusted,
                text_bounds,
                line_height,
            },
            window,
        );
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);

        SourceLinePrepaintState {
            lines,
            text_bounds,
            horizontal_offset,
            cache_key: request_layout.cache_key.borrow().clone(),
            cache_size: *request_layout.cache_size.borrow(),
            cache_hit: !request_layout.shaped_in_pass.get(),
            base_text_color: style.color,
            quads,
            line_height,
            hitbox,
            symbol_hover_active,
        }
    }

    /// Use paint guides, offset markers before selecting/finding/text to ensure that glyphs remain
    /// legible. Use the same font size for line numbers as for the layout, to avoid offsets between
    /// scrolling, the caret, and the main text.
    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if prepaint.hitbox.is_hovered(window) {
            // Symbol hover is paint-only hit feedback; ordinary source editing keeps the I-beam.
            let cursor_style = if prepaint.symbol_hover_active {
                CursorStyle::PointingHand
            } else {
                CursorStyle::IBeam
            };
            window.set_cursor_style(cursor_style, &prepaint.hitbox);
        }

        let focus_handle = self.input.read(cx).effective_focus_handle().clone();
        if focus_handle.is_focused(window) {
            window.handle_input(
                &focus_handle,
                ElementInputHandler::new(prepaint.text_bounds, self.input.clone()),
                cx,
            );
        }

        if let Some(separator) = prepaint.quads.gutter_separator.take() {
            window.paint_quad(separator);
        }

        let painted_code_reading_quads = paint_code_reading_quads(&mut prepaint.quads, window);
        let painted_selection_quads = prepaint.quads.selection_quads.len();
        let painted_find_quads = prepaint.quads.find_match_quads.len();

        for quad in prepaint.quads.selection_quads.drain(..) {
            window.paint_quad(quad);
        }
        for quad in prepaint.quads.find_match_quads.drain(..) {
            window.paint_quad(quad);
        }

        let line_height = prepaint.line_height;
        let text_bounds = prepaint.text_bounds;
        let font_size = window.text_style().font_size.to_pixels(window.rem_size());
        let gap = source_line_number_gap(font_size);
        for (top, line_number) in &prepaint.quads.line_numbers {
            let width = line_number.x_for_index(line_number.len());
            let _ = line_number.paint(
                point(text_bounds.left() - gap - width, *top),
                line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }

        let theme = cx.global::<ThemeManager>().current_arc();
        let theme_identity = Arc::as_ptr(&theme) as usize;
        let underline_thickness_bits = theme.dimensions.underline_thickness.to_bits();
        let lines = Arc::clone(&prepaint.lines);
        let fallback_font = window.text_style().font();
        let fallback_font_size_bits = f32::from(font_size).to_bits();
        let fallback_scale_bits = compute_scale_bits(window.scale_factor(), window.rem_size());
        let layout_key = prepaint.cache_key.as_ref();
        let cache_hit = prepaint.cache_hit;

        let decorated_lines = self.input.update(cx, |input, _cx| {
            // Re-shaping changes glyph metrics, line breaks, and font stacks; clear any cached
            // decorated `WrappedLine` snapshots before lookup so paint never serves stale runs.
            if !cache_hit {
                input.decoration_cache.clear();
            }
            let Some(highlight) = input.syntax_highlight.clone() else {
                return Vec::new();
            };
            let marked_range = input.ime.marked_range();
            let syntax_generation = input.syntax_generation;
            let base_color = prepaint.base_text_color;
            let font = layout_key
                .map(|key| key.font.clone())
                .unwrap_or_else(|| fallback_font.clone());
            let font_size_bits = layout_key
                .map(|key| key.font_size_bits)
                .unwrap_or(fallback_font_size_bits);
            let scale_bits = layout_key
                .map(|key| key.scale_bits)
                .unwrap_or(fallback_scale_bits);
            let wrap_width_bits = layout_key.and_then(|key| key.wrap_width_bits);
            let soft_wrap = layout_key
                .map(|key| key.soft_wrap)
                .unwrap_or(input.soft_wrap);
            let mut byte_start = 0usize;
            let mut results = Vec::with_capacity(lines.len());
            for line in lines.iter() {
                let key = SourceDecorationCacheKey {
                    text: line.text.clone(),
                    byte_start,
                    syntax_generation,
                    theme_identity,
                    base_color,
                    marked_range: marked_range.clone(),
                    underline_thickness_bits,
                    font: font.clone(),
                    font_size_bits,
                    scale_bits,
                    wrap_width_bits,
                    soft_wrap,
                };
                let ime = &input.ime;
                let source_text = input.text.as_ref();
                let decorated = input.decoration_cache.get_or_decorate(
                    key,
                    line,
                    highlight.as_ref(),
                    |range| ime.visible_range(source_text, range),
                    &theme,
                );
                results.push(decorated);
                byte_start = byte_start.saturating_add(line.text.len()).saturating_add(1);
            }
            results
        });

        let mut y = text_bounds.top();
        for (index, base_line) in lines.iter().enumerate() {
            let line = decorated_lines
                .get(index)
                .and_then(|opt| opt.as_ref())
                .unwrap_or(base_line);
            let origin_x = aligned_line_left(line, text_bounds, TextAlign::Left);
            let _ = line.paint(
                point(origin_x, y),
                line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
            y += wrapped_line_height(line, line_height);
        }

        let painted_symbol_hover_quads = paint_symbol_hover_quads(&mut prepaint.quads, window);

        if focus_handle.is_focused(window)
            && let Some(cursor) = prepaint.quads.cursor_quad.take()
        {
            window.paint_quad(cursor);
        }

        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(lines);
            input.layout_cache_key = prepaint.cache_key.clone();
            input.layout_cache_size = prepaint.cache_size;
            if prepaint.cache_key.is_some() {
                if prepaint.cache_hit {
                    input.layout_cache_hits = input.layout_cache_hits.saturating_add(1);
                } else {
                    input.layout_cache_misses = input.layout_cache_misses.saturating_add(1);
                }
            }
            input.last_bounds = Some(text_bounds);
            input.horizontal_offset = prepaint.horizontal_offset;
            input.last_line_height = line_height;
            input.last_painted_selection_quads = painted_selection_quads;
            input.last_painted_find_quads = painted_find_quads;
            input.last_painted_code_reading_quads = painted_code_reading_quads;
            input.last_painted_symbol_hover_quads = painted_symbol_hover_quads;
        });
    }
}
