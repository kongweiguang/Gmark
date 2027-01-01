// @author kongweiguang

//! 光标闪烁、选区锚点/焦点管理、字符/词边界移动与鼠标坐标命中。

use std::ops::Range;
use std::time::Instant;

use gpui::{Bounds, Context, Pixels, Point, px};

use super::*;
use gmark_ui::text::{CURSOR_BLINK_INTERVAL, cursor_opacity_for_elapsed};

impl Block {
    pub fn entry_offset_for_vertical_focus(
        &self,
        prefer_last_line: bool,
        preferred_x: Option<Pixels>,
    ) -> usize {
        let Some(lines) = self.last_layout.as_ref() else {
            return if prefer_last_line {
                self.visible_len()
            } else {
                0
            };
        };

        let text = self.display_text();
        let ranges = super::element::hard_line_ranges(text);
        let target_line_idx = if prefer_last_line { lines.len() - 1 } else { 0 };
        let target_layout = &lines[target_line_idx];
        let target_x = preferred_x.unwrap_or(px(0.0));
        let target_y = if prefer_last_line {
            super::element::wrapped_line_height(target_layout, self.last_line_height)
                - self.last_line_height / 2.0
        } else {
            self.last_line_height / 2.0
        };

        let offset_in_line = match target_layout
            .closest_index_for_position(point(target_x, target_y), self.last_line_height)
        {
            Ok(idx) | Err(idx) => idx,
        };
        ranges[target_line_idx].start + offset_in_line
    }

    pub fn move_to_with_preferred_x(
        &mut self,
        offset: usize,
        preferred_x: Option<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.assign_collapsed_selection_offset(
            offset,
            CollapsedCaretAffinity::Default,
            preferred_x,
        );
        self.cursor_blink_epoch = Instant::now();
        cx.emit(BlockEvent::SelectionChanged);
        cx.notify();
    }

    /// Starts the cursor blink loop. A caret only has two visually meaningful
    /// states, so repaint at the 500ms phase boundary instead of sampling a
    /// cosine at 30Hz and rebuilding the editor while the user is idle.
    ///
    /// The blink task is automatically cancelled when the block loses focus
    /// (the task handle is dropped in [`Block::render`]).
    pub fn start_cursor_blink(&mut self, cx: &mut Context<Self>) {
        self.cursor_blink_epoch = Instant::now();
        self.cursor_blink_task = Some(cx.spawn(
            async |this: WeakEntity<Block>, cx: &mut AsyncApp| loop {
                cx.background_executor().timer(CURSOR_BLINK_INTERVAL).await;
                if this
                    .update(cx, |_this: &mut Block, cx: &mut Context<Block>| cx.notify())
                    .is_err()
                {
                    break;
                }
            },
        ));
    }

    /// 窗口失活时取消定时器并保持光标常亮；重新激活后的 Block render 会按需重启。
    pub fn set_cursor_blink_window_active(&mut self, active: bool, cx: &mut Context<Self>) {
        self.cursor_blink_epoch = Instant::now();
        if !active {
            self.cursor_blink_task = None;
        }
        cx.notify();
    }

    /// 返回当前块是否正在运行可编辑光标闪烁定时器（只读 Preview 模式下必须恒为 `false`）。
    #[must_use]
    pub fn has_cursor_blink_task(&self) -> bool {
        self.cursor_blink_task.is_some()
    }

    /// Standard two-phase caret blink: visible for 500ms, hidden for 500ms.
    pub fn cursor_opacity(&self) -> f32 {
        cursor_opacity_for_elapsed(self.cursor_blink_epoch.elapsed())
    }

    pub fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    /// 焦点或模式改变即丢弃手势锚点，迟到 mouse move 不能恢复旧选区。
    pub fn end_pointer_selection_session(&mut self) -> bool {
        self.pointer_selection = None;
        let changed = self.is_selecting || self.code_state_mut().language_is_selecting;
        self.is_selecting = false;
        self.code_state_mut().language_is_selecting = false;
        changed
    }

    pub(crate) fn selection_anchor_focus(&self) -> (usize, usize) {
        if self.selection_reversed {
            (self.selected_range.end, self.selected_range.start)
        } else {
            (self.selected_range.start, self.selected_range.end)
        }
    }

    pub(crate) fn clean_selection_anchor_focus(&self) -> (usize, usize) {
        let (anchor, focus) = self.selection_anchor_focus();
        (
            self.current_to_clean_offset(anchor),
            self.current_to_clean_offset(focus),
        )
    }

    pub(crate) fn set_selection_from_anchor_focus(&mut self, anchor: usize, focus: usize) {
        let clamped_anchor = anchor.min(self.visible_len());
        let clamped_focus = focus.min(self.visible_len());
        self.selected_range = clamped_anchor.min(clamped_focus)..clamped_anchor.max(clamped_focus);
        self.selection_reversed = !self.selected_range.is_empty() && clamped_focus < clamped_anchor;
    }

