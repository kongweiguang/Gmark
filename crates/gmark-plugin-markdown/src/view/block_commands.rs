// @author kongweiguang

//! Slash commands, selection/block editing commands, and `markdown:set_block:*` type conversion executor for `MarkdownView`.

use std::collections::BTreeSet;
use std::ops::Range;

use gmark_config::{
    MAX_SNIPPET_EXPANDED_BYTES, SnippetEntry, SnippetScope, snippet_body_uses_selection,
    try_expand_snippet_body,
};
use gmark_plugin_sdk::{NoticeLevel, OverlayRequest};
use gpui::{App, AppContext as _, Context, Entity, EntityId, SharedString};

use crate::blocks::{
    Block, BlockClipboardAction, BlockDropPlacement, BlockKind, BlockRecord, CalloutVariant,
    CodeFenceOpening, EditingCommandHistory, EditingCommandId, HeadingListMarker, InlineFormat,
    MermaidViewMode, SnippetCaretSpan, UndoCaptureKind, byte_offset_to_line_col,
    clamp_utf8_boundary, collect_numeric_footnote_ids_from_text, find_snippet_target_block,
    format_next_unused_footnote_ref, project_range_in_target_block, snippet_kind_supports_affix,
};
use crate::markdown::inline::InlineTextTree;
use crate::markdown::table::TableData;

use super::MarkdownView;

impl MarkdownView {
    /// Executes a slash command: clears the `/query` trigger text first, then goes through the unified `execute_editing_command`.
    pub(super) fn execute_slash_command(
        &mut self,
        entity_id: EntityId,
        block: &Entity<Block>,
        command: EditingCommandId,
        trigger_range: Range<usize>,
        cx: &mut Context<Self>,
    ) {
        if self.is_rendered_read_only() {
            return;
        }
        self.document
            .record_undo_capture_kind(UndoCaptureKind::NonCoalescible);
        block.update(cx, |blk, cx| {
            blk.replace_text_in_visible_range(trigger_range, "", None, false, cx);
        });
        self.execute_editing_command(entity_id, block, command, cx);
    }

    /// Atomically executes a declarative Markdown snippet: validates scope and expansion budget, takes the active block selection, replaces a single line in place,
    /// and for multiple lines reuses structured paste while projecting the cursor/placeholder selection precisely onto the target block (fully undoable in one step).
    pub(super) fn execute_slash_snippet(
        &mut self,
        entity_id: EntityId,
        block: &Entity<Block>,
        entry: &SnippetEntry,
        trigger_range: Range<usize>,
        cx: &mut Context<Self>,
    ) {
        if let Err(err) =
            self.execute_slash_snippet_checked(entity_id, block, entry, trigger_range, cx)
        {
            self.queue_notice(NoticeLevel::Error, err, cx);
        }
    }

