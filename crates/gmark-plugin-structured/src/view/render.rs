// @author kongweiguang

//! GPUI `Render` implementation for [`StructuredSurfaceView`].
//!
//! Dispatches directly to `SourceSurfaceView`, the format-specific structured view (`Live` or
//! read-only `Preview`), or a shared `gmark_plugin_sdk::render_split_container` Split host,
//! plus an optional right-side Structured Inspector panel.

use gmark_config::ResolvedVisualPreferences;
use gmark_plugin_sdk::{SplitContainerTheme, render_split_container};
use gmark_ui::theme::{SurfaceKind, ThemeColors, ThemeManager};
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::{AnyElement, Context, IntoElement, Render, Styled, Window, div, prelude::*, px};

use crate::json_graph::render::render_json_graph_panel;
use crate::json_lines::render::render_json_lines_panel;
use crate::tabular::render::render_tabular_panel;

use super::{StructuredDomain, StructuredSurfaceView, StructuredViewMode};

impl Render for StructuredSurfaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.pending_focus_restore {
            self.pending_focus_restore = false;
            window.focus(&self.focus_handle, cx);
        }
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
            StructuredViewMode::Live | StructuredViewMode::Preview => {
                let structured_el = self.render_structured_subdomain(colors, prefs, window, cx);
                let id = if self.mode == StructuredViewMode::Preview {
                    "structured-mode-body-preview"
                } else {
                    "structured-mode-body-live"
                };
                div()
                    .id(id)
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
            .on_key_down(cx.listener(Self::handle_key_down))
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(editor_mat.background)
            .text_color(colors.text_default)
            .child(body)
    }
}

impl StructuredSurfaceView {
    fn render_structured_subdomain(
        &mut self,
        colors: &ThemeColors,
        prefs: ResolvedVisualPreferences,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let read_only = self.is_read_only_effective(cx);
        match &mut self.domain {
            StructuredDomain::JsonGraph(graph) => {
                render_json_graph_panel(graph, read_only, colors, prefs, window, cx)
                    .into_any_element()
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
        let structured_el = self.render_structured_subdomain(colors, prefs, window, cx);
        let left_el = self.source_surface.clone().into_any_element();
        let state_snapshot = self.split_state.clone();
        render_split_container(
            "structured-split",
            &state_snapshot,
            (left_el, structured_el),
            SplitContainerTheme { colors, prefs },
            cx,
            |this| &mut this.split_state,
            |_, _, _| {},
        )
    }
}
