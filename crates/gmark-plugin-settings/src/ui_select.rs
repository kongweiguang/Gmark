// @author kongweiguang

//! Shared settings page dropdown: exclusive overlay, viewport positioning, outside-click isolation, and on-demand text measurement caching.
//!
//! Key performance constraints:
//! - In the closed state, never `shape_line` all options; only measure the single label when the current selection changes;
//! - In the expanded state, memoize `max_label_width` by `(font_hash, font_size_bits, options_hash)`,
//!   computed during the render phase on the first expanded frame, balancing zero repeated shaping with first-frame precise alignment.

use crate::state::SettingsView;
use gmark_ui::theme::{SurfaceKind, Theme, workbench::ResolvedVisualPreferences};
use gpui::{prelude::FluentBuilder, *};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

/// Trigger bounds and on-demand text measurement cache for a single dropdown.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SelectMeasurement {
    pub(crate) bounds: Bounds<Pixels>,
    pub(crate) max_label_width: Pixels,
    pub(crate) options_key: Option<(u64, u32)>,
    pub(crate) active_key: Option<(u64, u32)>,
}

/// Options keep a stable slug so translation changes do not break tests and targeting.
#[derive(Clone)]
pub(crate) struct SelectOption<T> {
    pub value: T,
    pub label: SharedString,
    pub slug: String,
}

type OnSelect<T> = Rc<dyn Fn(T, &mut SettingsView, &mut Context<SettingsView>)>;

/// Trigger and overlay share the same frame's theme, window context, and material preferences.
pub(crate) struct SelectAppearance<'a> {
    pub theme: &'a Theme,
    pub visual_prefs: ResolvedVisualPreferences,
    pub disabled: bool,
    pub window: &'a Window,
}

