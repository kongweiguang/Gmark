// @author kongweiguang

//! Low-level GPUI [`Element`] painting single-line text, placeholder, selection, IME underline, and caret for [`TextInput`].

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Context, CursorStyle, Element, ElementId,
    ElementInputHandler, Entity, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId,
    IntoElement, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad,
    Pixels, Render, ShapedLine, SharedString, Size, Style, Styled, TextRun, Window, div, fill,
    point, prelude::*, px, relative, size,
};

use super::input::{TextInput, TextInputEvent, TextInputLayoutCacheKey, TextInputSlot};
use super::shared_ops::build_ime_marked_runs;
use super::source_layout::{compute_scale_bits, source_monospace_font_family};
use crate::theme::{ThemeManager, workbench::SurfaceKind};
use crate::visual_preferences::VisualPreferencesManager;

const FALLBACK_MIN_CONTENT_WIDTH: f32 = 120.0;
const HORIZONTAL_SCROLL_MARGIN: f32 = 8.0;

/// Single-line text viewport element embedded inside [`TextInput`].
pub(super) struct TextInputElement {
    input: Entity<TextInput>,
}

impl TextInputElement {
    /// Creates a new text element bound to `input`.
    pub(super) fn new(input: Entity<TextInput>) -> Self {
        Self { input }
    }
}

/// Prepared frame geometry handed from `prepaint` to `paint`.
pub(super) struct TextInputPrepaintState {
    line: Option<ShapedLine>,
    cache_key: TextInputLayoutCacheKey,
    cache_hit: bool,
    horizontal_offset: Pixels,
    selection: Option<PaintQuad>,
    cursor: Option<PaintQuad>,
    hitbox: Hitbox,
}

