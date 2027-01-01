// @author kongweiguang

//! GPUI `Render` implementation for [`StructuredSurfaceView`].
//!
//! Dispatches directly to `SourceSurfaceView`, the format-specific structured view (`Live` or
//! read-only `Preview`), or a shared `gmark_plugin_sdk::render_split_container` Split host,
//! plus an optional right-side Structured Inspector panel, applying deferred focus transfers
//! and flushing queued `PaneItemEvent`s.

use gmark_config::ResolvedVisualPreferences;
use gmark_plugin_sdk::{SplitContainerTheme, render_split_container};
use gmark_ui::text::ResolvedGpuiFont;
use gmark_ui::theme::{SurfaceKind, ThemeColors, ThemeManager, ThemeTypography};
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::{
    AnyElement, Context, Focusable as _, IntoElement, Render, Styled, Window, div, prelude::*, px,
};

use crate::json_graph::render::{JsonGraphRenderStyle, render_json_graph_panel};
use crate::json_lines::render::{JsonLinesRenderStyle, render_json_lines_panel};
use crate::tabular::render::{TabularRenderStyle, render_tabular_panel};

use super::{PendingFocusTarget, StructuredDomain, StructuredSurfaceView, StructuredViewMode};

impl Render for StructuredSurfaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(target) = self.pending_focus.take() {
            let handle = match target {
                PendingFocusTarget::Surface => Some(self.focus_handle.clone()),
                PendingFocusTarget::TabularCellInput => match &self.domain {
                    StructuredDomain::Tabular(t) => Some(t.cell_input.read(cx).focus_handle(cx)),
                    _ => Some(self.focus_handle.clone()),
                },
                PendingFocusTarget::JsonLinesEditInput => match &self.domain {
                    StructuredDomain::JsonLines(j) => Some(j.edit_input.read(cx).focus_handle(cx)),
                    _ => Some(self.focus_handle.clone()),
                },
            };
            if let Some(handle) = handle {
                window.focus(&handle, cx);
            }
        }
        self.flush_pending_pane_events(window, cx);
        if self.source_surface.read(cx).has_pending_pane_events() {
            self.source_surface.update(cx, |source, cx| {
                source.flush_pending_pane_events(window, cx);
            });
        }
        // Source mode completely skips projection parsing; even when a background debounced parse is in flight, a render frame does not jump ahead with a synchronous reparse.
        if self.mode != StructuredViewMode::Source {
            let current_rev = self.source_surface.read(cx).document().revision();
            let pending_same_rev = self.pending_projection_revision == Some(current_rev)
                && self.projection_task.is_some();
            if !pending_same_rev {
                self.ensure_projection_current(cx);
            }
        }
        let theme = cx.global::<ThemeManager>().current_arc();
        let colors = &theme.colors;
        let typography = &theme.typography;
        let font_spec = self.source_surface.read(cx).resolved_font_spec();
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
                let structured_el = self
                    .render_structured_subdomain(colors, typography, font_spec, prefs, window, cx);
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
                let split_el =
                    self.render_split_body(colors, typography, font_spec, prefs, window, cx);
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
        typography: &ThemeTypography,
        font_spec: ResolvedGpuiFont,
        prefs: ResolvedVisualPreferences,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let read_only = self.is_read_only_effective(cx);
        match &mut self.domain {
            StructuredDomain::JsonGraph(graph) => render_json_graph_panel(
                graph,
                JsonGraphRenderStyle {
                    read_only,
                    colors,
                    typography,
                    font_spec,
                    prefs,
                },
                window,
                cx,
            )
            .into_any_element(),
            StructuredDomain::Tabular(tabular) => render_tabular_panel(
                tabular,
                TabularRenderStyle {
                    read_only,
                    colors,
                    typography,
                    font_spec,
                    prefs,
                },
                window,
                cx,
            )
            .into_any_element(),
            StructuredDomain::JsonLines(jsonl) => render_json_lines_panel(
                jsonl,
                JsonLinesRenderStyle {
                    read_only,
                    colors,
                    typography,
                    font_spec,
                    prefs,
                },
                cx,
            )
            .into_any_element(),
        }
    }

    fn render_split_body(
        &mut self,
        colors: &ThemeColors,
        typography: &ThemeTypography,
        font_spec: ResolvedGpuiFont,
        prefs: ResolvedVisualPreferences,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let structured_el =
            self.render_structured_subdomain(colors, typography, font_spec, prefs, window, cx);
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
