// @author kongweiguang

//! Sticky Scroll highlight cache, navigation jump, and aligned GPUI overlay rendering.

use std::collections::BTreeMap;
use std::sync::Arc;

use gmark_document_core::{SourceAffinity, SourceSelection};
use gmark_plugin_sdk::PaneItemEvent;
use gmark_source_tools::{
    ScopeHeader, SourceLanguage, build_source_syntax_contexts, highlight_source,
};
use gmark_ui::code_highlight::{
    CodeHighlightResult, code_highlight_color, project_highlight_result,
};
use gmark_ui::text_editing::clamp_grapheme_boundary;
use gmark_ui::theme::{SurfaceKind, ThemeColors, ThemeManager};
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::{
    AnyElement, BoxShadow, Context, HighlightStyle, IntoElement, MouseButton, SharedString, Styled,
    StyledText, TextAlign, div, point, prelude::*, px,
};

use crate::window::{BoundedLineWindow, read_bounded_line_window, source_window_start_for_anchor};

use super::render_rows::{SourceListMetrics, SourceRowStyle};
use super::scroll_metrics::{
    SOURCE_GUTTER_LEFT_PAD, SOURCE_GUTTER_NUMBER_GAP, SOURCE_ROW_RIGHT_PADDING,
};
use super::sticky::{
    STICKY_MAX_ROWS, build_scope_parent, place_sticky_rows_with_parents,
    scope_has_closing_delimiter, sort_scope_headers_if_needed,
};
use super::{SourceSurfaceEvent, SourceSurfaceView};

const STICKY_HIGHLIGHT_CACHE_CAP: usize = 64;
const STICKY_CONTEXT_LOOKAHEAD_LINES: usize = 8;
const STICKY_CONTEXT_MAX_BYTES: usize = 4 * 1024;

struct StickyCacheEntry {
    window: Arc<BoundedLineWindow>,
    highlight: Option<Arc<CodeHighlightResult>>,
    last_used: u64,
}

/// Revision- and language-keyed LRU cache holding line windows and highlight spans for sticky rows.
///
/// The main `SourceHighlightState` replaces its span map with only the currently visible window,
/// so scrolled-past header lines are evicted immediately. Caching both the `BoundedLineWindow`
/// and highlight spans here keeps Sticky Scroll colored with zero per-frame document reads, while
/// LRU eviction preserves long-lived outer root headers instead of evicting the lowest line number.
/// Also stores the monotonic-stack `scope_parent` links so Sticky Scroll placement jumps straight
/// over completed sibling scopes in `O(log N + depth)` without modifying `SourceSurfaceView`'s layout.
#[derive(Default)]
pub(super) struct StickyHighlightCache {
    key: Option<(u64, u64, SourceLanguage, u64)>,
    entries: BTreeMap<usize, StickyCacheEntry>,
    clock: u64,
    scope_parent: Vec<Option<usize>>,
    scope_index_revision: Option<u64>,
    scope_index_len: usize,
}

impl StickyHighlightCache {
    /// Drops all cached entries and resets the scope parent index when document state resets.
    pub(super) fn clear(&mut self) {
        self.key = None;
        self.entries.clear();
        self.clock = 0;
        self.invalidate_scope_index();
    }

    /// Marks the cached `scope_parent` index stale so the next read rebuilds it once.
    pub(super) fn invalidate_scope_index(&mut self) {
        self.scope_parent.clear();
        self.scope_index_revision = None;
        self.scope_index_len = 0;
    }

    /// Rebuilds the monotonic-stack enclosing-parent links over `headers` sorted by `start_line`.
    pub(super) fn rebuild_scope_index(&mut self, revision: u64, headers: &[ScopeHeader]) {
        self.scope_parent = build_scope_parent(headers);
        self.scope_index_revision = Some(revision);
        self.scope_index_len = headers.len();
    }