impl Element for TextInputElement {
    type RequestLayoutState = ();
    type PrepaintState = TextInputPrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    /// Reserves full horizontal width inside flex rows and refuses 1px `MinContent` collapse.
    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        _cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.min_size.width = px(0.0).into();
        style.flex_grow = 1.0;
        style.flex_shrink = 1.0;
        let line_height = window.line_height().max(px(20.0));
        let layout_id = window.request_measured_layout(
            style,
            move |known_dimensions, available_space, _window, _cx| {
                let width = known_dimensions
                    .width
                    .unwrap_or(match available_space.width {
                        AvailableSpace::Definite(width) => width.max(px(1.0)),
                        AvailableSpace::MinContent | AvailableSpace::MaxContent => {
                            px(FALLBACK_MIN_CONTENT_WIDTH)
                        }
                    });
                let height = known_dimensions.height.unwrap_or(line_height);
                Size { width, height }
            },
        );
        (layout_id, ())
    }

    /// Shapes visible text (or placeholder), computes horizontal pan to keep caret visible, and builds selection/caret quads.
    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let theme = cx.global::<ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        let input = self.input.read(cx);
        let visible = input.ime.visible_text(&input.text);
        let is_placeholder = visible.is_empty();
        let display_text: SharedString = if is_placeholder {
            input.options.placeholder.clone()
        } else {
            visible.into_owned().into()
        };

        let style = window.text_style();
        let font = style.font();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let scale_bits = compute_scale_bits(window.scale_factor(), window.rem_size());
        let run_color = if is_placeholder {
            wb.text_tertiary
        } else if input.options.read_only {
            wb.text_secondary
        } else {
            wb.text_primary
        };
        let marked_range = (!is_placeholder)
            .then(|| input.ime.marked_range())
            .flatten();
        let preedit_accent = wb.accent;

        let cache_key = TextInputLayoutCacheKey {
            text: display_text.as_ref().to_owned(),
            is_placeholder,
            font: font.clone(),
            font_size_bits: f32::from(font_size).to_bits(),
            scale_bits,
            run_color,
            marked_range: marked_range.clone(),
            preedit_accent,
        };

        let (line, cache_hit) = if input.layout_cache_key.as_ref() == Some(&cache_key)
            && let Some(cached) = input.last_layout.as_ref()
        {
            (cached.clone(), true)
        } else {
            let base_run = TextRun {
                len: display_text.len(),
                font,
                color: run_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let runs =
                build_ime_marked_runs(display_text.len(), base_run, marked_range, preedit_accent);
            let shaped =
                window
                    .text_system()
                    .shape_line(display_text.clone(), font_size, &runs, None);
            (shaped, false)
        };
        let focused = input.focus_handle.is_focused(window);
        let ime_selection = input.ime.render_selection();
        let (selected_range, reversed) = ime_selection
            .unwrap_or_else(|| (input.selected_range.clone(), input.selection_reversed));
        let cursor_offset = if is_placeholder {
            0
        } else if reversed {
            selected_range.start.min(display_text.len())
        } else {
            selected_range.end.min(display_text.len())
        };

        let viewport_width = bounds.size.width.max(px(1.0));
        let margin = px(HORIZONTAL_SCROLL_MARGIN).min(viewport_width / 4.0);
        let max_offset = (line.width - viewport_width + margin).max(px(0.0));
        let mut horizontal_offset = input.horizontal_offset.max(px(0.0)).min(max_offset);
        if focused && !input.is_selecting && !is_placeholder {
            let caret_x = line.x_for_index(cursor_offset);
            if caret_x - horizontal_offset < margin {
                horizontal_offset = (caret_x - margin).max(px(0.0));
            } else if caret_x - horizontal_offset > viewport_width - margin {
                horizontal_offset = (caret_x - viewport_width + margin).min(max_offset);
            }
        } else if is_placeholder {
            horizontal_offset = px(0.0);
        }

        let selection = if focused && !is_placeholder && !selected_range.is_empty() {
            let start_x = line.x_for_index(selected_range.start.min(display_text.len()));
            let end_x = line.x_for_index(selected_range.end.min(display_text.len()));
            let left = (bounds.left() - horizontal_offset + start_x).max(bounds.left());
            let right = (bounds.left() - horizontal_offset + end_x).min(bounds.right());
            (right > left).then(|| {
                fill(
                    Bounds::from_corners(point(left, bounds.top()), point(right, bounds.bottom())),
                    wb.selection,
                )
            })
        } else {
            None
        };

        let cursor = if focused && (is_placeholder || selected_range.is_empty()) {
            let caret_x = if is_placeholder {
                px(0.0)
            } else {
                line.x_for_index(cursor_offset)
            };
            let cursor_height = font_size.min(bounds.size.height);
            let cursor_top = bounds.top() + (bounds.size.height - cursor_height) / 2.0;
            let cursor_left = bounds.left() - horizontal_offset + caret_x;
            Some(fill(
                Bounds::new(
                    point(cursor_left, cursor_top),
                    size(px(theme.dimensions.cursor_width), cursor_height),
                ),
                wb.caret,
            ))
        } else {
            None
        };

        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);

        TextInputPrepaintState {
            line: Some(line),
            cache_key,
            cache_hit,
            horizontal_offset,
            selection,
            cursor,
            hitbox,
        }
    }

    /// Registers native IME input when focused and paints selection, text line, and caret.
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
        if prepaint.hitbox.is_hovered(window) {
            window.set_cursor_style(CursorStyle::IBeam, &prepaint.hitbox);
        }

        let focus_handle = self.input.read(cx).focus_handle.clone();
        if focus_handle.is_focused(window) {
            window.handle_input(
                &focus_handle,
                ElementInputHandler::new(bounds, self.input.clone()),
                cx,
            );
        }

        if let Some(selection) = prepaint.selection.take() {
            window.paint_quad(selection);
        }

        if let Some(line) = prepaint.line.take() {
            let text_origin = point(
                bounds.origin.x - prepaint.horizontal_offset,
                bounds.origin.y,
            );
            let _ = line.paint(
                text_origin,
                bounds.size.height,
                gpui::TextAlign::Left,
                None,
                window,
                cx,
            );
            let horizontal_offset = prepaint.horizontal_offset;
            let cache_key = prepaint.cache_key.clone();
            let cache_hit = prepaint.cache_hit;
            self.input.update(cx, |input, _cx| {
                input.last_layout = Some(line);
                input.layout_cache_key = Some(cache_key);
                if cache_hit {
                    input.layout_cache_hits = input.layout_cache_hits.saturating_add(1);
                } else {
                    input.layout_cache_misses = input.layout_cache_misses.saturating_add(1);
                }
                input.last_bounds = Some(bounds);
                input.horizontal_offset = horizontal_offset;
            });
        }

        if focus_handle.is_focused(window)
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }
    }
}