    /// Fallible version of the declarative Markdown snippet executor, shared by Slash and the command palette for unified validation and single-step undo semantics.
    pub(super) fn execute_slash_snippet_checked(
        &mut self,
        entity_id: EntityId,
        block: &Entity<Block>,
        entry: &SnippetEntry,
        trigger_range: Range<usize>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.is_rendered_read_only() {
            return Err(format!(
                "cannot insert snippet '{}' in read-only mode",
                entry.qualified_id
            ));
        }
        if !entry.matches_scope(SnippetScope::Markdown, None) {
            return Err(format!(
                "snippet '{}' does not match Markdown scope",
                entry.qualified_id
            ));
        }
        let normalized_body = entry.spec.body.replace("\r\n", "\n").replace('\r', "\n");
        let uses_selection = snippet_body_uses_selection(&normalized_body);
        let (clamped, selected_text) = {
            let blk = block.read(cx);
            let text = blk.display_text();
            let t_start = clamp_utf8_boundary(text, trigger_range.start);
            let t_end = clamp_utf8_boundary(text, trigger_range.end);
            let (t_lo, t_hi) = (t_start.min(t_end), t_start.max(t_end));
            let selected = if uses_selection {
                let s_start = clamp_utf8_boundary(text, blk.selected_range.start);
                let s_end = clamp_utf8_boundary(text, blk.selected_range.end);
                let (s_lo, s_hi) = (s_start.min(s_end), s_start.max(s_end));
                if s_hi.saturating_sub(s_lo) > MAX_SNIPPET_EXPANDED_BYTES {
                    return Err(format!(
                        "cannot expand snippet '{}': selection exceeds {MAX_SNIPPET_EXPANDED_BYTES} bytes",
                        entry.qualified_id
                    ));
                }
                text[s_lo..s_hi].to_owned()
            } else {
                String::new()
            };
            (t_lo..t_hi, selected)
        };
        let expansion =
            try_expand_snippet_body(&normalized_body, &selected_text, MAX_SNIPPET_EXPANDED_BYTES)
                .map_err(|err| format!("cannot expand snippet '{}': {err}", entry.qualified_id))?;
        if !expansion.text.contains('\n') {
            self.document
                .record_undo_capture_kind(UndoCaptureKind::NonCoalescible);
            block.update(cx, |blk, cx| {
                blk.replace_text_in_visible_range(
                    clamped,
                    &expansion.text,
                    Some(expansion.selection),
                    false,
                    cx,
                );
            });
            self.commit_tree_to_shared_document(cx);
            return Ok(());
        }
        // Multi-line/multi-block snippets reuse the structured-paste transaction, avoiding two undo records from deleting `trigger_range` before inserting blocks.
        block.update(cx, |blk, _cx| {
            blk.selected_range = clamped.clone();
            blk.selection_reversed = false;
            blk.marked_range = None;
        });
        let root_count_before = self.tree.root_count();
        let insert_meta = self.capture_snippet_insert_meta(entity_id, block, cx);
        let saved_cross = self.cross_block_selection.take();
        if self.paste_structured_markdown_with_prefix_suffix(
            Some(entity_id),
            &expansion.text,
            true,
            cx,
        ) {
            if let Some(meta) = insert_meta {
                self.project_multiblock_snippet_selection(
                    &expansion.text,
                    &expansion.selection,
                    root_count_before,
                    meta,
                    cx,
                );
            }
            return Ok(());
        }
        self.cross_block_selection = saved_cross;
        self.document
            .record_undo_capture_kind(UndoCaptureKind::NonCoalescible);
        block.update(cx, |blk, cx| {
            blk.replace_text_in_visible_range(
                clamped,
                &expansion.text,
                Some(expansion.selection),
                false,
                cx,
            );
        });
        self.commit_tree_to_shared_document(cx);
        Ok(())
    }

    fn capture_snippet_insert_meta(
        &self,
        entity_id: EntityId,
        block: &Entity<Block>,
        cx: &App,
    ) -> Option<(usize, usize, usize)> {
        let loc = self.tree.find_block_location(entity_id)?;
        if loc.parent.is_some() {
            return None;
        }
        let blk = block.read(cx);
        let clean_sel = blk.selection_clean_range();
        let (prefix, tail) = blk.record.title.split_at(clean_sel.start);
        let (_, suffix) = tail.split_at(clean_sel.end.saturating_sub(clean_sel.start));
        Some((
            loc.index,
            prefix.visible_text().len(),
            suffix.visible_text().len(),
        ))
    }

