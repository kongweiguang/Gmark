// @author kongweiguang

use super::*;

impl Block {
    pub fn mark_changed(&mut self, cx: &mut Context<Self>) {
        self.sync_edit_mode_from_kind();
        self.sync_render_cache();
        self.cursor_blink_epoch = Instant::now();
        self.clear_vertical_motion();
        cx.emit(BlockEvent::Changed);
        cx.notify();
    }

    pub fn convert_to_paragraph(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
        self.record.kind = BlockKind::Paragraph;
        self.record.raw_fallback = None;
        self.quote_reparse_requested = false;
        self.mark_changed(cx);
    }

    /// Removes the heading level from a heading list item while keeping its
    /// bulleted/ordered list marker; used by Backspace at start and outdent.
    pub fn strip_heading_level(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_read_only() || !self.kind().is_heading_list_item() {
            return false;
        }
        self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
        self.record.kind = self.kind().without_heading();
        self.record.raw_fallback = None;
        self.quote_reparse_requested = false;
        self.mark_changed(cx);
        true
    }
    pub fn convert_to_separator(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
        self.make_separator();
        cx.emit(BlockEvent::Changed);
        cx.notify();
    }
    /// Turns this block into a separator in place without emitting events or
    /// capturing undo, so editor-level flows that already manage those can
    /// reuse the conversion.
    pub fn make_separator(&mut self) {
        self.clear_inline_projection();
        self.record.kind = BlockKind::Separator;
        self.record.raw_fallback = None;
        self.record.set_title(InlineTextTree::plain(String::new()));
        self.quote_reparse_requested = false;
        self.sync_edit_mode_from_kind();
        self.sync_render_cache();
        self.assign_collapsed_selection_offset(0, CollapsedCaretAffinity::Default, None);
        self.marked_range = None;
        self.cursor_blink_epoch = Instant::now();
        self.clear_vertical_motion();
    }

    pub fn enter_code_block(&mut self, language: Option<SharedString>, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
        self.clear_inline_projection();
        self.record.kind = BlockKind::CodeBlock { language };
        self.record.raw_fallback = None;
        self.record.set_title(InlineTextTree::plain(String::new()));
        self.quote_reparse_requested = false;
        self.sync_edit_mode_from_kind();
        self.sync_render_cache();
        self.assign_collapsed_selection_offset(0, CollapsedCaretAffinity::Default, None);
        self.marked_range = None;
        self.cursor_blink_epoch = Instant::now();
        self.clear_vertical_motion();
        cx.emit(BlockEvent::Changed);
        cx.notify();
    }

    /// Upgrade the directly inputted Mermaid fence to the native workbench, and place the caret inside the fence text.
    pub fn enter_mermaid_block(&mut self, fence: CodeFenceOpening, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        let opening = self.display_text().trim_end().to_owned();
        let closing = fence.ch.to_string().repeat(fence.len);
        let source = format!("{opening}\n\n{closing}");
        let cursor = opening.len() + 1;
        self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
        self.clear_inline_projection();
        self.record.kind = BlockKind::MermaidBlock;
        self.mermaid_state_mut().view_mode = MermaidViewMode::Source;
        self.record.set_title(InlineTextTree::plain(source));
        self.quote_reparse_requested = false;
        self.sync_edit_mode_from_kind();
        self.sync_render_cache();
        self.assign_collapsed_selection_offset(cursor, CollapsedCaretAffinity::Default, None);
        self.marked_range = None;
        self.cursor_blink_epoch = Instant::now();
        self.clear_vertical_motion();
        cx.emit(BlockEvent::Changed);
        cx.notify();
    }

    /// Convert the current paragraph into a display-math block. `body` becomes
    /// the formula source between the fences (empty for a fresh `$$` block), and
    /// the caret lands at the start of that body line.
    pub fn enter_math_block(&mut self, body: &str, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        let source = format!("$$\n{body}\n$$");
        let cursor = "$$\n".len();
        self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
        self.clear_inline_projection();
        self.record.kind = BlockKind::MathBlock;
        self.record.set_title(InlineTextTree::plain(source));
        self.quote_reparse_requested = false;
        self.sync_edit_mode_from_kind();
        self.sync_render_cache();
        self.assign_collapsed_selection_offset(cursor, CollapsedCaretAffinity::Default, None);
        self.marked_range = None;
        self.cursor_blink_epoch = Instant::now();
        self.clear_vertical_motion();
        cx.emit(BlockEvent::Changed);
        cx.notify();
    }