    pub(crate) fn set_selection_from_clean_anchor_focus(
        &mut self,
        anchor: usize,
        focus: usize,
        anchor_affinity: CollapsedCaretAffinity,
        focus_affinity: CollapsedCaretAffinity,
    ) {
        // Map each endpoint back through its own affinity. Several display
        // positions can share one clean offset (a trailing link's `](url)`
        // delimiters all collapse onto the anchor-text end), so the plain
        // clean->display cursor map would snap an endpoint that sat after the
        // closing delimiter back to just inside it. Honoring the captured
        // affinity keeps such endpoints in place across a projection rebuild.
        self.set_selection_from_anchor_focus(
            self.clean_to_current_cursor_offset_with_affinity(anchor, anchor_affinity),
            self.clean_to_current_cursor_offset_with_affinity(focus, focus_affinity),
        );
    }

    pub fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.move_to_with_preferred_x(offset, None, cx);
    }

    pub fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let clamped_offset = offset.min(self.visible_len());
        if self.selection_reversed {
            self.selected_range.start = clamped_offset;
        } else {
            self.selected_range.end = clamped_offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.cursor_blink_epoch = Instant::now();
        self.clear_vertical_motion();
        self.sync_collapsed_caret_affinity();
        cx.emit(BlockEvent::SelectionChanged);
        cx.notify();
    }

    pub fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        Self::utf8_range_to_utf16_in(self.display_text(), range)
    }

    pub fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        Self::utf16_range_to_utf8_in(self.display_text(), range_utf16)
    }

    pub fn previous_boundary(&self, offset: usize) -> usize {
        let text = self.display_text();
        let mut cursor = GraphemeCursor::new(offset.min(text.len()), text.len(), true);
        cursor.prev_boundary(text, 0).ok().flatten().unwrap_or(0)
    }

    pub fn next_boundary(&self, offset: usize) -> usize {
        let text = self.display_text();
        let mut cursor = GraphemeCursor::new(offset.min(text.len()), text.len(), true);
        cursor
            .next_boundary(text, 0)
            .ok()
            .flatten()
            .unwrap_or(text.len())
    }

    /// Offset of the start of the word before `offset`, or 0 if there is none.
    pub fn previous_word_start(&self, offset: usize) -> usize {
        let text = self.display_text();
        let offset = offset.min(text.len());
        text.unicode_word_indices()
            .map(|(start, _)| start)
            .take_while(|start| *start < offset)
            .last()
            .unwrap_or(0)
    }

    /// Offset of the start of the word after `offset`, or the text length if
    /// there is none.
    pub fn next_word_start(&self, offset: usize) -> usize {
        let text = self.display_text();
        let offset = offset.min(text.len());
        text.unicode_word_indices()
            .map(|(start, _)| start)
            .find(|start| *start > offset)
            .unwrap_or(text.len())
    }

    /// Reverse of `display_offset`: maps an expanded display offset
    /// back to the clean tree offset.
    pub(crate) fn unexpand_offset(&self, expanded: usize) -> usize {
        let Some(projection) = &self.projection else {
            return expanded;
        };
        projection
            .display_to_clean
            .get(expanded.min(projection.display_to_clean.len().saturating_sub(1)))
            .copied()
            .unwrap_or(expanded)
    }

    /// 当前块是否以渲染态 HTML 文本流承担只读选区与复制（`HtmlBlock` 非编辑态且存在可视化流文本）。
    #[must_use]
    pub fn uses_rendered_html_selection(&self) -> bool {
        self.kind() == BlockKind::HtmlBlock
            && self.last_layout.is_none()
            && !self.html_rendered_text.is_empty()
    }

    /// 返回参与鼠标选词/拖拽与只读展示的稳定 clean 文本。
    #[must_use]
    pub fn selectable_clean_text(&self) -> &str {
        if self.uses_rendered_html_selection() {
            &self.html_rendered_text
        } else {
            self.render_cache.visible_text()
        }
    }

    /// 返回参与选区复制与字符统计的展示文本。
    #[must_use]
    pub fn selectable_display_text(&self) -> &str {
        if self.uses_rendered_html_selection() {
            &self.html_rendered_text
        } else {
            self.display_text()
        }
    }

    /// 返回当前生效的展示坐标系选区（优先跨块投影，其次块内选区）。
    #[must_use]
    pub fn active_visual_selection_range(&self) -> Option<Range<usize>> {
        self.editor_selection_range
            .clone()
            .filter(|range| !range.is_empty())
            .or_else(|| (!self.selected_range.is_empty()).then(|| self.selected_range.clone()))
    }

    /// 返回当前生效的 clean 文本坐标系选区，供混合行内渲染路径高亮匹配。
    #[must_use]
    pub fn active_clean_selection_range(&self) -> Option<Range<usize>> {
        if let Some(range) = self
            .editor_selection_range
            .as_ref()
            .filter(|range| !range.is_empty())
        {
            return Some(self.current_to_clean_range(range.clone()));
        }
        (!self.selected_range.is_empty()).then(|| self.selection_clean_range())
    }

    /// 返回块级可见渲染边界，依次回退普通文本、混合行内、HTML/Frontmatter/Math 与 Mermaid 边界。
    #[must_use]
    pub fn visual_bounds(&self) -> Option<Bounds<Pixels>> {
        self.last_bounds
            .or_else(|| self.mixed_inline_bounds.lock().ok().and_then(|g| *g))
            .or_else(|| self.visual_fallback_bounds.lock().ok().and_then(|g| *g))
            .or_else(|| {
                self.mermaid_state()
                    .and_then(|state| state.workbench_bounds.lock().ok().and_then(|g| *g))
            })
    }

    /// Hit-tests the virtual text actually laid out, then removes any staged IME splice before returning.
    pub fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if let (Some(bounds), Some(lines)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        {
            let layout_text = self.display_text_with_ime();
            if layout_text.is_empty() {
                return 0;
            }
            if position.y < bounds.top() {
                return 0;
            }
            if position.y > bounds.bottom() {
                return self.display_text().len();
            }

            let ranges = super::element::hard_line_ranges(layout_text.as_ref());
            let relative_y = position.y - bounds.top();
            let Some((line_idx, y_in_line)) =
                super::element::wrapped_line_for_y(lines, self.last_line_height, relative_y)
            else {
                return 0;
            };
            let layout = &lines[line_idx];
            let origin_x = super::element::aligned_line_left(layout, *bounds, self.text_align());

            let offset_in_line = match layout.closest_index_for_position(
                point(position.x - origin_x, y_in_line),
                self.last_line_height,
            ) {
                Ok(idx) | Err(idx) => idx,
            };
            return ranges
                .get(line_idx)
                .map(|range| range.start.saturating_add(offset_in_line))
                .map(|offset| self.pointer_layout_offset_to_baseline(offset))
                .unwrap_or_else(|| self.display_text().len());
        }

        if let Ok(segments) = self.mixed_inline_segment_bounds.lock()
            && !segments.is_empty()
            && let Some(clean_offset) =
                crate::blocks::render::rich_selection::mixed_inline_index_for_position(
                    self.render_cache.visible_text(),
                    &segments,
                    position,
                )
        {
            return self
                .clean_to_current_range(clean_offset..clean_offset)
                .start;
        }

        if let Ok(segments) = self.html_flow_segments.lock()
            && !segments.is_empty()
            && let Some(offset) =
                crate::blocks::render::rich_selection::html_flow_index_for_position(
                    self.selectable_display_text(),
                    &segments,
                    position,
                )
        {
            return offset;
        }

        let fallback_text = self.selectable_display_text();
        if fallback_text.is_empty() {
            return 0;
        }
        if let Some(bounds) = self.visual_bounds() {
            if position.y < bounds.top() {
                return 0;
            }
            if position.y > bounds.bottom() {
                return fallback_text.len();
            }
            return if position.x >= bounds.center().x {
                fallback_text.len()
            } else {
                0
            };
        }
        0
    }

    pub fn active_range_or_cursor_bounds(&self) -> Option<Bounds<Pixels>> {
        let active_range = self
            .editor_selection_range
            .clone()
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        if let Some(geometry) = self.input_slice_geometry.as_ref() {
            let text = geometry.text.as_ref();
            let slice_start = geometry.byte_start;
            let slice_end = slice_start.saturating_add(text.len());
            if active_range.is_empty() {
                let local = self
                    .input_cursor_byte_offset()
                    .clamp(slice_start, slice_end)
                    .saturating_sub(slice_start)
                    .min(text.len());
                return super::element::cursor_bounds_for_offset(
                    &geometry.lines,
                    geometry.text_bounds,
                    geometry.line_height,
                    text,
                    local,
                    geometry.align,
                    px(1.0),
                );
            }
            let local_start = active_range
                .start
                .clamp(slice_start, slice_end)
                .saturating_sub(slice_start);
            let local_end = active_range
                .end
                .clamp(slice_start, slice_end)
                .saturating_sub(slice_start);
            return super::element::range_bounds(
                &geometry.lines,
                geometry.text_bounds,
                geometry.line_height,
                text,
                local_start.min(local_end)..local_start.max(local_end),
                geometry.align,
            );
        }
        let bounds = self.last_bounds?;
        let lines = self.last_layout.as_ref()?;
        let line_height = self.last_line_height;
        let text = self.display_text();

        if active_range.is_empty() {
            return super::element::cursor_bounds_for_offset(
                lines,
                bounds,
                line_height,
                text,
                self.cursor_offset(),
                self.text_align(),
                px(1.0),
            );
        }

        super::element::range_bounds(
            lines,
            bounds,
            line_height,
            text,
            active_range,
            self.text_align(),
        )
    }
}
