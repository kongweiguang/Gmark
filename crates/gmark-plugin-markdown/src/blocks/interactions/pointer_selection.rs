// @author kongweiguang

use std::ops::Range;
use std::time::Instant;

use super::super::pointer_selection::PointerSelectionSession;
use super::*;
use crate::blocks::BlockImeInteraction;

/// 未聚焦块双击防抖窗口（毫秒）：首击展开行内标记导致 X 偏移时，复用首击稳定字节偏移。
const UNFOCUSED_DOUBLE_CLICK_MAX_MS: u128 = 400;
/// 未聚焦块双击允许的最大指针抖动距离（像素）。
const UNFOCUSED_DOUBLE_CLICK_MAX_DISTANCE_PX: f32 = 4.0;

impl Block {
    /// Preserve the pointer hit before focus or IME completion can rebuild its rich-text projection.
    fn begin_text_pointer_selection(
        &mut self,
        event: &MouseDownEvent,
        offset: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clean_offset = self.pointer_clean_offset(offset);
        self.begin_text_pointer_selection_at_clean_offset(event, clean_offset, window, cx);
    }

    fn begin_text_pointer_selection_at_clean_offset(
        &mut self,
        event: &MouseDownEvent,
        clean_offset: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_selecting = true;
        self.request_ime_interaction(
            BlockImeInteraction::PointerSelection {
                clean_offset,
                click_count: event.click_count,
                shift: event.modifiers.shift,
            },
            window,
            cx,
        );
    }

    /// 当双击在 400ms 且 ≤ 4px 内紧随未聚焦首击到达时，返回首击稳定的 `clean_byte_offset`。
    fn take_matching_unfocused_click_clean_offset(
        &mut self,
        event: &MouseDownEvent,
    ) -> Option<usize> {
        let (clicked_at, clicked_pos, clean_offset) = self.last_unfocused_click.take()?;
        if clicked_at.elapsed().as_millis() > UNFOCUSED_DOUBLE_CLICK_MAX_MS {
            return None;
        }
        let dx = f32::from(event.position.x - clicked_pos.x);
        let dy = f32::from(event.position.y - clicked_pos.y);
        (dx.hypot(dy) <= UNFOCUSED_DOUBLE_CLICK_MAX_DISTANCE_PX).then_some(clean_offset)
    }

    /// Applies a pointer intent after IME resolution without re-entering the mouse event route.
    pub fn apply_pointer_selection_interaction(
        &mut self,
        clean_offset: usize,
        click_count: usize,
        shift: bool,
        cx: &mut Context<Self>,
    ) {
        self.is_selecting = true;
        let current_offset = self
            .clean_to_current_range(clean_offset..clean_offset)
            .start;
        if shift {
            self.pointer_selection = None;
            self.select_to(current_offset, cx);
            return;
        }

        let Some(granularity) = self.pointer_selection_granularity_for_click_count(click_count)
        else {
            self.pointer_selection = None;
            self.move_to(current_offset, cx);
            return;
        };
        if granularity == super::super::PointerSelectionGranularity::Word
            && self.projection.is_some()
        {
            let word = gmark_ui::text_editing::word_range_at(self.display_text(), current_offset);
            let clean = self.current_to_clean_range(word.clone());
            self.pointer_selection = Some(PointerSelectionSession::new(clean, granularity));
            self.move_to(word.start, cx);
            if word.end != word.start {
                self.select_to(word.end, cx);
            }
            return;
        }
        let range = self.pointer_selection_unit_range(clean_offset, granularity);

        self.pointer_selection = Some(PointerSelectionSession::new(range.clone(), granularity));
        self.apply_pointer_clean_selection(range, false, cx);
    }

    /// Replays a baseline-coordinate drag update after the initial pointer intent established its anchor.
    pub fn apply_pointer_selection_move_interaction(
        &mut self,
        clean_offset: usize,
        cx: &mut Context<Self>,
    ) {
        if !self.is_selecting {
            return;
        }
        if self.extend_pointer_selection_at_clean_offset(clean_offset, cx) {
            return;
        }
        let current_offset = self
            .clean_to_current_range(clean_offset..clean_offset)
            .start;
        self.select_to(current_offset, cx);
    }