    /// Toggle a style flag directly on the fragment tree without ever
    /// manipulating raw marker characters.  The selection range determines
    /// which fragments have their [`InlineStyle`] flag flipped.
    ///
    /// Serializers later translate these flags back to markers on export.
    pub fn toggle_inline_format(&mut self, format: InlineFormat, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        let command = match format {
            InlineFormat::Bold => EditingCommandId::Bold,
            InlineFormat::Italic => EditingCommandId::Italic,
            InlineFormat::Strikethrough => EditingCommandId::Strikethrough,
            InlineFormat::Underline => EditingCommandId::Underline,
            InlineFormat::Highlight => EditingCommandId::Highlight,
            InlineFormat::Superscript => EditingCommandId::Superscript,
            InlineFormat::Subscript => EditingCommandId::Subscript,
            InlineFormat::Code => EditingCommandId::InlineCode,
        };
        if self.defer_inline_command_if_composing(command, cx) {
            return;
        }
        if self.editor_selection_range.is_some() {
            if self.editor_selection_supports_inline_commands {
                cx.emit(BlockEvent::RequestEditingCommand { command });
            }
            return;
        }
        if self.selected_range.is_empty() || self.uses_raw_text_editing() {
            return;
        }

        let mut next_title = self.record.title.clone();
        let selection = self.selection_clean_range();
        let changed = match format {
            InlineFormat::Bold => next_title.toggle_bold(selection.clone()),
            InlineFormat::Italic => next_title.toggle_italic(selection.clone()),
            InlineFormat::Strikethrough => next_title.toggle_strikethrough(selection.clone()),
            InlineFormat::Underline => next_title.toggle_underline(selection.clone()),
            InlineFormat::Highlight => next_title.toggle_highlight(selection.clone()),
            InlineFormat::Superscript => next_title.toggle_superscript(selection.clone()),
            InlineFormat::Subscript => next_title.toggle_subscript(selection.clone()),
            InlineFormat::Code => next_title.toggle_code(selection.clone()),
        };
        if !changed {
            return;
        }

        self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
        self.apply_title_edit(
            next_title,
            selection.end,
            TitleEditOptions {
                selected_range_clean: Some(selection),
                selected_range_reversed: Some(self.selection_reversed),
                ..TitleEditOptions::default()
            },
            cx,
        );
    }

    /// The explicit format command retains the direction of the selection, without applying the cursor escape rules when using the closing symbol for typing.
    pub fn clear_inline_formatting(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only()
            || self.defer_inline_command_if_composing(EditingCommandId::ClearFormatting, cx)
        {
            return;
        }
        if self.editor_selection_range.is_some() {
            if self.editor_selection_supports_inline_commands {
                cx.emit(BlockEvent::RequestEditingCommand {
                    command: EditingCommandId::ClearFormatting,
                });
            }
            return;
        }
        if self.selected_range.is_empty() || self.uses_raw_text_editing() {
            return;
        }
        let selection = self.selection_clean_range();
        let mut next_title = self.record.title.clone();
        if !next_title.clear_text_formatting(selection.clone()) {
            return;
        }
        self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
        self.apply_title_edit(
            next_title,
            selection.end,
            TitleEditOptions {
                selected_range_clean: Some(selection),
                selected_range_reversed: Some(self.selection_reversed),
                ..TitleEditOptions::default()
            },
            cx,
        );
    }

    /// Insert or cancel inline mathematical formulas: If the current selection itself or its surrounding areas are already enclosed by `$...$`, then unenclose them. Otherwise, the selection will be enclosed by `$...$`.
    pub fn insert_inline_math(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only()
            || self.defer_inline_command_if_composing(EditingCommandId::InlineMath, cx)
            || self.editor_selection_range.is_some()
            || self.uses_raw_text_editing()
        {
            return;
        }
        let range = self.selected_range.clone();
        let display = self.display_text().to_owned();
        let (replace_range, text, selected) = if range.is_empty() {
            (range, "$  $".to_owned(), 2..2)
        } else {
            let selected_text = display[range.clone()].to_owned();
            let surrounded = range.start >= 1
                && range.end < display.len()
                && display.as_bytes()[range.start - 1] == b'$'
                && display.as_bytes()[range.end] == b'$';
            if surrounded {
                let len = selected_text.len();
                (range.start - 1..range.end + 1, selected_text, 0..len)
            } else if selected_text.len() > 2
                && selected_text.starts_with('$')
                && selected_text.ends_with('$')
                && !selected_text[1..selected_text.len() - 1].contains('$')
            {
                let inner = selected_text[1..selected_text.len() - 1].to_owned();
                let len = inner.len();
                (range, inner, 0..len)
            } else {
                let len = selected_text.len();
                (range, format!("${selected_text}$"), 1..len + 1)
            }
        };
        self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
        self.replace_text_in_visible_range(replace_range, &text, Some(selected), false, cx);
    }