    /// Precisely projects byte selections from a multi-block snippet expansion onto newly materialized target blocks and visible byte ranges.
    fn project_multiblock_snippet_selection(
        &mut self,
        expanded: &str,
        sel_range: &Range<usize>,
        root_count_before: usize,
        (insert_index, prefix_len, suffix_len): (usize, usize, usize),
        cx: &mut Context<Self>,
    ) {
        let lines: Vec<String> = expanded.split('\n').map(ToOwned::to_owned).collect();
        let Some(nodes) = crate::projection::nodes::prepare_complete_nodes(&lines, true) else {
            return;
        };
        let inserted = self
            .tree
            .root_count()
            .saturating_add(1)
            .saturating_sub(root_count_before);
        let roots = self.tree.root_blocks();
        let Some(inserted_roots) = roots.get(insert_index..insert_index.saturating_add(inserted))
        else {
            return;
        };
        let prefix_inline = prefix_len > 0
            && nodes
                .first()
                .is_some_and(|n| snippet_kind_supports_affix(n.record.kind.clone()));
        let prefix_separate = usize::from(prefix_len > 0 && !prefix_inline);
        let suffix_inline = suffix_len > 0
            && nodes
                .last()
                .is_some_and(|n| snippet_kind_supports_affix(n.record.kind.clone()));
        let Some(snippet_roots) =
            inserted_roots.get(prefix_separate..prefix_separate.saturating_add(nodes.len()))
        else {
            return;
        };
        let (start_line, start_col) = byte_offset_to_line_col(expanded, sel_range.start);
        let (end_line, end_col) = byte_offset_to_line_col(expanded, sel_range.end);
        let Some((target_node, target_entity, is_first, is_last)) =
            find_snippet_target_block(&nodes, snippet_roots, start_line, true, true, cx)
        else {
            return;
        };
        let (local_start, local_end) = {
            let blk = target_entity.read(cx);
            let display = blk.display_text();
            let content_start = if is_first && prefix_inline {
                prefix_len.min(display.len())
            } else {
                0
            };
            let content_end = if is_last && suffix_inline {
                display.len().saturating_sub(suffix_len).max(content_start)
            } else {
                display.len()
            };
            let span = SnippetCaretSpan {
                start_line,
                start_col,
                end_line,
                end_col,
            };
            let raw_range = project_range_in_target_block(
                target_node,
                blk.kind(),
                &lines,
                expanded,
                span,
                display,
                content_start..content_end,
            );
            let lo =
                clamp_utf8_boundary(display, raw_range.start.clamp(content_start, content_end));
            let hi = if sel_range.is_empty() {
                lo
            } else {
                clamp_utf8_boundary(display, raw_range.end.clamp(lo, content_end))
            };
            (lo, hi)
        };
        let target_id = target_entity.entity_id();
        target_entity.update(cx, |blk, cx| {
            blk.selected_range = local_start..local_end;
            blk.selection_reversed = false;
            blk.marked_range = None;
            cx.notify();
        });
        self.active_block_id = Some(target_id);
        self.focus_block_on_next_frame(target_id, cx);
    }

