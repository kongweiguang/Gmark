// @author kongweiguang

//! Sticky Scroll scope-chain math for the source viewport.

use gmark_source_tools::ScopeHeader;
use gmark_ui::theme::{SurfaceKind, ThemeManager};
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::{AnyElement, Context, IntoElement, Styled, div, prelude::*, px};

use super::SourceSurfaceView;
use super::render_rows::SourceListMetrics;
use super::scroll_metrics::{SOURCE_GUTTER_LEFT_PAD, SOURCE_GUTTER_NUMBER_GAP};

/// One pinned scope and its fractional push-out offset in logical pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct StickyScope {
    pub header: ScopeHeader,
    /// Negative values move a closing scope smoothly out of its pinned band.
    pub push_out_px: f32,
}

/// Computes the enclosing outer-to-inner scope chain for the top visible logical line.
///
/// At most five rows and `floor(visible_rows * 40%)` rows are pinned. A scope whose end approaches
/// its band receives a bounded negative offset, producing a smooth push-out instead of a sudden pop.
#[must_use]
pub fn compute_sticky_scopes(
    headers: &[ScopeHeader],
    top_line: usize,
    visible_rows: usize,
    row_height: f32,
) -> Vec<StickyScope> {
    let max_rows = visible_rows.saturating_mul(2).saturating_div(5).min(5);
    if max_rows == 0 {
        return Vec::new();
    }
    let mut chain: Vec<ScopeHeader> = headers
        .iter()
        .filter(|header| header.start_line < top_line && header.end_line >= top_line)
        .cloned()
        .collect();
    chain.sort_by(|left, right| {
        (left.start_line, left.level, &left.text).cmp(&(right.start_line, right.level, &right.text))
    });
    chain.dedup_by(|right, left| {
        right.start_line == left.start_line
            && right.end_line == left.end_line
            && right.text == left.text
    });
    if chain.len() > max_rows {
        chain = chain.split_off(chain.len() - max_rows);
    }

    let row_height = if row_height.is_finite() {
        row_height.max(0.0)
    } else {
        0.0
    };
    chain
        .into_iter()
        .enumerate()
        .map(|(index, header)| {
            let pinned_bottom = index.saturating_add(1) as f32 * row_height;
            let scope_bottom =
                header.end_line.saturating_sub(top_line).saturating_add(1) as f32 * row_height;
            let push_out_px = (scope_bottom - pinned_bottom).clamp(-row_height, 0.0);
            StickyScope {
                header,
                push_out_px,
            }
        })
        .collect()
}

impl SourceSurfaceView {
    /// Renders pinned scopes inside the code viewport, aligned to the existing logical gutter.
    ///
    /// Soft wrap disables the overlay because native continuation rows no longer share a fixed
    /// logical-row height. Clicking a header uses the normal forced-jump navigation path.
    pub(super) fn render_sticky_scroll(
        &self,
        metrics: SourceListMetrics,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.soft_wrap_enabled() {
            return None;
        }
        let scroll = self.scroll_handle.0.borrow().base_handle.clone();
        let viewport_h = f32::from(scroll.bounds().size.height);
        let visible_rows = (viewport_h / metrics.row_height.max(1.0)).ceil().max(1.0) as usize;
        let top_line = self
            .last_visible_lines
            .start
            .min(self.line_count().saturating_sub(1));
        let scopes = compute_sticky_scopes(
            &self.scope_headers,
            top_line,
            visible_rows,
            metrics.row_height,
        );
        if scopes.is_empty() {
            return None;
        }

        let theme = cx.global::<ThemeManager>().current_arc();
        let colors = &theme.colors;
        let visual_prefs = cx
            .try_global::<VisualPreferencesManager>()
            .map(VisualPreferencesManager::current)
            .unwrap_or_default();
        let editor_material = colors.workbench.material(SurfaceKind::Editor, visual_prefs);
        let overlay_height = scopes.len() as f32 * metrics.row_height;
        let rows = scopes
            .into_iter()
            .map(|scope| {
                let line = scope.header.start_line;
                let remaining_gutter = (metrics.gutter_width - metrics.number_width).max(0.0);
                div()
                    .id(("gmark-source-sticky-scope", line))
                    .relative()
                    .top(px(scope.push_out_px))
                    .h(px(metrics.row_height))
                    .w_full()
                    .flex()
                    .items_center()
                    .bg(editor_material.background)
                    .text_color(colors.text_default)
                    .cursor_pointer()
                    .hover(|style| style.bg(colors.active_line_bg))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.navigate_to_line_and_column(line, 0, cx);
                    }))
                    .child(
                        div()
                            .w(px(metrics.gutter_width))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .text_color(colors.text_placeholder)
                            .child(
                                div()
                                    .w(px(metrics.number_width))
                                    .pl(px(SOURCE_GUTTER_LEFT_PAD))
                                    .pr(px(SOURCE_GUTTER_NUMBER_GAP))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(metrics.number_text_size))
                                    .text_align(gpui::TextAlign::Right)
                                    .child((line + 1).to_string()),
                            )
                            .child(div().w(px(remaining_gutter)).h_full()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(scope.header.text),
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        Some(
            div()
                .id("gmark-source-sticky-scroll")
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(overlay_height))
                .flex()
                .flex_col()
                .bg(editor_material.background)
                .border_b(px(1.0))
                .border_color(editor_material.border.opacity(0.65))
                .children(rows)
                .into_any_element(),
        )
    }
}