    /// Link switching follows the same rules as selection operations, avoiding the use of closing symbols that are entered manually.
    pub fn toggle_inline_link(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        if self.defer_inline_command_if_composing(EditingCommandId::Link, cx) {
            return;
        }
        if self.editor_selection_range.is_some() {
            return;
        }
        if self.selected_range.is_empty() || self.uses_raw_text_editing() {
            return;
        }
        let selection = self.selection_clean_range();
        let mut next_title = self.record.title.clone();
        if !next_title.toggle_inline_link(selection.clone()) {
            return;
        }
        self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
        self.apply_title_edit(
            next_title,
            selection.end,
            TitleEditOptions {
                selected_range_clean: Some(selection),
                selected_range_reversed: Some(self.selection_reversed),
                ..TitleEditOptions::default()
            },
            cx,
        );
    }

    pub(super) fn current_line_layout_and_offset(&self) -> Option<(&WrappedLine, usize)> {
        let lines = self.last_layout.as_ref()?;
        let text = self.display_text();
        let ranges = super::element::hard_line_ranges(text);
        let (line_idx, offset_in_line) =
            super::element::line_index_for_offset(&ranges, self.cursor_offset());
        Some((lines.get(line_idx)?, offset_in_line))
    }

    pub fn vertical_anchor_x(&self) -> Pixels {
        self.vertical_motion_x
            .or_else(|| {
                self.current_line_layout_and_offset()
                    .and_then(|(layout, offset_in_line)| {
                        super::element::position_for_offset(
                            layout,
                            offset_in_line,
                            self.last_line_height,
                            true,
                        )
                        .map(|position| position.x)
                    })
            })
            .unwrap_or(px(0.0))
    }

    /// Exposes the active visual-column anchor in window-absolute X coordinates
    /// so Editor preserves exact horizontal alignment when focus crosses blocks of different indents.
    pub fn preferred_visual_x(&self) -> Pixels {
        let origin_x = self
            .last_bounds
            .map(|bounds| bounds.left())
            .unwrap_or(px(0.0));
        origin_x + self.vertical_anchor_x()
    }

    /// Resolves Home/End against the current wrapped row and keeps CRLF's carriage return out of the text edge.
    pub fn current_visual_line_boundary(&self, at_end: bool) -> usize {
        let text = self.display_text();
        let ranges = super::element::hard_line_ranges(text);
        let (line_index, offset_in_line) =
            super::element::line_index_for_offset(&ranges, self.cursor_offset());
        let Some(line_range) = ranges.get(line_index) else {
            return if at_end { text.len() } else { 0 };
        };
        let line_text = text.get(line_range.clone()).unwrap_or_default();
        let fallback_local = if at_end {
            line_range
                .len()
                .saturating_sub(usize::from(line_text.ends_with('\r')))
        } else {
            0
        };
        let Some(layout) = self
            .last_layout
            .as_ref()
            .and_then(|lines| lines.get(line_index))
        else {
            return line_range.start + fallback_local;
        };
        let Some(row_range) = super::element::visual_row_range_for_offset(layout, offset_in_line)
        else {
            return line_range.start + fallback_local;
        };

        let mut local = if at_end {
            row_range.end
        } else {
            row_range.start
        }
        .min(line_range.len());
        if at_end && local == line_range.len() && line_text.ends_with('\r') {
            local = local.saturating_sub(1);
        }
        let mut target = line_range.start + local;
        while target > line_range.start && !text.is_char_boundary(target) {
            target -= 1;
        }
        target
    }