    /// Executes all block-level/inline/insert editing commands (shared by the slash menu, floating selection bar, and native menus).
    pub(super) fn execute_editing_command(
        &mut self,
        entity_id: EntityId,
        block: &Entity<Block>,
        command: EditingCommandId,
        cx: &mut Context<Self>,
    ) {
        if self.is_rendered_read_only() {
            return;
        }
        match command {
            EditingCommandId::Paragraph => {
                self.transform_block_kind(block, BlockKind::Paragraph, cx)
            }
            EditingCommandId::Heading1 => {
                self.transform_block_kind(block, BlockKind::Heading { level: 1 }, cx)
            }
            EditingCommandId::Heading2 => {
                self.transform_block_kind(block, BlockKind::Heading { level: 2 }, cx)
            }
            EditingCommandId::Heading3 => {
                self.transform_block_kind(block, BlockKind::Heading { level: 3 }, cx)
            }
            EditingCommandId::Heading4 => {
                self.transform_block_kind(block, BlockKind::Heading { level: 4 }, cx)
            }
            EditingCommandId::Heading5 => {
                self.transform_block_kind(block, BlockKind::Heading { level: 5 }, cx)
            }
            EditingCommandId::Heading6 => {
                self.transform_block_kind(block, BlockKind::Heading { level: 6 }, cx)
            }
            EditingCommandId::BulletedList => {
                let next = block
                    .read(cx)
                    .kind()
                    .with_list_marker(HeadingListMarker::Bulleted);
                self.transform_block_kind(block, next, cx)
            }
            EditingCommandId::NumberedList => {
                let next = block
                    .read(cx)
                    .kind()
                    .with_list_marker(HeadingListMarker::Numbered);
                self.transform_block_kind(block, next, cx)
            }
            EditingCommandId::TaskList => {
                self.transform_block_kind(block, BlockKind::TaskListItem { checked: false }, cx)
            }
            EditingCommandId::Quote => self.transform_block_kind(block, BlockKind::Quote, cx),
            EditingCommandId::CodeBlock => {
                block.update(cx, |blk, cx| blk.enter_code_block(None, cx));
                self.commit_tree_to_shared_document(cx);
            }
            EditingCommandId::CalloutNote => {
                self.transform_block_kind(block, BlockKind::Callout(CalloutVariant::Note), cx)
            }
            EditingCommandId::CalloutTip => {
                self.transform_block_kind(block, BlockKind::Callout(CalloutVariant::Tip), cx)
            }
            EditingCommandId::CalloutImportant => {
                self.transform_block_kind(block, BlockKind::Callout(CalloutVariant::Important), cx)
            }
            EditingCommandId::CalloutWarning => {
                self.transform_block_kind(block, BlockKind::Callout(CalloutVariant::Warning), cx)
            }
            EditingCommandId::CalloutCaution => {
                self.transform_block_kind(block, BlockKind::Callout(CalloutVariant::Caution), cx)
            }
            EditingCommandId::Table => {
                let ui = crate::i18n::markdown_strings(cx);
                self.queue_overlay_request(OverlayRequest::OpenCustomModal {
                    kind: SharedString::from(super::mode::overlay_kind::TABLE_INSERT),
                    title: SharedString::from(ui.table_insert_title),
                    detail: SharedString::from("3x3"),
                });
                cx.notify();
            }
            EditingCommandId::Image | EditingCommandId::Resource => {
                self.pending_insert_resource_prompt = true;
                cx.notify();
            }
            EditingCommandId::Math => {
                block.update(cx, |blk, cx| blk.enter_math_block("", cx));
                self.commit_tree_to_shared_document(cx);
            }
            EditingCommandId::Mermaid => {
                let has_existing_text = !block.read(cx).display_text().trim().is_empty();
                if has_existing_text {
                    if !self.ensure_full_tree_for_structural_command(cx) {
                        return;
                    }
                    if let Some(loc) = self.tree.find_block_location(entity_id) {
                        let source = "```mermaid\n\n```";
                        let cursor = "```mermaid\n".len();
                        let mermaid_block = cx.new(|cx| {
                            let mut blk = Block::with_record(
                                cx,
                                BlockRecord::new(
                                    BlockKind::MermaidBlock,
                                    InlineTextTree::plain(source),
                                ),
                            );
                            blk.mermaid_state_mut().view_mode = MermaidViewMode::Source;
                            blk.sync_edit_mode_from_kind();
                            blk.sync_render_cache();
                            blk.selected_range = cursor..cursor;
                            blk
                        });
                        let new_id = mermaid_block.entity_id();
                        self.tree.insert_blocks_at(
                            loc.parent,
                            loc.index + 1,
                            vec![mermaid_block],
                            cx,
                        );
                        self.resubscribe_blocks(cx);
                        self.focus_block_on_next_frame(new_id, cx);
                        self.document
                            .record_undo_capture_kind(UndoCaptureKind::NonCoalescible);
                        self.commit_tree_to_shared_document(cx);
                    }
                } else {
                    let fence = CodeFenceOpening {
                        ch: '`',
                        len: 3,
                        language: Some(SharedString::from("mermaid")),
                    };
                    block.update(cx, |blk, cx| {
                        blk.record.set_title(InlineTextTree::plain("```mermaid"));
                        blk.enter_mermaid_block(fence, cx);
                    });
                    self.commit_tree_to_shared_document(cx);
                }
            }
            EditingCommandId::FootnoteDefinition => {
                let next_id = format!("fn{}", self.footnote_registry.bindings.len() + 1);
                self.transform_block_kind(block, BlockKind::FootnoteDefinition, cx);
                block.update(cx, |blk, cx| {
                    if blk.display_text().trim().is_empty() {
                        blk.record.set_title(InlineTextTree::plain(next_id));
                        blk.sync_render_cache();
                        cx.notify();
                    }
                });
                self.commit_tree_to_shared_document(cx);
            }
            EditingCommandId::FootnoteReference => {
                let reference = self.next_unused_numeric_footnote_ref(cx);
                block.update(cx, |blk, cx| {
                    let caret = blk.cursor_offset();
                    blk.replace_text_in_visible_range(caret..caret, &reference, None, false, cx);
                });
                self.commit_tree_to_shared_document(cx);
            }
            EditingCommandId::HorizontalRule => {
                block.update(cx, |blk, cx| blk.convert_to_separator(cx));
                self.commit_tree_to_shared_document(cx);
            }
            EditingCommandId::DuplicateBlock => {
                if !self.ensure_full_tree_for_structural_command(cx) {
                    return;
                }
                if let Some(loc) = self.tree.find_block_location(entity_id) {
                    let mut cloned = block.read(cx).record.clone();
                    cloned.id = uuid::Uuid::new_v4();
                    let dup = cx.new(|cx| Block::with_record(cx, cloned));
                    let dup_id = dup.entity_id();
                    self.tree
                        .insert_blocks_at(loc.parent, loc.index + 1, vec![dup], cx);
                    self.resubscribe_blocks(cx);
                    self.focus_block_on_next_frame(dup_id, cx);
                    self.commit_tree_to_shared_document(cx);
                }
            }
            EditingCommandId::MoveBlockUp => {
                if let Some(prev) = self.tree.previous_sibling(entity_id, cx) {
                    self.move_block_relative(
                        entity_id,
                        prev.entity_id(),
                        BlockDropPlacement::Before,
                        cx,
                    );
                }
            }
            EditingCommandId::MoveBlockDown => {
                if let Some(loc) = self.tree.find_block_location(entity_id) {
                    let next = match &loc.parent {
                        Some(parent) => parent.read(cx).children.get(loc.index + 1).cloned(),
                        None => self.tree.root_blocks().get(loc.index + 1).cloned(),
                    };
                    if let Some(next_blk) = next {
                        self.move_block_relative(
                            entity_id,
                            next_blk.entity_id(),
                            BlockDropPlacement::After,
                            cx,
                        );
                    }
                }
            }
            EditingCommandId::DeleteBlock => {
                if !self.ensure_full_tree_for_structural_command(cx) {
                    return;
                }
                if self.tree.root_count() > 1 {
                    let _ = self.tree.remove_block_by_id_raw(entity_id, cx);
                    self.tree.rebuild_metadata_and_snapshot(cx);
                    self.resubscribe_blocks(cx);
                    self.commit_tree_to_shared_document(cx);
                } else {
                    block.update(cx, |blk, cx| {
                        blk.record.set_title(InlineTextTree::plain(""));
                        blk.convert_to_paragraph(cx);
                    });
                    self.commit_tree_to_shared_document(cx);
                }
            }
            EditingCommandId::Bold => self.apply_inline(block, InlineFormat::Bold, cx),
            EditingCommandId::Italic => self.apply_inline(block, InlineFormat::Italic, cx),
            EditingCommandId::Underline => self.apply_inline(block, InlineFormat::Underline, cx),
            EditingCommandId::Highlight => self.apply_inline(block, InlineFormat::Highlight, cx),
            EditingCommandId::Superscript => {
                self.apply_inline(block, InlineFormat::Superscript, cx)
            }
            EditingCommandId::Subscript => self.apply_inline(block, InlineFormat::Subscript, cx),
            EditingCommandId::Strikethrough => {
                self.apply_inline(block, InlineFormat::Strikethrough, cx)
            }
            EditingCommandId::InlineCode => self.apply_inline(block, InlineFormat::Code, cx),
            EditingCommandId::InlineMath => {
                block.update(cx, |blk, cx| blk.insert_inline_math(cx));
                self.commit_tree_to_shared_document(cx);
            }
            EditingCommandId::Link => {
                block.update(cx, |blk, cx| blk.toggle_inline_link(cx));
                self.commit_tree_to_shared_document(cx);
            }
            EditingCommandId::ClearFormatting => {
                block.update(cx, |blk, cx| blk.clear_inline_formatting(cx));
                self.commit_tree_to_shared_document(cx);
            }
        }
        EditingCommandHistory::record(command, cx);
    }