    /// Returns verified parent links for `(revision, headers)`, sorting/rebuilding at most once
    /// per revision or length change rather than scanning `headers` every rendered frame.
    pub(super) fn ensure_scope_index<'a>(
        &'a mut self,
        revision: u64,
        headers: &mut [ScopeHeader],
    ) -> &'a [Option<usize>] {
        let valid = self.scope_index_revision == Some(revision)
            && self.scope_index_len == headers.len()
            && self.scope_parent.len() == headers.len();
        if !valid {
            sort_scope_headers_if_needed(headers);
            self.rebuild_scope_index(revision, headers);
        }
        &self.scope_parent
    }

    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    fn next_tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        if self.clock == 0 {
            self.clock = 1;
            for entry in self.entries.values_mut() {
                entry.last_used = 0;
            }
        }
        self.clock
    }

    fn ensure_key(&mut self, key: (u64, u64, SourceLanguage, u64)) {
        if self.key != Some(key) {
            self.key = Some(key);
            self.entries.clear();
            self.clock = 0;
        }
    }

    fn get_window(&mut self, line: usize) -> Option<Arc<BoundedLineWindow>> {
        let tick = self.next_tick();
        let entry = self.entries.get_mut(&line)?;
        entry.last_used = tick;
        Some(Arc::clone(&entry.window))
    }

    fn get_highlight(
        &mut self,
        line: usize,
        text: &str,
    ) -> Option<Option<Arc<CodeHighlightResult>>> {
        let matches = self
            .entries
            .get(&line)
            .is_some_and(|entry| entry.window.text.as_ref() == text);
        if !matches {
            return None;
        }
        let tick = self.next_tick();
        let entry = self.entries.get_mut(&line)?;
        entry.last_used = tick;
        Some(entry.highlight.clone())
    }

    fn insert(
        &mut self,
        line: usize,
        window: Arc<BoundedLineWindow>,
        highlight: Option<Arc<CodeHighlightResult>>,
    ) {
        if !self.entries.contains_key(&line)
            && self.entries.len() >= STICKY_HIGHLIGHT_CACHE_CAP
            && let Some(lru_key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(&k, _)| k)
        {
            self.entries.remove(&lru_key);
        }
        let tick = self.next_tick();
        self.entries.insert(
            line,
            StickyCacheEntry {
                window,
                highlight,
                last_used: tick,
            },
        );
    }
}

/// Projects cached syntax spans onto `StyledText`, guarding UTF-8 boundaries and non-overlap.
pub(super) fn build_sticky_styled_text(
    text: SharedString,
    highlight: Option<&CodeHighlightResult>,
    colors: &ThemeColors,
) -> StyledText {
    let Some(highlight) = highlight else {
        return StyledText::new(text);
    };
    if highlight.spans.is_empty() || text.is_empty() {
        return StyledText::new(text);
    }

    let len = text.len();
    let mut ordered: Vec<(usize, usize, gpui::Hsla)> = highlight
        .spans
        .iter()
        .filter_map(|span| {
            let start = span.range.start.min(len);
            let end = span.range.end.min(len);
            (start < end && text.is_char_boundary(start) && text.is_char_boundary(end))
                .then(|| (start, end, code_highlight_color(colors, span.class)))
        })
        .collect();
    if ordered.is_empty() {
        return StyledText::new(text);
    }
    ordered.sort_by_key(|(start, end, _)| (*start, *end));

    let mut runs = Vec::with_capacity(ordered.len());
    let mut cursor = 0usize;
    for (start, end, color) in ordered {
        let clamped_start = start.max(cursor);
        if end <= clamped_start || !text.is_char_boundary(clamped_start) {
            continue;
        }
        runs.push((
            clamped_start..end,
            HighlightStyle {
                color: Some(color),
                ..Default::default()
            },
        ));
        cursor = end;
    }

    if runs.is_empty() {
        StyledText::new(text)
    } else {
        StyledText::new(text).with_highlights(runs)
    }
}