impl TextInput {
    fn ensure_focus_subscriptions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_subscriptions.is_empty() {
            return;
        }
        let handle = self.focus_handle.clone();
        let on_focus = cx.on_focus(&handle, window, |this, _window, cx| {
            if this.options.select_all_on_focus && !this.text.is_empty() {
                this.selected_range = 0..this.text.len();
                this.selection_reversed = false;
            }
            cx.notify();
        });
        let on_blur = cx.on_blur(&handle, window, |this, window, cx| {
            if this.ime.has_active_ime_composition() {
                let _ = this.finish_ime_composition(window, cx);
            }
            this.clear_pointer_drag_state();
            cx.emit(TextInputEvent::FocusLost);
            cx.notify();
        });
        self.focus_subscriptions.push(on_focus);
        self.focus_subscriptions.push(on_blur);
    }

    fn render_slot(
        slot: &TextInputSlot,
        muted_color: Hsla,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        match slot {
            TextInputSlot::Text(label) => div()
                .flex_none()
                .text_xs()
                .text_color(muted_color)
                .child(label.clone())
                .into_any_element(),
            TextInputSlot::Element(factory) => factory(window, cx),
        }
    }
}

impl Render for TextInput {
    /// Renders a focusable single-line input box using semantic workbench tokens and anti-collapse sizing.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_focus_subscriptions(window, cx);
        let theme = cx.global::<ThemeManager>().current_arc();
        let prefs = VisualPreferencesManager::resolved_in(cx);
        let wb = &theme.colors.workbench;
        let material = wb.material(SurfaceKind::Solid, prefs);
        let focused = self.focus_handle.is_focused(window);
        let border_color = if focused {
            wb.focus_ring
        } else {
            material.border
        };
        let background = if self.options.read_only {
            material.background
        } else {
            wb.input_surface
        };
        let text_color = if self.options.read_only {
            wb.text_secondary
        } else {
            wb.text_primary
        };

        let prefix = self
            .prefix_slot
            .as_ref()
            .map(|slot| Self::render_slot(slot, wb.text_tertiary, window, cx));
        let suffix = self
            .suffix_slot
            .as_ref()
            .map(|slot| Self::render_slot(slot, wb.text_tertiary, window, cx));

        let mut root = div()
            .id(("gmark-text-input", cx.entity().entity_id()))
            .key_context("BlockEditor")
            .track_focus(&self.focus_handle)
            .flex()
            .items_center()
            .gap(px(6.0))
            .min_w(px(0.0))
            .w_full()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(theme.dimensions.code_language_input_radius))
            .bg(background)
            .border_1()
            .border_color(border_color)
            .text_sm()
            .text_color(text_color)
            .when(self.options.monospace, |el| {
                el.font_family(source_monospace_font_family())
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.handle_mouse_down(event, window, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                this.handle_mouse_move(event, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _window, cx| {
                    this.handle_mouse_up(event, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _window, cx| {
                    this.handle_mouse_up(event, cx);
                }),
            )
            .on_action(cx.listener(Self::on_move_left))
            .on_action(cx.listener(Self::on_move_right))
            .on_action(cx.listener(Self::on_word_move_left))
            .on_action(cx.listener(Self::on_word_move_right))
            .on_action(cx.listener(Self::on_home))
            .on_action(cx.listener(Self::on_end))
            .on_action(cx.listener(Self::on_select_left))
            .on_action(cx.listener(Self::on_select_right))
            .on_action(cx.listener(Self::on_word_select_left))
            .on_action(cx.listener(Self::on_word_select_right))
            .on_action(cx.listener(Self::on_select_home))
            .on_action(cx.listener(Self::on_select_end))
            .on_action(cx.listener(Self::on_select_all))
            .on_action(cx.listener(Self::on_delete_back))
            .on_action(cx.listener(Self::on_delete_forward))
            .on_action(cx.listener(Self::on_word_delete_back))
            .on_action(cx.listener(Self::on_word_delete_forward))
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_cut))
            .on_action(cx.listener(Self::on_paste))
            .on_action(cx.listener(Self::on_paste_plain))
            .on_action(cx.listener(Self::on_undo))
            .on_action(cx.listener(Self::on_redo))
            .on_action(cx.listener(Self::on_submit_action))
            .on_action(cx.listener(Self::on_cancel_action))
            .on_action(cx.listener(Self::on_focus_prev))
            .on_action(cx.listener(Self::on_focus_next))
            .on_action(cx.listener(Self::on_tab))
            .on_action(cx.listener(Self::on_back_tab));

        if let Some(prefix_el) = prefix {
            root = root.child(prefix_el);
        }

        root = root.child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .child(TextInputElement::new(cx.entity())),
        );

        if let Some(suffix_el) = suffix {
            root = root.child(suffix_el);
        }

        root
    }
}