    /// Apply clean-text endpoints through the current inline projection while
    /// retaining which endpoint is the fixed anchor for a reverse drag.
    fn apply_pointer_clean_selection(
        &mut self,
        range: Range<usize>,
        reversed: bool,
        cx: &mut Context<Self>,
    ) {
        let display_range = self.clean_to_current_range(range);
        let (anchor, focus) = if reversed {
            (display_range.end, display_range.start)
        } else {
            (display_range.start, display_range.end)
        };
        self.move_to(anchor, cx);
        if focus != anchor {
            self.select_to(focus, cx);
        }
    }

    /// Recompute a multi-click drag from its original stable clean-text range;
    /// this avoids accumulating off-by-one errors as the pointer crosses units.
    fn extend_pointer_selection(&mut self, offset: usize, cx: &mut Context<Self>) -> bool {
        let clean_offset = self.pointer_clean_offset(offset);
        self.extend_pointer_selection_at_clean_offset(clean_offset, cx)
    }

    /// Extends from a clean baseline offset so deferred IME moves do not reuse candidate bytes.
    fn extend_pointer_selection_at_clean_offset(
        &mut self,
        clean_offset: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(session) = self.pointer_selection.clone() else {
            return false;
        };
        let (range, reversed) = {
            let clean_text = self.selectable_clean_text();
            session.selection_for_offset(clean_text, clean_offset)
        };
        self.apply_pointer_clean_selection(range, reversed, cx);
        true
    }