impl SourceSurfaceView {
    /// Resolves syntax highlight spans for a sticky header line, keeping a revision-keyed LRU cache
    /// holding both the line window and projected spans so scrolled-past headers stay colored
    /// without per-frame document reads.
    pub(super) fn resolve_sticky_line_highlight(
        &mut self,
        line: usize,
        row_win: &Arc<BoundedLineWindow>,
    ) -> Option<Arc<CodeHighlightResult>> {
        if self.source_language == SourceLanguage::PlainText || row_win.text.is_empty() {
            return None;
        }
        let revision = self.document.revision();
        let cache_key = self.sticky_cache_key();
        self.sticky_highlights.ensure_key(cache_key);

        if self.highlight.cached_revision == Some(revision)
            && let Some(spans) = self.highlight.spans.get(&line)
        {
            let cloned = Arc::clone(spans);
            self.sticky_highlights
                .insert(line, Arc::clone(row_win), Some(Arc::clone(&cloned)));
            return Some(cloned);
        }

        if let Some(cached) = self
            .sticky_highlights
            .get_highlight(line, row_win.text.as_ref())
        {
            return cached;
        }

        let language = self.source_language;
        let line_count = self.line_count();
        let end_line = line
            .saturating_add(STICKY_CONTEXT_LOOKAHEAD_LINES)
            .min(line_count);
        let mut snippet_lines: Vec<(usize, String)> = Vec::with_capacity(end_line - line);
        let mut total_bytes = 0usize;
        snippet_lines.push((line, row_win.text.to_string()));
        total_bytes = total_bytes.saturating_add(row_win.text.len());
        for next_line in (line + 1)..end_line {
            if total_bytes >= STICKY_CONTEXT_MAX_BYTES {
                break;
            }
            let Ok(Some(next_win)) = read_bounded_line_window(
                &self.document,
                next_line as u64,
                self.source_window_start,
            ) else {
                break;
            };
            let next_len = next_win.text.len();
            if total_bytes.saturating_add(next_len) > STICKY_CONTEXT_MAX_BYTES {
                break;
            }
            total_bytes = total_bytes.saturating_add(next_len);
            snippet_lines.push((next_line, next_win.text.to_string()));
        }

        let contexts = build_source_syntax_contexts(
            language,
            snippet_lines
                .iter()
                .map(|(idx, text)| (*idx, text.as_str())),
        );
        let result = contexts
            .get(&line)
            .map(|ctx| ctx.highlight(row_win.text.as_ref()))
            .unwrap_or_else(|| highlight_source(language, row_win.text.as_ref()));
        let projected = Some(Arc::new(project_highlight_result(result)));
        self.sticky_highlights
            .insert(line, Arc::clone(row_win), projected.clone());
        projected
    }

    /// Reads the live untrimmed text window for a sticky header line, consulting `row_cache` and
    /// the revision-keyed sticky LRU cache before falling back to document storage.
    fn sticky_row_window(&mut self, line: usize) -> Option<Arc<BoundedLineWindow>> {
        let cache_key = self.sticky_cache_key();
        self.sticky_highlights.ensure_key(cache_key);
        if let Some(cached) = self.row_cache.get(&line) {
            return Some(Arc::clone(cached));
        }
        if let Some(cached) = self.sticky_highlights.get_window(line) {
            return Some(cached);
        }
        let win = read_bounded_line_window(&self.document, line as u64, self.source_window_start)
            .ok()
            .flatten()
            .map(Arc::new)?;
        if self.source_language == SourceLanguage::PlainText || win.text.is_empty() {
            self.sticky_highlights.insert(line, Arc::clone(&win), None);
        }
        Some(win)
    }

