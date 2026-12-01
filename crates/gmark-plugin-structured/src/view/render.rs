// @author kongweiguang

//! GPUI `Render` implementation for [`StructuredSurfaceView`].
//!
//! Renders the high-contrast localized mode switcher bar and dispatches to `SourceSurfaceView`,
//! the format-specific structured view, or a Split container with a draggable 7px divider,
//! plus an optional right-side Structured Inspector panel.

use std::sync::Arc;

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::theme::{SurfaceKind, ThemeColors, ThemeManager};
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent,
    Render, SharedString, Stateful, Styled, Window, canvas, div, prelude::*, px, relative,
};

use crate::i18n;
use crate::json_graph::render::render_json_graph_panel;
use crate::json_lines::render::render_json_lines_panel;
use crate::tabular::render::render_tabular_panel;

use super::{SPLIT_DIVIDER_WIDTH, StructuredDomain, StructuredSurfaceView, StructuredViewMode};

impl Render for StructuredSurfaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.source_surface.read(cx).has_pending_pane_events() {
            self.source_surface.update(cx, |source, cx| {
                source.flush_pending_pane_events(window, cx);
            });
        }
        self.ensure_projection_current(cx);
        let theme = cx.global::<ThemeManager>().current_arc();
        let colors = &theme.colors;
        let prefs = cx
            .try_global::<VisualPreferencesManager>()
            .map(VisualPreferencesManager::current)
            .unwrap_or_default();
        let wb = &colors.workbench;
        let editor_mat = wb.material(SurfaceKind::Editor, prefs);

        let mode_bar = self.render_mode_bar(colors, prefs, cx);
        let inspector = (self.mode != StructuredViewMode::Source)
            .then(|| self.render_inspector_panel(colors, prefs, cx))
            .flatten();
        let body = match self.mode {
            StructuredViewMode::Source => div()
                .id("structured-mode-body-source")
                .flex_1()
                .min_h(px(0.0))
                .size_full()
                .child(self.source_surface.clone())
                .into_any_element(),
            StructuredViewMode::Structure => {
                let structured_el = self.render_structured_subdomain(colors, prefs, window, cx);
                div()
                    .id("structured-mode-body-structure")
                    .flex_1()
                    .min_h(px(0.0))
                    .size_full()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .h_full()
                            .overflow_hidden()
                            .child(structured_el),
                    )
                    .children(inspector)
                    .into_any_element()
            }
            StructuredViewMode::Split => {
                let split_el = self.render_split_body(colors, prefs, window, cx);
                div()
                    .id("structured-mode-body-split")
                    .flex_1()
                    .min_h(px(0.0))
                    .size_full()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .child(split_el)
                    .children(inspector)
                    .into_any_element()
            }
        };

        div()
            .id(("gmark-structured-surface", cx.entity().entity_id()))
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(editor_mat.background)
            .text_color(colors.text_default)
            .child(mode_bar)
            .child(body)
    }
}