    /// Scans the full document (resident source snapshot, all materialized blocks and table cells, and the footnote registry) to allocate the smallest unused numeric footnote reference.
    fn next_unused_numeric_footnote_ref(&self, cx: &gpui::App) -> String {
        let mut used = BTreeSet::new();
        collect_numeric_footnote_ids_from_text(&self.document.text(), &mut used);
        for key in self.footnote_registry.bindings.keys() {
            if let Ok(num) = key.parse::<u64>()
                && num >= 1
            {
                used.insert(num);
            }
        }
        let scan_block = |blk: &Block, used: &mut BTreeSet<u64>| {
            if blk.kind() == BlockKind::FootnoteDefinition
                && let Ok(num) = blk.record.title.visible_text().trim().parse::<u64>()
                && num >= 1
            {
                used.insert(num);
            }
            for frag in &blk.record.title.fragments {
                if let Some(ft) = frag.footnote.as_ref()
                    && let Ok(num) = ft.id.parse::<u64>()
                    && num >= 1
                {
                    used.insert(num);
                }
            }
            collect_numeric_footnote_ids_from_text(blk.display_text(), used);
        };
        for visible in self.tree.visible_blocks() {
            scan_block(visible.entity.read(cx), &mut used);
        }
        for binding in self.table_cells.values() {
            scan_block(binding.cell.read(cx), &mut used);
        }
        format_next_unused_footnote_ref(&used)
    }