    /// Counts distinct visible enclosing sticky ancestors for `target_line`, clamped to `max_rows`.
    ///
    /// Follows the cached `scope_parent` links so ancestor lookup runs in `O(log N + depth)`
    /// while skipping completed siblings even inside a giant root class.
    fn destination_ancestor_reservation(
        &mut self,
        target_line: usize,
        target_vis: usize,
        max_rows: usize,
    ) -> usize {
        if max_rows == 0 || self.scope_headers.is_empty() {
            return 0;
        }
        let revision = self.document.revision();
        let scope_parent = self
            .sticky_highlights
            .ensure_scope_index(revision, &mut self.scope_headers);
        let has_closing = scope_has_closing_delimiter(self.source_language);
        let lower = self
            .scope_headers
            .partition_point(|header| header.start_line < target_line);
        let mut parent_starts = Vec::new();
        let mut cur = lower.checked_sub(1);
        while let Some(idx) = cur {
            let header = &self.scope_headers[idx];
            cur = scope_parent.get(idx).copied().flatten();
            if header.end_line < target_line {
                continue;
            }
            let start_vis = self
                .fold_projection
                .visible_line_for_real(header.start_line);
            if self.fold_projection.real_line_for_visible(start_vis) != header.start_line {
                continue;
            }
            let end_vis = self.fold_projection.visible_line_for_real(header.end_line);
            let last_sticky_vis = if has_closing {
                end_vis.saturating_sub(1)
            } else {
                end_vis
            };
            if start_vis < target_vis && last_sticky_vis >= target_vis {
                parent_starts.push(start_vis);
            }
        }
        parent_starts.sort_unstable();
        parent_starts.dedup();
        parent_starts.len().min(max_rows)
    }

    /// Jumps to a clicked sticky header, placing it immediately below its outer parents with focus.
    pub fn navigate_to_sticky_header(
        &mut self,
        line: usize,
        depth: usize,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let clamped_line = line.min(self.line_count().saturating_sub(1));
        self.fold_projection.ensure_line_visible(clamped_line);
        let row_win = read_bounded_line_window(&self.document, clamped_line as u64, 0)
            .ok()
            .flatten();
        let first_non_ws = row_win
            .as_ref()
            .and_then(|win| {
                win.text
                    .char_indices()
                    .find(|(_, ch)| !ch.is_whitespace())
                    .map(|(idx, _)| idx)
            })
            .unwrap_or(0);
        let Some(line_range) = self.document.line_range(clamped_line as u64) else {
            return;
        };
        let line_len = line_range.end.saturating_sub(line_range.start);
        let clamped_col = if let Some(ref win) = row_win {
            clamp_grapheme_boundary(win.text.as_ref(), first_non_ws, false)
        } else {
            0
        };
        let doc_offset = line_range
            .start
            .saturating_add(clamped_col as u64)
            .min(line_range.end);

        let next_window_start = source_window_start_for_anchor(line_len, clamped_col as u64);
        if self.source_window_start != next_window_start {
            self.source_window_start = next_window_start;
            self.highlight.invalidate_window();
            self.sticky_highlights.clear();
        }
        self.row_cache.clear();
        self.finish_pointer_drag(cx);
        self.typing_group = None;
        self.preferred_visual_x = None;
        self.clear_cross_line_selection(Some(clamped_line), cx);
        self.active_line = clamped_line;
        self.selection_anchor_line = Some(clamped_line);
        self.selected_lines = Some(clamped_line..clamped_line.saturating_add(1));

        let selection = SourceSelection::collapsed(doc_offset, SourceAffinity::After);
        let _ = self.document.set_selection(selection);

        if !self.soft_wrap_enabled() {
            let row_height = if self.source_row_height.is_finite() && self.source_row_height > 0.0 {
                self.source_row_height
            } else {
                crate::window::FALLBACK_SOURCE_ROW_HEIGHT
            };
            let viewport_h = f32::from(
                self.scroll_handle
                    .0
                    .borrow()
                    .base_handle
                    .bounds()
                    .size
                    .height,
            );
            let visible_rows = if viewport_h > 1.0 {
                (viewport_h / row_height).ceil().max(1.0) as usize
            } else {
                STICKY_MAX_ROWS * 4
            };
            let max_rows = visible_rows
                .saturating_mul(2)
                .saturating_div(5)
                .min(STICKY_MAX_ROWS);
            let target_line_vis = self.fold_projection.visible_line_for_real(clamped_line);
            let reserved = if self.scope_headers.is_empty() {
                depth.min(max_rows)
            } else {
                self.destination_ancestor_reservation(clamped_line, target_line_vis, max_rows)
            };
            let target_vis = target_line_vis.saturating_sub(reserved);
            let visible_total = self.fold_projection.visible_line_count().max(1);
            let bottom_pad = self.scrollbars.last_bottom_padding_px;
            self.scroll_unwrapped_to_global_px(
                target_vis as f64 * row_height as f64,
                visible_total,
                row_height,
                bottom_pad,
            );
        }

        self.handle_viewport_scroll(cx);
        self.ensure_horizontal_column_visible(clamped_line, clamped_col as u64, cx);
        if let Some(entity) = self.ensure_row_line(clamped_line, cx) {
            let local_col = clamped_col
                .saturating_sub(self.source_window_start as usize)
                .min(entity.read(cx).text().len());
            self.suppress_line_edit_sync = true;
            entity.update(cx, |source_line, cx| {
                source_line.move_to_with_preferred_x(local_col, None, cx);
                let handle = gpui::Focusable::focus_handle(source_line, cx);
                window.focus(&handle, cx);
            });
            self.suppress_line_edit_sync = false;
        }
        self.sync_projected_selections(cx);
        self.queue_pane_event(PaneItemEvent::CursorJumped {
            item_id: self.item_id,
            file_path: self.file_path.clone(),
            line: clamped_line,
            column: clamped_col,
            forced: true,
        });
        cx.emit(SourceSurfaceEvent::SelectionChanged(selection));
        self.trigger_jump_flash(clamped_line, cx);
        cx.notify();
    }