    /// 右键由真实命中的块/单元格解析 clean 偏移并上送视图；表格容器让空白冒泡，
    /// 避免把整张表格误当可写目标或在焦点外回退到其它块。
    pub fn on_context_menu_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.kind() == BlockKind::Table && self.table_runtime.is_some() {
            return;
        }
        if crate::blocks::dismiss_all_transient_block_menus(cx) {
            cx.refresh_windows();
        }
        cx.stop_propagation();
        let display_offset = self.index_for_mouse_position(event.position);
        let clean_offset = self.pointer_clean_offset(display_offset);
        cx.emit(BlockEvent::RequestOpenEditorContextMenu {
            position: event.position,
            clean_offset,
        });
    }

    /// Route mouse-down through stable text offsets while leaving explicit
    /// resource and image controls in charge of their own gestures.
    pub fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if crate::blocks::dismiss_all_transient_block_menus(cx) {
            cx.refresh_windows();
        }
        // 原生表格容器包裹着独立的单元格编辑器；容器不得重复处理从单元格冒泡的点击，
        // 否则会在单元格请求聚焦后立即把焦点抢回表格块。
        if self.kind() == BlockKind::Table && self.table_runtime.is_some() {
            self.is_selecting = false;
            self.pointer_selection = None;
            return;
        }

        if self.kind() == BlockKind::MermaidBlock {
            let source_hit = self.last_bounds.is_some_and(|bounds| {
                event.position.x >= bounds.left()
                    && event.position.x <= bounds.right()
                    && event.position.y >= bounds.top()
                    && event.position.y <= bounds.bottom()
            });
            if self.mermaid_view_mode() == MermaidViewMode::Preview || !source_hit {
                self.is_selecting = false;
                self.pointer_selection = None;
                self.focus_handle.focus(window, cx);
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }

        // Resource cards claim their own pointer gesture before text selection.
        let resource_card_visible = self.record.resource.is_some()
            && (!self.focus_handle.is_focused(window) || self.resource_selected);
        if resource_card_visible {
            self.is_selecting = false;
            self.pointer_selection = None;
            self.focus_handle.focus(window, cx);
            if event.click_count >= 2 {
                if let Some(record) = self
                    .record
                    .resource
                    .as_ref()
                    .map(|resource| resource.with_base_dir(self.image_base_dir()))
                {
                    self.request_resource_open(&record, cx);
                }
            } else {
                self.resource_selected = true;
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }

        if self.showing_rendered_image() {
            self.is_selecting = false;
            self.pointer_selection = None;
            if event.click_count >= 2 {
                self.request_image_edit_expansion();
            } else {
                self.select_rendered_image(cx);
            }
            if self.focus_handle.is_focused(window) {
                if self.sync_image_focus_state(true) {
                    cx.notify();
                }
            } else {
                cx.emit(BlockEvent::RequestFocus);
            }
            cx.stop_propagation();
            return;
        }

        let was_focused = self.focus_handle.is_focused(window);

        // Ctrl+click follows a rendered link; plain double-click selects the word.
        if event.modifiers.secondary(cx) && self.pointer_link_hit(event.position).is_some() {
            self.is_selecting = false;
            self.pointer_selection = None;
            self.last_unfocused_click = None;
            cx.stop_propagation();
            return;
        }

        let clean_offset = if event.click_count == 2 && !event.modifiers.shift {
            if let Some(cached) = self.take_matching_unfocused_click_clean_offset(event) {
                cached
            } else {
                let offset = self.index_for_mouse_position(event.position);
                self.pointer_clean_offset(offset)
            }
        } else {
            let offset = self.index_for_mouse_position(event.position);
            let clean = self.pointer_clean_offset(offset);
            if !was_focused && event.click_count == 1 && !event.modifiers.shift {
                self.last_unfocused_click = Some((Instant::now(), event.position, clean));
            } else {
                self.last_unfocused_click = None;
            }
            clean
        };

        self.begin_text_pointer_selection_at_clean_offset(event, clean_offset, window, cx);
        if !was_focused {
            self.focus_handle.focus(window, cx);
            window.refresh();
            cx.emit(BlockEvent::RequestFocus);
        }
    }

    /// 代码切片命中：用切片同帧几何把窗口坐标还原为完整正文偏移，再复用正常聚焦/选区路径。
    ///
    /// 编辑态巨型代码仍保持切片；光标、IME 与选区始终使用全局字节坐标，
    /// 当前切片只负责把全局范围投影到本段窗口。
    pub fn on_virtual_code_slice_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        offset: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if crate::blocks::dismiss_all_transient_block_menus(cx) {
            cx.refresh_windows();
        }
        let was_focused = self.focus_handle.is_focused(window);
        let clean_offset = self.pointer_clean_offset(offset);
        if !was_focused && event.click_count == 1 && !event.modifiers.shift {
            self.last_unfocused_click = Some((Instant::now(), event.position, clean_offset));
        } else {
            self.last_unfocused_click = None;
        }
        self.begin_text_pointer_selection_at_clean_offset(event, clean_offset, window, cx);
        if !was_focused {
            self.focus_handle.focus(window, cx);
            window.refresh();
            cx.emit(BlockEvent::RequestFocus);
        }
    }

    /// 切片内拖拽选区：指针所在切片把坐标还原为全局字节偏移后复用同一选区状态机，
    /// 跨切片拖拽也能连续扩展并保持完整正文偏移。
    pub fn on_virtual_code_slice_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        offset: usize,
        cx: &mut Context<Self>,
    ) {
        if !self.is_selecting {
            return;
        }
        if !event.dragging() {
            self.finish_virtual_code_slice_selection(cx);
            return;
        }
        let previous_range = self.selected_range.clone();
        let previous_direction = self.selection_reversed;
        if !self.extend_pointer_selection(offset, cx) {
            self.select_to(offset, cx);
        }
        if self.selected_range != previous_range || self.selection_reversed != previous_direction {
            self.begin_selection_input_trace(cx);
        }
        cx.notify();
    }

    /// 结束切片指针拖拽；释放或跨出切片时清除会话并仅请求重绘。
    pub fn finish_virtual_code_slice_selection(&mut self, cx: &mut Context<Self>) {
        if !self.is_selecting && self.pointer_selection.is_none() {
            return;
        }
        self.is_selecting = false;
        self.pointer_selection = None;
        cx.notify();
    }

    /// 只读选择沿用文字粒度；原生表格容器必须让独立 cell 保持焦点，不能冒泡后抢回空父块。
    pub fn on_read_only_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if crate::blocks::dismiss_all_transient_block_menus(cx) {
            cx.refresh_windows();
        }
        if self.kind() == BlockKind::Table && self.table_runtime.is_some() {
            self.is_selecting = false;
            self.pointer_selection = None;
            return;
        }
        if event.modifiers.secondary(cx) && self.pointer_link_hit(event.position).is_some() {
            self.is_selecting = false;
            self.pointer_selection = None;
            cx.stop_propagation();
            return;
        }

        self.focus_handle.focus(window, cx);
        if self.kind() == BlockKind::MathBlock && event.click_count >= 2 {
            let len = self.visible_len();
            self.is_selecting = false;
            self.pointer_selection = None;
            self.move_to(0, cx);
            if len > 0 {
                self.select_to(len, cx);
            }
            return;
        }
        let offset = self.index_for_mouse_position(event.position);
        self.begin_text_pointer_selection(event, offset, window, cx);
    }

    /// End Preview's pointer session and follow a link only when the initiating
    /// pointer gesture was an explicit secondary click.
    pub fn on_read_only_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_selecting = self.is_selecting;
        self.is_selecting = false;
        self.pointer_selection = None;
        if !was_selecting
            && event.modifiers.secondary(cx)
            && let Some(link) = self.pointer_link_hit(event.position)
        {
            self.open_rendered_link(&link, cx);
        }
    }

    /// 右键命中链接判定：普通文本复用既有排版几何命中；未聚焦的混合行内视觉块按同帧
    /// 片段边界核对，只有指针确实落在链接片段内且解析目标非空时返回与 Ctrl+单击一致的目标。
    pub fn context_link_hit_at(
        &self,
        position: Point<Pixels>,
        clean_offset: usize,
    ) -> Option<super::InlineLinkHit> {
        if self.is_source_raw_mode() || self.uses_rendered_html_selection() {
            return None;
        }
        if self.has_mixed_inline_visuals() && !self.has_active_inline_projection() {
            let segments = self.mixed_inline_segment_bounds.lock().ok()?;
            let (range, _) = segments.iter().find(|(_, bounds)| {
                position.x >= bounds.left()
                    && position.x <= bounds.right()
                    && position.y >= bounds.top()
                    && position.y <= bounds.bottom()
            })?;
            return self.inline_spans().iter().find_map(|span| {
                let link = span.link.as_ref()?;
                (span.range.start <= range.start
                    && range.end <= span.range.end
                    && span.range.start <= clean_offset
                    && clean_offset <= span.range.end
                    && !link.open_target.trim().is_empty())
                .then(|| link.clone())
            });
        }
        let link = self.pointer_link_hit(position)?;
        (!link.open_target.trim().is_empty()).then_some(link)
    }

    /// 判断指针是否落在给定 clean 选区的可视高亮几何内。
    /// 右键命中偏移落在选区 start/end 时仅凭字节偏移无法区分选区内与边缘外，
    /// 必须复用真实排版/混合片段/HTML 流几何复核，避免边缘外右键误保留选区导致粘贴覆盖。
    pub fn pointer_in_clean_selection(
        &self,
        position: Point<Pixels>,
        clean_range: &Range<usize>,
    ) -> bool {
        if clean_range.is_empty() {
            return false;
        }
        let inside = |bounds: &Bounds<Pixels>| {
            position.x >= bounds.left()
                && position.x < bounds.right()
                && position.y >= bounds.top()
                && position.y < bounds.bottom()
        };
        if let (Some(bounds), Some(lines)) = (self.last_bounds, self.last_layout.as_ref()) {
            let display_text = self.display_text();
            let display_range = self.clean_to_current_range(clean_range.clone());
            if display_range.start < display_range.end && display_range.end <= display_text.len() {
                let segments = crate::blocks::element::range_segment_bounds(
                    lines,
                    bounds,
                    self.last_line_height,
                    display_text,
                    display_range,
                    self.text_align(),
                );
                if !segments.is_empty() {
                    return segments.iter().any(&inside);
                }
            }
        }
        if let Ok(segments) = self.mixed_inline_segment_bounds.lock()
            && !segments.is_empty()
        {
            return segments.iter().any(|(range, bounds)| {
                !range.is_empty()
                    && range.start >= clean_range.start
                    && range.end <= clean_range.end
                    && inside(bounds)
            });
        }
        if let Ok(segments) = self.html_flow_segments.lock() {
            let text = self.selectable_display_text();
            for segment in segments.iter() {
                let start = clean_range.start.max(segment.text_range.start);
                let end = clean_range.end.min(segment.text_range.end);
                if start >= end {
                    continue;
                }
                let Some(segment_text) = text.get(segment.text_range.clone()) else {
                    continue;
                };
                let local_range =
                    (start - segment.text_range.start)..(end - segment.text_range.start);
                for bounds in crate::blocks::element::range_segment_bounds(
                    &segment.lines,
                    segment.bounds,
                    segment.line_height,
                    segment_text,
                    local_range,
                    gpui::TextAlign::Left,
                ) {
                    if inside(&bounds) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Resolve an inline link from the last stable layout so menu actions cannot use stale hit data.
    pub fn pointer_link_hit(&self, position: Point<Pixels>) -> Option<super::InlineLinkHit> {
        self.last_layout
            .as_ref()
            .zip(self.last_bounds)
            .and_then(|(lines, bounds)| {
                super::element::link_at_position(
                    self,
                    lines,
                    bounds,
                    self.last_line_height,
                    position,
                )
            })
            .cloned()
    }

    /// Handle mouse-down on a rendered inline link in mixed inline-visual blocks.
    pub fn on_rendered_link_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Only Cmd/Ctrl+click follows the link.
        if event.modifiers.secondary(cx) {
            cx.stop_propagation();
        }
    }

    /// Open a rendered inline link's destination through the editor prompt.
    pub fn open_rendered_link(&mut self, link: &super::InlineLinkHit, cx: &mut Context<Self>) {
        cx.stop_propagation();
        cx.emit(BlockEvent::RequestOpenLink {
            prompt_target: link.prompt_target.clone(),
            open_target: link.open_target.clone(),
        });
    }

    /// Finish block text selection and preserve explicit image, footnote, and Ctrl+click gestures.
    pub fn on_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.finish_image_resize(cx) {
            cx.stop_propagation();
            return;
        }
        self.is_selecting = false;
        self.pointer_selection = None;

        // Only an explicit Ctrl+click follows a rendered link.
        if event.modifiers.secondary(cx)
            && let Some(link) = self.pointer_link_hit(event.position)
        {
            self.open_rendered_link(&link, cx);
            return;
        }

        if event.click_count >= 2 {
            let footnote = self
                .last_layout
                .as_ref()
                .zip(self.last_bounds)
                .and_then(|(lines, bounds)| {
                    super::element::footnote_at_position(
                        self,
                        lines,
                        bounds,
                        self.last_line_height,
                        event.position,
                    )
                })
                .cloned();
            if let Some(footnote) = footnote {
                cx.stop_propagation();
                cx.emit(BlockEvent::RequestJumpToFootnoteDefinition { id: footnote.id });
            }
        }
    }

    /// Keep footnote back references out of text selection and route them to their definition.
    pub fn on_footnote_backref_mouse_down(
        &mut self,
        _: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        if !self.focus_handle.is_focused(window) {
            cx.emit(BlockEvent::RequestFocus);
        }
    }

    /// Return a footnote back-reference click to the source that owns the definition.
    pub fn on_footnote_backref_mouse_up(
        &mut self,
        _: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.footnote_definition_id() else {
            return;
        };
        cx.stop_propagation();
        cx.emit(BlockEvent::RequestJumpToFootnoteBackref { id });
    }

    /// Extend pointer selections only during an active drag and report the input-to-paint sample.
    pub fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.image_resize_session.is_some() {
            if event.dragging() {
                self.update_image_resize(event.position.x, cx);
            } else {
                self.finish_image_resize(cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.is_selecting {
            // A stale selecting flag can survive a missed mouse-up. Only extend
            // the selection while the platform still reports an active drag.
            if !event.dragging() {
                self.is_selecting = false;
                self.pointer_selection = None;
                cx.notify();
                return;
            }
            let previous_range = self.selected_range.clone();
            let previous_direction = self.selection_reversed;
            let offset = self.index_for_mouse_position(event.position);
            if !self.extend_pointer_selection(offset, cx) {
                self.select_to(offset, cx);
            }
            if self.selected_range != previous_range
                || self.selection_reversed != previous_direction
            {
                self.begin_selection_input_trace(cx);
            }
        }
    }
}