    /// Handles `markdown:set_block:<tag>` native menu and extended table-axis commands.
    pub(super) fn set_active_block_kind_by_tag(
        &mut self,
        tag: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_rendered_read_only() {
            return false;
        }
        let normalized = tag.trim().to_ascii_lowercase();
        if let Some(handled) = self.try_dispatch_table_axis_tag(&normalized, cx) {
            return handled;
        }
        let command = match normalized.as_str() {
            "h1" => EditingCommandId::Heading1,
            "h2" => EditingCommandId::Heading2,
            "h3" => EditingCommandId::Heading3,
            "h4" => EditingCommandId::Heading4,
            "h5" => EditingCommandId::Heading5,
            "h6" => EditingCommandId::Heading6,
            "paragraph" => EditingCommandId::Paragraph,
            "bulleted_list" => EditingCommandId::BulletedList,
            "numbered_list" => EditingCommandId::NumberedList,
            "task_list" => EditingCommandId::TaskList,
            "quote" => EditingCommandId::Quote,
            "code_block" => EditingCommandId::CodeBlock,
            _ => return false,
        };
        let target = self
            .active_block_id
            .and_then(|id| self.tree.block_entity_by_id(id))
            .or_else(|| self.tree.visible_blocks().first().map(|v| v.entity.clone()));
        let Some(block) = target else {
            return false;
        };
        let id = block.entity_id();
        self.execute_editing_command(id, &block, command, cx);
        true
    }

    fn try_dispatch_table_axis_tag(&mut self, tag: &str, cx: &mut Context<Self>) -> Option<bool> {
        if tag == "table_delete_whole" {
            return Some(self.delete_target_table(cx));
        }
        let parse_idx = |prefix: &str| tag.strip_prefix(prefix)?.parse::<usize>().ok();
        if let Some(idx) = parse_idx("table_row_duplicate:") {
            return Some(self.duplicate_table_row(idx, cx));
        }
        if let Some(idx) = parse_idx("table_row_clear:") {
            return Some(self.clear_table_row(idx, cx));
        }
        if let Some(idx) = parse_idx("table_row_move_up:") {
            return Some(self.move_table_row(idx, -1, cx));
        }
        if let Some(idx) = parse_idx("table_row_move_down:") {
            return Some(self.move_table_row(idx, 1, cx));
        }
        if let Some(idx) = parse_idx("table_col_duplicate:") {
            return Some(self.duplicate_table_column(idx, cx));
        }
        if let Some(idx) = parse_idx("table_col_clear:") {
            return Some(self.clear_table_column(idx, cx));
        }
        if let Some(idx) = parse_idx("table_col_move_left:") {
            return Some(self.move_table_column(idx, -1, cx));
        }
        if let Some(idx) = parse_idx("table_col_move_right:") {
            return Some(self.move_table_column(idx, 1, cx));
        }
        None
    }

    fn apply_inline(
        &mut self,
        block: &Entity<Block>,
        format: InlineFormat,
        cx: &mut Context<Self>,
    ) {
        block.update(cx, |blk, cx| blk.toggle_inline_format(format, cx));
        self.commit_tree_to_shared_document(cx);
    }

    /// Inserts a block of the specified type below the current block and focuses it (called by the Feishu-style block menu's "Add below" submenu).
    pub(super) fn insert_block_below_with_command(
        &mut self,
        entity_id: EntityId,
        command: EditingCommandId,
        cx: &mut Context<Self>,
    ) {
        if self.is_rendered_read_only() {
            return;
        }
        if !self.ensure_full_tree_for_structural_command(cx) {
            return;
        }
        let Some(location) = self.tree.find_block_location(entity_id) else {
            return;
        };
        if command == EditingCommandId::Table {
            let mut record = BlockRecord::new(BlockKind::Table, InlineTextTree::plain(""));
            record.table = Some(TableData::new_empty(2, 3));
            let table_block = cx.new(|cx| Block::with_record(cx, record));
            self.tree.insert_blocks_at(
                location.parent,
                location.index + 1,
                vec![table_block.clone()],
                cx,
            );
            self.rebuild_table_runtimes(cx);
            self.resubscribe_blocks(cx);
            if let Some(first_cell) = table_block
                .read(cx)
                .table_runtime
                .as_ref()
                .and_then(|rt| rt.header.first())
                .cloned()
            {
                self.focus_block_on_next_frame(first_cell.entity_id(), cx);
            }
            self.commit_tree_to_shared_document(cx);
            return;
        }
        let new_block = cx.new(|cx| Block::with_record(cx, BlockRecord::paragraph("")));
        let new_id = new_block.entity_id();
        self.tree.insert_blocks_at(
            location.parent,
            location.index + 1,
            vec![new_block.clone()],
            cx,
        );
        self.resubscribe_blocks(cx);
        self.execute_editing_command(new_id, &new_block, command, cx);
        self.focus_block_on_next_frame(new_id, cx);
    }