    /// Renders pinned scopes inside the code viewport, aligned to the editor font, gutter,
    /// horizontal scroll offset, and live syntax highlighting colors.
    ///
    /// Soft wrap disables the overlay because native continuation rows no longer share a fixed
    /// logical-row height. Innermost rows paint first so closing children slide cleanly underneath
    /// outer parents, while `.block_mouse_except_scroll()` lets wheel events pass through and
    /// blocks clicks/hovers from hitting occluded lines beneath.
    pub(super) fn render_sticky_scroll(
        &mut self,
        metrics: SourceListMetrics,
        style: SourceRowStyle,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.soft_wrap_enabled() {
            self.sticky_overlay_height_px = 0.0;
            return None;
        }
        let scroll = self.scroll_handle.0.borrow().base_handle.clone();
        let viewport_h = f32::from(scroll.bounds().size.height);
        if viewport_h <= 1.0 {
            self.sticky_overlay_height_px = 0.0;
            return None;
        }
        let row_h = metrics.row_height.max(1.0);
        let visible_rows = (viewport_h / row_h).ceil().max(1.0) as usize;
        let scroll_top_vis = (self.source_list_origin as f64 * row_h as f64
            + (-f32::from(scroll.offset().y)).max(0.0) as f64)
            / row_h as f64;
        let revision = self.document.revision();
        let scope_parent = self
            .sticky_highlights
            .ensure_scope_index(revision, &mut self.scope_headers);
        let placed = place_sticky_rows_with_parents(
            &self.scope_headers,
            scope_parent,
            &self.fold_projection,
            self.source_language,
            scroll_top_vis,
            visible_rows,
            metrics.row_height,
        );
        if placed.is_empty() {
            self.sticky_overlay_height_px = 0.0;
            return None;
        }

        let overlay_height = placed
            .iter()
            .map(|row| row.y_px + metrics.row_height)
            .fold(0.0_f32, f32::max);
        self.sticky_overlay_height_px = overlay_height;

        let font_spec = self.resolved_font_spec();
        let theme = cx.global::<ThemeManager>().current_arc();
        let colors = theme.colors.clone();
        let visual_prefs = cx
            .try_global::<VisualPreferencesManager>()
            .map(VisualPreferencesManager::current)
            .unwrap_or_default();
        let editor_material = colors.workbench.material(SurfaceKind::Editor, visual_prefs);
        let (viewport_text_w, _) = self.horizontal_scroll_metrics(metrics.gutter_width);
        let h_scroll = self.horizontal_scroll_px;

        // Paint innermost-to-outermost so exiting inner rows tuck smoothly beneath outer parents.
        let mut rows = Vec::with_capacity(placed.len());
        for row in placed.into_iter().rev() {
            let line = row.header.start_line;
            let depth = row.depth;
            let live_win = self.sticky_row_window(line);
            let (styled_text, leading_truncated) = if let Some(ref win_data) = live_win {
                let highlight = self.resolve_sticky_line_highlight(line, win_data);
                let styled =
                    build_sticky_styled_text(win_data.text.clone(), highlight.as_deref(), &colors);
                (styled, win_data.leading_truncated)
            } else {
                (StyledText::new(row.header.text), false)
            };

            let text_slot = if self.max_content_width_px > 0.0 {
                let virtual_w = self.max_content_width_px.max(viewport_text_w).max(1.0);
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .overflow_hidden()
                    .child(
                        div()
                            .relative()
                            .left(px(-h_scroll))
                            .w(px(virtual_w))
                            .flex_shrink_0()
                            .h_full()
                            .flex()
                            .items_center()
                            .child(styled_text),
                    )
            } else {
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .child(styled_text)
            };

            let gutter = div()
                .relative()
                .w(px(metrics.gutter_width))
                .h_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .text_color(style.gutter.text_color)
                .when(metrics.number_width > 0.0, |lane| {
                    lane.child(
                        div()
                            .w(px(metrics.number_width))
                            .pl(px(SOURCE_GUTTER_LEFT_PAD))
                            .pr(px(SOURCE_GUTTER_NUMBER_GAP))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(metrics.number_text_size))
                            .text_align(TextAlign::Right)
                            .child((line + 1).to_string()),
                    )
                })
                .when(metrics.fold_lane_width > 0.0, |lane| {
                    lane.child(div().w(px(metrics.fold_lane_width)).h_full())
                })
                .children(
                    (metrics.gutter_width >= style.gutter.separator_gap + 2.0).then(|| {
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right(px(style.gutter.separator_gap))
                            .w(px(1.0))
                            .bg(style.gutter.separator_color)
                    }),
                );

            rows.push(
                div()
                    .id(("gmark-source-sticky-scope", line))
                    .absolute()
                    .top(px(row.y_px))
                    .left_0()
                    .right_0()
                    .h(px(metrics.row_height))
                    .flex()
                    .items_center()
                    .text_size(px(style.text_size))
                    .line_height(px(metrics.row_height))
                    .bg(style.source_bg)
                    .text_color(style.text_color)
                    .cursor_pointer()
                    .hover(move |hover| hover.bg(style.active_line_bg))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_mouse_down(MouseButton::Right, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.navigate_to_sticky_header(line, depth, window, cx);
                    }))
                    .child(gutter)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .h_full()
                            .pr(px(SOURCE_ROW_RIGHT_PADDING))
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .children(leading_truncated.then_some("… "))
                            .child(text_slot),
                    )
                    .into_any_element(),
            );
        }

        let mut container = div()
            .id("gmark-source-sticky-scroll")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(overlay_height + 1.0))
            .when_some(font_spec.family, |el, family| el.font_family(family))
            .when_some(font_spec.fallbacks, |el, fallbacks| {
                el.font_fallbacks(fallbacks)
            })
            .bg(style.source_bg)
            .border_b(px(1.0))
            .border_color(style.gutter.separator_color)
            .block_mouse_except_scroll();

        if !visual_prefs.high_contrast {
            container = container.shadow(vec![BoxShadow {
                color: editor_material.shadow,
                offset: point(px(0.0), px(3.0)),
                blur_radius: px(8.0),
                spread_radius: px(-2.0),
                inset: false,
            }]);
        }

        Some(
            container
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(px(overlay_height))
                        .overflow_hidden()
                        .children(rows),
                )
                .into_any_element(),
        )
    }
}