fn measure_label_width(label: &str, font: &Font, font_size: Pixels, window: &Window) -> Pixels {
    label
        .split('\n')
        .filter(|l| !l.is_empty())
        .map(|line| {
            window
                .text_system()
                .shape_line(
                    line.to_owned().into(),
                    font_size,
                    &[TextRun {
                        len: line.len(),
                        font: font.clone(),
                        color: Hsla::default(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }],
                    None,
                )
                .width
        })
        .fold(px(0.0), Pixels::max)
}

fn hash_font_and_labels<T: Hash>(font: &Font, labels: impl Iterator<Item = T>) -> u64 {
    let mut h = DefaultHasher::new();
    font.family.hash(&mut h);
    font.weight.hash(&mut h);
    font.style.hash(&mut h);
    for l in labels {
        l.hash(&mut h);
    }
    h.finish()
}

/// Separates trigger measurement from the overlay, avoiding scroll-container clipping of the menu or click-through.
pub(crate) fn dropdown_select<T: Clone + PartialEq + 'static>(
    view: &SettingsView,
    id: &'static str,
    options: Vec<SelectOption<T>>,
    selected: T,
    on_select: OnSelect<T>,
    appearance: SelectAppearance<'_>,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let SelectAppearance {
        theme,
        visual_prefs,
        disabled,
        window,
    } = appearance;
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let elevated = wb.material(SurfaceKind::Elevated, visual_prefs);
    let is_open = !disabled && view.open_select_id() == Some(id);
    let label = options
        .iter()
        .find(|o| o.value == selected)
        .map(|o| o.label.clone())
        .unwrap_or_default();
    let selected_index = options
        .iter()
        .position(|o| o.value == selected)
        .unwrap_or(0);

    let font = window.text_style().font();
    let font_size = rems(0.75).to_pixels(window.rem_size());
    let font_bits = f32::from(font_size).to_bits();
    let (bounds, max_label_width) = {
        let mut store = view.select_bounds.borrow_mut();
        let entry = store.entry(id.to_owned()).or_default();
        if is_open {
            let key = (
                hash_font_and_labels(&font, options.iter().map(|o| o.label.as_ref())),
                font_bits,
            );
            if entry.options_key != Some(key) {
                entry.max_label_width = options
                    .iter()
                    .map(|o| measure_label_width(o.label.as_ref(), &font, font_size, window))
                    .fold(px(0.0), Pixels::max);
                entry.options_key = Some(key);
                view.select_option_shapes
                    .set(view.select_option_shapes.get() + options.len() as u64);
            }
        } else {
            let key = (
                hash_font_and_labels(&font, std::iter::once(label.as_ref())),
                font_bits,
            );
            if entry.active_key != Some(key) {
                let _ = measure_label_width(label.as_ref(), &font, font_size, window);
                entry.active_key = Some(key);
                view.select_active_shapes
                    .set(view.select_active_shapes.get() + 1);
            }
        }
        (entry.bounds, entry.max_label_width)
    };

    let focus = {
        let mut map = view.select_focus.borrow_mut();
        let entry = map
            .entry(id.to_owned())
            .or_insert_with(|| cx.focus_handle().tab_stop(!disabled).tab_index(0));
        let updated = entry.clone().tab_stop(!disabled);
        *entry = updated.clone();
        updated
    };
    let focus_click = focus.clone();
    let kb_opts = options.clone();
    let kb_select = Rc::clone(&on_select);
    let bounds_store = Rc::clone(&view.select_bounds);
    let probe = canvas(
        move |b, _, _| {
            bounds_store
                .borrow_mut()
                .entry(id.to_owned())
                .or_default()
                .bounds = b;
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0();

    let mut trigger = div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .when(!disabled, |el| el.tab_index(0).track_focus(&focus))
        .focus(move |s| s.border_color(wb.focus_ring))
        .relative()
        .w(px(148.0))
        .max_w_full()
        .h(px(28.0))
        .px(px(10.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(if is_open { wb.accent } else { solid.border })
        .bg(wb.control_surface)
        .when(!disabled, |el| {
            el.hover(move |s| s.bg(wb.control_hover))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, w, cx| {
                        this.toggle_select(id, cx);
                        this.select_cursor = selected_index;
                        this.select_scroll.scroll_to_item(selected_index);
                        w.focus(&focus_click, cx);
                        cx.stop_propagation();
                    }),
                )
                .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, w, cx| {
                    let open = this.open_select_id() == Some(id);
                    match ev.keystroke.key.as_str() {
                        "tab" => {
                            this.close_select(cx);
                            if ev.keystroke.modifiers.shift
                                && matches!(
                                    id,
                                    "settings-language-select"
                                        | "settings-format-mode-markdown"
                                        | "settings-resource-insert"
                                )
                            {
                                w.focus(&this.search_input.focus_handle(cx), cx);
                            } else if ev.keystroke.modifiers.shift {
                                w.focus_prev(cx);
                            } else {
                                w.focus_next(cx);
                            }
                            cx.stop_propagation();
                        }
                        "enter" | "space" if open => {
                            if let Some(opt) = kb_opts.get(this.select_cursor) {
                                kb_select(opt.value.clone(), this, cx);
                            }
                            this.close_select(cx);
                            cx.stop_propagation();
                        }
                        "enter" | "space" => {
                            this.toggle_select(id, cx);
                            this.select_cursor = selected_index;
                            this.select_scroll.scroll_to_item(selected_index);
                            cx.stop_propagation();
                        }
                        "down" | "up" if open && !kb_opts.is_empty() => {
                            this.select_cursor = if ev.keystroke.key == "down" {
                                (this.select_cursor + 1).min(kb_opts.len() - 1)
                            } else {
                                this.select_cursor.saturating_sub(1)
                            };
                            this.select_scroll.scroll_to_item(this.select_cursor);
                            cx.notify();
                            cx.stop_propagation();
                        }
                        _ => {}
                    }
                }))
        })
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(probe)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_xs()
                .text_color(if disabled {
                    wb.text_tertiary
                } else {
                    wb.text_primary
                })
                .child(label),
        )
        .child(
            svg()
                .path(if is_open {
                    "icon/ui/chevron-up.svg"
                } else {
                    "icon/ui/chevron-down.svg"
                })
                .size(px(14.0))
                .flex_shrink_0()
                .text_color(if disabled { wb.text_tertiary } else { wb.icon }),
        );

    if is_open {
        let panel_sel = format!("{id}-panel");
        let debug_panel = panel_sel.clone();
        let vw = (view.select_viewport.width - px(16.0)).max(px(0.0));
        let (origin, pw, ph) = if bounds.size.width > px(0.0) {
            let pw = (max_label_width + px(48.0))
                .max(bounds.size.width.max(px(148.0)))
                .min(px(220.0))
                .min(vw)
                .min((bounds.right() - px(8.0)).max(px(0.0)));
            let left = (bounds.right() - pw).max(px(8.0));
            let above = (bounds.top() - px(10.0)).max(px(0.0));
            let below = (view.select_viewport.height - bounds.bottom() - px(10.0)).max(px(0.0));
            let desired = px(options.len() as f32 * 30.0 + 8.0);
            if below >= desired || below >= above {
                (
                    point(left, bounds.bottom() + px(2.0)),
                    pw,
                    desired.min(below),
                )
            } else {
                let h = desired.min(above);
                (point(left, bounds.top() - h - px(2.0)), pw, h)
            }
        } else {
            (
                point(px(8.0), px(8.0)),
                px(148.0).min(vw),
                (view.select_viewport.height - px(16.0)).max(px(0.0)),
            )
        };
        let mut panel = div()
            .id(SharedString::from(panel_sel))
            .debug_selector(move || debug_panel.clone())
            .w(pw)
            .h(ph)
            .overflow_y_scroll()
            .track_scroll(&view.select_scroll)
            .occlude()
            .p(px(4.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(elevated.border)
            .bg(elevated.background)
            .when(
                !visual_prefs.high_contrast && elevated.shadow.a > 0.0,
                |s| s.shadow_lg(),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        for (index, opt) in options.into_iter().enumerate() {
            let active = opt.value == selected;
            let select = Rc::clone(&on_select);
            let value = opt.value;
            let sel = format!("{id}-opt-{}", opt.slug);
            let dbg = sel.clone();
            panel = panel.child(
                div()
                    .id(SharedString::from(sel))
                    .debug_selector(move || dbg.clone())
                    .h(px(28.0))
                    .flex_shrink_0()
                    .px(px(8.0))
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .bg(if index == view.select_cursor {
                        wb.control_hover
                    } else {
                        elevated.background
                    })
                    .cursor_pointer()
                    .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                        if *h && this.select_cursor != index {
                            this.select_cursor = index;
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            select(value.clone(), this, cx);
                            this.close_select(cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(div().w(px(14.0)).flex_shrink_0().when(active, |s| {
                        s.child(
                            svg()
                                .path("icon/ui/check.svg")
                                .size(px(14.0))
                                .text_color(wb.accent),
                        )
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_xs()
                            .text_color(wb.text_primary)
                            .child(opt.label),
                    ),
            );
        }
        let backdrop = anchored().position(point(px(0.0), px(0.0))).child(
            div()
                .id("settings-select-backdrop")
                .debug_selector(|| "settings-select-backdrop".to_owned())
                .w(view.select_viewport.width)
                .h(view.select_viewport.height)
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_select(cx);
                        cx.stop_propagation();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _, cx| {
                        this.close_select(cx);
                        cx.stop_propagation();
                    }),
                ),
        );
        trigger = trigger.child(
            deferred(
                div().child(backdrop).child(
                    anchored()
                        .position(origin)
                        .snap_to_window_with_margin(px(8.0))
                        .child(panel),
                ),
            )
            .with_priority(60),
        );
    }
    trigger.into_any_element()
}

impl SettingsView {
    /// Single-instance state prevents multiple overlays from competing for input and focus.
    pub fn open_select_id(&self) -> Option<&str> {
        self.open_select_id.as_deref()
    }

    /// Clicking the same trigger again closes it; other triggers replace the current panel and mutually-exclusively close the font picker.
    pub fn toggle_select(&mut self, id: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.reset_font_picker_state(cx);
        let id = id.into();
        self.open_select_id = if self.open_select_id.as_ref() == Some(&id) {
            None
        } else {
            Some(id)
        };
        cx.notify();
    }

    /// Unified cleanup of transient state, avoiding invisible leftover masks after page switches or cancellation.
    pub fn close_select(&mut self, cx: &mut Context<Self>) {
        if self.open_select_id.take().is_some() {
            cx.notify();
        }
    }
}