    /// Executes cut / copy / copy-as-Markdown actions from the block menu.
    pub(super) fn execute_block_clipboard_action(
        &mut self,
        entity_id: EntityId,
        block: &Entity<Block>,
        action: BlockClipboardAction,
        cx: &mut Context<Self>,
    ) {
        let content = match action {
            BlockClipboardAction::Copy => block.read(cx).selectable_display_text().to_owned(),
            BlockClipboardAction::CopyAsMarkdown | BlockClipboardAction::Cut => {
                crate::tree::DocumentTree::markdown_text_for_roots(std::slice::from_ref(block), cx)
            }
        };
        if action == BlockClipboardAction::Cut {
            if self.is_rendered_read_only() {
                return;
            }
            if !crate::blocks::interactions::deletion_clipboard::accept_native_cut_clipboard(
                cx, &content,
            ) {
                let msg = if crate::i18n::is_chinese(cx) {
                    "访问系统剪贴板失败，请重试。"
                } else {
                    "System clipboard operation failed; please try again."
                };
                self.queue_notice(gmark_plugin_sdk::NoticeLevel::Warning, msg, cx);
                return;
            }
        }
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(content));
        if action == BlockClipboardAction::Cut {
            self.execute_editing_command(entity_id, block, EditingCommandId::DeleteBlock, cx);
        }
    }

    /// Toggles the Callout variant in place (Note / Tip / Important / Warning / Caution) and refreshes the whole group's appearance.
    pub(super) fn change_callout_variant(
        &mut self,
        block: &Entity<Block>,
        variant: CalloutVariant,
        cx: &mut Context<Self>,
    ) {
        if self.is_rendered_read_only() {
            return;
        }
        block.update(cx, |blk, cx| {
            blk.record.kind = BlockKind::Callout(variant);
            blk.callout_variant = Some(variant);
            blk.sync_render_cache();
            cx.notify();
        });
        self.tree.rebuild_metadata_and_snapshot(cx);
        if self.tree.is_virtual() {
            self.tree.clear_live_metadata_rebuilt();
        }
        self.rendered_plan_dirty = true;
        self.visible_render_cache_dirty = true;
        self.invalidate_layout_block_entity(block.entity_id(), cx);
        self.remeasure_rendered_block(block.entity_id());
        self.commit_tree_to_shared_document(cx);
    }

    fn transform_block_kind(
        &mut self,
        block: &Entity<Block>,
        kind: BlockKind,
        cx: &mut Context<Self>,
    ) {
        block.update(cx, |blk, cx| {
            // Applying a heading level to a bulleted/ordered item preserves
            // its list marker as a HeadingListItem; other target kinds strip
            // heading semantics naturally.
            let next_kind = match kind {
                BlockKind::Heading { level } => blk.kind().with_heading_level(level),
                other => other,
            };
            blk.record.kind = next_kind;
            blk.record.raw_fallback = None;
            blk.sync_edit_mode_from_kind();
            blk.sync_render_cache();
            cx.notify();
        });
        self.tree.rebuild_metadata_and_snapshot(cx);
        if self.tree.is_virtual() {
            // Block type conversion changes only the current root's semantics, not root identity/count; clears the structural dirty flag to use the local root transaction.
            self.tree.clear_live_metadata_rebuilt();
        }
        self.rendered_plan_dirty = true;
        self.visible_render_cache_dirty = true;
        self.invalidate_layout_block_entity(block.entity_id(), cx);
        self.remeasure_rendered_block(block.entity_id());
        self.commit_tree_to_shared_document(cx);
    }
}