    /// Resolves the next visual-line caret offset without changing selection state.
    /// Read-only planning lets extending motion preserve its original anchor.
    pub(super) fn vertical_cursor_target(
        &self,
        direction: i32,
        preferred_x: Pixels,
    ) -> Option<usize> {
        self.vertical_cursor_target_from(self.cursor_offset(), direction, preferred_x)
    }

    /// Computes a vertical destination from an uncommitted focus so page movement can commit once.
    pub(super) fn vertical_cursor_target_from(
        &self,
        source_offset: usize,
        direction: i32,
        preferred_x: Pixels,
    ) -> Option<usize> {
        if direction == 0 {
            return None;
        }

        let lines = self.last_layout.as_ref()?;
        let text = self.display_text();
        let ranges = super::element::hard_line_ranges(text);
        let (current_line_idx, offset_in_line) =
            super::element::line_index_for_offset(&ranges, source_offset);
        let current_layout = lines.get(current_line_idx)?;
        let current_position = super::element::position_for_offset(
            current_layout,
            offset_in_line,
            self.last_line_height,
            true,
        )?;

        let current_y =
            super::element::wrapped_line_top(lines, self.last_line_height, current_line_idx)
                + current_position.y;
        let target_y = if direction < 0 {
            current_y - self.last_line_height + self.last_line_height / 2.0
        } else {
            current_y + self.last_line_height + self.last_line_height / 2.0
        };
        if target_y < px(0.0) {
            return None;
        }

        let total_height = lines.iter().fold(px(0.0), |height, line| {
            height + super::element::wrapped_line_height(line, self.last_line_height)
        });
        if target_y >= total_height {
            return None;
        }

        let (target_line_idx, target_y_in_line) =
            super::element::wrapped_line_for_y(lines, self.last_line_height, target_y)?;
        let target_layout = lines.get(target_line_idx)?;
        let target_offset_in_line = match target_layout
            .closest_index_for_position(point(preferred_x, target_y_in_line), self.last_line_height)
        {
            Ok(offset) | Err(offset) => offset,
        };
        Some(ranges.get(target_line_idx)?.start + target_offset_in_line)
    }

    /// Moves by several visual rows with one state publication, preserving the same X and selection anchor.
    pub fn move_cursor_by_visual_lines(
        &mut self,
        direction: i32,
        line_count: usize,
        extend_selection: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if direction == 0 || line_count == 0 {
            return false;
        }

        let preferred_x = self.vertical_anchor_x();
        let original_focus = self.cursor_offset();
        let (anchor, _) = self.selection_anchor_focus();
        let mut focus = original_focus;
        for _ in 0..line_count {
            let Some(next) = self.vertical_cursor_target_from(focus, direction, preferred_x) else {
                break;
            };
            if next == focus {
                break;
            }
            focus = next;
        }
        if focus == original_focus {
            return false;
        }

        if extend_selection {
            self.set_selection_from_anchor_focus(anchor, focus);
            self.vertical_motion_x = Some(preferred_x);
            self.cursor_blink_epoch = Instant::now();
            self.sync_collapsed_caret_affinity();
            cx.emit(BlockEvent::SelectionChanged);
            cx.notify();
        } else {
            self.move_to_with_preferred_x(focus, Some(preferred_x), cx);
        }
        true
    }

    /// Moves one visual line while retaining the horizontal target across short rows.
    /// A false result leaves state untouched so Editor can transfer focus at block edges.
    pub fn move_cursor_vertically(
        &mut self,
        direction: i32,
        preferred_x: Pixels,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = self.vertical_cursor_target(direction, preferred_x) else {
            return false;
        };
        self.move_to_with_preferred_x(target, Some(preferred_x), cx);
        true
    }

    /// Extends selection by one visual line while keeping its source anchor stable.
    pub fn select_cursor_vertically(
        &mut self,
        direction: i32,
        preferred_x: Pixels,
        cx: &mut Context<Self>,
    ) -> bool {
        let (anchor, _) = self.selection_anchor_focus();
        let Some(focus) = self.vertical_cursor_target(direction, preferred_x) else {
            return false;
        };
        self.set_selection_from_anchor_focus(anchor, focus);
        self.vertical_motion_x = Some(preferred_x);
        self.cursor_blink_epoch = Instant::now();
        self.sync_collapsed_caret_affinity();
        cx.emit(BlockEvent::SelectionChanged);
        cx.notify();
        true
    }
}