impl StructuredSurfaceView {
    fn render_mode_bar(
        &self,
        colors: &ThemeColors,
        prefs: ResolvedVisualPreferences,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let wb = &colors.workbench;
        let bar_mat = wb.material(SurfaceKind::Navigation, prefs);
        let source_label = i18n::mode_source(cx);
        let structure_label = i18n::domain_structure_label(cx, &self.domain);
        let split_label = i18n::mode_split(cx);
        let format_badge = i18n::format_language_label(self.format_id);
        let read_only = self.source_surface.read(cx).is_read_only();

        div()
            .id("structured-mode-bar")
            .h(px(30.0))
            .px(px(10.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .border_b_1()
            .border_color(bar_mat.border)
            .bg(bar_mat.background)
            .child(mode_pill(
                "structured-pill-source",
                source_label,
                self.mode == StructuredViewMode::Source,
                colors,
                cx.listener(|this, _, _, cx| this.set_view_mode(StructuredViewMode::Source, cx)),
            ))
            .child(mode_pill(
                "structured-pill-structure",
                structure_label,
                self.mode == StructuredViewMode::Structure,
                colors,
                cx.listener(|this, _, _, cx| {
                    this.set_view_mode(StructuredViewMode::Structure, cx);
                }),
            ))
            .child(mode_pill(
                "structured-pill-split",
                split_label,
                self.mode == StructuredViewMode::Split,
                colors,
                cx.listener(|this, _, _, cx| this.set_view_mode(StructuredViewMode::Split, cx)),
            ))
            .child(
                div()
                    .ml_auto()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .children(read_only.then(|| {
                        div()
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(wb.control_surface)
                            .text_size(px(10.5))
                            .text_color(wb.warning)
                            .child(i18n::read_only_non_utf8_badge(cx))
                    }))
                    .child(
                        div()
                            .id("structured-format-badge")
                            .debug_selector(|| "structured-format-badge".to_owned())
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(wb.control_surface)
                            .text_size(px(10.5))
                            .text_color(wb.text_tertiary)
                            .child(format_badge),
                    ),
            )
    }

    fn render_structured_subdomain(
        &mut self,
        colors: &ThemeColors,
        prefs: ResolvedVisualPreferences,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match &mut self.domain {
            StructuredDomain::JsonGraph(graph) => {
                render_json_graph_panel(graph, colors, prefs, window, cx).into_any_element()
            }
            StructuredDomain::Tabular(tabular) => {
                render_tabular_panel(tabular, colors, prefs, cx).into_any_element()
            }
            StructuredDomain::JsonLines(jsonl) => {
                render_json_lines_panel(jsonl, colors, prefs, cx).into_any_element()
            }
        }
    }

    fn render_split_body(
        &mut self,
        colors: &ThemeColors,
        prefs: ResolvedVisualPreferences,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let wb = &colors.workbench;
        let divider_mat = wb.material(SurfaceKind::Solid, prefs);
        let left_ratio = self.split_ratio;
        let structured_el = self.render_structured_subdomain(colors, prefs, window, cx);
        let bounds_slot = Arc::clone(&self.split_bounds);
        let dragging = self.dragging_split;

        let bounds_probe = canvas(
            move |bounds, _, _| {
                if let Ok(mut guard) = bounds_slot.lock() {
                    *guard = Some(bounds);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();

        div()
            .id("structured-split-container")
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .h_full()
            .flex()
            .flex_row()
            .overflow_hidden()
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if !this.dragging_split {
                    return;
                }
                let bounds = this.split_bounds.lock().ok().and_then(|b| *b);
                if let Some(bounds) = bounds {
                    let total_w = f32::from(bounds.size.width).max(1.0);
                    let rel_x = f32::from(event.position.x - bounds.origin.x);
                    this.set_split_ratio(rel_x / total_w, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if this.dragging_split {
                        this.dragging_split = false;
                        cx.notify();
                    }
                }),
            )
            .child(bounds_probe)
            .child(
                div()
                    .id("structured-split-left-source")
                    .w(relative(left_ratio))
                    .h_full()
                    .min_w(px(160.0))
                    .overflow_hidden()
                    .child(self.source_surface.clone()),
            )
            .child(
                div()
                    .id("structured-split-divider")
                    .w(px(SPLIT_DIVIDER_WIDTH))
                    .h_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_col_resize()
                    .bg(if dragging {
                        wb.accent_soft
                    } else {
                        divider_mat.background
                    })
                    .hover(|s| s.bg(wb.control_hover))
                    .border_l_1()
                    .border_r_1()
                    .border_color(divider_mat.border)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.dragging_split = true;
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .w(px(1.0))
                            .h(px(28.0))
                            .rounded(px(1.0))
                            .bg(if dragging {
                                wb.accent
                            } else {
                                wb.border_strong
                            }),
                    ),
            )
            .child(
                div()
                    .id("structured-split-right-structure")
                    .flex_1()
                    .min_w(px(160.0))
                    .h_full()
                    .overflow_hidden()
                    .child(structured_el),
            )
            .into_any_element()
    }
}

fn mode_pill(
    id: &'static str,
    label: SharedString,
    active: bool,
    colors: &ThemeColors,
    handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let wb = &colors.workbench;
    let active_hover = wb.accent_hover;
    let inactive_hover = wb.control_hover;
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .px(px(8.0))
        .py(px(2.0))
        .rounded(px(5.0))
        .whitespace_nowrap()
        .cursor_pointer()
        .bg(if active {
            wb.accent
        } else {
            wb.control_surface
        })
        .hover(move |s| {
            s.bg(if active {
                active_hover
            } else {
                inactive_hover
            })
        })
        .text_size(px(11.0))
        .font_weight(if active {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .text_color(if active {
            wb.text_inverse
        } else {
            wb.text_secondary
        })
        .child(label)
        .on_click(handler)
}
